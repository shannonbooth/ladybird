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
    Polymorphic(String),
    CppInterface,
    DomNode { class: String },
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
        match self {
            Self::Builtin(name) => (*name).to_owned(),
            Self::Definition { path, borrows_vm: true } => format!("{path}<{lifetime}>"),
            Self::Definition { path, .. } | Self::Polymorphic(path) => path.clone(),
            Self::Exact(path) => format!("Ref<{path}>"),
            Self::CppInterface => "CppInterface".to_owned(),
            Self::DomNode { .. } => "DomNode".to_owned(),
            Self::Optional(inner) => format!("Option<{}>", inner.with_vm_lifetime(lifetime)),
            Self::Sequence { element, rooted } => {
                let element = element.with_vm_lifetime(lifetime);
                if *rooted {
                    format!("MarkedVec<{lifetime}, {element}>")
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
                format!("crate::bindings::callback::TypedCallback{kind}<{result}>")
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
        "DOMString" | "CSSOMString" => "Utf16String",
        "USVString" => "UsvString",
        "boolean" => "bool",
        "undefined" => "()",
        _ => return None,
    })
}
