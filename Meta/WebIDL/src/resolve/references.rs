/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Model, Module};
use crate::syntax::{Argument, DeclarationKind, InterfaceKind, MemberKind, Type, TypeKind};

fn is_builtin(name: &str) -> bool {
    matches!(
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
            | "Int8Array"
            | "Uint8Array"
            | "Uint8ClampedArray"
            | "Int16Array"
            | "Uint16Array"
            | "Int32Array"
            | "Uint32Array"
            | "BigInt64Array"
            | "BigUint64Array"
            | "Float16Array"
            | "Float32Array"
            | "Float64Array"
            | "CSSOMString"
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
                            match &member.kind {
                                MemberKind::Constant { ty, .. } | MemberKind::Attribute { ty, .. } => check(ty)?,
                                MemberKind::Constructor { arguments } => check_arguments(arguments)?,
                                MemberKind::Operation {
                                    name,
                                    return_type,
                                    arguments,
                                    ..
                                } => {
                                    // Navigator.getBattery() returns an opaque promise for an undeclared interface.
                                    let is_battery_promise = declaration.name == "Navigator"
                                        && name.as_deref() == Some("getBattery")
                                        && matches!(&return_type.kind, TypeKind::Parameterized { name, parameters }
                                            if name == "Promise" && parameters.len() == 1
                                                && matches!(&parameters[0].kind, TypeKind::Named(ty) if ty == "BatteryManager"));
                                    if !is_battery_promise {
                                        check(return_type)?;
                                    }
                                    check_arguments(arguments)?;
                                }
                                MemberKind::Maplike {
                                    key_type, value_type, ..
                                } => {
                                    check(key_type)?;
                                    check(value_type)?;
                                }
                                MemberKind::Setlike { value_type, .. } => check(value_type)?,
                                MemberKind::Iterable { key_type, value_type }
                                | MemberKind::AsyncIterable {
                                    key_type, value_type, ..
                                } => {
                                    if let Some(key_type) = key_type {
                                        check(key_type)?;
                                    }
                                    check(value_type)?;
                                    if let MemberKind::AsyncIterable { arguments, .. } = &member.kind {
                                        check_arguments(arguments)?;
                                    }
                                }
                                MemberKind::Stringifier => {}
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
