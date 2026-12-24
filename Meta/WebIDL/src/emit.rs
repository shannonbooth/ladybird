/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod argument;
mod collections;
pub mod declarations;
mod interface;
mod member;
mod overload;
pub mod registry;
mod source;

use crate::types::Return;
use crate::types::{RustType, TypeMapper};
pub use interface::Bindings;
pub use source::Source;
pub(crate) use source::{Arguments, Expr, Ident, Literal, Path, Type};
pub(crate) use webidl_template::rust;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum HostReceiver {
    Exact,
    Inline,
}

#[derive(Clone, Copy)]
pub enum Target<'a> {
    Instance(&'a str),
    Unforgeable(&'a str),
    Host(&'a str, HostReceiver),
    InstanceInCallerRealm(&'a str),
    LegacyLenientThis { name: &'a str, needs_caller_realm: bool },
    Static(&'a str),
}

impl<'a> Target<'a> {
    pub fn name(self) -> &'a str {
        match self {
            Self::Instance(name)
            | Self::Unforgeable(name)
            | Self::Host(name, _)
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

pub fn native_call(
    mapper: &TypeMapper<'_, '_>,
    receiver: Option<Expr>,
    method: &Path,
    arguments: &[Expr],
    result: Return,
    ce_reactions: bool,
) -> Result<(Source, Source), String> {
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
        rust!(
            call,
            "let promise = crate::bindings::promise::create_promise(cx.vm(), cx.realm());"
        );
    }
    let binding = match result {
        Return::CreatesPromise | Return::Undefined => Expr::new("()"),
        Return::Promise => Expr::new(format!("result: {}", RustType::WorldPromise)),
        Return::FrozenArray(ref native) | Return::Value(ref native, _) => Expr::new(format!("result: {native}")),
    };
    let completion = match result {
        Return::Promise | Return::Value(RustType::WorldValue, _) => rust!("Ok(cx.return_value(result))"),
        Return::CreatesPromise => rust!("promise.to_js(cx)"),
        Return::Undefined => rust!("Ok(Value::UNDEFINED)"),
        Return::FrozenArray(_) => rust!("result.to_js(cx)"),
        Return::Value(RustType::ValueOfOtherWorlds, _) => rust!("Ok(result.into_value_for_script())"),
        Return::Value(RustType::Value, _) => rust!("Ok(result)"),
        Return::Value(_, result_type) if result_type.is_any_or_object() => rust!("Ok(cx.return_value(result))"),
        Return::Value(_, result_type) => declarations::to_js(mapper, &result_type, &Expr::new("result"))?,
    };
    let mut invocation = if ce_reactions {
        rust! {r#"
            let $binding = crate::bindings::with_custom_element_reactions(|| {
                $method$arguments
            })
        "#}
    } else {
        rust!("let $binding = $method$arguments")
    };
    invocation.chain(&rust!(".or_throw(vm)?;"));
    call.append(&invocation);
    Ok((call, completion))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_blocks_keep_comments_and_blank_lines() {
        let name = Ident::new("r#type");
        let value = Literal("a\"b\\c\n$1");
        let rust_type = Type::new("&str");
        let body = rust! {r#"
            // This costs $$1.
            let $name: $rust_type = $value;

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
        rust!(code, "$$source");
        assert_eq!(code.into_string(), "let input = vm.argument(12);\n$source\n");
    }

    #[test]
    fn rustfmt_handles_long_argument_lists() {
        let value = "x".repeat(120);
        let arguments = Arguments::new([Expr::new(&value), Expr::new("&Options { allow_shared: true }")]);
        let call = rust!("f$arguments?;");
        assert_eq!(
            call.as_str(),
            format!("f({value}, &Options {{ allow_shared: true }})?;\n")
        );
    }

    #[test]
    fn native_calls_keep_ordinary_rust_signatures() {
        let modules =
            [
                crate::resolve::Module::fixture("DOM/A.idl", "interface A { DOMString encode(DOMString input); };")
                    .unwrap(),
            ];
        let model = crate::resolve::Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let interface = &model.interfaces["A"];
        let (mut call, completion) = native_call(
            &mapper,
            Target::Instance("encode").receiver(),
            &Path::new("Implementation::encode"),
            &[Expr::new("input")],
            mapper.result(&interface.members[0]).unwrap(),
            false,
        )
        .unwrap();
        call.append(&completion);
        assert_eq!(
            call.as_str(),
            r#"let result: ak::Utf16String = Implementation::encode(&implementation, cx, input)
    .or_throw(vm)?;
result.to_js(cx)
"#
        );
        let (mut call, completion) = native_call(
            &mapper,
            Target::Instance("stopPropagation").receiver(),
            &Path::new("Implementation::stop_propagation"),
            &[],
            Return::Undefined,
            false,
        )
        .unwrap();
        call.append(&completion);
        assert_eq!(
            call.as_str(),
            r#"let () = Implementation::stop_propagation(&implementation, cx)
    .or_throw(vm)?;
Ok(Value::UNDEFINED)
"#
        );
    }
}
