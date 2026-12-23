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
use crate::types::TypeMapper;
use crate::usage::DefinitionUsage;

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
        if directions.from_js {
            emit(dictionary_from_js(mapper, name)?);
            emit(empty_dictionary(model, mapper, name)?);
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
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};

    #[test]
    fn emits_only_requested_conversions_once() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: r#"
                enum Mode { "first", "last" };
                dictionary Options { required Mode mode; };
                typedef (Options or DOMString) Input;
                [ImplementedIn=Rust] interface Sink {
                    undefined consume(Input value);
                    undefined convert(Input value);
                    readonly attribute Mode mode;
                };
            "#
            .to_owned(),
        })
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
