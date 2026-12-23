/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod coverage;
mod native;
mod results;
mod storage;
#[cfg(test)]
mod tests;
mod union_members;
mod unions;

use crate::names::definition_path;
use crate::resolve::Model;
use crate::syntax::{Argument, DeclarationKind, ExtendedAttributes, InterfaceKind, MemberKind, Type, TypeKind};
use native::plain_data;
pub use native::{RustType, UseSite};
use storage::{is_promise, is_script_value, stored_collection};
pub use union_members::UnionMembers;
use unions::Unions;

pub struct TypeMapper<'m, 'a> {
    pub(crate) model: &'m Model<'a>,
    unions: Unions<'a>,
}

impl<'m, 'a> TypeMapper<'m, 'a> {
    pub fn new(model: &'m Model<'a>) -> Self {
        Self {
            model,
            unions: Unions::new(model),
        }
    }

    pub fn union_path(&self, ty: &Type) -> Result<String, String> {
        let ty = self.model.resolve_type(ty);
        if !matches!(ty.kind, TypeKind::Union(_)) {
            return Err("expected a union type".to_owned());
        }
        if let Some(name) = self.unions.runtime_type(&ty) {
            return Ok(name.to_owned());
        }
        self.unions.path(self.model, &ty)
    }

    pub fn union_variant(&self, ty: &Type) -> Result<String, String> {
        self.unions.variant(&self.model.resolve_type(ty))
    }

    pub fn union_members(&self, ty: &Type) -> Vec<Type> {
        self.unions.members(&self.model.resolve_type(ty))
    }
}

impl Type {
    pub fn is_frozen_array(&self) -> bool {
        matches!(&self.kind, TypeKind::Parameterized { name, .. } if name == "FrozenArray")
    }

    pub fn is_frozen_array_of_objects(&self) -> bool {
        matches!(&self.kind, TypeKind::Parameterized { name, parameters } if name == "FrozenArray"
            && matches!(parameters.as_slice(), [element] if element.is_named("object") && !element.nullable))
    }

    pub fn member_or_undefined(&self) -> Option<&Type> {
        if let TypeKind::Union(members) = &self.kind
            && let [a, b] = members.as_slice()
            && (a.is_named("undefined") ^ b.is_named("undefined"))
            && members
                .iter()
                .all(|member| !member.nullable && !matches!(member.kind, TypeKind::Union(_)))
        {
            return Some(if a.is_named("undefined") { b } else { a });
        }
        None
    }

    pub fn observable_array_element(&self) -> Option<&Type> {
        if let TypeKind::Parameterized { name, parameters } = &self.kind
            && name == "ObservableArray"
            && let [element] = parameters.as_slice()
        {
            return Some(element);
        }
        None
    }

    pub fn is_event_handler(&self) -> bool {
        matches!(&self.kind, TypeKind::Named(name) if matches!(name.as_str(),
            "EventHandlerNonNull" | "OnErrorEventHandlerNonNull" | "OnBeforeUnloadEventHandlerNonNull"))
    }

    pub fn is_named(&self, expected: &str) -> bool {
        matches!(&self.kind, TypeKind::Named(name) if name == expected)
    }
}

impl TypeMapper<'_, '_> {
    pub fn parameter(&self, argument: &Argument) -> Result<RustType, String> {
        let ty = self.model.resolve_type(&argument.ty);
        let mut native = if argument.variadic {
            let site = if is_script_value(&ty) {
                UseSite::DictionaryMember
            } else {
                UseSite::Conversion
            };
            RustType::Sequence {
                element: Box::new(self.map(&ty, site)?),
                rooted: self.holds_cells(&ty),
            }
        } else {
            self.map(&ty, UseSite::Argument)?
        };
        if argument.optional && argument.default_value.is_none() {
            native = native.optional();
        }
        Ok(native)
    }

    pub fn setter(&self, ty: &Type, attributes: &ExtendedAttributes) -> Result<RustType, String> {
        let ty = self.model.resolve_type(ty);
        // MediaMetadata.artwork takes the array's elements.
        if attributes.contains("ReturnsJSValue") && ty.is_frozen_array_of_objects() {
            return self.map(&ty, UseSite::Result);
        }
        self.map(&ty, UseSite::Argument)
    }

    pub fn rust_type(&self, ty: &Type, site: UseSite) -> Result<RustType, String> {
        self.map(&self.model.resolve_type(ty), site)
    }

