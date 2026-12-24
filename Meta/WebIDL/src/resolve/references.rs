/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Model, Module};
use crate::input::SourceFile;
use crate::overloads::{distinguishable, includes_a_dictionary_type, includes_a_nullable_type};
use crate::parser::legacy_factory_arguments;
use crate::syntax::{
    Argument, ArgumentKind, AttributeModifier, DeclarationKind, InterfaceKind, MemberKind, Type, TypeKind, TypeName,
};

#[derive(Clone, Copy)]
enum TypePosition {
    RegularAttribute,
    OtherAttributeOrConstant,
    Typedef,
    Other,
}

impl Model<'_> {
    fn includes_dictionary_without_required_members(&self, idl_type: &Type) -> bool {
        match &idl_type.kind {
            TypeKind::Named(name) => {
                self.dictionaries.contains_key(name.as_str()) && self.required_member_owner(name.as_str()).is_none()
            }
            TypeKind::Union(members) => members
                .iter()
                .any(|member| self.includes_dictionary_without_required_members(member)),
            _ => false,
        }
    }

    // https://webidl.spec.whatwg.org/#idl-operations
    fn check_operation_arguments(&self, source: &SourceFile, arguments: &[Argument]) -> Result<(), String> {
        for (index, argument) in arguments.iter().enumerate() {
            let idl_type = self.resolve_type(&argument.idl_type);
            if idl_type.nullable
                && matches!(&idl_type.kind, TypeKind::Named(name) if self.dictionaries.contains_key(name.as_str()))
            {
                return Err(format!(
                    "{}: dictionary argument {} must not be nullable",
                    source.location(argument.idl_type.span.start),
                    argument.name,
                ));
            }
            if argument.default_value().is_none()
                && arguments[index + 1..]
                    .iter()
                    .all(|later| later.kind != ArgumentKind::Required)
                && self.includes_dictionary_without_required_members(&idl_type)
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
    fn check_observable_array(&self, idl_type: &Type, position: TypePosition) -> Result<(), (usize, String)> {
        let Some(element) = idl_type.observable_array_element() else {
            return Ok(());
        };
        if !matches!(position, TypePosition::RegularAttribute | TypePosition::Typedef) {
            return Err((
                idl_type.span.start,
                "ObservableArray requires a regular interface attribute".into(),
            ));
        }
        if idl_type.nullable {
            return Err((idl_type.span.start, "ObservableArray must not be nullable".into()));
        }
        match &element.kind {
            TypeKind::Named(name) if self.dictionaries.contains_key(name.as_str()) => Err((
                idl_type.span.start,
                format!("ObservableArray cannot contain dictionary {name}"),
            )),
            kind @ (TypeKind::Sequence(_) | TypeKind::Record(_) | TypeKind::ObservableArray(_)) => Err((
                idl_type.span.start,
                format!("ObservableArray cannot contain {}", kind.name()),
            )),
            _ => Ok(()),
        }
    }

    // https://webidl.spec.whatwg.org/#idl-nullable-type
    fn check_nullable_type(&self, idl_type: &Type, resolved: &Type) -> Result<(), (usize, String)> {
        if resolved.is(TypeName::Any)
            || matches!(&resolved.kind, TypeKind::Promise(_))
            || matches!(&idl_type.kind, TypeKind::Named(name) if self.typedefs.get(name.as_str()).is_some_and(|alias| alias.nullable))
        {
            return Err((idl_type.span.start, "invalid nullable type".into()));
        }
        if let TypeKind::Union(members) = &resolved.kind
            && (members.iter().any(includes_a_nullable_type) || includes_a_dictionary_type(self, resolved))
        {
            return Err((
                idl_type.span.start,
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

    fn check_type(&self, idl_type: &Type, position: TypePosition) -> Result<(), (usize, String)> {
        let resolved = self.resolve_type(idl_type);
        self.check_observable_array(&resolved, position)?;
        if idl_type.nullable {
            self.check_nullable_type(idl_type, &resolved)?;
        }
        if matches!(
            position,
            TypePosition::RegularAttribute | TypePosition::OtherAttributeOrConstant
        ) && matches!(&resolved.kind, TypeKind::AsyncSequence(_))
        {
            return Err((
                idl_type.span.start,
                "async_sequence cannot be an attribute or constant type".into(),
            ));
        }
        let parameters = match &idl_type.kind {
            TypeKind::Named(name) => {
                if !matches!(name, TypeName::Identifier(_)) || name.as_str() == "WindowProxy" {
                    return Ok(());
                }
                let Some(definition) = self.definitions.get(name.as_str()) else {
                    return Err((idl_type.span.start, format!("unknown type {name}")));
                };
                if matches!(
                    definition.declaration.kind,
                    DeclarationKind::Interface {
                        kind: InterfaceKind::Namespace | InterfaceKind::Mixin,
                        ..
                    }
                ) {
                    return Err((idl_type.span.start, format!("{name} does not name a type")));
                }
                return Ok(());
            }
            kind => kind.children(),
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
            let check = |idl_type: &Type, position| {
                self.check_type(idl_type, position)
                    .map_err(|(offset, message)| format!("{}: {message}", module.source.location(offset)))
            };
            let check_arguments = |arguments: &[Argument]| {
                arguments
                    .iter()
                    .try_for_each(|argument| check(&argument.idl_type, TypePosition::Other))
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
                                self.check_type(&argument.idl_type, TypePosition::Other).map_err(
                                    |(offset, message)| {
                                        format!("{}: {message}", module.source.location(start + offset))
                                    },
                                )?;
                            }
                        }
                        for member in members {
                            // Placeholders can refer to interfaces that have no declaration yet.
                            if member.extended_attributes.contains("FIXME") {
                                continue;
                            }
                            let position = match (kind, &member.kind) {
                                (
                                    InterfaceKind::Interface | InterfaceKind::Mixin,
                                    MemberKind::Attribute {
                                        modifier: AttributeModifier::Regular | AttributeModifier::Inherit,
                                        ..
                                    },
                                ) => TypePosition::RegularAttribute,
                                (_, MemberKind::Attribute { .. } | MemberKind::Constant { .. }) => {
                                    TypePosition::OtherAttributeOrConstant
                                }
                                _ => TypePosition::Other,
                            };
                            member.kind.check_types(|idl_type| check(idl_type, position))?;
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
                            check(&member.idl_type, TypePosition::Other)?;
                        }
                    }
                    DeclarationKind::Callback { return_type, arguments } => {
                        check(return_type, TypePosition::Other)?;
                        check_arguments(arguments)?;
                    }
                    DeclarationKind::Typedef(idl_type) => check(idl_type, TypePosition::Typedef)?,
                    DeclarationKind::Enumeration(_) | DeclarationKind::Includes { .. } => {}
                }
            }
        }
        Ok(())
    }
}
