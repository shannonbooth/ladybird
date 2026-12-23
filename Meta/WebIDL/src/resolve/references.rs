/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Model, Module};
use crate::input::SourceFile;
use crate::overloads::{distinguishable, includes_a_dictionary_type, includes_a_nullable_type};
use crate::parser::legacy_factory_arguments;
use crate::syntax::{Argument, DeclarationKind, InterfaceKind, MemberKind, Type, TypeKind};

#[derive(Clone, Copy)]
enum TypePosition {
    RegularAttribute,
    OtherAttributeOrConstant,
    Typedef,
    Other,
}

pub(super) fn is_builtin(name: &str) -> bool {
    crate::syntax::TYPED_ARRAY_TYPES.contains(&name)
        || matches!(
            name,
            "any"
                | "undefined"
                | "boolean"
                | "bigint"
                | "object"
                | "symbol"
                | "byte"
                | "octet"
                | "short"
                | "unsigned short"
                | "long"
                | "unsigned long"
                | "long long"
                | "unsigned long long"
                | "float"
                | "unrestricted float"
                | "double"
                | "unrestricted double"
                | "DOMString"
                | "ByteString"
                | "USVString"
                | "ArrayBuffer"
                | "SharedArrayBuffer"
                | "DataView"
                | "WindowProxy"
        )
}