    pub fn union_member(&self, member: &Type, from_js: bool) -> Result<RustType, String> {
        // Union variants retain their rooted collections in either conversion direction.
        if !from_js && member.is_named("ArrayBuffer") {
            return Ok(RustType::Builtin("StoredValue"));
        }
        self.map(member, UseSite::DictionaryMember)
    }

    pub fn definition_member(&self, ty: &Type, from_js: bool) -> Result<RustType, String> {
        let ty = self.model.resolve_type(ty);
        let site = if !from_js && ty.is_frozen_array() {
            UseSite::Result
        } else {
            UseSite::DictionaryMember
        };
        let mut native = self.map(&ty, site)?;
        if !from_js {
            let storage = match &mut native {
                RustType::Optional(inner) => inner.as_mut(),
                value => value,
            };
            // Output-only definitions retain the script value and mark sequences during ToJs.
            if ty.is_named("ArrayBuffer") {
                *storage = RustType::Builtin("StoredValue");
            } else if let RustType::Sequence { rooted, .. } = storage {
                *rooted = false;
            }
        }
        Ok(native)
    }

    fn map(&self, ty: &Type, site: UseSite) -> Result<RustType, String> {
        for attribute in &ty.extended_attributes.0 {
            match attribute.name.as_str() {
                "AllowShared" | "AllowResizable" | "Clamp" | "EnforceRange" | "LegacyNullToEmptyString" => {}
                "FlyString" if ty.is_named("DOMString") => {}
                name => return Err(format!("unsupported type attribute [{name}]")),
            }
        }

        let native = match &ty.kind {
            TypeKind::Named(name) => self.named(ty, name, site)?,
            TypeKind::Union(_) => self.union(ty)?,
            TypeKind::Parameterized { name, parameters } => match (name.as_str(), parameters.as_slice()) {
                ("Promise", [_]) => RustType::Builtin(match site {
                    UseSite::Argument | UseSite::DictionaryMember => "crate::bindings::world::StoredPromise",
                    UseSite::Result => "Promise<'w>",
                    UseSite::Conversion => "WebIdlPromise",
                }),
                ("async_sequence", [element]) => {
                    if self.borrows_vm(element) {
                        return Err("async_sequence elements cannot borrow the VM across iterations".to_owned());
                    }
                    RustType::AsyncSequence(Box::new(self.map(element, UseSite::Conversion)?))
                }
                ("FrozenArray", [_]) if site != UseSite::Result => {
                    RustType::Builtin("crate::bindings::conversions::FrozenArray")
                }
                ("sequence" | "FrozenArray", [element]) => {
                    let inner = self.element_site(ty, site);
                    RustType::Sequence {
                        element: Box::new(self.map(element, inner)?),
                        rooted: site != UseSite::Conversion && self.holds_cells(element),
                    }
                }
                ("record", [key, value]) => {
                    if key.nullable
                        || !(key.is_named("ByteString") || key.is_named("DOMString") || key.is_named("USVString"))
                    {
                        return Err("unsupported record key type".to_owned());
                    }
                    let inner = self.element_site(ty, site);
                    RustType::Sequence {
                        element: Box::new(RustType::Pair(
                            Box::new(self.map(key, inner)?),
                            Box::new(self.map(value, inner)?),
                        )),
                        rooted: site != UseSite::Conversion && self.holds_cells(value),
                    }
                }
                _ => return Err(format!("unsupported {name} with {} type parameters", parameters.len())),
            },
        };
        Ok(if ty.nullable { native.optional() } else { native })
    }

    fn element_site(&self, ty: &Type, site: UseSite) -> UseSite {
        if site != UseSite::Conversion && stored_collection(ty) {
            UseSite::DictionaryMember
        } else if site == UseSite::Argument {
            UseSite::Conversion
        } else {
            site
        }
    }

