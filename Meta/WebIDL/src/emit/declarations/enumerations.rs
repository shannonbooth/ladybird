/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::emit::{Ident, Literal, Path, Source, rust};
use crate::names::{definition_path, enumeration_variant};
use crate::resolve::Model;
use crate::syntax::DeclarationKind;

pub fn enumeration_conversions(model: &Model<'_>, name: &str, from_js: bool, to_js: bool) -> Result<Source, String> {
    let definition = model
        .definitions
        .get(name)
        .ok_or_else(|| format!("unknown enumeration {name}"))?;
    let DeclarationKind::Enumeration(values) = &definition.declaration.kind else {
        return Err(format!("{name} is not an enumeration"));
    };
    let path = Path::new(definition_path(name, &definition.source.path));
    let name = Literal(name);
    let mut literals = Source::default();
    let mut choices = Source::default();
    let mut variants = Source::default();
    for value in values {
        let variant = Ident::new(enumeration_variant(value)?);
        let literal = Literal(value);
        literals.append(&rust!("$literal,"));
        choices.append(&rust!("Self::$variant,"));
        variants.append(&rust!(
            "Self::$variant => const { &PropertyKey::from_constant_string($literal) },"
        ));
    }

    let mut output = Source::default();
    if from_js {
        output.append(&rust! {r#"
            impl conversions::Enumeration for $path {
                fn from_string(s: &Utf16String) -> Option<Self> {
                    const VALUES: &[&str] = &[
                        $literals
                    ];
                    let index = conversions::enumeration_index(s, VALUES)?;
                    [
                        $choices
                    ].into_iter().nth(index)
                }
            }

            impl conversions::FromJs for $path {
                // https://webidl.spec.whatwg.org/#js-to-enumeration
                fn from_js(vm: &Vm, v: Value) -> ThrowCompletionOr<Self> {
                    // 1. Let S be the result of calling ? ToString(V).
                    let s = v.to_utf16_string(vm)?;

                    // 2. If S is not one of E’s enumeration values, then throw a TypeError.
                    let Some(value) = <Self as conversions::Enumeration>::from_string(&s) else {
                        return vm.throw_completion(ErrorKind::TypeError, ErrorType::InvalidEnumerationValue, &[&s, &$name]);
                    };

                    // 3. Return the enumeration value of type E that is equal to S.
                    Ok(value)
                }
            }
        "#});
    }
    if to_js {
        output.append(&rust! {r#"
            impl conversions::ToJs for $path {
                // https://webidl.spec.whatwg.org/#enumeration-to-js
                fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
                    let enumeration_value = match self {
                        $variants
                    };
                    let string = libjs_rust::api::PrimitiveString::create_from_fly_string(cx.vm(), enumeration_value.as_string());
                    Ok(Value::from_string(string))
                }
            }
        "#});
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::Module;

    #[test]
    fn both_directions_use_the_declared_value_order() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: r#"enum Mode { "fast-mode", "" };"#.to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let source = enumeration_conversions(&model, "Mode", true, true)
            .unwrap()
            .into_string();
        assert!(source.contains("Self::FastMode,\n            Self::Empty,"));
        assert!(source.contains(r#"Self::FastMode => const { &PropertyKey::from_constant_string("fast-mode") },"#));
        assert!(source.contains(r#"Self::Empty => const { &PropertyKey::from_constant_string("") },"#));
        assert!(source.contains("PrimitiveString::create_from_fly_string"));
        assert!(!source.contains("unreachable!"));
    }
}
