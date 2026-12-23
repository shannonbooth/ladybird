/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::to_js;
use crate::emit::{Expr, Ident, Source, Type, rust};
use crate::syntax::Type as IdlType;
use crate::types::{RustType, TypeMapper, UseSite};

pub fn union_to_js(mapper: &TypeMapper<'_, '_>, ty: &IdlType) -> Result<Source, String> {
    let RustType::Definition { path, borrows_vm } = mapper.rust_type(ty, UseSite::Conversion)? else {
        return Err("expected a union with its own enum".to_owned());
    };
    let path = Type::new(if borrows_vm { format!("{path}<'_>") } else { path });
    let mut arms = Source::default();
    if mapper.classify_union(ty)?.nullable {
        arms.append(&rust!("Self::Null => Ok(Value::NULL),"));
    }
    for member in mapper.union_members(ty) {
        if member.is_named("undefined") {
            arms.append(&rust!("Self::Undefined => Ok(Value::UNDEFINED),"));
            continue;
        }
        let variant = Ident::new(mapper.union_variant(&member)?);
        let conversion = if member.is_frozen_array() {
            rust!("value.to_js(cx)")
        } else {
            to_js(mapper, &member, &Expr::new("value"))?
        };
        arms.append(&rust! {r#"
            Self::$variant(value) => {
                $conversion
            }
        "#});
    }

    Ok(rust! {r#"
        impl conversions::ToJs for $path {
            // https://webidl.spec.whatwg.org/#union-to-js
            fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
                match self {
                    $arms
                }
            }
        }
    "#})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};
    use crate::syntax::DeclarationKind;

    #[test]
    fn restores_null_undefined_and_the_original_frozen_array() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: "typedef (boolean? or FrozenArray<long> or undefined) Choice;".to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let DeclarationKind::Typedef(ty) = &model.definitions["Choice"].declaration.kind else {
            panic!()
        };
        let source = union_to_js(&TypeMapper::new(&model), ty).unwrap().into_string();
        assert!(source.contains("Self::Null => Ok(Value::NULL)"));
        assert!(source.contains("Self::Undefined => Ok(Value::UNDEFINED)"));
        assert!(source.contains("Self::FrozenArray(value)"));
        assert!(!source.contains("frozen_array_to_js"));
    }

    #[test]
    fn sequences_in_rooted_unions_keep_their_lifetime_through_conversion() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: "typedef (DOMString or sequence<bigint>) Choice;".to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let DeclarationKind::Typedef(ty) = &model.definitions["Choice"].declaration.kind else {
            panic!()
        };
        let source = union_to_js(&TypeMapper::new(&model), ty).unwrap().into_string();
        assert!(source.contains("impl conversions::ToJs for crate::example::fixture::Choice<'_>"));
        assert!(source.contains("Self::Sequence(value)"));
    }

    #[test]
    fn records_keep_their_cells_rooted_during_conversion() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: "typedef (record<DOMString, object> or DOMString) Choice;".to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let DeclarationKind::Typedef(ty) = &model.definitions["Choice"].declaration.kind else {
            panic!()
        };
        let source = union_to_js(&TypeMapper::new(&model), ty).unwrap().into_string();
        assert!(source.contains("conversions::record_to_js(cx, value.values().iter().cloned(),"));
    }

    #[test]
    fn converts_each_specific_type_including_nested_unions() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: "typedef (boolean or (long or sequence<DOMString>)) Choice;".to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let DeclarationKind::Typedef(ty) = &model.definitions["Choice"].declaration.kind else {
            panic!()
        };
        let source = union_to_js(&TypeMapper::new(&model), ty).unwrap().into_string();
        assert_eq!(source.matches("(value) =>").count(), 3);
        assert!(source.contains("Self::Long(value)"));
        assert!(source.contains("value.to_js(cx)"));
    }
}