    fn named(&self, ty: &Type, name: &str, site: UseSite) -> Result<RustType, String> {
        let result = site == UseSite::Result;
        if result && ty.extended_attributes.contains("FlyString") {
            return Ok(RustType::Builtin("Utf16FlyString"));
        }
        if let Some(native) = plain_data(name) {
            return Ok(RustType::Builtin(native));
        }
        match name {
            "bigint" => return Ok(RustType::Builtin("libjs_rust::api::Gc<libjs_rust::api::BigInt>")),
            "DataView" => return Ok(RustType::Builtin("libjs_rust::api::Gc<libjs_rust::api::DataView>")),
            "any" | "object" => {
                return Ok(RustType::Builtin(match site {
                    UseSite::Conversion if name == "object" => "Gc<Object>",
                    UseSite::Conversion => "Value",
                    UseSite::Argument if name == "object" => "Object<'w>",
                    UseSite::Argument | UseSite::Result => "Value<'w>",
                    UseSite::DictionaryMember => "StoredValue",
                }));
            }
            _ if crate::syntax::TYPED_ARRAY_TYPES.contains(&name) => {
                return Ok(RustType::Builtin("Gc<TypedArrayBase>"));
            }
            "ArrayBuffer" | "SharedArrayBuffer" => return Ok(RustType::Builtin("Gc<ArrayBuffer>")),
            _ => {}
        }

        let definition = self
            .model
            .definitions
            .get(name)
            .ok_or_else(|| format!("unresolved type {name}"))?;
        let path = &definition.source.path;
        match &definition.declaration.kind {
            DeclarationKind::Enumeration(_) | DeclarationKind::Dictionary { .. } => Ok(RustType::Definition {
                path: definition_path(name, path),
                borrows_vm: self.model.dictionaries.contains_key(name) && self.dictionary_borrows_vm(name),
            }),
            DeclarationKind::Callback { return_type, .. } => self.callback(Some(return_type), false, result),
            DeclarationKind::Interface {
                kind: InterfaceKind::CallbackInterface,
                ..
            } => {
                let mut operations =
                    self.model.interfaces[name]
                        .members
                        .iter()
                        .filter_map(|member| match &member.member.kind {
                            MemberKind::Operation { return_type, .. } => Some(return_type),
                            _ => None,
                        });
                let first = operations.next();
                let return_type = if operations.next().is_none() { first } else { None };
                self.callback(return_type, true, result)
            }
            DeclarationKind::Interface {
                kind: InterfaceKind::Interface,
                ..
            } => {
                if !self.model.interfaces[name].implemented_in_rust() {
                    return Err(format!("{name} is not implemented in Rust"));
                }
                let polymorphic = matches!(name, "DOMException" | "Event")
                    || (!result && self.model.descendants.contains_key(name))
                    || (result
                        && matches!(
                            name,
                            "CSSNumericValue"
                                | "CSSRule"
                                | "MediaStreamTrack"
                                | "PerformanceEntry"
                                | "AnimationEffect"
                                | "AnimationTimeline"
                                | "FileSystemEntry"
                                | "BaseAudioContext"
                        ));
                if polymorphic {
                    Ok(RustType::Polymorphic(definition_path(&format!("Any{name}"), path)))
                } else {
                    Ok(RustType::Exact(definition_path(name, path)))
                }
            }
            _ => Err(format!("{name} cannot be used as a value type")),
        }
    }

    fn callback(&self, return_type: Option<&Type>, interface: bool, result: bool) -> Result<RustType, String> {
        if result {
            return Ok(RustType::Builtin(if interface {
                "Gc<Object>"
            } else {
                "Gc<FunctionObject>"
            }));
        }
        let return_type = return_type.map(|ty| self.model.resolve_type(ty));
        if let Some(ty) = &return_type
            && let TypeKind::Named(name) = &ty.kind
            && name != "undefined"
            && plain_data(name).is_some()
        {
            return Ok(RustType::TypedCallback {
                result: Box::new(self.map(ty, UseSite::Conversion)?),
                interface,
            });
        }
        Ok(RustType::Builtin(if interface {
            "CallbackInterface"
        } else if return_type.as_ref().is_some_and(is_promise) {
            "PromiseCallbackFunction"
        } else {
            "CallbackFunction"
        }))
    }

    fn union(&self, ty: &Type) -> Result<RustType, String> {
        if let Some(name) = self.unions.runtime_type(ty) {
            return Ok(RustType::Builtin(name));
        }
        if let Some(other) = ty.member_or_undefined() {
            return Ok(self.map(other, UseSite::Conversion)?.optional());
        }
        let mut borrows_vm = false;
        for member in self.unions.members(ty) {
            // The same union enum stores its members in every conversion direction.
            let native = self.union_member(&member, true)?;
            borrows_vm |= native.borrows_vm();
        }
        Ok(RustType::Definition {
            path: self.unions.path(self.model, ty)?,
            borrows_vm,
        })
    }
}
