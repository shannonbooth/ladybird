/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::OnceCell;
use std::fmt::{self, Write};

const MAX_WIDTH: usize = 120;

#[derive(Clone, Debug, Default)]
pub struct Source {
    lines: Vec<Line>,
    rendered: OnceCell<String>,
}

impl Source {
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn as_str(&self) -> &str {
        self.rendered.get_or_init(|| render(&self.lines))
    }

    pub fn into_string(self) -> String {
        self.rendered.into_inner().unwrap_or_else(|| render(&self.lines))
    }

    pub fn append(&mut self, source: &Self) {
        self.block(0, source);
    }

    pub(crate) fn chain(&mut self, continuation: &Self) {
        let indent = if self.lines.len() == 1 { 4 } else { 0 };
        self.block(indent, continuation);
    }

    pub(crate) fn line(&mut self, indent: usize) -> &mut Line {
        self.rendered.take();
        self.lines.push(Line {
            indent,
            continuation: false,
            parts: Vec::new(),
        });
        self.lines.last_mut().unwrap()
    }

    pub(crate) fn continuation(&mut self, indent: usize) -> &mut Line {
        let line = self.line(indent);
        line.continuation = true;
        line
    }

    pub(crate) fn block(&mut self, indent: usize, block: &impl Block) {
        self.rendered.take();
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
        source.lines.extend(self.lines.iter().cloned().map(|mut line| {
            line.indent += indent;
            line
        }));
    }
}

impl Block for &Source {
    fn insert_into(&self, source: &mut Source, indent: usize) {
        (*self).insert_into(source, indent);
    }
}

