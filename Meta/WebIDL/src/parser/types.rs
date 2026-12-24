/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Kind, ParseError, Parser};
use crate::syntax::{ExtendedAttributes, Type, TypeKind, TypeName};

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
        let mut idl_type = self.idl_type()?;
        idl_type.span.start = start;
        idl_type.extended_attributes = extended_attributes;
        Ok(idl_type)
    }

    // https://webidl.spec.whatwg.org/#prod-Type
    pub(super) fn idl_type(&mut self) -> Result<Type, ParseError> {
        let start = self.token.start;
        let kind = match self.token.text {
            "any" => TypeKind::Named(TypeName::parse(self.advance()?)),
            "Promise" => {
                self.advance()?;
                self.expect("<")?;
                let result = Box::new(self.idl_type()?);
                self.expect(">")?;
                TypeKind::Promise(result)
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
        let mut idl_type = self.distinguishable_type()?;
        idl_type.span.start = start;
        idl_type.extended_attributes = extended_attributes;
        Ok(idl_type)
    }

    // https://webidl.spec.whatwg.org/#prod-DistinguishableType
    fn distinguishable_type(&mut self) -> Result<Type, ParseError> {
        let start = self.token.start;
        let kind = match self.token.text {
            "any" | "Promise" => return Err(self.error("expected a distinguishable type")),
            "record" => self.record_type()?,
            "sequence" | "async_sequence" | "FrozenArray" | "ObservableArray" => {
                let name = self.advance()?;
                self.expect("<")?;
                let element = Box::new(self.type_with_extended_attributes()?);
                self.expect(">")?;
                match name {
                    "sequence" => TypeKind::Sequence(element),
                    "async_sequence" => TypeKind::AsyncSequence(element),
                    "FrozenArray" => TypeKind::FrozenArray(element),
                    "ObservableArray" => TypeKind::ObservableArray(element),
                    _ => unreachable!(),
                }
            }
            _ if self.token.kind == Kind::NamedType => TypeKind::Named(TypeName::parse(self.advance()?)),
            _ => TypeKind::Named(self.primitive_type_or_identifier()?),
        };
        let nullable = self.consume("?")?;
        Ok(self.type_from(start, kind, nullable))
    }

    // https://webidl.spec.whatwg.org/#prod-RecordType
    fn record_type(&mut self) -> Result<TypeKind, ParseError> {
        self.advance()?;
        self.expect("<")?;
        let key = TypeName::parse(self.token.text);
        if !key.is_string() {
            return Err(self.error("expected ByteString, DOMString or USVString for the record key"));
        }
        let start = self.token.start;
        self.advance()?;
        let key = self.type_from(start, TypeKind::Named(key), false);
        self.expect(",")?;
        let value = self.type_with_extended_attributes()?;
        self.expect(">")?;
        Ok(TypeKind::Record(Box::new([key, value])))
    }

    // https://webidl.spec.whatwg.org/#prod-ConstType
    pub(super) fn const_type(&mut self) -> Result<Type, ParseError> {
        let start = self.token.start;
        let name = self.primitive_type_or_identifier()?;
        Ok(self.type_from(start, TypeKind::Named(name), false))
    }

    fn primitive_type_or_identifier(&mut self) -> Result<TypeName, ParseError> {
        use TypeName::*;
        if self.consume("unrestricted")? {
            if self.consume("float")? {
                return Ok(UnrestrictedFloat);
            }
            self.expect("double")?;
            return Ok(UnrestrictedDouble);
        }
        let unsigned = self.consume("unsigned")?;
        if self.consume("short")? {
            Ok(if unsigned { UnsignedShort } else { Short })
        } else if self.consume("long")? {
            Ok(match (unsigned, self.consume("long")?) {
                (false, false) => Long,
                (false, true) => LongLong,
                (true, false) => UnsignedLong,
                (true, true) => UnsignedLongLong,
            })
        } else if unsigned {
            Err(self.error("expected short or long after unsigned"))
        } else if self.token.kind == Kind::PrimitiveType {
            Ok(TypeName::parse(self.advance()?))
        } else {
            self.identifier().map(Identifier)
        }
    }
}
