/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::emit::{Expr, Ident, Source, rust};
use crate::syntax::{Type, TypeKind};
use crate::types::TypeMapper;

// A record and a sequence can both use Vec, and both null and undefined can be represented by None.
fn uses_to_js(mapper: &TypeMapper<'_, '_>, ty: &Type) -> bool {
    match &ty.kind {
        TypeKind::Named(name) => {
            !mapper.model.dictionaries.contains_key(name.as_str()) || !mapper.dictionary_borrows_vm(name)
        }
        TypeKind::Union(_) => ty.member_or_undefined().is_none(),
        TypeKind::Parameterized { name, parameters } if name == "sequence" => uses_to_js(mapper, &parameters[0]),
        TypeKind::Parameterized { name, .. } => !matches!(name.as_str(), "FrozenArray" | "record"),
    }
}

pub fn to_js(mapper: &TypeMapper<'_, '_>, ty: &Type, value: &Expr) -> Result<Source, String> {
    let ty = mapper.model.resolve_type(ty);
    if uses_to_js(mapper, &ty) {
        return Ok(rust!("$value.to_js(cx)"));
    }
    if ty.nullable {
        let mut inner = ty;
        inner.nullable = false;
        let conversion = to_js(mapper, &inner, &Expr::new("value"))?;
        return Ok(rust! {r#"
            $value.map(|value| {
                $conversion
            }).transpose()?.to_js(cx)
        "#});
    }

    if let Some(other) = ty.member_or_undefined() {
        if uses_to_js(mapper, other) {
            return Ok(rust!("conversions::MaybeUndefined($value).to_js(cx)"));
        }
        let conversion = to_js(mapper, other, &Expr::new("value"))?;
        return Ok(rust! {r#"
            conversions::MaybeUndefined($value.map(|value| {
                $conversion
            }).transpose()?).to_js(cx)
        "#});
    }

    match &ty.kind {
        TypeKind::Named(_) | TypeKind::Union(_) => Ok(rust!("$value.to_js(cx)")),
        TypeKind::Parameterized { name, parameters } if name == "record" => {
            let item = &parameters[1];
            let entries = if mapper.holds_cells(item) {
                Expr::new(format!("{value}.values().iter().cloned()"))
            } else if uses_to_js(mapper, item) {
                return Ok(rust!("conversions::Record($value).to_js(cx)"));
            } else {
                value.clone()
            };
            let conversion = to_js(mapper, item, &Expr::new("item"))?;
            Ok(rust! {r#"
                conversions::record_to_js(cx, $entries, |item| {
                    $conversion
                })
            "#})
        }
        TypeKind::Parameterized { name, parameters } => {
            let element = &parameters[0];
            let array = if uses_to_js(mapper, element) {
                rust!("$value.to_js(cx)")
            } else {
                let rooted = mapper.holds_cells(element);
                let function = Ident::new(if rooted {
                    "rooted_sequence_to_js"
                } else {
                    "sequence_to_js"
                });
                let input = Expr::new(if rooted && !matches!(element.kind, TypeKind::Named(_)) {
                    "ToOwned::to_owned(element)"
                } else {
                    "element"
                });
                if rooted && element.nullable && matches!(element.kind, TypeKind::Named(_)) {
                    return Err("unsupported nullable dictionary in rooted sequence".to_owned());
                }
                let conversion = to_js(mapper, element, &input)?;
                rust! {r#"
                    conversions::$function(cx, $value, |element| {
                        $conversion
                    })
                "#}
            };
            if name == "FrozenArray" {
                Ok(rust! {r#"
                    conversions::frozen_array_to_js(cx,
                        $array
                    )
                "#})
            } else {
                Ok(array)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};
    use crate::syntax::MemberKind;

    #[test]
    fn conversion_types_preserve_distinct_javascript_values_with_the_same_storage() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: "interface Source {
                record<ByteString, USVString> headers();
                sequence<USVString> names();
                (DOMString or undefined) stack();
                DOMString? label();
                record<USVString, (USVString or undefined)> groups();
            };"
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let convert = |index: usize| {
            let MemberKind::Operation { return_type, .. } = &model.interfaces["Source"].members[index].member.kind
            else {
                panic!()
            };
            to_js(&mapper, return_type, &Expr::new("result")).unwrap().into_string()
        };
        assert_eq!(convert(0).trim(), "conversions::Record(result).to_js(cx)");
        assert_eq!(convert(1).trim(), "result.to_js(cx)");
        assert_eq!(convert(2).trim(), "conversions::MaybeUndefined(result).to_js(cx)");
        assert_eq!(convert(3).trim(), "result.to_js(cx)");
        assert!(convert(4).contains("conversions::MaybeUndefined(item).to_js(cx)"));
    }

    #[test]
    fn nullable_elements_keep_the_sequence_rooted() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: "[ImplementedIn=Rust] interface Item {}; interface Source { FrozenArray<Item?> items(); };"
                .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let MemberKind::Operation { return_type, .. } = &model.interfaces["Source"].members[0].member.kind else {
            panic!()
        };
        let source = to_js(&mapper, return_type, &Expr::new("result")).unwrap().into_string();
        assert!(source.contains("conversions::frozen_array_to_js(cx,"));
        assert!(source.contains("result.to_js(cx)"));
        assert!(!source.contains("cx, {"));
        assert!(!source.contains("sequence_to_js("));
    }
}
