/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub mod argument;
pub mod collections;
pub mod declarations;
pub mod event_handlers;
pub mod interface;
pub mod member;
pub mod overload;
pub mod registry;
mod source;

pub use source::{Arguments, Expr, Ident, Literal, Path, Source, Type};
pub use webidl_template::rust;

#[derive(Clone, Copy)]
pub enum Target<'a> {
    Instance(&'a str),
    InstanceInCallerRealm(&'a str),
    LegacyLenientThis { name: &'a str, needs_caller_realm: bool },
    Static(&'a str),
}

impl<'a> Target<'a> {
    pub fn name(self) -> &'a str {
        match self {
            Self::Instance(name)
            | Self::InstanceInCallerRealm(name)
            | Self::LegacyLenientThis { name, .. }
            | Self::Static(name) => name,
        }
    }

    pub fn receiver(self) -> Option<Expr> {
        self.is_instance().then(|| Expr::new("&implementation"))
    }

    pub fn is_instance(self) -> bool {
        !matches!(self, Self::Static(_))
    }
}

pub enum Return {
    Promise,
    CreatesPromise,
    Branded,
    Custom(Source),
    Convert,
    Value,
    Undefined,
}

pub fn native_call(
    receiver: Option<Expr>,
    method: &Path,
    arguments: &[Expr],
    result: Return,
    ce_reactions: bool,
) -> (Source, Source) {
    let promise = matches!(result, Return::CreatesPromise)
        .then(|| Expr::new("crate::bindings::world::StoredPromise::from(promise)"));
    let arguments = Arguments::new(
        receiver
            .into_iter()
            .chain([Expr::new("cx")])
            .chain(promise)
            .chain(arguments.iter().cloned()),
    );
    let mut call = Source::default();
    if matches!(result, Return::CreatesPromise) {
        call.append(&rust!(
            "let promise = crate::bindings::promise::create_promise(cx.vm(), cx.realm());"
        ));
    }
    let discard = matches!(result, Return::CreatesPromise | Return::Undefined);
    let mut invocation = match (ce_reactions, discard) {
        (false, true) => rust!("$method$arguments"),
        (false, false) => rust!("let result = $method$arguments"),
        (true, true) => rust! {r#"
            crate::bindings::with_custom_element_reactions(|| {
                $method$arguments
            })
        "#},
        (true, false) => rust! {r#"
            let result = crate::bindings::with_custom_element_reactions(|| {
                $method$arguments
            })
        "#},
    };
    invocation.chain(&rust!(
        ".map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;"
    ));
    call.append(&invocation);
    let completion = match result {
        Return::CreatesPromise => rust!("promise.to_js(cx)"),
        Return::Promise | Return::Branded => rust!("Ok(cx.return_value(result))"),
        Return::Custom(conversion) => conversion,
        Return::Convert => rust!("result.to_js(cx)"),
        Return::Value => rust!("Ok(result)"),
        Return::Undefined => rust!("Ok(Value::UNDEFINED)"),
    };
    (call, completion)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_blocks_keep_comments_and_blank_lines() {
        let name = Ident::new("r#type");
        let value = Literal("a\"b\\c\n$1");
        let ty = Type::new("&str");
        let body = rust! {r#"
            // This costs $$1.
            let $name: $ty = $value;

            use_value($name);
        "#};
        let empty = Source::default();
        let function = rust! {r#"
            fn example() {
                $empty
                $body
            }
        "#};
        assert_eq!(
            function.as_str(),
            r#"fn example() {
    // This costs $1.
    let r#type: &str = "a\"b\\c\n$1";

    use_value(r#type);
}
"#
        );
    }

    #[test]
    fn macro_locals_do_not_shadow_placeholders() {
        let source = Ident::new("input");
        let line = 12_usize;
        let mut code = rust!("let $source = vm.argument($line);");
        assert_eq!(code.as_str(), "let input = vm.argument(12);\n");
        code.append(&rust!("$$source"));
        assert_eq!(code.into_string(), "let input = vm.argument(12);\n$source\n");
    }

    #[test]
    fn argument_lists_wrap_at_the_final_indentation() {
        let name = "a".repeat(57);
        let other = "b".repeat(56);
        let args = Arguments::new([Expr::new(&name), Expr::new(&other)]);
        let call = rust!("f$args?;");
        assert_eq!(call.as_str(), format!("f({name}, {other})?;\n"));
        let block = rust! {r#"
            fn example() {
                $call
            }
        "#};
        assert_eq!(
            block.as_str(),
            format!("fn example() {{\n    f(\n        {name},\n        {other},\n    )?;\n}}\n")
        );
    }

    #[test]
    fn native_calls_keep_ordinary_rust_signatures() {
        let (mut call, completion) = native_call(
            Target::Instance("encode").receiver(),
            &Path::new("Implementation::encode"),
            &[Expr::new("input")],
            Return::Convert,
            false,
        );
        call.append(&completion);
        assert_eq!(
            call.as_str(),
            r#"let result = Implementation::encode(&implementation, cx, input)
    .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
result.to_js(cx)
"#
        );
        let (mut call, completion) = native_call(
            Target::Instance("stopPropagation").receiver(),
            &Path::new("Implementation::stop_propagation"),
            &[],
            Return::Undefined,
            false,
        );
        call.append(&completion);
        assert_eq!(
            call.as_str(),
            r#"Implementation::stop_propagation(&implementation, cx)
    .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
Ok(Value::UNDEFINED)
"#
        );
    }
}
