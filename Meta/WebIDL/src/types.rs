/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod native;
mod results;
mod storage;
#[cfg(test)]
mod tests;
mod union_members;
mod unions;

use crate::names::definition_path;
use crate::resolve::Model;
use crate::syntax::{DeclarationKind, InterfaceKind, MemberKind, Type, TypeKind, TypeName};
use native::plain_data;
pub use native::{BufferUnion, RustType, UseSite};
pub use results::Return;
use storage::{is_promise, stored_collection};
pub use union_members::UnionMembers;
use unions::Unions;

pub(crate) enum UnionRepresentation<'a> {
    Buffer(BufferUnion),
    Optional(&'a Type),
    Defined,
}

impl Model<'_> {
    pub(crate) fn is_event_handler(&self, idl_type: &Type) -> bool {
        matches!(&idl_type.kind, TypeKind::Named(TypeName::Identifier(name))
            if self.definitions.get(name.as_str()).is_some_and(|definition|
                definition.declaration.extended_attributes.contains("LegacyTreatNonObjectAsNull")))
    }
}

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

    pub(crate) fn union_path(&self, idl_type: &Type) -> Result<String, String> {
        if !matches!(idl_type.kind, TypeKind::Union(_)) {
            return Err("expected a union type".to_owned());
        }
        if let Some(name) = self.unions.runtime_type(idl_type) {
            return Ok(name.name().to_owned());
        }
        self.unions.path(self.model, idl_type)
    }

    pub(crate) fn union_variant(&self, idl_type: &Type) -> Result<String, String> {
        self.unions.variant(idl_type)
    }

    pub(crate) fn union_members(&self, idl_type: &Type) -> Vec<Type> {
        self.unions.members(idl_type)
    }
}

impl Type {
    pub(crate) fn check_type_attributes(&self) -> Result<(), String> {
        for attribute in &self.extended_attributes.0 {
            match attribute.name.as_str() {
                "AllowShared" | "AllowResizable" | "Clamp" | "EnforceRange" | "LegacyNullToEmptyString" => {}
                "FlyString" if self.is(TypeName::DomString) => {}
                name => return Err(format!("unsupported type attribute [{name}]")),
            }
        }
        Ok(())
    }

    pub fn is_frozen_array(&self) -> bool {
        matches!(&self.kind, TypeKind::FrozenArray(_))
    }

    pub fn is_frozen_array_of_objects(&self) -> bool {
        matches!(&self.kind, TypeKind::FrozenArray(element) if element.is(TypeName::Object) && !element.nullable)
    }

    pub fn member_or_undefined(&self) -> Option<&Type> {
        if let TypeKind::Union(members) = &self.kind
            && let [a, b] = members.as_slice()
            && (a.is(TypeName::Undefined) ^ b.is(TypeName::Undefined))
            && members
                .iter()
                .all(|member| !member.nullable && matches!(member.kind, TypeKind::Named(_)))
        {
            return Some(if a.is(TypeName::Undefined) { b } else { a });
        }
        None
    }

    pub fn observable_array_element(&self) -> Option<&Type> {
        match &self.kind {
            TypeKind::ObservableArray(element) => Some(element),
            _ => None,
        }
    }

    pub fn is(&self, expected: TypeName) -> bool {
        matches!(&self.kind, TypeKind::Named(name) if *name == expected)
    }

    pub fn is_any_or_object(&self) -> bool {
        matches!(self.kind, TypeKind::Named(TypeName::Any | TypeName::Object))
    }
}

impl TypeMapper<'_, '_> {
    pub fn rust_type(&self, idl_type: &Type, site: UseSite) -> Result<RustType, String> {
        idl_type.check_type_attributes()?;
        let native = self.non_nullable_type(idl_type, site)?;
        Ok(if idl_type.nullable { native.optional() } else { native })
    }

    pub(crate) fn non_nullable_type(&self, idl_type: &Type, site: UseSite) -> Result<RustType, String> {
        Ok(match &idl_type.kind {
            TypeKind::Named(name) => self.named(idl_type, name, site)?,
            TypeKind::Union(_) => self.union(idl_type)?,
            TypeKind::Promise(_) => match site {
                UseSite::Argument | UseSite::Stored => RustType::Literal("crate::bindings::world::StoredPromise"),
                UseSite::Result => RustType::WorldPromise,
                UseSite::Conversion => RustType::Literal("crate::bindings::promise::WebIdlPromise"),
            },
            TypeKind::AsyncSequence(_) => RustType::Literal("crate::bindings::async_sequence::AsyncSequence"),
            TypeKind::FrozenArray(_) if site != UseSite::Result => {
                RustType::Literal("crate::bindings::conversions::FrozenArray")
            }
            TypeKind::Sequence(element) | TypeKind::FrozenArray(element) => {
                let inner = self.element_site(idl_type, site);
                RustType::Sequence {
                    element: Box::new(self.rust_type(element, inner)?),
                    rooted: site != UseSite::Conversion && self.holds_cells(element),
                }
            }
            TypeKind::Record(pair) => {
                let [key, value] = pair.as_ref();
                if key.nullable || !matches!(&key.kind, TypeKind::Named(name) if name.is_string()) {
                    return Err("unsupported record key type".to_owned());
                }
                let inner = self.element_site(idl_type, site);
                RustType::Sequence {
                    element: Box::new(RustType::Pair(
                        Box::new(self.rust_type(key, inner)?),
                        Box::new(self.rust_type(value, inner)?),
                    )),
                    rooted: site != UseSite::Conversion && self.holds_cells(value),
                }
            }
            TypeKind::ObservableArray(_) => return Err("unsupported ObservableArray".into()),
        })
    }