impl Model<'_> {
    fn includes_dictionary_without_required_members(&self, ty: &Type) -> bool {
        match &ty.kind {
            TypeKind::Named(name) => {
                let Some(mut dictionary) = self.dictionaries.get(name.as_str()) else {
                    return false;
                };
                loop {
                    if dictionary.members.iter().any(|(_, member)| member.required) {
                        return false;
                    }
                    let Some(parent) = dictionary.parent else {
                        return true;
                    };
                    dictionary = &self.dictionaries[parent];
                }
            }
            TypeKind::Union(members) => members
                .iter()
                .any(|member| self.includes_dictionary_without_required_members(member)),
            TypeKind::Parameterized { .. } => false,
        }
    }

    // https://webidl.spec.whatwg.org/#idl-operations
    fn check_operation_arguments(&self, source: &SourceFile, arguments: &[Argument]) -> Result<(), String> {
        for (index, argument) in arguments.iter().enumerate() {
            let ty = self.resolve_type(&argument.ty);
            if ty.nullable && matches!(&ty.kind, TypeKind::Named(name) if self.dictionaries.contains_key(name.as_str()))
            {
                return Err(format!(
                    "{}: dictionary argument {} must not be nullable",
                    source.location(argument.ty.span.start),
                    argument.name,
                ));
            }
            if argument.default_value.is_none()
                && arguments[index + 1..]
                    .iter()
                    .all(|later| later.optional || later.variadic)
                && self.includes_dictionary_without_required_members(&ty)
            {
                return Err(format!(
                    "{}: dictionary argument {} must be optional and have a default value",
                    source.location(argument.span.start),
                    argument.name,
                ));
            }
        }
        Ok(())
    }

    // https://webidl.spec.whatwg.org/#idl-observable-array
    fn check_observable_array(&self, ty: &Type, position: TypePosition) -> Result<(), (usize, String)> {
        let Some(element) = ty.observable_array_element() else {
            return Ok(());
        };
        if !matches!(position, TypePosition::RegularAttribute | TypePosition::Typedef) {
            return Err((
                ty.span.start,
                "ObservableArray requires a regular interface attribute".into(),
            ));
        }
        if ty.nullable {
            return Err((ty.span.start, "ObservableArray must not be nullable".into()));
        }
        match &element.kind {
            TypeKind::Named(name) if self.dictionaries.contains_key(name.as_str()) => Err((
                ty.span.start,
                format!("ObservableArray cannot contain dictionary {name}"),
            )),
            TypeKind::Parameterized { name, .. }
                if matches!(name.as_str(), "sequence" | "record" | "ObservableArray") =>
            {
                Err((ty.span.start, format!("ObservableArray cannot contain {name}")))
            }
            _ => Ok(()),
        }
    }

    // https://webidl.spec.whatwg.org/#idl-nullable-type
    fn check_nullable_type(&self, ty: &Type, resolved: &Type) -> Result<(), (usize, String)> {
        if resolved.is_named("any")
            || matches!(&resolved.kind, TypeKind::Parameterized { name, .. } if name == "Promise")
            || matches!(&ty.kind, TypeKind::Named(name) if self.typedefs.get(name.as_str()).is_some_and(|alias| alias.nullable))
        {
            return Err((ty.span.start, "invalid nullable type".into()));
        }
        if let TypeKind::Union(members) = &resolved.kind
            && (members.iter().any(includes_a_nullable_type) || includes_a_dictionary_type(self, resolved))
        {
            return Err((
                ty.span.start,
                "nullable union cannot include another nullable type or a dictionary".into(),
            ));
        }
        Ok(())
    }

    // https://webidl.spec.whatwg.org/#idl-union
    fn check_union_members(&self, members: &[Type]) -> Result<(), (usize, String)> {
        for (index, member) in members.iter().enumerate() {
            if includes_a_nullable_type(member) && includes_a_dictionary_type(self, member) {
                return Err((member.span.start, "union cannot include a nullable dictionary".into()));
            }
            for other in &members[..index] {
                if !distinguishable(self, member, other) {
                    return Err((member.span.start, "union members must be distinguishable".into()));
                }
            }
        }
        Ok(())
    }

    fn check_type(&self, ty: &Type, position: TypePosition) -> Result<(), (usize, String)> {
        let resolved = self.resolve_type(ty);
        self.check_observable_array(&resolved, position)?;
        if ty.nullable {
            self.check_nullable_type(ty, &resolved)?;
        }
        if matches!(
            position,
            TypePosition::RegularAttribute | TypePosition::OtherAttributeOrConstant
        ) && matches!(&resolved.kind, TypeKind::Parameterized { name, .. } if name == "async_sequence")
        {
            return Err((
                ty.span.start,
                "async_sequence cannot be an attribute or constant type".into(),
            ));
        }
        let parameters = match &ty.kind {
            TypeKind::Named(name) => {
                if is_builtin(name) {
                    return Ok(());
                }
                let Some(definition) = self.definitions.get(name.as_str()) else {
                    return Err((ty.span.start, format!("unknown type {name}")));
                };
                if matches!(
                    definition.declaration.kind,
                    DeclarationKind::Interface {
                        kind: InterfaceKind::Namespace | InterfaceKind::Mixin,
                        ..
                    }
                ) {
                    return Err((ty.span.start, format!("{name} does not name a type")));
                }
                return Ok(());
            }
            TypeKind::Union(parameters) | TypeKind::Parameterized { parameters, .. } => parameters,
        };
        for parameter in parameters {
            self.check_type(parameter, TypePosition::Other)?;
        }
        if let TypeKind::Union(members) = &resolved.kind {
            self.check_union_members(members)?;
        }
        Ok(())
    }

    pub(super) fn check_references(&self, modules: &[Module]) -> Result<(), String> {
        for module in modules {
            let check = |ty: &Type, position| {
                self.check_type(ty, position)
                    .map_err(|(offset, message)| format!("{}: {message}", module.source.location(offset)))
            };
            let check_arguments = |arguments: &[Argument]| {
                arguments
                    .iter()
                    .try_for_each(|argument| check(&argument.ty, TypePosition::Other))
            };
            for declaration in &module.declarations {
                if declaration.partial && declaration.extended_attributes.get("Exposed") == Some("Nobody") {
                    continue;
                }
                match &declaration.kind {
                    DeclarationKind::Interface { kind, members, .. } => {
                        for attribute in &declaration.extended_attributes.0 {
                            if attribute.name != "LegacyFactoryFunction" {
                                continue;
                            }
                            let start = attribute.span.end - attribute.value.len();
                            let arguments = legacy_factory_arguments(&attribute.value).map_err(|error| {
                                format!("{}: {}", module.source.location(start + error.offset), error.message)
                            })?;
                            for argument in arguments {
                                self.check_type(&argument.ty, TypePosition::Other)
                                    .map_err(|(offset, message)| {
                                        format!("{}: {message}", module.source.location(start + offset))
                                    })?;
                            }
                        }
                        for member in members {
                            // Placeholders can refer to interfaces that have no declaration yet.
                            if member.extended_attributes.contains("FIXME") {
                                continue;
                            }
                            // Navigator.getBattery() returns an opaque promise for an undeclared interface.
                            if let MemberKind::Operation {
                                name: Some(name),
                                return_type,
                                arguments,
                                ..
                            } = &member.kind
                                && declaration.name == "Navigator"
                                && name == "getBattery"
                                && matches!(&return_type.kind, TypeKind::Parameterized { name, parameters }
                                    if name == "Promise" && parameters.len() == 1 && parameters[0].is_named("BatteryManager"))
                            {
                                check_arguments(arguments)?;
                                continue;
                            }
                            let position = match (kind, &member.kind) {
                                (
                                    InterfaceKind::Interface | InterfaceKind::Mixin,
                                    MemberKind::Attribute {
                                        is_static: false,
                                        stringifier: false,
                                        ..
                                    },
                                ) => TypePosition::RegularAttribute,
                                (_, MemberKind::Attribute { .. } | MemberKind::Constant { .. }) => {
                                    TypePosition::OtherAttributeOrConstant
                                }
                                _ => TypePosition::Other,
                            };
                            member.kind.check_types(|ty| check(ty, position))?;
                            match &member.kind {
                                MemberKind::Operation { arguments, .. }
                                | MemberKind::Constructor { arguments }
                                | MemberKind::AsyncIterable { arguments, .. } => {
                                    self.check_operation_arguments(&module.source, arguments)?;
                                }
                                _ => {}
                            }
                        }
                    }
                    DeclarationKind::Dictionary { members, .. } => {
                        for member in members {
                            check(&member.ty, TypePosition::Other)?;
                        }
                    }
                    DeclarationKind::Callback { return_type, arguments } => {
                        check(return_type, TypePosition::Other)?;
                        check_arguments(arguments)?;
                    }
                    DeclarationKind::Typedef(ty) => check(ty, TypePosition::Typedef)?,
                    DeclarationKind::Enumeration(_) | DeclarationKind::Includes { .. } => {}
                }
            }
        }
        Ok(())
    }
}
