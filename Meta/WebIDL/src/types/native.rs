/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::fmt;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UseSite {
    Argument,
    Result,
    DictionaryMember,
    Conversion,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RustType {
    Builtin(&'static str),
    Definition { path: String, borrows_vm: bool },
    Exact(String),
    Receiver(String),
    Polymorphic(String),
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
        match self {
            Self::Builtin(name) if qualified => match *name {
                "Utf16String" | "Utf16FlyString" => format!("ak::{name}"),
                "ArrayBufferView" | "BufferSource" | "ByteString" | "UsvString" => {
                    format!("crate::bindings::conversions::{name}")
                }
                "CallbackInterface" | "CallbackFunction" | "PromiseCallbackFunction" => {
                    format!("crate::bindings::callback::{name}")
                }
                "StoredValue" => "crate::bindings::world::StoredValue".to_owned(),
                "WebIdlPromise" => "crate::bindings::promise::WebIdlPromise".to_owned(),
                "Value" => "libjs_rust::api::Value".to_owned(),
                "Value<'w>" => format!("crate::bindings::world::Value<{lifetime}>"),
                "Promise<'w>" => format!("crate::bindings::world::Promise<{lifetime}>"),
                "ValueOfOtherWorlds" => "crate::bindings::world::ValueOfOtherWorlds".to_owned(),
                "Gc<FunctionObject>" => "libjs_rust::api::Gc<libjs_rust::api::FunctionObject>".to_owned(),
                "Gc<Object>" => "libjs_rust::api::Gc<libjs_rust::api::Object>".to_owned(),
                "Gc<TypedArrayBase>" => "libjs_rust::api::Gc<libjs_rust::api::TypedArrayBase>".to_owned(),
                "Gc<ArrayBuffer>" => "libjs_rust::api::Gc<libjs_rust::api::ArrayBuffer>".to_owned(),
                _ => (*name).to_owned(),
            },
            Self::Builtin(name) => (*name).to_owned(),
            Self::Definition { path, borrows_vm: true } => format!("{path}<{lifetime}>"),
            Self::Definition { path, .. } | Self::Polymorphic(path) => path.clone(),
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

pub(super) fn plain_data(name: &str) -> Option<&'static str> {
    Some(match name {
        "byte" => "i8",
        "octet" => "u8",
        "short" => "i16",
        "unsigned short" => "u16",
        "long" => "i32",
        "unsigned long" => "u32",
        "long long" => "i64",
        "unsigned long long" => "u64",
        "float" | "unrestricted float" => "f32",
        "double" | "unrestricted double" => "f64",
        "ByteString" => "ByteString",
        "DOMString" => "Utf16String",
        "USVString" => "UsvString",
        "boolean" => "bool",
        "undefined" => "()",
        _ => return None,
    })
}
