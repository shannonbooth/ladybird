/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{
    dictionary_from_js, dictionary_json_conversions, dictionary_to_js, empty_dictionary, enumeration_conversions,
    polymorphic_from_js, union_from_js, union_to_js,
};
use crate::emit::{Source, rust};
use crate::names::rust_identifier;
use crate::types::TypeMapper;
use crate::usage::DefinitionUsage;
use indexmap::IndexSet;

pub fn definitions(mapper: &TypeMapper<'_, '_>, usage: &DefinitionUsage) -> Result<Source, String> {
    let model = mapper.model;
    let mut body = Source::default();
    let mut emit = |source: Source| {
        if !source.is_empty() {
            body.newline();
            body.append(&source);
        }
    };
    for (name, directions) in &usage.dictionaries {
        let dictionary = &model.dictionaries[name.as_str()];
        let mut fields = IndexSet::new();
        for (_, member) in &dictionary.members {
            let field = rust_identifier(&member.name);
            if (dictionary.parent.is_some() && field == "parent") || !fields.insert(field.clone()) {
                return Err(format!("{name}: duplicate Rust field {field}"));
            }
        }
        if directions.from_js {
            emit(dictionary_from_js(mapper, name)?);
            emit(empty_dictionary(mapper, name)?);
        }
        if directions.to_js {
            emit(dictionary_to_js(mapper, name, directions.from_js)?);
        }
        emit(dictionary_json_conversions(mapper, name)?);
    }
    for (name, directions) in &usage.enumerations {
        emit(enumeration_conversions(
            model,
            name,
            directions.from_js,
            directions.to_js,
        )?);
    }
    for (name, union) in &usage.unions {
        if union.directions.from_js {
            emit(
                union_from_js(mapper, &union.ty, union.distinguishes_overloads)
                    .map_err(|error| format!("{name}: {error}"))?,
            );
        }
        if union.directions.to_js {
            emit(union_to_js(mapper, &union.ty).map_err(|error| format!("{name}: {error}"))?);
        }
    }
    for name in &usage.polymorphic_inputs {
        emit(polymorphic_from_js(mapper, name)?);
    }
    if body.is_empty() {
        return Ok(body);
    }

    Ok(rust! {r#"
        pub(crate) mod definitions {
            #![allow(unused_imports)]

            use ak::Utf16String;
            use libjs_rust::api::{
                ErrorKind, ErrorType, JSONObject, MarkedVec, PropertyKey, ThrowCompletionOr,
                TypedArrayBase, TypedArrayKind, Utf16View, Value, Vm,
            };

            use crate::bindings::CallContext;
            use crate::bindings::conversions::{
                self, ArrayBufferView, BufferSource, BufferSourceRules, BufferSourceTypes, FromJs, ToJs,
            };
            use super::wrapper_classes::ids;
            use crate::bindings::interface::{self, Interface, implementation_of, wrapper_id};
            use crate::bindings::new_global_object::{run_in_a_new_global_object, serialize_to_json_in_a_new_global_object};
            use crate::bindings::world::BrandedCallContext;
            $body
        }
    "#})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolve::{Model, Module};

    #[test]
    fn conversion_names_must_be_distinct_in_rust() {
        for (idl, reason) in [
            (
                r#"enum Mode { "upper-case", "upperCase" };
                  [ImplementedIn=Rust] interface Sink { undefined set(Mode mode); };"#,
                "duplicate Rust variant",
            ),
            (
                "[GenerateToValue] dictionary Options { long myField; long my_field; };",
                "duplicate Rust field",
            ),
            (
                "[ImplementedIn=Rust] interface Sequence {};
                 [ImplementedIn=Rust] interface Sink { (Sequence or sequence<long>) getItems(); };",
                "duplicate union variant",
            ),
        ] {
            let modules = [Module::fixture("Example/Fixture.idl", idl).unwrap()];
            let model = Model::resolve(&modules).unwrap();
            let mapper = TypeMapper::new(&model);
            let usage = DefinitionUsage::collect(&mapper).unwrap();
            let error = definitions(&mapper, &usage).unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }

    #[test]
    fn emits_only_requested_conversions_once() {
        let modules = [Module::fixture(
            "Example/Fixture.idl",
            r#"
                enum Mode { "first", "last" };
                dictionary Options { required Mode mode; };
                typedef (Options or DOMString) Input;
                [ImplementedIn=Rust] interface Sink {
                    undefined consume(Input value);
                    undefined convert(Input value);
                    readonly attribute Mode mode;
                };
            "#,
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let empty = DefinitionUsage::default();
        assert!(definitions(&mapper, &empty).unwrap().is_empty());

        let usage = DefinitionUsage::collect(&mapper).unwrap();
        let source = definitions(&mapper, &usage).unwrap().into_string();
        for ty in ["Options", "Mode", "Input"] {
            assert_eq!(
                source
                    .matches(&format!("FromJs for crate::example::fixture::{ty}"))
                    .count(),
                1
            );
        }
        assert_eq!(source.matches("impl conversions::ToJs").count(), 1);
        assert!(source.contains("ToJs for crate::example::fixture::Mode"));
    }
}
