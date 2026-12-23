/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::emit::{Expr, Source, rust};
use crate::syntax::{Type, TypeKind};
use crate::types::{TypeMapper, UseSite};

pub fn to_js(mapper: &TypeMapper<'_, '_>, ty: &Type, value: &Expr) -> Result<Source, String> {
    let ty = mapper.model.resolve_type(ty);
    mapper.rust_type(&ty, UseSite::Result)?;
    if ty.nullable {
        let mut inner = ty;
        inner.nullable = false;
        let conversion = to_js(mapper, &inner, &Expr::new("value"))?;
        return Ok(rust! {r#"
            // https://webidl.spec.whatwg.org/#nullable-to-js
            match $value {
                // 1. If the IDL nullable type T? value is null, then the JavaScript value is null.
                None => Ok(libjs_rust::api::Value::NULL),
                // 2. Otherwise, the JavaScript value is the result of converting the IDL nullable type value to the inner IDL type T.
                Some(value) => {
                    $conversion
                }
            }
        "#});
    }

    match &ty.kind {
        TypeKind::Union(members) if matches!(members.as_slice(), [a, b] if a.is_named("undefined") || b.is_named("undefined")) =>
        {
            let other = if members[0].is_named("undefined") {
                &members[1]
            } else {
                &members[0]
            };
            let conversion = to_js(mapper, other, &Expr::new("value"))?;
            Ok(rust! {r#"
                match $value {
                    None => Ok(libjs_rust::api::Value::UNDEFINED),
                    Some(value) => {
                        $conversion
                    }
                }
            "#})
        }
        TypeKind::Parameterized { name, parameters } if matches!(name.as_str(), "sequence" | "FrozenArray") => {
            let element = &parameters[0];
            let array = if mapper.holds_cells(element) {
                let conversion = match &element.kind {
                    TypeKind::Named(name)
                        if mapper.model.dictionaries.contains_key(name.as_str())
                            && mapper.dictionary_borrows_vm(name) =>
                    {
                        if element.nullable {
                            return Err("unsupported nullable dictionary in rooted sequence".to_owned());
                        }
                        rust!("conversions::ToJs::to_js(element, cx)")
                    }
                    _ => to_js(mapper, element, &Expr::new("ToOwned::to_owned(element)"))?,
                };
                rust! {r#"
                    conversions::rooted_sequence_to_js(cx, $value, |element| {
                        $conversion
                    })
                "#}
            } else {
                let conversion = to_js(mapper, element, &Expr::new("element"))?;
                rust! {r#"
                    conversions::sequence_to_js(cx, $value, |element| {
                        $conversion
                    })
                "#}
            };
            if name == "FrozenArray" {
                Ok(rust! {r#"
                    conversions::frozen_array_to_js(cx, {
                        $array
                    })
                "#})
            } else {
                Ok(array)
            }
        }
        TypeKind::Parameterized { name, parameters } if name == "record" => {
            let item = &parameters[1];
            if mapper.holds_cells(item) {
                return Err("cannot convert a record containing unrooted cells to JavaScript".to_owned());
            }
            let conversion = to_js(mapper, item, &Expr::new("item"))?;
            Ok(rust! {r#"
                conversions::record_to_js(cx, $value, |item| {
                    $conversion
                })
            "#})
        }
        TypeKind::Named(name) if name == "WindowProxy" => Ok(rust!("Ok(conversions::window_proxy_to_js(cx, $value))")),
        TypeKind::Named(name)
            if mapper.model.dictionaries.contains_key(name.as_str()) && mapper.dictionary_borrows_vm(name) =>
        {
            Ok(rust!("conversions::ToJs::to_js(&$value, cx)"))
        }
        _ => Ok(rust!("conversions::ToJs::to_js($value, cx)")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};
    use crate::syntax::MemberKind;

    #[test]
    fn nullable_elements_keep_the_sequence_rooted() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: "interface Item {}; interface Source { FrozenArray<Item?> items(); };".to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let MemberKind::Operation { return_type, .. } = &model.interfaces["Source"].members[0].member.kind else {
            panic!()
        };
        let source = to_js(&mapper, return_type, &Expr::new("result")).unwrap().into_string();
        assert!(source.contains("conversions::frozen_array_to_js(cx,"));
        assert!(source.contains("conversions::rooted_sequence_to_js(cx, result,"));
        assert!(source.contains("match ToOwned::to_owned(element)"));
        assert!(source.contains("None => Ok(libjs_rust::api::Value::NULL)"));
    }
}
