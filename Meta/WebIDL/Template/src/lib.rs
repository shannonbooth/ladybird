/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![forbid(unsafe_code)]

//! Compile the layout of a WebIDL binding template once when building the generator.

use proc_macro::TokenStream;
use proc_macro2::{Ident, Span, TokenStream as Tokens};
use quote::quote;
use syn::LitStr;
use syn::parse::{ParseStream, Parser};

/// Use `rust!(out, "...")` to append directly to an existing source buffer.
/// Interpolate `$name` inside a line, indent a block on a line of its own, and spell a literal dollar sign as `$$`.
#[proc_macro]
pub fn rust(input: TokenStream) -> TokenStream {
    let parse = |input: ParseStream| {
        let target = if input.peek(syn::Ident) {
            let name = input.parse::<Ident>()?;
            input.parse::<syn::Token![,]>()?;
            Some(name)
        } else {
            None
        };
        expand(&input.parse::<LitStr>()?, target)
    };
    parse.parse(input).unwrap_or_else(syn::Error::into_compile_error).into()
}

fn expand(literal: &LitStr, target: Option<Ident>) -> syn::Result<Tokens> {
    let template = literal.value();
    let lines = template
        .trim_end()
        .lines()
        .map(str::trim_end)
        .skip_while(|line| line.is_empty());
    let margin = lines
        .clone()
        .filter(|line| !line.is_empty())
        .map(|line| line.len() - line.trim_start_matches(' ').len())
        .min()
        .unwrap_or(0);
    let standalone = target.is_none();
    let source = target.unwrap_or_else(|| Ident::new("source", Span::mixed_site()));
    let mut output = Tokens::new();
    for text in lines {
        let body = text.trim_start_matches(' ');
        if body.starts_with('\t') {
            return Err(syn::Error::new(literal.span(), "indent Rust templates with spaces"));
        }
        let indent = (text.len() - body.len()).saturating_sub(margin);
        if let Some(name) = body.strip_prefix('$')
            && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
            && let Ok(variable) = syn::parse_str::<Ident>(name)
        {
            output.extend(quote! { #source.block(#indent, &#variable); });
            continue;
        }

        let mut rest = body;
        let mut contents = Tokens::new();
        while let Some((before, after)) = rest.split_once('$') {
            if let Some(suffix) = after.strip_prefix('$') {
                contents.extend(quote! { #source.text(#before); #source.text("$"); });
                rest = suffix;
                continue;
            }

            let length = after
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(after.len());
            let (name, suffix) = after.split_at(length);
            let variable = syn::parse_str::<Ident>(name)
                .map_err(|_| syn::Error::new(literal.span(), "expected $name or $$ in Rust template"))?;
            contents.extend(quote! { #source.text(#before); #source.insert(&#variable); });
            rest = suffix;
        }
        if body.is_empty() {
            output.extend(quote! { #source.newline(); });
        } else {
            output.extend(quote! {
                #source.indent(#indent);
                #contents
                #source.text(#rest);
                #source.newline();
            });
        }
    }
    if !standalone {
        return Ok(quote! {{ #output }});
    }
    Ok(quote! {{
        let mut #source = crate::emit::Source::default();
        #output
        #source
    }})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_invalid_placeholders() {
        for template in ["$", "$123", "$let", "let $ = foo();"] {
            assert!(expand(&LitStr::new(template, Span::call_site()), None).is_err());
        }
    }

    #[test]
    fn rejects_tab_indent() {
        assert!(expand(&LitStr::new("\tlet a = 1;", Span::call_site()), None).is_err());
    }
}