    pub(crate) fn element_site(&self, idl_type: &Type, site: UseSite) -> UseSite {
        if site != UseSite::Conversion && stored_collection(idl_type) {
            UseSite::Stored
        } else if site == UseSite::Argument {
            UseSite::Conversion
        } else {
            site
        }
    }

    fn named(&self, idl_type: &Type, name: &TypeName, site: UseSite) -> Result<RustType, String> {
        let result = site == UseSite::Result;
        if result && idl_type.extended_attributes.contains("FlyString") {
            return Ok(RustType::Literal("ak::Utf16FlyString"));
        }
        if let Some(native) = plain_data(name) {
            return Ok(native);
        }
        let name = match name {
            TypeName::BigInt => return Ok(RustType::Gc("BigInt")),
            TypeName::DataView => return Ok(RustType::Gc("DataView")),
            TypeName::Any | TypeName::Object => {
                return Ok(match site {
                    UseSite::Conversion if matches!(name, TypeName::Object) => RustType::Gc("Object"),
                    UseSite::Conversion => RustType::Value,
                    UseSite::Argument if matches!(name, TypeName::Object) => RustType::Literal("Object<'w>"),
                    UseSite::Argument | UseSite::Result => RustType::WorldValue,
                    UseSite::Stored => RustType::StoredValue,
                });
            }
            TypeName::ArrayBuffer | TypeName::SharedArrayBuffer => return Ok(RustType::Gc("ArrayBuffer")),
            TypeName::TypedArray(_) => return Ok(RustType::Gc("TypedArrayBase")),
            _ => name.as_str(),
        };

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
            DeclarationKind::Callback { return_type, .. }
                if !result && is_promise(&self.model.resolve_type(return_type)) =>
            {
                Ok(RustType::Callback("PromiseCallbackFunction"))
            }
            DeclarationKind::Callback { .. } => self.callback(name, false, result),
            DeclarationKind::Interface {
                kind: InterfaceKind::CallbackInterface,
                ..
            } => self.callback(name, true, result),
            DeclarationKind::Interface {
                kind: InterfaceKind::Interface,
                ..
            } => {
                if !self.model.interfaces[name].implemented_in_rust() {
                    return Err(format!("{name} is not implemented in Rust"));
                }
                let path = definition_path(name, path);
                if self.model.descendants.contains_key(name) {
                    Ok(RustType::Polymorphic(path))
                } else {
                    Ok(RustType::Exact(path))
                }
            }
            _ => Err(format!("{name} cannot be used as a value type")),
        }
    }

    pub(crate) fn typed_callback_signature(&self, name: &str) -> Option<(Option<&str>, Type)> {
        let (operation, result) = match &self.model.definitions.get(name)?.declaration.kind {
            DeclarationKind::Callback { return_type, .. } => (None, return_type),
            DeclarationKind::Interface {
                kind: InterfaceKind::CallbackInterface,
                ..
            } => {
                let mut operations = self.model.interfaces[name].members.iter().filter_map(|member| {
                    let MemberKind::Operation { name, return_type, .. } = &member.member.kind else {
                        return None;
                    };
                    Some((name.as_deref(), return_type))
                });
                let (name, result) = operations.next()?;
                if operations.next().is_some() {
                    return None;
                }
                (Some(name?), result)
            }
            _ => return None,
        };
        let result = self.model.resolve_type(result);
        // The result leaves the callback realm, so it cannot borrow the VM used to convert it.
        let supported = match &result.kind {
            TypeKind::Named(name) if plain_data(name).is_some() => !matches!(name, TypeName::Undefined),
            TypeKind::Named(name) => match self.model.definitions.get(name.as_str())?.declaration.kind {
                DeclarationKind::Enumeration(_) => true,
                DeclarationKind::Dictionary { .. } => !self.dictionary_borrows_vm(name.as_str()),
                DeclarationKind::Interface {
                    kind: InterfaceKind::Interface,
                    ..
                } => self.model.interfaces[name.as_str()].implemented_in_rust(),
                _ => false,
            },
            TypeKind::Sequence(_) => !self.holds_cells(&result),
            _ => false,
        };
        supported.then_some((operation, result))
    }

    fn callback(&self, name: &str, interface: bool, result: bool) -> Result<RustType, String> {
        if result {
            return Ok(RustType::Gc(if interface { "Object" } else { "FunctionObject" }));
        }
        if let Some((_, idl_type)) = self.typed_callback_signature(name) {
            return Ok(RustType::TypedCallback {
                result: Box::new(self.rust_type(&idl_type, UseSite::Conversion)?),
                interface,
            });
        }
        Ok(RustType::Callback(if interface {
            "CallbackInterface"
        } else {
            "CallbackFunction"
        }))
    }

    pub(crate) fn union_representation<'a>(&self, idl_type: &'a Type) -> UnionRepresentation<'a> {
        if let Some(buffer) = self.unions.runtime_type(idl_type) {
            UnionRepresentation::Buffer(buffer)
        } else if let Some(other) = idl_type.member_or_undefined() {
            UnionRepresentation::Optional(other)
        } else {
            UnionRepresentation::Defined
        }
    }

    fn union(&self, idl_type: &Type) -> Result<RustType, String> {
        match self.union_representation(idl_type) {
            UnionRepresentation::Buffer(buffer) => return Ok(RustType::Buffer(buffer)),
            UnionRepresentation::Optional(other) => return Ok(self.rust_type(other, UseSite::Conversion)?.optional()),
            UnionRepresentation::Defined => {}
        }
        let mut borrows_vm = false;
        for member in self.unions.members(idl_type) {
            borrows_vm |= self.rust_type(&member, UseSite::Stored)?.borrows_vm();
        }
        Ok(RustType::Definition {
            path: self.unions.path(self.model, idl_type)?,
            borrows_vm,
        })
    }
}
