/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::names::definition_path;
use crate::syntax::TypeName;
use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UseSite {
    Argument,
    Result,
    DictionaryMember,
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
    Polymorphic { interface: String, source: String },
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
        self.render(lifetime, false)
    }

    pub fn declaration_type(&self) -> String {
        self.render("'vm", true)
    }

    pub(crate) fn local_type(&self) -> String {
        self.render("'_", true)
    }

    fn render(&self, lifetime: &str, qualified: bool) -> String {
        let path = |module: &str, name: &str| {
            if qualified {
                format!("{module}::{name}")
            } else {
                name.to_owned()
            }
        };
        let gc = |name| format!("{}<{}>", path("libjs_rust::api", "Gc"), path("libjs_rust::api", name));
        match self {
            Self::Literal(name) => (*name).to_owned(),
            Self::AkString(name) => path("ak", name),
            Self::Conversion(name) => path("crate::bindings::conversions", name),
            Self::Callback(name) => path("crate::bindings::callback", name),
            Self::Buffer(kind) => path("crate::bindings::conversions", kind.name()),
            Self::Gc(name) => gc(name),
            Self::TypedArray(_) => gc("TypedArrayBase"),
            Self::Value => path("libjs_rust::api", "Value"),
            Self::WorldValue if qualified => format!("crate::bindings::world::Value<{lifetime}>"),
            Self::WorldValue => "Value<'w>".to_owned(),
            Self::WorldPromise if qualified => format!("crate::bindings::world::Promise<{lifetime}>"),
            Self::WorldPromise => "Promise<'w>".to_owned(),
            Self::StoredValue => path("crate::bindings::world", "StoredValue"),
            Self::ValueOfOtherWorlds => path("crate::bindings::world", "ValueOfOtherWorlds"),
            Self::WebIdlPromise => path("crate::bindings::promise", "WebIdlPromise"),
            Self::Definition { path, borrows_vm: true } => format!("{path}<{lifetime}>"),
            Self::Definition { path, .. } => path.clone(),
            Self::Polymorphic { interface, source } => definition_path(&format!("Any{interface}"), source),
            Self::Exact(target) => format!("{}<{target}>", path("crate::bindings::interface", "Ref")),
            Self::Receiver(target) => format!("crate::bindings::interface::Receiver<{target}>"),
            Self::Optional(inner) => format!("Option<{}>", inner.render(lifetime, qualified)),
            Self::Sequence { element, rooted } => {
                let element = element.render(lifetime, qualified);
                if *rooted {
                    format!("{}<{lifetime}, {element}>", path("libjs_rust::api", "MarkedVec"))
                } else {
                    format!("Vec<{element}>")
                }
            }
            Self::Pair(key, value) => {
                format!(
                    "({}, {})",
                    key.render(lifetime, qualified),
                    value.render(lifetime, qualified)
                )
            }
            Self::TypedCallback { result, interface } => {
                let kind = if *interface { "Interface" } else { "Function" };
                format!(
                    "crate::bindings::callback::TypedCallback{kind}<{}>",
                    result.render(lifetime, qualified)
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
