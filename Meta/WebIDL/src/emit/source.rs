/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::names::is_ident;
use std::fmt::{self, Write};

#[derive(Clone, Debug, Default)]
pub struct Source(String);

impl Source {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn into_string(self) -> String {
        self.0
    }

    pub fn append(&mut self, source: &Self) {
        self.0.push_str(&source.0);
    }

    pub(crate) fn chain(&mut self, continuation: &Self) {
        self.block(4, continuation);
    }

    pub(crate) fn newline(&mut self) {
        self.0.push('\n');
    }

    pub(crate) fn indent(&mut self, indent: usize) {
        self.0.extend(std::iter::repeat_n(' ', indent));
    }

    pub(crate) fn text(&mut self, text: &str) {
        self.0.push_str(text);
    }

    pub(crate) fn insert(&mut self, fragment: &impl Inline) {
        fragment.write_to(&mut self.0);
    }

    pub(crate) fn block(&mut self, indent: usize, block: &impl Block) {
        block.insert_into(self, indent);
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

pub(crate) trait Block {
    fn insert_into(&self, source: &mut Source, indent: usize);
}

impl Block for Source {
    fn insert_into(&self, source: &mut Source, indent: usize) {
        for line in self.0.lines() {
            if !line.is_empty() {
                source.indent(indent);
                source.text(line);
            }
            source.newline();
        }
    }
}

impl Block for &Source {
    fn insert_into(&self, source: &mut Source, indent: usize) {
        (*self).insert_into(source, indent);
    }
}

impl<T: Inline> Block for T {
    fn insert_into(&self, source: &mut Source, indent: usize) {
        source.indent(indent);
        source.insert(self);
        source.newline();
    }
}

pub(crate) trait Inline {
    fn inline(&self) -> String {
        let mut output = String::new();
        self.write_to(&mut output);
        output
    }

    fn write_to(&self, line: &mut String);
}

impl<T: Inline> Inline for &T {
    fn write_to(&self, line: &mut String) {
        (*self).write_to(line);
    }
}

macro_rules! fragment {
    ($name:ident, $validate:expr) => {
        #[derive(Clone, Debug, Eq, PartialEq)]
        pub struct $name(String);

        impl $name {
            pub fn new(text: impl Into<String>) -> Self {
                let text = text.into();
                assert!($validate(&text), "invalid {}: {text:?}", stringify!($name));
                Self(text)
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl Inline for $name {
            fn write_to(&self, line: &mut String) {
                if self.0.contains('\n') {
                    let prefix = line.rsplit('\n').next().unwrap();
                    let indent = prefix.len() - prefix.trim_start().len();
                    line.push_str(&self.0.replace('\n', &format!("\n{}", " ".repeat(indent))));
                } else {
                    line.push_str(&self.0);
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

fragment!(Ident, is_ident);
fragment!(Path, |text: &str| text.split("::").all(is_ident));
fragment!(Type, |text: &str| !text.is_empty() && !text.contains(['\n', '\r']));
fragment!(Expr, |text: &str| !text.is_empty() && !text.contains('\r'));

impl Expr {
    pub fn string_literal(value: &str) -> Self {
        Self::new(Literal(value).inline())
    }
}

pub struct Literal<'a>(pub &'a str);

impl Inline for Literal<'_> {
    fn write_to(&self, line: &mut String) {
        write!(line, "{:?}", self.0).unwrap();
    }
}

impl Inline for bool {
    fn write_to(&self, line: &mut String) {
        line.push_str(if *self { "true" } else { "false" });
    }
}

impl<T: Inline> Inline for Option<T> {
    fn write_to(&self, line: &mut String) {
        if let Some(value) = self {
            line.push_str("Some(");
            value.write_to(line);
            line.push(')');
        } else {
            line.push_str("None");
        }
    }
}

impl Inline for usize {
    fn write_to(&self, line: &mut String) {
        write!(line, "{self}").unwrap();
    }
}

#[derive(Clone, Debug)]
pub struct Arguments(Vec<Expr>);

impl Arguments {
    pub fn new(arguments: impl IntoIterator<Item = Expr>) -> Self {
        Self(arguments.into_iter().collect())
    }
}

impl Inline for Arguments {
    fn write_to(&self, line: &mut String) {
        line.push('(');
        for (index, arg) in self.0.iter().enumerate() {
            if index != 0 {
                line.push_str(", ");
            }
            write!(line, "{arg}").unwrap();
        }
        line.push(')');
    }
}
