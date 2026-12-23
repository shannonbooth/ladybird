/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::ParseError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Kind {
    Identifier,
    String,
    Number,
    Punctuation,
    End,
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
            self.skip_while(|byte| byte.is_ascii_whitespace());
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
        let kind = match self.rest().as_bytes().first() {
            None => Kind::End,
            Some(b'"') => {
                self.offset += 1;
                let Some(length) = self.rest().find('"') else {
                    return Err(ParseError::new(start, "unterminated string"));
                };
                self.offset += length + 1;
                Kind::String
            }
            Some(b'.') if self.consume("...") => Kind::Punctuation,
            Some(b'-') if self.consume("-Infinity") => Kind::Number,
            Some(b'-' | b'.' | b'0'..=b'9') => {
                self.number()?;
                Kind::Number
            }
            Some(b'_' | b'a'..=b'z' | b'A'..=b'Z') => {
                self.consume("_");
                if !self.rest().as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
                    return Err(ParseError::new(start, "expected identifier after '_'"));
                }
                self.skip_while(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
                Kind::Identifier
            }
            Some(byte) if b"()[]{}<>:,;=?*/".contains(byte) => {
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
        let integral = digits != self.offset;
        if self.consume(".") {
            let fraction = self.offset;
            self.skip_while(|byte| byte.is_ascii_digit());
            if !integral && fraction == self.offset {
                return Err(ParseError::new(start, "expected number"));
            }
        } else if !integral {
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
        }
        Ok(())
    }
}
