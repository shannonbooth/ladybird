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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttributeModifier {
    Regular,
    Inherit,
    Static,
    Stringifier,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MemberKind {
    Constant {
        name: String,
        idl_type: Type,
        value: String,
    },
    Attribute {
        name: String,
        idl_type: Type,
        readonly: bool,
        modifier: AttributeModifier,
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

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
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
    pub idl_type: Type,
    pub required: bool,
    pub default_value: Option<DefaultValue>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Argument {
    pub span: Span,
    pub name: String,
    pub idl_type: Type,
    pub kind: ArgumentKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DefaultValue {
    Null,
    Undefined,
    Boolean(bool),
    Number(String),
    String(String),
    EmptySequence,
    EmptyDictionary,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ArgumentKind {
    Required,
    Optional { default: Option<DefaultValue> },
    Variadic,
}

impl Argument {
    pub fn default_value(&self) -> Option<&DefaultValue> {
        match &self.kind {
            ArgumentKind::Optional { default } => default.as_ref(),
            _ => None,
        }
    }

    pub fn is_optional(&self) -> bool {
        matches!(self.kind, ArgumentKind::Optional { .. })
    }

    pub fn is_variadic(&self) -> bool {
        self.kind == ArgumentKind::Variadic
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Type {
    pub span: Span,
    pub extended_attributes: ExtendedAttributes,
    pub nullable: bool,
    pub kind: TypeKind,
}

macro_rules! type_names {
    ($($variant:ident => $spelling:literal),+ $(,)?) => {
        #[derive(Clone, Debug, Eq, PartialEq, Hash)]
        pub enum TypeName {
            $($variant,)+
            TypedArray(&'static str),
            Identifier(String),
        }

        impl TypeName {
            pub fn parse(name: &str) -> Self {
                match name {
                    $($spelling => Self::$variant,)+
                    _ => match TYPED_ARRAY_TYPES.iter().find(|idl_type| **idl_type == name) {
                        Some(idl_type) => Self::TypedArray(idl_type),
                        None => Self::Identifier(name.to_owned()),
                    },
                }
            }

            pub fn as_str(&self) -> &str {
                match self {
                    $(Self::$variant => $spelling,)+
                    Self::TypedArray(name) => name,
                    Self::Identifier(name) => name,
                }
            }
        }
    };
}

type_names! {
    Any => "any", Undefined => "undefined", Boolean => "boolean", BigInt => "bigint",
    Object => "object", Symbol => "symbol",
    Byte => "byte", Octet => "octet", Short => "short", UnsignedShort => "unsigned short",
    Long => "long", UnsignedLong => "unsigned long",
    LongLong => "long long", UnsignedLongLong => "unsigned long long",
    Float => "float", Double => "double",
    UnrestrictedFloat => "unrestricted float", UnrestrictedDouble => "unrestricted double",
    DomString => "DOMString", ByteString => "ByteString", UsvString => "USVString",
    ArrayBuffer => "ArrayBuffer", SharedArrayBuffer => "SharedArrayBuffer", DataView => "DataView",
}

impl TypeName {
    pub fn is_integer(&self) -> bool {
        matches!(
            self,
            Self::Byte
                | Self::Octet
                | Self::Short
                | Self::UnsignedShort
                | Self::Long
                | Self::UnsignedLong
                | Self::LongLong
                | Self::UnsignedLongLong
        )
    }

    pub fn is_numeric(&self) -> bool {
        self.is_integer()
            || matches!(
                self,
                Self::Float | Self::Double | Self::UnrestrictedFloat | Self::UnrestrictedDouble
            )
    }

    pub(crate) fn is_external_interface(&self) -> bool {
        match self {
            Self::ArrayBuffer | Self::SharedArrayBuffer | Self::DataView | Self::TypedArray(_) => true,
            Self::Identifier(name) => name == "WindowProxy",
            _ => false,
        }
    }

    pub fn is_string(&self) -> bool {
        matches!(self, Self::DomString | Self::ByteString | Self::UsvString)
    }
}

impl std::fmt::Display for TypeName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TypeKind {
    Named(TypeName),
    Sequence(Box<Type>),
    AsyncSequence(Box<Type>),
    FrozenArray(Box<Type>),
    ObservableArray(Box<Type>),
    Promise(Box<Type>),
    Record(Box<[Type; 2]>),
    Union(Vec<Type>),
}

impl TypeKind {
    // Union lookup ignores annotations and outer nullability, but preserves nullable member types.
    pub(crate) fn spelling(&self) -> String {
        if let Self::Named(name) = self {
            return name.to_string();
        }
        let parameters = self
            .children()
            .iter()
            .map(|idl_type| {
                let mut name = idl_type.kind.spelling();
                if idl_type.nullable {
                    name.push('?');
                }
                name
            })
            .collect::<Vec<_>>();
        match self {
            Self::Union(_) => format!("({})", parameters.join(" or ")),
            _ => format!("{}<{}>", self.name(), parameters.join(", ")),
        }
    }

    pub fn name(&self) -> &str {
        match self {
            Self::Named(name) => name.as_str(),
            Self::Sequence(_) => "sequence",
            Self::AsyncSequence(_) => "async_sequence",
            Self::FrozenArray(_) => "FrozenArray",
            Self::ObservableArray(_) => "ObservableArray",
            Self::Promise(_) => "Promise",
            Self::Record(_) => "record",
            Self::Union(_) => "union",
        }
    }

    pub fn children(&self) -> &[Type] {
        match self {
            Self::Named(_) => &[],
            Self::Union(types) => types,
            Self::Record(pair) => pair.as_slice(),
            Self::Sequence(idl_type)
            | Self::AsyncSequence(idl_type)
            | Self::FrozenArray(idl_type)
            | Self::ObservableArray(idl_type)
            | Self::Promise(idl_type) => std::slice::from_ref(idl_type),
        }
    }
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
