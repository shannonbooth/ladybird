/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{ParseError, Parser};
use crate::syntax::{MemberKind, SpecialOperation, Type, TypeKind};

enum AttributeModifier {
    Regular,
    Inherit,
    Static,
    Stringifier,
}

enum OperationKind {
    Regular,
    Static,
    Special(SpecialOperation),
}

impl Parser<'_> {
    // https://webidl.spec.whatwg.org/#prod-InterfaceMember
    pub(super) fn interface_member(&mut self, partial: bool) -> Result<MemberKind, ParseError> {
        match self.token.text {
            "constructor" if !partial => {
                self.advance()?;
                Ok(MemberKind::Constructor {
                    arguments: self.arguments()?,
                })
            }
            "const" => self.constant(),
            "static" => self.static_member(),
            "stringifier" => self.stringifier(),
            "inherit" => {
                self.advance()?;
                self.attribute_rest(AttributeModifier::Inherit, false)
            }
            "readonly" | "attribute" | "maplike" | "setlike" => {
                let readonly = self.consume("readonly")?;
                match self.token.text {
                    "maplike" => self.maplike_rest(readonly),
                    "setlike" => self.setlike_rest(readonly),
                    _ => self.attribute_rest(AttributeModifier::Regular, readonly),
                }
            }
            "iterable" => self.iterable(),
            "async_iterable" | "async" => self.async_iterable(),
            _ => self.operation(),
        }
    }

    // https://webidl.spec.whatwg.org/#prod-MixinMember
    pub(super) fn mixin_member(&mut self) -> Result<MemberKind, ParseError> {
        match self.token.text {
            "const" => self.constant(),
            "stringifier" => self.stringifier(),
            "attribute" | "readonly" => {
                let readonly = self.consume("readonly")?;
                self.attribute_rest(AttributeModifier::Regular, readonly)
            }
            _ => self.regular_operation(OperationKind::Regular),
        }
    }

    // https://webidl.spec.whatwg.org/#prod-NamespaceMember
    pub(super) fn namespace_member(&mut self) -> Result<MemberKind, ParseError> {
        match self.token.text {
            "const" => self.constant(),
            "readonly" => {
                self.advance()?;
                self.attribute_rest(AttributeModifier::Regular, true)
            }
            _ => self.regular_operation(OperationKind::Regular),
        }
    }

    // https://webidl.spec.whatwg.org/#prod-CallbackInterfaceMember
    pub(super) fn callback_interface_member(&mut self) -> Result<MemberKind, ParseError> {
        match self.token.text {
            "const" => self.constant(),
            _ => self.regular_operation(OperationKind::Regular),
        }
    }

    // https://webidl.spec.whatwg.org/#prod-Const
    fn constant(&mut self) -> Result<MemberKind, ParseError> {
        self.expect("const")?;
        let ty = self.const_type()?;
        let name = self.identifier()?;
        self.expect("=")?;
        let value = self.constant_value()?;
        Ok(MemberKind::Constant { name, ty, value })
    }

    // https://webidl.spec.whatwg.org/#prod-StaticMember
    fn static_member(&mut self) -> Result<MemberKind, ParseError> {
        self.expect("static")?;
        if matches!(self.token.text, "readonly" | "attribute") {
            let readonly = self.consume("readonly")?;
            return self.attribute_rest(AttributeModifier::Static, readonly);
        }
        self.regular_operation(OperationKind::Static)
    }

    // https://webidl.spec.whatwg.org/#prod-Stringifier
    fn stringifier(&mut self) -> Result<MemberKind, ParseError> {
        self.expect("stringifier")?;
        if self.token.text == ";" {
            return Ok(MemberKind::Stringifier);
        }
        let readonly = self.consume("readonly")?;
        self.attribute_rest(AttributeModifier::Stringifier, readonly)
    }

    // https://webidl.spec.whatwg.org/#prod-AttributeRest
    fn attribute_rest(&mut self, modifier: AttributeModifier, readonly: bool) -> Result<MemberKind, ParseError> {
        self.expect("attribute")?;
        let ty = self.type_with_extended_attributes()?;
        let name = if self.consume("required")? {
            "required".into()
        } else {
            self.identifier()?
        };
        Ok(MemberKind::Attribute {
            name,
            ty,
            readonly,
            inherit: matches!(modifier, AttributeModifier::Inherit),
            is_static: matches!(modifier, AttributeModifier::Static),
            stringifier: matches!(modifier, AttributeModifier::Stringifier),
        })
    }

    // https://webidl.spec.whatwg.org/#prod-MaplikeRest
    fn maplike_rest(&mut self, readonly: bool) -> Result<MemberKind, ParseError> {
        self.expect("maplike")?;
        self.expect("<")?;
        let key_type = self.type_with_extended_attributes()?;
        self.expect(",")?;
        let value_type = self.type_with_extended_attributes()?;
        self.expect(">")?;
        Ok(MemberKind::Maplike {
            key_type,
            value_type,
            readonly,
        })
    }

    // https://webidl.spec.whatwg.org/#prod-SetlikeRest
    fn setlike_rest(&mut self, readonly: bool) -> Result<MemberKind, ParseError> {
        self.expect("setlike")?;
        self.expect("<")?;
        let value_type = self.type_with_extended_attributes()?;
        self.expect(">")?;
        Ok(MemberKind::Setlike { value_type, readonly })
    }

    fn iterable_types(&mut self) -> Result<(Option<Type>, Type), ParseError> {
        self.expect("<")?;
        let first = self.type_with_extended_attributes()?;
        let (key_type, value_type) = if self.consume(",")? {
            (Some(first), self.type_with_extended_attributes()?)
        } else {
            (None, first)
        };
        self.expect(">")?;
        Ok((key_type, value_type))
    }

    // https://webidl.spec.whatwg.org/#prod-Iterable
    fn iterable(&mut self) -> Result<MemberKind, ParseError> {
        self.expect("iterable")?;
        let (key_type, value_type) = self.iterable_types()?;
        Ok(MemberKind::Iterable { key_type, value_type })
    }

    // https://webidl.spec.whatwg.org/#prod-AsyncIterable
    fn async_iterable(&mut self) -> Result<MemberKind, ParseError> {
        if !self.consume("async_iterable")? {
            self.expect("async")?;
            self.expect("iterable")?;
        }
        let (key_type, value_type) = self.iterable_types()?;
        let arguments = if self.token.text == "(" {
            self.arguments()?
        } else {
            Vec::new()
        };
        Ok(MemberKind::AsyncIterable {
            key_type,
            value_type,
            arguments,
        })
    }

    // https://webidl.spec.whatwg.org/#prod-Operation
    fn operation(&mut self) -> Result<MemberKind, ParseError> {
        let special = match self.token.text {
            "getter" => SpecialOperation::Getter,
            "setter" => SpecialOperation::Setter,
            "deleter" => SpecialOperation::Deleter,
            _ => return self.regular_operation(OperationKind::Regular),
        };
        self.advance()?;
        self.regular_operation(OperationKind::Special(special))
    }

    // https://webidl.spec.whatwg.org/#prod-RegularOperation
    fn regular_operation(&mut self, kind: OperationKind) -> Result<MemberKind, ParseError> {
        let return_type = self.ty()?;
        let name = if matches!(kind, OperationKind::Special(_)) && self.token.text == "(" {
            None
        } else if self.consume("includes")? {
            Some("includes".into())
        } else {
            Some(self.identifier()?)
        };
        let arguments = self.arguments()?;
        let special = if let OperationKind::Special(operation) = kind {
            let Some(identifier) = arguments.first() else {
                return Err(self.error("special operation must have an identifier argument"));
            };
            let valid = match &identifier.ty.kind {
                TypeKind::Named(name) if matches!(name.as_str(), "DOMString" | "Utf16DOMString") => true,
                TypeKind::Named(name) if name.as_str() == "unsigned long" => operation != SpecialOperation::Deleter,
                _ => false,
            };
            if !valid || identifier.ty.nullable {
                return Err(ParseError::new(
                    identifier.ty.span.start,
                    "invalid identifier type for special operation",
                ));
            }
            Some(operation)
        } else {
            None
        };
        Ok(MemberKind::Operation {
            name,
            return_type,
            arguments,
            special,
            is_static: matches!(kind, OperationKind::Static),
        })
    }
}
