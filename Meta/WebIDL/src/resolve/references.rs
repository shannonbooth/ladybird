/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Model, Module};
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
            TypeKind::Union(parameters) => parameters,
            TypeKind::Parameterized { name, parameters } => {
                let arity = match name.as_str() {
                    "record" => 2,
                    "async_sequence" | "sequence" | "Promise" | "FrozenArray" | "ObservableArray" => 1,
                    _ => return Err((ty.span.start, format!("unknown generic type {name}"))),
                };
                if parameters.len() != arity {
                    return Err((ty.span.start, format!("expected {arity} type argument(s) for {name}")));
                }
                parameters
            }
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
