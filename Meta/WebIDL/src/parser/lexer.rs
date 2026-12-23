/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::ParseError;
use crate::syntax::TYPED_ARRAY_TYPES;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Kind {
    Identifier,
    ArgumentNameKeyword,
    PrimitiveType,
    NamedType,
    Keyword,
    String,
    Number,
    Punctuation,
    End,
}

impl Kind {
    fn word(text: &str) -> Self {
        match text {
            "attribute" | "callback" | "const" | "constructor" | "deleter" | "dictionary" | "enum" | "getter"
            | "includes" | "inherit" | "interface" | "iterable" | "maplike" | "mixin" | "namespace" | "partial"
            | "readonly" | "required" | "setlike" | "setter" | "static" | "stringifier" | "typedef"
            | "unrestricted" => Self::ArgumentNameKeyword,
            "bigint" | "boolean" | "byte" | "double" | "float" | "long" | "octet" | "short" | "unsigned" => {
                Self::PrimitiveType
            }
            "ByteString" | "DOMString" | "USVString" | "object" | "symbol" | "undefined" | "ArrayBuffer"
            | "SharedArrayBuffer" | "DataView" => Self::NamedType,
            _ if TYPED_ARRAY_TYPES.contains(&text) => Self::NamedType,
            "FrozenArray" | "-Infinity" | "Infinity" | "NaN" | "ObservableArray" | "Promise" | "any"
            | "async_iterable" | "async_sequence" | "false" | "null" | "optional" | "or" | "record" | "sequence"
            | "true" => Self::Keyword,
            _ => Self::Identifier,
        }
    }

    pub fn is_word(self) -> bool {
        matches!(
            self,
            Self::Identifier | Self::ArgumentNameKeyword | Self::PrimitiveType | Self::NamedType | Self::Keyword
        )
    }
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Token<'a> {
    pub kind: Kind,
    pub text: &'a str,
    pub start: usize,
}

pub(super) struct Lexer<'a> {
    input: &'a str,
    offset: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(input: &'a str) -> Self {
        Self { input, offset: 0 }
    }

    fn rest(&self) -> &'a str {
        &self.input[self.offset..]
    }

    fn consume(&mut self, text: &str) -> bool {
        if self.rest().starts_with(text) {
            self.offset += text.len();
            true
        } else {
            false
        }
    }

    fn skip_while(&mut self, predicate: impl Fn(u8) -> bool) {
        while let Some(&byte) = self.input.as_bytes().get(self.offset) {
            if !predicate(byte) {
                break;
            }
            self.offset += 1;
        }
    }

    fn skip_trivia(&mut self) -> Result<(), ParseError> {
        loop {
            self.skip_while(|byte| matches!(byte, b' ' | b'\t' | b'\n' | b'\r'));
            if self.consume("//") {
                self.offset += self.rest().find(['\n', '\r']).unwrap_or(self.rest().len());
            } else if self.consume("/*") {
                let Some(length) = self.rest().find("*/") else {
                    return Err(ParseError::new(self.offset - 2, "unterminated block comment"));
                };
                self.offset += length + 2;
            } else {
                return Ok(());
            }
        }
    }

    pub fn next(&mut self) -> Result<Token<'a>, ParseError> {
        self.skip_trivia()?;
        let start = self.offset;
        let kind = match self.rest().as_bytes() {
            [] => Kind::End,
            [b'"', ..] => {
                self.offset += 1;
                let Some(length) = self.rest().find('"') else {
                    return Err(ParseError::new(start, "unterminated string"));
                };
                self.offset += length + 1;
                Kind::String
            }
            [b'_' | b'-', b'a'..=b'z' | b'A'..=b'Z', ..] | [b'a'..=b'z' | b'A'..=b'Z', ..] => {
                self.skip_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
                Kind::word(&self.input[start..self.offset])
            }
            [b'.', ..] if self.consume("...") => Kind::Punctuation,
            [b'-' | b'.' | b'0'..=b'9', ..] => {
                self.number()?;
                Kind::Number
            }
            [byte, ..] if b"()[]{}<>:,;=?*/".contains(byte) => {
                self.offset += 1;
                Kind::Punctuation
            }
            _ => return Err(ParseError::new(start, "unexpected character")),
        };
        Ok(Token {
            kind,
            text: &self.input[start..self.offset],
            start,
        })
    }

    fn number(&mut self) -> Result<(), ParseError> {
        let start = self.offset;
        self.consume("-");
        if self.consume("0x") || self.consume("0X") {
            let digits = self.offset;
            self.skip_while(|byte| byte.is_ascii_hexdigit());
            if digits == self.offset {
                return Err(ParseError::new(start, "expected hexadecimal digits"));
            }
            return Ok(());
        }
        let digits = self.offset;
        self.skip_while(|byte| byte.is_ascii_digit());
        let integral = &self.input[digits..self.offset];
        let decimal_point = self.consume(".");
        if decimal_point {
            let fraction = self.offset;
            self.skip_while(|byte| byte.is_ascii_digit());
            if integral.is_empty() && fraction == self.offset {
                return Err(ParseError::new(start, "expected number"));
            }
        } else if integral.is_empty() {
            return Err(ParseError::new(start, "expected number"));
        }

        if self.consume("e") || self.consume("E") {
            if !self.consume("+") {
                self.consume("-");
            }
            let exponent = self.offset;
            self.skip_while(|byte| byte.is_ascii_digit());
            if self.offset == exponent {
                return Err(ParseError::new(start, "expected exponent digits"));
            }
        } else if !decimal_point && integral.starts_with('0') && integral.contains(['8', '9']) {
            return Err(ParseError::new(start, "invalid octal integer"));
        }
        Ok(())
    }
}
