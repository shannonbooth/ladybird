/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::to_js;
use crate::emit::{Expr, Ident, Path, Source, rust};
use crate::syntax::Type;
use crate::types::{RustType, TypeMapper, UseSite};

pub fn union_to_js(mapper: &TypeMapper<'_, '_>, ty: &Type) -> Result<Source, String> {
    let RustType::Definition { path, borrows_vm } = mapper.rust_type(ty, UseSite::Conversion)? else {
        return Err("expected a union with its own enum".to_owned());
    };
    if borrows_vm {
        return Err(format!("cannot consume rooted union {path} in ToJs"));
    }
    let path = Path::new(path);
    let mut arms = Source::default();
    for member in mapper.union_members(ty) {
        let variant = Ident::new(mapper.union_variant(&member)?);
        let conversion = to_js(mapper, &member, &Expr::new("value"))?;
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
    fn converts_each_specific_type_including_nested_unions() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: "typedef (boolean or (WindowProxy or sequence<DOMString>)) Choice;".to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let DeclarationKind::Typedef(ty) = &model.definitions["Choice"].declaration.kind else {
            panic!()
        };
        let source = union_to_js(&TypeMapper::new(&model), ty).unwrap().into_string();
        assert_eq!(source.matches("(value) =>").count(), 3);
        assert!(source.contains("conversions::window_proxy_to_js(cx, value)"));
        assert!(source.contains("conversions::sequence_to_js(cx, value"));
    }
}
