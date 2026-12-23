/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::emit::{Path, Source, rust};
use crate::names::definition_path;
use crate::types::TypeMapper;

pub fn dictionary_json_conversions(mapper: &TypeMapper<'_, '_>, name: &str) -> Result<Source, String> {
    let model = mapper.model;
    if !model.dictionaries.contains_key(name) {
        return Err(format!("unknown dictionary {name}"));
    }
    let definition = model.definitions[name];
    let attributes = &definition.declaration.extended_attributes;
    let from_json = attributes.contains("GenerateFromJSON");
    let to_json = attributes.contains("GenerateToJSON");
    if !from_json && !to_json {
        return Ok(Source::default());
    }
    if to_json && !attributes.contains("GenerateToValue") {
        return Err(format!("{name}: [GenerateToJSON] requires [GenerateToValue]"));
    }
    if mapper.dictionary_borrows_vm(name) {
        return Err(format!(
            "cannot convert a VM-borrowing dictionary {name} to or from JSON"
        ));
    }

    let path = Path::new(definition_path(name, &definition.source.path));
    let mut methods = Source::default();
    if from_json {
        methods.append(&rust! {r#"
            pub(crate) fn from_json(vm: &Vm, json: Utf16View<'_>) -> ThrowCompletionOr<Self> {
                run_in_a_new_global_object(vm, |_| Self::from_js(vm, JSONObject::parse_json(vm, json, None)?))
            }
        "#});
    }
    if to_json {
        methods.append(&rust! {r#"
            pub(crate) fn to_json(self, vm: &Vm) -> ThrowCompletionOr<Utf16String> {
                serialize_to_json_in_a_new_global_object(vm, |realm| {
                    CallContext::new(vm, realm).with_brand(|cx| self.to_js(cx))
                })
            }
        "#});
    }
    Ok(rust! {r#"
        impl $path {
            $methods
        }
    "#})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};

    #[test]
    fn json_requests_are_independent_and_serialization_requires_to_js() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: r#"
                [GenerateFromJSON] dictionary Input {};
                [GenerateToValue, GenerateToJSON] dictionary Output {};
                [GenerateToJSON] dictionary Invalid {};
            "#
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let input = dictionary_json_conversions(&mapper, "Input").unwrap();
        assert!(input.as_str().contains("fn from_json"));
        assert!(!input.as_str().contains("fn to_json"));
        let output = dictionary_json_conversions(&mapper, "Output").unwrap();
        assert!(output.as_str().contains("fn to_json"));
        assert!(!output.as_str().contains("fn from_json"));
        assert!(
            dictionary_json_conversions(&mapper, "Invalid")
                .unwrap_err()
                .contains("[GenerateToValue]")
        );
    }
}
