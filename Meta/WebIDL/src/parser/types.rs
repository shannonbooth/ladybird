/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Kind, ParseError, Parser};
use crate::syntax::{ExtendedAttributes, Type, TypeKind};

impl Parser<'_> {
    fn type_from(&self, start: usize, kind: TypeKind, nullable: bool) -> Type {
        Type {
            span: self.span_from(start),
            extended_attributes: ExtendedAttributes::default(),
            kind,
            nullable,
        }
    }

    // https://webidl.spec.whatwg.org/#prod-TypeWithExtendedAttributes
    pub(super) fn type_with_extended_attributes(&mut self) -> Result<Type, ParseError> {
        let start = self.token.start;
        let extended_attributes = self.extended_attributes()?;
        super::check_attributes(&extended_attributes, "type", super::TYPE_ATTRIBUTES)?;
        let mut ty = self.ty()?;
        ty.span.start = start;
        ty.extended_attributes = extended_attributes;
        Ok(ty)
    }

    // https://webidl.spec.whatwg.org/#prod-Type
    pub(super) fn ty(&mut self) -> Result<Type, ParseError> {
        let start = self.token.start;
        let kind = match self.token.text {
            "any" => TypeKind::Named(self.advance()?.to_owned()),
            "Promise" => {
                let name = self.advance()?.to_owned();
                self.expect("<")?;
                let parameters = vec![self.ty()?];
                self.expect(">")?;
                TypeKind::Parameterized { name, parameters }
            }
            "(" => return self.union_type(),
            _ => return self.distinguishable_type(),
        };
        if self.token.text == "?" {
            return Err(self.error("any and Promise types cannot be nullable"));
        }
        Ok(self.type_from(start, kind, false))
    }

    // https://webidl.spec.whatwg.org/#prod-UnionType
    fn union_type(&mut self) -> Result<Type, ParseError> {
        let start = self.token.start;
        self.expect("(")?;
        let mut members = vec![self.union_member_type()?];
        self.expect("or")?;
        loop {
            members.push(self.union_member_type()?);
            if !self.consume("or")? {
                break;
            }
        }
        self.expect(")")?;
        let nullable = self.consume("?")?;
        Ok(self.type_from(start, TypeKind::Union(members), nullable))
    }

    // https://webidl.spec.whatwg.org/#prod-UnionMemberType
    fn union_member_type(&mut self) -> Result<Type, ParseError> {
        if self.token.text == "(" {
            return self.union_type();
        }
        let start = self.token.start;
        let extended_attributes = self.extended_attributes()?;
        super::check_attributes(&extended_attributes, "type", super::TYPE_ATTRIBUTES)?;
        let mut ty = self.distinguishable_type()?;
        ty.span.start = start;
        ty.extended_attributes = extended_attributes;
        Ok(ty)
    }

    // https://webidl.spec.whatwg.org/#prod-DistinguishableType
    fn distinguishable_type(&mut self) -> Result<Type, ParseError> {
        let start = self.token.start;
        let kind = match self.token.text {
            "any" | "Promise" => return Err(self.error("expected a distinguishable type")),
            "record" => self.record_type()?,
            "sequence" | "async_sequence" | "FrozenArray" | "ObservableArray" => {
                let name = self.advance()?.to_owned();
                self.expect("<")?;
                let parameters = vec![self.type_with_extended_attributes()?];
                self.expect(">")?;
                TypeKind::Parameterized { name, parameters }
            }
            _ if self.token.kind == Kind::NamedType => TypeKind::Named(self.advance()?.to_owned()),
            _ => TypeKind::Named(self.primitive_type_or_identifier()?),
        };
        let nullable = self.consume("?")?;
        Ok(self.type_from(start, kind, nullable))
    }

    // https://webidl.spec.whatwg.org/#prod-RecordType
    fn record_type(&mut self) -> Result<TypeKind, ParseError> {
        let name = self.advance()?.to_owned();
        self.expect("<")?;
        if !matches!(self.token.text, "ByteString" | "DOMString" | "USVString") {
            return Err(self.error("expected ByteString, DOMString or USVString for the record key"));
        }
        let start = self.token.start;
        let key = self.advance()?;
        let key = self.type_from(start, TypeKind::Named(key.to_owned()), false);
        self.expect(",")?;
        let parameters = vec![key, self.type_with_extended_attributes()?];
        self.expect(">")?;
        Ok(TypeKind::Parameterized { name, parameters })
    }

    // https://webidl.spec.whatwg.org/#prod-ConstType
    pub(super) fn const_type(&mut self) -> Result<Type, ParseError> {
        let start = self.token.start;
        let name = self.primitive_type_or_identifier()?;
        Ok(self.type_from(start, TypeKind::Named(name), false))
    }

    fn primitive_type_or_identifier(&mut self) -> Result<String, ParseError> {
        if self.consume("unrestricted")? {
            if self.consume("float")? {
                return Ok("unrestricted float".into());
            }
            self.expect("double")?;
            return Ok("unrestricted double".into());
        }
        let unsigned = self.consume("unsigned")?;
        let integer = if self.consume("short")? {
            "short"
        } else if self.consume("long")? {
            if self.consume("long")? { "long long" } else { "long" }
        } else if unsigned {
            return Err(self.error("expected short or long after unsigned"));
        } else if self.token.kind == Kind::PrimitiveType {
            return Ok(self.advance()?.to_owned());
        } else {
            return self.identifier();
        };
        if unsigned {
            Ok(format!("unsigned {integer}"))
        } else {
            Ok(integer.into())
        }
    }
}
