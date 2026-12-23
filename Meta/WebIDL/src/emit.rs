/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub mod argument;
pub mod declarations;
pub mod interface;
pub mod member;
pub mod overload;
mod source;

pub use source::{Arguments, Expr, Ident, Literal, Path, Source, Type};
pub use webidl_template::rust;

#[derive(Clone, Copy)]
pub enum Return {
    Branded,
    Nullable,
    Convert,
    Value,
    Undefined,
}

pub fn native_call(method: &Path, arguments: &[Expr], result: Return) -> (Source, Source) {
    let arguments = Arguments::new(
        [Expr::new("&implementation"), Expr::new("cx")]
            .into_iter()
            .chain(arguments.iter().cloned()),
    );
    let completion = match result {
        Return::Branded => rust!("Ok(cx.return_value(result))"),
        Return::Nullable => rust! {r#"
            match result {
                Some(value) => value.to_js(cx),
                None => Ok(Value::NULL),
            }
        "#},
        Return::Convert => rust!("result.to_js(cx)"),
        Return::Value => rust!("Ok(result)"),
        Return::Undefined => {
            let call = rust! {r#"
                $method$arguments
                    .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
            "#};
            return (call, rust!("Ok(Value::UNDEFINED)"));
        }
    };
    let call = rust! {r#"
        let result = $method$arguments
            .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
    "#};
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
            &Path::new("Implementation::encode"),
            &[Expr::new("input")],
            Return::Convert,
        );
        call.append(&completion);
        assert_eq!(
            call.as_str(),
            r#"let result = Implementation::encode(&implementation, cx, input)
    .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
result.to_js(cx)
"#
        );
        let (mut call, completion) =
            native_call(&Path::new("Implementation::stop_propagation"), &[], Return::Undefined);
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
