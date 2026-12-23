/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub const TYPED_ARRAY_TYPES: &[&str] = &[
    "Int8Array",
    "Uint8Array",
    "Uint8ClampedArray",
    "Int16Array",
    "Uint16Array",
    "Int32Array",
    "Uint32Array",
    "BigInt64Array",
    "BigUint64Array",
    "Float16Array",
    "Float32Array",
    "Float64Array",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Declaration {
    pub span: Span,
    pub name: String,
    pub extended_attributes: ExtendedAttributes,
    pub partial: bool,
    pub kind: DeclarationKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DeclarationKind {
    Interface {
        kind: InterfaceKind,
        parent: Option<String>,
        members: Vec<Member>,
    },
    Dictionary {
        parent: Option<String>,
        members: Vec<DictionaryMember>,
    },
    Enumeration(Vec<String>),
    Typedef(Type),
    Callback {
        return_type: Type,
        arguments: Vec<Argument>,
    },
    Includes {
        mixin: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InterfaceKind {
    Interface,
    Mixin,
    Namespace,
    CallbackInterface,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Member {
    pub span: Span,
    pub extended_attributes: ExtendedAttributes,
    pub kind: MemberKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MemberKind {
    Constant {
        name: String,
        ty: Type,
        value: String,
    },
    Attribute {
        name: String,
        ty: Type,
        readonly: bool,
        inherit: bool,
        is_static: bool,
        stringifier: bool,
    },
    Operation {
        name: Option<String>,
        return_type: Type,
        arguments: Vec<Argument>,
        special: Option<SpecialOperation>,
        is_static: bool,
    },
    Constructor {
        arguments: Vec<Argument>,
    },
    Stringifier,
    Iterable {
        key_type: Option<Type>,
        value_type: Type,
    },
    AsyncIterable {
        key_type: Option<Type>,
        value_type: Type,
        arguments: Vec<Argument>,
    },
    Maplike {
        key_type: Type,
        value_type: Type,
        readonly: bool,
    },
    Setlike {
        value_type: Type,
        readonly: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SpecialOperation {
    Getter,
    Setter,
    Deleter,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DictionaryMember {
    pub span: Span,
    pub extended_attributes: ExtendedAttributes,
    pub name: String,
    pub ty: Type,
    pub required: bool,
    pub default_value: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Argument {
    pub span: Span,
    pub extended_attributes: ExtendedAttributes,
    pub name: String,
    pub ty: Type,
    pub optional: bool,
    pub variadic: bool,
    pub default_value: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Type {
    pub span: Span,
    pub extended_attributes: ExtendedAttributes,
    pub nullable: bool,
    pub kind: TypeKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TypeKind {
    Named(String),
    Parameterized { name: String, parameters: Vec<Type> },
    Union(Vec<Type>),
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ExtendedAttributes(pub Vec<ExtendedAttribute>);

impl ExtendedAttributes {
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0
            .iter()
            .find(|attribute| attribute.name == name)
            .map(|attribute| attribute.value.as_str())
    }

    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExtendedAttribute {
    pub span: Span,
    pub name: String,
    pub value: String,
}
