/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod lexer;
mod members;
#[cfg(test)]
mod tests;
mod types;

use std::fmt;

use indexmap::IndexSet;

use crate::syntax::{
    Argument, ArgumentKind, Declaration, DeclarationKind, DefaultValue, DictionaryMember, ExtendedAttribute,
    ExtendedAttributes, InterfaceKind, Member, MemberKind, Span,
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
        declarations.push(parser.definition()?);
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

    // https://webidl.spec.whatwg.org/#prod-Definition
    fn definition(&mut self) -> Result<Declaration, ParseError> {
        let start = self.token.start;
        let extended_attributes = self.extended_attributes()?;
        let partial = self.consume("partial")?;
        let (name, kind) = match self.token.text {
            "dictionary" => self.dictionary(partial)?,
            "interface" => self.interface_or_mixin(partial)?,
            "namespace" => {
                self.advance()?;
                self.interface(InterfaceKind::Namespace, partial)?
            }
            _ if partial => return Err(self.error("expected dictionary, interface or namespace after 'partial'")),
            "callback" => self.callback_rest_or_interface()?,
            "typedef" => self.typedef()?,
            "enum" => self.enumeration()?,
            _ => self.includes_statement()?,
        };
        let (position, allowed): (_, &[&str]) = match &kind {
            DeclarationKind::Interface {
                kind: InterfaceKind::Namespace,
                ..
            } => (
                "namespace",
                &["Exposed", "ImplementedIn", "SecureContext", "WithInitializer"],
            ),
            DeclarationKind::Interface {
                kind: InterfaceKind::Mixin,
                ..
            } => ("interface mixin", &["Exposed", "SecureContext", "Experimental"]),
            DeclarationKind::Interface {
                kind: InterfaceKind::CallbackInterface,
                ..
            } => (
                "callback interface",
                &["Exposed", "SecureContext", "LegacyNoInterfaceObject"],
            ),
            DeclarationKind::Interface { .. } => (
                "interface",
                &[
                    "DefinesAsyncIteratorReturn",
                    "Experimental",
                    "Exposed",
                    "Global",
                    "ImplementedIn",
                    "LegacyFactoryFunction",
                    "LegacyNamespace",
                    "LegacyNoInterfaceObject",
                    "LegacyOverrideBuiltIns",
                    "LegacyUnenumerableNamedProperties",
                    "LegacyWindowAlias",
                    "NavigatorCompatibilityMode",
                    "NotSharedAcrossWorlds",
                    "SecureContext",
                    "Serializable",
                    "Transferable",
                    "WithInitializer",
                ],
            ),
            DeclarationKind::Dictionary { .. } => (
                "dictionary",
                &["GenerateFromJSON", "GenerateToJSON", "GenerateToValue", "ImplementedIn"],
            ),
            DeclarationKind::Enumeration(_) => ("enumeration", &["InvalidValueDefault", "MissingValueDefault"]),
            DeclarationKind::Typedef(_) => ("typedef", &[]),
            DeclarationKind::Callback { .. } => ("callback", &["LegacyTreatNonObjectAsNull"]),
            DeclarationKind::Includes { .. } => ("includes statement", &[]),
        };
        check_attributes(&extended_attributes, position, allowed)?;
        self.expect(";")?;
        Ok(Declaration {
            span: self.span_from(start),
            name,
            extended_attributes,
            partial,
            kind,
        })
    }

    // https://webidl.spec.whatwg.org/#prod-Typedef
    fn typedef(&mut self) -> Result<(String, DeclarationKind), ParseError> {
        self.expect("typedef")?;
        let idl_type = self.type_with_extended_attributes()?;
        Ok((self.identifier()?, DeclarationKind::Typedef(idl_type)))
    }

    // https://webidl.spec.whatwg.org/#prod-IncludesStatement
    fn includes_statement(&mut self) -> Result<(String, DeclarationKind), ParseError> {
        let name = self.identifier()?;
        self.expect("includes")?;
        let mixin = self.identifier()?;
        Ok((name, DeclarationKind::Includes { mixin }))
    }

    // https://webidl.spec.whatwg.org/#prod-Enum
    fn enumeration(&mut self) -> Result<(String, DeclarationKind), ParseError> {
        self.expect("enum")?;
        let name = self.identifier()?;
        self.expect("{")?;
        let mut values = IndexSet::new();
        loop {
            if self.token.kind != Kind::String {
                return Err(self.error("expected enumeration value"));
            }
            let literal = self.token.text;
            let value = &literal[1..literal.len() - 1];
            if !values.insert(value.to_owned()) {
                return Err(self.error(format!("duplicate enumeration value {literal} in {name}")));
            }
            self.advance()?;
            if !self.consume(",")? || self.token.text == "}" {
                break;
            }
        }
        self.expect("}")?;
        Ok((name, DeclarationKind::Enumeration(values.into_iter().collect())))
    }

    // https://webidl.spec.whatwg.org/#prod-CallbackRestOrInterface
    fn callback_rest_or_interface(&mut self) -> Result<(String, DeclarationKind), ParseError> {
        self.expect("callback")?;
        if self.consume("interface")? {
            return self.interface(InterfaceKind::CallbackInterface, false);
        }
        let name = self.identifier()?;
        self.expect("=")?;
        let return_type = self.idl_type()?;
        let arguments = self.arguments()?;
        Ok((name, DeclarationKind::Callback { return_type, arguments }))
    }

    // https://webidl.spec.whatwg.org/#prod-Inheritance
    fn inheritance(&mut self, partial: bool) -> Result<Option<String>, ParseError> {
        if !partial && self.consume(":")? {
            return Ok(Some(self.identifier()?));
        }
        Ok(None)
    }

    // https://webidl.spec.whatwg.org/#prod-InterfaceOrMixin
    fn interface_or_mixin(&mut self, partial: bool) -> Result<(String, DeclarationKind), ParseError> {
        self.expect("interface")?;
        let kind = if self.consume("mixin")? {
            InterfaceKind::Mixin
        } else {
            InterfaceKind::Interface
        };
        self.interface(kind, partial)
    }

    fn interface(&mut self, kind: InterfaceKind, partial: bool) -> Result<(String, DeclarationKind), ParseError> {
        let name = self.identifier()?;
        let parent = if kind == InterfaceKind::Interface {
            self.inheritance(partial)?
        } else {
            None
        };
        self.expect("{")?;
        let mut members = Vec::new();
        while !self.consume("}")? {
            let start = self.token.start;
            let extended_attributes = self.extended_attributes()?;
            let kind = match kind {
                InterfaceKind::Interface => self.interface_member(partial)?,
                InterfaceKind::Mixin => self.mixin_member()?,
                InterfaceKind::Namespace => self.namespace_member()?,
                InterfaceKind::CallbackInterface => self.callback_interface_member()?,
            };
            let (position, allowed): (_, &[&str]) = match &kind {
                MemberKind::Attribute { .. } => (
                    "attribute",
                    &[
                        "AttributeCallbackName",
                        "CEReactions",
                        "CachedAccessor",
                        "CachedAttribute",
                        "Clamp",
                        "DirectGetter",
                        "EnforceRange",
                        "Enumerated",
                        "Experimental",
                        "Exposed",
                        "FIXME",
                        "ImplementedAs",
                        "LegacyLenientSetter",
                        "LegacyLenientThis",
                        "LegacyNullToEmptyString",
                        "LegacyUnforgeable",
                        "NavigatorCompatibilityMode",
                        "NeedsCallerRealm",
                        "NewObject",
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
                        "SameObject",
                        "SecureContext",
                        "URL",
                        "Unscopable",
                    ],
                ),
                MemberKind::Operation { .. } => (
                    "operation",
                    &[
                        "CEReactions",
                        "CreatesPromise",
                        "Default",
                        "DirectGetter",
                        "Experimental",
                        "Exposed",
                        "FIXME",
                        "ImplementedAs",
                        "LegacyUnforgeable",
                        "NavigatorCompatibilityMode",
                        "NeedsCallerRealm",
                        "NewObject",
                        "ReturnsJSValue",
                        "ReturnsValuesOfOtherWorlds",
                        "SameObject",
                        "SecureContext",
                        "Unscopable",
                    ],
                ),
                MemberKind::Constructor { .. } => ("constructor", &["HTMLConstructor", "ImplementedAs"]),
                MemberKind::Stringifier => ("stringifier", &["Exposed", "LegacyUnforgeable", "SecureContext"]),
                MemberKind::Constant { .. } => ("constant", &["Exposed", "SecureContext"]),
                _ => ("collection declaration", &["Exposed", "SecureContext"]),
            };
            check_attributes(&extended_attributes, position, allowed)?;
            self.expect(";")?;
            members.push(Member {
                span: self.span_from(start),
                extended_attributes,
                kind,
            });
        }
        Ok((name, DeclarationKind::Interface { kind, parent, members }))
    }

    // https://webidl.spec.whatwg.org/#prod-Dictionary
    fn dictionary(&mut self, partial: bool) -> Result<(String, DeclarationKind), ParseError> {
        self.expect("dictionary")?;
        let name = self.identifier()?;
        let parent = self.inheritance(partial)?;
        self.expect("{")?;
        let mut members = Vec::new();
        while !self.consume("}")? {
            members.push(self.dictionary_member()?);
        }
        Ok((name, DeclarationKind::Dictionary { parent, members }))
    }

    // https://webidl.spec.whatwg.org/#prod-DictionaryMember
    fn dictionary_member(&mut self) -> Result<DictionaryMember, ParseError> {
        let start = self.token.start;
        let mut extended_attributes = self.extended_attributes()?;
        let required = self.consume("required")?;
        if required {
            self.append_extended_attributes(&mut extended_attributes)?;
        }
        check_attributes(&extended_attributes, "dictionary member", TYPE_ATTRIBUTES)?;
        let idl_type = self.idl_type()?;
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
            idl_type,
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
            let variadic = argument.is_variadic();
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
        check_attributes(&extended_attributes, "argument", TYPE_ATTRIBUTES)?;
        let mut idl_type = self.idl_type()?;
        idl_type.extended_attributes = extended_attributes;
        let variadic = !optional && self.consume("...")?;
        let name = if self.token.kind == Kind::ArgumentNameKeyword {
            self.advance()?.to_owned()
        } else {
            self.identifier()?
        };
        let kind = if optional {
            ArgumentKind::Optional {
                default: self.default_value()?,
            }
        } else if variadic {
            ArgumentKind::Variadic
        } else {
            ArgumentKind::Required
        };
        Ok(Argument {
            span: self.span_from(start),
            name,
            idl_type,
            kind,
        })
    }

    // https://webidl.spec.whatwg.org/#prod-ConstValue
    fn constant_value(&mut self) -> Result<&'a str, ParseError> {
        if self.token.kind == Kind::Number
            || matches!(self.token.text, "true" | "false" | "-Infinity" | "Infinity" | "NaN")
        {
            return self.advance();
        }
        Err(self.error("expected constant value"))
    }

    // https://webidl.spec.whatwg.org/#prod-DefaultValue
    fn default_value(&mut self) -> Result<Option<DefaultValue>, ParseError> {
        if !self.consume("=")? {
            return Ok(None);
        }
        let value = if self.token.kind == Kind::String {
            let text = self.advance()?;
            DefaultValue::String(text[1..text.len() - 1].to_owned())
        } else if self.consume("null")? {
            DefaultValue::Null
        } else if self.consume("undefined")? {
            DefaultValue::Undefined
        } else if self.consume("[")? {
            self.expect("]")?;
            DefaultValue::EmptySequence
        } else if self.consume("{")? {
            self.expect("}")?;
            DefaultValue::EmptyDictionary
        } else {
            match self.constant_value()? {
                "true" => DefaultValue::Boolean(true),
                "false" => DefaultValue::Boolean(false),
                number => DefaultValue::Number(number.to_owned()),
            }
        };
        Ok(Some(value))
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
            if attributes.contains(&name) {
                return Err(ParseError::new(start, format!("duplicate extended attribute '{name}'")));
            }
            let value = if self.consume("=")? {
                self.extended_attribute_value(&name)?
            } else if name == "Global" {
                return Err(self.error("[Global] requires an identifier or identifier list"));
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
        if name == "Global" {
            if !self.consume("(")? {
                return self.identifier();
            }
            let mut names = vec![self.identifier()?];
            while self.consume(",")? {
                names.push(self.identifier()?);
            }
            self.expect(")")?;
            return Ok(format!("({})", names.join(",")));
        }
        let start = self.token.start;
        if name == "LegacyFactoryFunction" {
            self.identifier()?;
            self.arguments()?;
        } else if self.consume("(")? {
            loop {
                if !self.token.kind.is_word() && self.token.kind != Kind::Number {
                    return Err(self.error("expected a name or number in extended attribute list"));
                }
                self.advance()?;
                if !self.consume(",")? {
                    break;
                }
            }
            self.expect(")")?;
        } else if self.token.kind.is_word() {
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

const TYPE_ATTRIBUTES: &[&str] = &[
    "AllowResizable",
    "AllowShared",
    "Clamp",
    "EnforceRange",
    "FlyString",
    "LegacyNullToEmptyString",
];

fn check_attributes(attributes: &ExtendedAttributes, position: &str, allowed: &[&str]) -> Result<(), ParseError> {
    for attribute in &attributes.0 {
        if !allowed.contains(&attribute.name.as_str()) {
            return Err(ParseError::new(
                attribute.span.start,
                format!("unsupported [{}] on {position}", attribute.name),
            ));
        }
    }
    Ok(())
}
