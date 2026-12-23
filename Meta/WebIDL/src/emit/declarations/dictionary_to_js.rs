/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::to_js;
use crate::emit::{Expr, Ident, Literal, Source, Type, rust};
use crate::names::{definition_path, local_name, rust_identifier};
use crate::syntax::TypeKind;
use crate::types::TypeMapper;

// https://webidl.spec.whatwg.org/#dictionary-to-js
pub fn dictionary_to_js(mapper: &TypeMapper<'_, '_>, name: &str, from_js: bool) -> Result<Source, String> {
    let model = mapper.model;
    let mut dictionary = model
        .dictionaries
        .get(name)
        .ok_or_else(|| format!("unknown dictionary {name}"))?;
    let borrowed = mapper.dictionary_borrows_vm(name);
    let path = definition_path(name, &model.definitions[name].source.path);
    let receiver = Type::new(match (borrowed, from_js) {
        (true, true) => format!("&{path}<'_>"),
        (true, false) => format!("&{path}"),
        (false, _) => path,
    });

    let mut body = rust! {r#"
        // 1. Let O be OrdinaryObjectCreate(%Object.prototype%).
        let o = crate::bindings::interface::create_dictionary_object(cx);

        // 2. Let dictionaries be a list consisting of D and all of D’s inherited dictionaries, in order from least to most derived.
        // 3. For each dictionary dictionary in dictionaries, in order:
        //     1. For each dictionary member member declared on dictionary, in lexicographical order:
    "#};
    let mut dictionaries = vec![dictionary];
    while let Some(parent) = dictionary.parent {
        dictionary = &model.dictionaries[parent];
        dictionaries.push(dictionary);
    }

    let mut preparation = Source::default();
    for (depth, dictionary) in dictionaries.iter().enumerate().rev() {
        let prefix = "self".to_owned() + &".parent".repeat(depth);
        for (origin, member) in &dictionary.members {
            let ty = model.resolve_type(&member.ty);
            let always_present = member.required || member.default_value.is_some();
            let key = Literal(&member.name);
            let local = Ident::new(local_name(&member.name));
            let field = Expr::new(format!("{prefix}.{}", rust_identifier(&member.name)));
            let value = if borrowed {
                if let TypeKind::Named(nested) = &ty.kind
                    && model.dictionaries.contains_key(nested.as_str())
                    && mapper.dictionary_borrows_vm(nested)
                {
                    return Err(format!(
                        "{name}.{}: cannot copy nested dictionary {nested} containing rooted collections",
                        member.name
                    ));
                }
                let sequence = match &ty.kind {
                    TypeKind::Parameterized { name, parameters } if name == "record" => {
                        mapper.holds_cells(&parameters[1])
                    }
                    TypeKind::Parameterized { name, parameters }
                        if name == "sequence" || (name == "FrozenArray" && !from_js) =>
                    {
                        mapper.holds_cells(&parameters[0])
                    }
                    _ => false,
                };
                if sequence && ty.nullable {
                    return Err(format!(
                        "{name}.{}: cannot copy a nullable sequence of cells",
                        member.name
                    ));
                }
                let prepare = match (sequence, always_present, from_js) {
                    (false, _, _) => rust!("let $local = ToOwned::to_owned(&$field);"),
                    (true, true, true) => rust!("let $local = conversions::mark_sequence(cx, &$field.values());"),
                    (true, true, false) => rust!("let $local = conversions::mark_sequence(cx, &$field);"),
                    (true, false, true) => rust! {r#"
                        let $local = $field.as_ref().map(|list| conversions::mark_sequence(cx, &list.values()));
                    "#},
                    (true, false, false) => rust! {r#"
                        let $local = $field.as_deref().map(|list| conversions::mark_sequence(cx, list));
                    "#},
                };
                preparation.append(&prepare);
                Expr::new(local.as_str())
            } else {
                field
            };
            let conversion = if from_js && ty.is_frozen_array() {
                rust!("idl_value.to_js(cx)")
            } else {
                to_js(mapper, &ty, &Expr::new("idl_value")).map_err(|error| {
                    let location = origin.source.location(member.span.start);
                    format!("{location}: {name}.{}: {error}", member.name)
                })?
            };
            body.append(&rust! {r#"
                //         1. Let key be the identifier of member.
                let key = const { &PropertyKey::from_constant_string($key) };
                //         2. If V[key] exists, then:
                //             1. Let idlValue be V[key].
            "#});
            let set = rust! {r#"
                //             2. Let value be the result of converting idlValue to a JavaScript value.
                let value = {
                    $conversion
                }?;
                //             3. Perform ! CreateDataPropertyOrThrow(O, key, value).
                // NB: O is a fresh ordinary object with no own properties for these keys.
                o.define_direct_property(cx.vm(), key, value, libjs_rust::api::DEFAULT_ATTRIBUTES);
            "#};
            if always_present {
                body.append(&rust! {r#"
                    let idl_value = $value;
                    $set
                    //         Note: Recall that if member has a default value, then key will always exist in V.
                "#});
            } else {
                body.append(&rust! {r#"
                    if let Some(idl_value) = $value {
                        $set
                    }
                "#});
            }
        }
    }

    Ok(rust! {r#"
        impl conversions::ToJs for $receiver {
            // https://webidl.spec.whatwg.org/#dictionary-to-js
            fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
                $preparation
                $body

                // 4. Return O.
                Ok(Value::from_object(o))
            }
        }
    "#})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};

    #[test]
    fn frozen_array_inputs_preserve_identity_on_return() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: "dictionary Options { FrozenArray<long> values; };".to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let round_trip = dictionary_to_js(&mapper, "Options", true).unwrap().into_string();
        assert!(round_trip.contains("idl_value.to_js(cx)"));
        assert!(!round_trip.contains("frozen_array_to_js"));
        let output = dictionary_to_js(&mapper, "Options", false).unwrap().into_string();
        assert!(output.contains("frozen_array_to_js"));
    }

    #[test]
    fn copying_a_nested_dictionary_cannot_lose_sequence_roots() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: "dictionary Inner { sequence<object> list; };
                   dictionary Outer { required Inner inner; };"
                .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let error = dictionary_to_js(&mapper, "Outer", false).unwrap_err();
        assert!(
            error.contains("Outer.inner: cannot copy nested dictionary Inner"),
            "{error}"
        );
        assert!(dictionary_to_js(&mapper, "Inner", false).is_ok());
    }

    #[test]
    fn only_present_fields_are_created_in_dictionary_order() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: "dictionary Base { boolean z = false; }; dictionary Options : Base { long? a; };".to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let source = dictionary_to_js(&mapper, "Options", false).unwrap().into_string();
        let z = source.find("let idl_value = self.parent.z;").unwrap();
        let a = source.find("if let Some(idl_value) = self.a").unwrap();
        assert!(z < a);
        assert!(source[a..].contains("idl_value.to_js(cx)"));
        assert_eq!(
            source
                .matches("o.define_direct_property(cx.vm(), key, value, libjs_rust::api::DEFAULT_ATTRIBUTES)")
                .count(),
            2
        );
    }
}
