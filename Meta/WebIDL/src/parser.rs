/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod lexer;
#[cfg(test)]
mod tests;

use std::fmt;

use crate::syntax::{
    Argument, Declaration, DeclarationKind, DictionaryMember, ExtendedAttribute, ExtendedAttributes, InterfaceKind,
    Member, MemberKind, Span, SpecialOperation, Type, TypeKind,
};
use lexer::{Kind, Lexer, Token};

#[derive(Debug, Eq, PartialEq)]
pub struct ParseError {
    pub offset: usize,
    pub message: String,
}

impl ParseError {
    fn new(offset: usize, message: impl Into<String>) -> Self {
        Self {
            offset,
            message: message.into(),
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at byte {}", self.message, self.offset)
    }
}

impl std::error::Error for ParseError {}

pub fn parse(source: &str) -> Result<Vec<Declaration>, ParseError> {
    let mut parser = Parser::new(source)?;
    let mut declarations = Vec::new();
    while parser.token.kind != Kind::End {
        declarations.push(parser.declaration()?);
    }
    Ok(declarations)
}

pub fn legacy_factory_arguments(source: &str) -> Result<Vec<Argument>, ParseError> {
    let mut parser = Parser::new(source)?;
    parser.identifier()?;
    let arguments = parser.arguments()?;
    if parser.token.kind != Kind::End {
        return Err(parser.error("unexpected text after legacy factory arguments"));
    }
    Ok(arguments)
}

struct Parser<'a> {
    source: &'a str,
    lexer: Lexer<'a>,
    token: Token<'a>,
    previous_end: usize,
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> Result<Self, ParseError> {
        let mut lexer = Lexer::new(source);
        Ok(Self {
            source,
            token: lexer.next()?,
            lexer,
            previous_end: 0,
        })
    }

    fn error(&self, message: impl Into<String>) -> ParseError {
        ParseError::new(self.token.start, message)
    }

    fn span_from(&self, start: usize) -> Span {
        Span {
            start,
            end: self.previous_end,
        }
    }

