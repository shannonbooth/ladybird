/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Model, Module};
use crate::input::SourceFile;
use crate::syntax::{Argument, DeclarationKind, InterfaceKind, MemberKind, Type, TypeKind};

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

    fn check_type(&self, ty: &Type) -> Result<(), (usize, String)> {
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
            self.check_type(parameter)?;
        }
        Ok(())
    }

    pub(super) fn check_references(&self, modules: &[Module]) -> Result<(), String> {
        for module in modules {
            let check = |ty: &Type| {
                self.check_type(ty)
                    .map_err(|(offset, message)| format!("{}: {message}", module.source.location(offset)))
            };
            let check_arguments =
                |arguments: &[Argument]| arguments.iter().try_for_each(|argument| check(&argument.ty));
            for declaration in &module.declarations {
                if declaration.partial && declaration.extended_attributes.get("Exposed") == Some("Nobody") {
                    continue;
                }
                match &declaration.kind {
                    DeclarationKind::Interface { members, .. } => {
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
                            member.kind.check_types(check)?;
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
                            check(&member.ty)?;
                        }
                    }
                    DeclarationKind::Callback { return_type, arguments } => {
                        check(return_type)?;
                        check_arguments(arguments)?;
                    }
                    DeclarationKind::Typedef(ty) => check(ty)?,
                    DeclarationKind::Enumeration(_) | DeclarationKind::Includes { .. } => {}
                }
            }
        }
        Ok(())
    }
}