impl<T: Inline> Block for T {
    fn insert_into(&self, source: &mut Source, indent: usize) {
        source.line(indent).insert(self);
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Line {
    indent: usize,
    continuation: bool,
    parts: Vec<Part>,
}

#[derive(Clone, Debug)]
enum Part {
    Text(String),
    Arguments(Arguments),
}

impl Line {
    pub(crate) fn text(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(Part::Text(previous)) = self.parts.last_mut() {
            previous.push_str(text);
        } else {
            self.parts.push(Part::Text(text.to_owned()));
        }
    }

    pub(crate) fn insert(&mut self, fragment: &impl Inline) {
        fragment.write_to(self);
    }
}

// NB: Nesting a block in another template changes the space available for its argument lists.
fn render(lines: &[Line]) -> String {
    let mut output = String::new();
    let mut chain_indent = None;
    for line in lines {
        if !line.continuation {
            chain_indent = None;
        }
        if line.parts.is_empty() {
            output.push('\n');
            continue;
        }
        let column = chain_indent.unwrap_or(line.indent);
        let indent = " ".repeat(column);
        output.push_str(&indent);
        let width = line.parts.iter().fold(column, |width, part| {
            width
                + match part {
                    Part::Text(text) => text.chars().count(),
                    Part::Arguments(args) => args.width(),
                }
        });
        for part in &line.parts {
            match part {
                Part::Text(text) => output.push_str(text),
                Part::Arguments(args) => {
                    let wrap = width > MAX_WIDTH && !args.0.is_empty();
                    args.write_to(&mut output, &indent, wrap);
                    if wrap {
                        // NB: After a multiline call the rest of the chain aligns with its closing parenthesis.
                        chain_indent = Some(column);
                    }
                }
            }
        }
        output.push('\n');
    }
    output
}

pub(crate) trait Inline {
    fn write_to(&self, line: &mut Line);
}

impl<T: Inline> Inline for &T {
    fn write_to(&self, line: &mut Line) {
        (*self).write_to(line);
    }
}

fn is_ident(text: &str) -> bool {
    let text = text.strip_prefix("r#").unwrap_or(text);
    text != "_"
        && text.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && text.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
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
            fn write_to(&self, line: &mut Line) {
                line.text(&self.0);
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

fragment!(Ident, is_ident);
fragment!(Path, |text: &str| text.split("::").all(is_ident));
fragment!(Type, |text: &str| !text.is_empty() && !text.contains(['\n', '\r']));
fragment!(Expr, |text: &str| !text.is_empty() && !text.contains(['\n', '\r']));

pub struct Literal<'a>(pub &'a str);

impl Inline for Literal<'_> {
    fn write_to(&self, line: &mut Line) {
        line.text(&format!("{:?}", self.0));
    }
}

impl Inline for usize {
    fn write_to(&self, line: &mut Line) {
        line.text(&self.to_string());
    }
}

#[derive(Clone, Debug)]
enum Argument {
    Expression(Expr),
    Struct { head: Expr, fields: Vec<(Ident, Expr)> },
}

#[derive(Clone, Debug)]
pub struct Arguments(Vec<Argument>);

impl Arguments {
    pub fn new(arguments: impl IntoIterator<Item = Expr>) -> Self {
        Self(arguments.into_iter().map(Argument::Expression).collect())
    }

    pub fn push_struct(&mut self, head: Expr, fields: impl IntoIterator<Item = (Ident, Expr)>) {
        self.0.push(Argument::Struct {
            head,
            fields: fields.into_iter().collect(),
        });
    }

    pub fn inline(&self) -> String {
        let mut output = String::with_capacity(self.width());
        self.write_to(&mut output, "", false);
        output
    }

    fn width(&self) -> usize {
        let mut width = 2 + 2 * self.0.len().saturating_sub(1);
        for arg in &self.0 {
            match arg {
                Argument::Expression(expr) => width += expr.as_str().chars().count(),
                Argument::Struct { .. } => return MAX_WIDTH + 1,
            }
        }
        width
    }

    fn write_to(&self, output: &mut String, indent: &str, wrap: bool) {
        output.push('(');
        if wrap && !self.0.is_empty() {
            output.push('\n');
            for arg in &self.0 {
                match arg {
                    Argument::Expression(expr) => writeln!(output, "{indent}    {expr},").unwrap(),
                    Argument::Struct { head, fields } => {
                        writeln!(output, "{indent}    {head} {{").unwrap();
                        for (name, value) in fields {
                            writeln!(output, "{indent}        {name}: {value},").unwrap();
                        }
                        writeln!(output, "{indent}    }},").unwrap();
                    }
                }
            }
            output.push_str(indent);
        } else {
            for (index, arg) in self.0.iter().enumerate() {
                if index > 0 {
                    output.push_str(", ");
                }
                match arg {
                    Argument::Expression(expr) => output.push_str(expr.as_str()),
                    Argument::Struct { head, fields } => {
                        write!(output, "{head} {{ ").unwrap();
                        for (index, (name, value)) in fields.iter().enumerate() {
                            if index > 0 {
                                output.push_str(", ");
                            }
                            write!(output, "{name}: {value}").unwrap();
                        }
                        output.push_str(" }");
                    }
                }
            }
        }
        output.push(')');
    }
}

impl Inline for Arguments {
    fn write_to(&self, line: &mut Line) {
        line.parts.push(Part::Arguments(self.clone()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::rust;

    #[test]
    fn chains_align_with_wrapped_calls_but_not_unrelated_lines() {
        let value = "x".repeat(108);
        let args = Arguments::new([Expr::new(&value)]);
        let mut call = rust!("invoke$args");
        call.chain(&rust! {r#"
            .first()
            .second()?;
        "#});
        assert_eq!(
            call.as_str(),
            format!("invoke({value})\n    .first()\n    .second()?;\n")
        );
        let nested = rust! {r#"
            fn example() {
                if condition {
                    $call
                    let next = object
                        .method();
                }
            }
        "#};
        assert_eq!(
            nested.as_str(),
            format!(
                r#"fn example() {{
    if condition {{
        invoke(
            {value},
        )
        .first()
        .second()?;
        let next = object
            .method();
    }}
}}
"#
            )
        );
    }

    #[test]
    fn chains_align_with_the_end_of_a_closure() {
        let mut invocation = rust! {r#"
            invoke(|| {
                work()
            })
        "#};
        invocation.chain(&rust!(".finish()?;"));
        assert_eq!(invocation.as_str(), "invoke(|| {\n    work()\n})\n.finish()?;\n");
    }

    #[test]
    fn struct_arguments_wrap_in_calls_and_can_be_inlined_in_expressions() {
        let mut args = Arguments::new([Expr::new("value")]);
        args.push_struct(
            Expr::new("&Options"),
            [
                (Ident::new("allow_shared"), Expr::new("true")),
                (Ident::new("allow_resizable"), Expr::new("false")),
            ],
        );
        let call = rust! {r#"
            fn example() {
                convert$args?;
            }
        "#};
        assert_eq!(
            call.as_str(),
            r#"fn example() {
    convert(
        value,
        &Options {
            allow_shared: true,
            allow_resizable: false,
        },
    )?;
}
"#
        );
        assert_eq!(
            args.inline(),
            "(value, &Options { allow_shared: true, allow_resizable: false })"
        );
    }
}