    fn advance(&mut self) -> Result<&'a str, ParseError> {
        let token = self.token;
        self.previous_end = token.start + token.text.len();
        self.token = self.lexer.next()?;
        Ok(token.text)
    }

    fn consume(&mut self, text: &str) -> Result<bool, ParseError> {
        if self.token.text != text {
            return Ok(false);
        }
        self.advance()?;
        Ok(true)
    }

    fn expect(&mut self, text: &str) -> Result<(), ParseError> {
        if !self.consume(text)? {
            return Err(self.error(format!("expected '{text}'")));
        }
        Ok(())
    }

    fn identifier(&mut self) -> Result<String, ParseError> {
        if self.token.kind != Kind::Identifier {
            return Err(self.error("expected identifier"));
        }
        Ok(self.advance()?.trim_start_matches('_').to_owned())
    }

    fn declaration(&mut self) -> Result<Declaration, ParseError> {
        let start = self.token.start;
        let extended_attributes = self.extended_attributes()?;
        let partial = self.consume("partial")?;
        let (name, kind) = match self.token.text {
            "dictionary" => {
                self.advance()?;
                let name = self.identifier()?;
                let parent = self.parent(partial)?;
                self.expect("{")?;
                let mut members = Vec::new();
                while !self.consume("}")? {
                    members.push(self.dictionary_member()?);
                }
                (name, DeclarationKind::Dictionary { parent, members })
            }
            "interface" => {
                self.advance()?;
                let kind = if self.consume("mixin")? {
                    InterfaceKind::Mixin
                } else {
                    InterfaceKind::Interface
                };
                self.interface(kind, partial)?
            }
            "namespace" => {
                self.advance()?;
                self.interface(InterfaceKind::Namespace, partial)?
            }
            _ if partial => return Err(self.error("expected dictionary, interface or namespace after 'partial'")),
            "callback" => {
                self.advance()?;
                if self.consume("interface")? {
                    self.interface(InterfaceKind::CallbackInterface, false)?
                } else {
                    let name = self.identifier()?;
                    self.expect("=")?;
                    let return_type = self.ty()?;
                    let arguments = self.arguments()?;
                    (name, DeclarationKind::Callback { return_type, arguments })
                }
            }
            "typedef" => {
                self.advance()?;
                let ty = self.ty()?;
                (self.identifier()?, DeclarationKind::Typedef(ty))
            }
            "enum" => {
                self.advance()?;
                let name = self.identifier()?;
                self.expect("{")?;
                let mut values = Vec::new();
                loop {
                    if self.token.kind != Kind::String {
                        return Err(self.error("expected enumeration value"));
                    }
                    let value = self.advance()?;
                    values.push(value[1..value.len() - 1].to_owned());
                    if !self.consume(",")? || self.token.text == "}" {
                        break;
                    }
                }
                self.expect("}")?;
                (name, DeclarationKind::Enumeration(values))
            }
            _ => {
                let name = self.identifier()?;
                self.expect("includes")?;
                let mixin = self.identifier()?;
                (name, DeclarationKind::Includes { mixin })
            }
        };
        self.expect(";")?;
        Ok(Declaration {
            span: self.span_from(start),
            name,
            extended_attributes,
            partial,
            kind,
        })
    }

    fn parent(&mut self, partial: bool) -> Result<Option<String>, ParseError> {
        if !partial && self.consume(":")? {
            return Ok(Some(self.identifier()?));
        }
        Ok(None)
    }

    fn interface(&mut self, kind: InterfaceKind, partial: bool) -> Result<(String, DeclarationKind), ParseError> {
        let name = self.identifier()?;
        let parent = if kind == InterfaceKind::Interface {
            self.parent(partial)?
        } else {
            None
        };
        self.expect("{")?;
        let mut members = Vec::new();
        while !self.consume("}")? {
            let start = self.token.start;
            let extended_attributes = self.extended_attributes()?;
            let kind = self.interface_member()?;
            self.expect(";")?;
            members.push(Member {
                span: self.span_from(start),
                extended_attributes,
                kind,
            });
        }
        Ok((name, DeclarationKind::Interface { kind, parent, members }))
    }

    fn interface_member(&mut self) -> Result<MemberKind, ParseError> {
        if self.consume("const")? {
            let ty = self.ty()?;
            let name = self.identifier()?;
            self.expect("=")?;
            let value = self.constant_value()?;
            return Ok(MemberKind::Constant { name, ty, value });
        }
        if self.consume("constructor")? {
            return Ok(MemberKind::Constructor {
                arguments: self.arguments()?,
            });
        }

        let is_static = self.consume("static")?;
        let stringifier = !is_static && self.consume("stringifier")?;
        if stringifier && self.token.text == ";" {
            return Ok(MemberKind::Stringifier);
        }
        let inherit = !is_static && !stringifier && self.consume("inherit")?;
        let readonly = !inherit && self.consume("readonly")?;
        if self.token.text == "attribute" || inherit || stringifier || (is_static && readonly) {
            self.expect("attribute")?;
            let ty = self.ty()?;
            let name = self.identifier()?;
            return Ok(MemberKind::Attribute {
                name,
                ty,
                readonly,
                inherit,
                is_static,
                stringifier,
            });
        }

        if !is_static && self.consume("maplike")? {
            self.expect("<")?;
            let key_type = self.ty()?;
            self.expect(",")?;
            let value_type = self.ty()?;
            self.expect(">")?;
            return Ok(MemberKind::Maplike {
                key_type,
                value_type,
                readonly,
            });
        }
        if !is_static && self.consume("setlike")? {
            self.expect("<")?;
            let value_type = self.ty()?;
            self.expect(">")?;
            return Ok(MemberKind::Setlike { value_type, readonly });
        }
        if readonly {
            return Err(self.error("expected attribute, maplike or setlike after 'readonly'"));
        }
        if !is_static && matches!(self.token.text, "async" | "iterable") {
            let asynchronous = self.consume("async")?;
            self.expect("iterable")?;
            self.expect("<")?;
            let first = self.ty()?;
            let (key_type, value_type) = if self.consume(",")? {
                (Some(first), self.ty()?)
            } else {
                (None, first)
            };
            self.expect(">")?;
            if asynchronous {
                let arguments = if self.token.text == "(" {
                    self.arguments()?
                } else {
                    Vec::new()
                };
                return Ok(MemberKind::AsyncIterable {
                    key_type,
                    value_type,
                    arguments,
                });
            }
            return Ok(MemberKind::Iterable { key_type, value_type });
        }

        let special = if is_static {
            None
        } else if self.consume("getter")? {
            Some(SpecialOperation::Getter)
        } else if self.consume("setter")? {
            Some(SpecialOperation::Setter)
        } else if self.consume("deleter")? {
            Some(SpecialOperation::Deleter)
        } else {
            None
        };
        let return_type = self.ty()?;
        let name = if special.is_some() && self.token.text == "(" {
            None
        } else {
            Some(self.identifier()?)
        };
        let arguments = self.arguments()?;
        if let Some(operation) = special {
            let Some(identifier) = arguments.first() else {
                return Err(self.error("special operation must have an identifier argument"));
            };
            let valid = match &identifier.ty.kind {
                TypeKind::Named(name) if name == "DOMString" || name == "Utf16DOMString" => true,
                TypeKind::Named(name) if name == "unsigned long" => operation != SpecialOperation::Deleter,
                _ => false,
            };
            if !valid || identifier.ty.nullable {
                return Err(ParseError::new(
                    identifier.ty.span.start,
                    "invalid identifier type for special operation",
                ));
            }
        }
        Ok(MemberKind::Operation {
            name,
            return_type,
            arguments,
            special,
            is_static,
        })
    }

    fn dictionary_member(&mut self) -> Result<DictionaryMember, ParseError> {
        let start = self.token.start;
        let mut extended_attributes = self.extended_attributes()?;
        let required = self.consume("required")?;
        if required {
            self.append_extended_attributes(&mut extended_attributes)?;
        }
        let ty = self.ty()?;
        let name = self.identifier()?;
        if required && self.token.text == "=" {
            return Err(self.error("required dictionary member must not have a default value"));
        }
        let default_value = self.default_value()?;
        self.expect(";")?;
        Ok(DictionaryMember {
            span: self.span_from(start),
            extended_attributes,
            name,
            ty,
            required,
            default_value,
        })
    }

    // https://webidl.spec.whatwg.org/#prod-ArgumentList
    fn arguments(&mut self) -> Result<Vec<Argument>, ParseError> {
        self.expect("(")?;
        if self.consume(")")? {
            return Ok(Vec::new());
        }
        let mut arguments = Vec::new();
        loop {
            let argument = self.argument()?;
            let variadic = argument.variadic;
            arguments.push(argument);
            if variadic || !self.consume(",")? {
                break;
            }
        }
        self.expect(")")?;
        Ok(arguments)
    }

    // https://webidl.spec.whatwg.org/#prod-Argument
    fn argument(&mut self) -> Result<Argument, ParseError> {
        let start = self.token.start;
        let mut extended_attributes = self.extended_attributes()?;
        let optional = self.consume("optional")?;
        if optional {
            self.append_extended_attributes(&mut extended_attributes)?;
        }
        let ty = self.ty()?;
        let variadic = !optional && self.consume("...")?;
        let name = self.identifier()?;
        let default_value = if optional { self.default_value()? } else { None };
        Ok(Argument {
            span: self.span_from(start),
            name,
            ty,
            optional,
            variadic,
            default_value,
            extended_attributes,
        })
    }

    fn constant_value(&mut self) -> Result<String, ParseError> {
        if self.token.kind == Kind::Number || matches!(self.token.text, "true" | "false" | "null" | "Infinity" | "NaN")
        {
            return Ok(self.advance()?.to_owned());
        }
        Err(self.error("expected constant value"))
    }

    fn default_value(&mut self) -> Result<Option<String>, ParseError> {
        if !self.consume("=")? {
            return Ok(None);
        }
        let value = if self.token.kind == Kind::String {
            self.advance()?.to_owned()
        } else if self.consume("[")? {
            self.expect("]")?;
            "[]".to_owned()
        } else if self.consume("{")? {
            self.expect("}")?;
            "{}".to_owned()
        } else {
            self.constant_value()?
        };
        Ok(Some(value))
    }

    fn ty(&mut self) -> Result<Type, ParseError> {
        let start = self.token.start;
        let extended_attributes = self.extended_attributes()?;
        let kind = if self.consume("(")? {
            let mut types = vec![self.ty()?];
            self.expect("or")?;
            loop {
                types.push(self.ty()?);
                if !self.consume("or")? {
                    break;
                }
            }
            self.expect(")")?;
            TypeKind::Union(types)
        } else if self.consume("unsigned")? {
            let name = if self.consume("short")? {
                "unsigned short"
            } else {
                self.expect("long")?;
                if self.consume("long")? {
                    "unsigned long long"
                } else {
                    "unsigned long"
                }
            };
            TypeKind::Named(name.to_owned())
        } else if self.consume("unrestricted")? {
            let name = if self.consume("float")? {
                "unrestricted float"
            } else {
                self.expect("double")?;
                "unrestricted double"
            };
            TypeKind::Named(name.to_owned())
        } else {
            let name = self.identifier()?;
            if name == "long" && self.consume("long")? {
                TypeKind::Named("long long".to_owned())
            } else if self.consume("<")? {
                let mut parameters = vec![self.ty()?];
                while self.consume(",")? {
                    parameters.push(self.ty()?);
                }
                self.expect(">")?;
                TypeKind::Parameterized { name, parameters }
            } else {
                TypeKind::Named(name)
            }
        };
        let nullable = self.consume("?")?;
        Ok(Type {
            span: self.span_from(start),
            extended_attributes,
            nullable,
            kind,
        })
    }

    fn extended_attributes(&mut self) -> Result<ExtendedAttributes, ParseError> {
        let mut attributes = ExtendedAttributes::default();
        self.append_extended_attributes(&mut attributes)?;
        Ok(attributes)
    }

    fn append_extended_attributes(&mut self, attributes: &mut ExtendedAttributes) -> Result<(), ParseError> {
        if !self.consume("[")? {
            return Ok(());
        }
        loop {
            let start = self.token.start;
            let name = self.identifier()?;
            if !ALLOWED_EXTENDED_ATTRIBUTES.contains(&name.as_str()) {
                return Err(ParseError::new(
                    start,
                    format!("unsupported extended attribute '{name}'"),
                ));
            }
            if attributes.contains(&name) {
                return Err(ParseError::new(start, format!("duplicate extended attribute '{name}'")));
            }
            let value = if self.consume("=")? {
                self.extended_attribute_value(&name)?
            } else {
                String::new()
            };
            attributes.0.push(ExtendedAttribute {
                span: self.span_from(start),
                name,
                value,
            });
            if !self.consume(",")? {
                break;
            }
        }
        self.expect("]")
    }

    fn extended_attribute_value(&mut self, name: &str) -> Result<String, ParseError> {
        let start = self.token.start;
        if name == "LegacyFactoryFunction" {
            self.identifier()?;
            self.arguments()?;
        } else if self.consume("(")? {
            loop {
                if !matches!(self.token.kind, Kind::Identifier | Kind::Number) {
                    return Err(self.error("expected a name or number in extended attribute list"));
                }
                self.advance()?;
                if !self.consume(",")? {
                    break;
                }
            }
            self.expect(")")?;
        } else if self.token.kind == Kind::Identifier {
            self.advance()?;
            // NB: The enctype attribute's default is a MIME type.
            if self.consume("/")? {
                self.identifier()?;
            }
        } else if matches!(self.token.kind, Kind::Number | Kind::String) || self.token.text == "*" {
            self.advance()?;
        } else {
            return Err(self.error("expected extended attribute value"));
        }
        Ok(self.source[start..self.previous_end].to_owned())
    }
}

