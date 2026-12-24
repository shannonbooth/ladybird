/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::syntax::TypeName;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UseSite {
    Argument,
    Result,
    Stored,
    Conversion,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BufferUnion {
    ArrayBufferView,
    BufferSource,
}

impl BufferUnion {
    pub fn name(self) -> &'static str {
        match self {
            Self::ArrayBufferView => "ArrayBufferView",
            Self::BufferSource => "BufferSource",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RustType {
    Literal(&'static str),
    AkString(&'static str),
    Conversion(&'static str),
    Callback(&'static str),
    Buffer(BufferUnion),
    Gc(&'static str),
    TypedArray(&'static str),
    Value,
    WorldValue,
    WorldPromise,
    StoredValue,
    ValueOfOtherWorlds,
    WebIdlPromise,
    Definition { path: String, borrows_vm: bool },
    Exact(String),
    Receiver(String),
    Optional(Box<Self>),
    Sequence { element: Box<Self>, rooted: bool },
    Pair(Box<Self>, Box<Self>),
    TypedCallback { result: Box<Self>, interface: bool },
}

impl RustType {
    pub fn optional(self) -> Self {
        Self::Optional(Box::new(self))
    }

    pub fn borrows_vm(&self) -> bool {
        match self {
            Self::Definition { borrows_vm, .. } => *borrows_vm,
            Self::Sequence { element, rooted } => *rooted || element.borrows_vm(),
            Self::Optional(inner) => inner.borrows_vm(),
            Self::Pair(key, value) => key.borrows_vm() || value.borrows_vm(),
            _ => false,
        }
    }

    pub fn with_vm_lifetime(&self, lifetime: &str) -> String {
        let gc = |name: &str| format!("libjs_rust::api::Gc<libjs_rust::api::{name}>");
        match self {
            Self::Literal(name) => (*name).to_owned(),
            Self::AkString(name) => format!("ak::{name}"),
            Self::Conversion(name) => format!("crate::bindings::conversions::{name}"),
            Self::Callback(name) => format!("crate::bindings::callback::{name}"),
            Self::Buffer(kind) => format!("crate::bindings::conversions::{}", kind.name()),
            Self::Gc(name) => gc(name),
            Self::TypedArray(_) => gc("TypedArrayBase"),
            Self::Value => "libjs_rust::api::Value".to_owned(),
            Self::WorldValue => format!("crate::bindings::world::Value<{lifetime}>"),
            Self::WorldPromise => format!("crate::bindings::world::Promise<{lifetime}>"),
            Self::StoredValue => "crate::bindings::world::StoredValue".to_owned(),
            Self::ValueOfOtherWorlds => "crate::bindings::world::ValueOfOtherWorlds".to_owned(),
            Self::WebIdlPromise => "crate::bindings::promise::WebIdlPromise".to_owned(),
            Self::Definition { path, borrows_vm: true } => format!("{path}<{lifetime}>"),
            Self::Definition { path, .. } => path.clone(),
            Self::Exact(target) => format!("crate::bindings::interface::Ref<{target}>"),
            Self::Receiver(target) => format!("crate::bindings::interface::Receiver<{target}>"),
            Self::Optional(inner) => format!("Option<{}>", inner.with_vm_lifetime(lifetime)),
            Self::Sequence { element, rooted } => {
                let element = element.with_vm_lifetime(lifetime);
                if *rooted {
                    format!("libjs_rust::api::MarkedVec<{lifetime}, {element}>")
                } else {
                    format!("Vec<{element}>")
                }
            }
            Self::Pair(key, value) => {
                format!(
                    "({}, {})",
                    key.with_vm_lifetime(lifetime),
                    value.with_vm_lifetime(lifetime)
                )
            }
            Self::TypedCallback { result, interface } => {
                let kind = if *interface { "Interface" } else { "Function" };
                format!(
                    "crate::bindings::callback::TypedCallback{kind}<{}>",
                    result.with_vm_lifetime(lifetime)
                )
            }
        }
    }
}

impl fmt::Display for RustType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.with_vm_lifetime("'_"))
    }
}

pub(super) fn plain_data(name: &TypeName) -> Option<RustType> {
    Some(match name {
        TypeName::Byte => RustType::Literal("i8"),
        TypeName::Octet => RustType::Literal("u8"),
        TypeName::Short => RustType::Literal("i16"),
        TypeName::UnsignedShort => RustType::Literal("u16"),
        TypeName::Long => RustType::Literal("i32"),
        TypeName::UnsignedLong => RustType::Literal("u32"),
        TypeName::LongLong => RustType::Literal("i64"),
        TypeName::UnsignedLongLong => RustType::Literal("u64"),
        TypeName::Float | TypeName::UnrestrictedFloat => RustType::Literal("f32"),
        TypeName::Double | TypeName::UnrestrictedDouble => RustType::Literal("f64"),
        TypeName::ByteString => RustType::Conversion("ByteString"),
        TypeName::DomString => RustType::AkString("Utf16String"),
        TypeName::UsvString => RustType::Conversion("UsvString"),
        TypeName::Boolean => RustType::Literal("bool"),
        TypeName::Undefined => RustType::Literal("()"),
        _ => return None,
    })
}