const ALLOWED_EXTENDED_ATTRIBUTES: &[&str] = &[
    "AllowResizable",
    "AllowShared",
    "AttributeCallbackName",
    "CEReactions",
    "CachedAccessor",
    "CachedAttribute",
    "Clamp",
    "CreatesPromise",
    "Default",
    "DefinesAsyncIteratorReturn",
    "DirectGetter",
    "EnforceRange",
    "Enumerated",
    "Experimental",
    "Exposed",
    "FIXME",
    "FlyString",
    "GenerateFromJSON",
    "GenerateToJSON",
    "GenerateToValue",
    "Global",
    "HTMLConstructor",
    "ImplementedAs",
    "ImplementedIn",
    "InvalidValueDefault",
    "LegacyFactoryFunction",
    "LegacyLenientSetter",
    "LegacyLenientThis",
    "LegacyNamespace",
    "LegacyNoInterfaceObject",
    "LegacyNullToEmptyString",
    "LegacyOverrideBuiltIns",
    "LegacyTreatNonObjectAsNull",
    "LegacyUnenumerableNamedProperties",
    "LegacyUnforgeable",
    "LegacyWindowAlias",
    "MissingValueDefault",
    "NavigatorCompatibilityMode",
    "NeedsCallerRealm",
    "NewObject",
    "NotSharedAcrossWorlds",
    "PutForwards",
    "Reflect",
    "ReflectDefault",
    "ReflectNonNegative",
    "ReflectPositive",
    "ReflectPositiveWithFallback",
    "ReflectRange",
    "ReflectSetter",
    "Replaceable",
    "ReturnsJSValue",
    "ReturnsValuesOfOtherWorlds",
    "SameObject",
    "SecureContext",
    "Serializable",
    "Transferable",
    "URL",
    "Unscopable",
    "WithInitializer",
];
