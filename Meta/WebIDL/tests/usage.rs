/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::path::Path;

use webidl::emit::declarations::definitions;
use webidl::input::read_libweb;
use webidl::resolve::{Model, Module};
use webidl::types::TypeMapper;
use webidl::usage::DefinitionUsage;

#[test]
fn shared_conversions_require_only_rust_types() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let modules = read_libweb(&root.join("../../Libraries/LibWeb"))
        .unwrap()
        .into_iter()
        .map(|source| Module::parse(source).unwrap())
        .collect::<Vec<_>>();
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let usage = DefinitionUsage::collect(&mapper).unwrap();

    assert!(usage.dictionaries["TextDecoderOptions"].from_js);
    assert!(usage.dictionaries["TextEncoderEncodeIntoResult"].to_js);
    for name in usage.dictionaries.keys() {
        model.rust_dictionary(name).unwrap();
    }
    for union in usage.unions.values() {
        model.rust_type(&union.ty).unwrap();
    }
    for callback in usage.callback_inputs.values() {
        model.rust_type(callback).unwrap();
    }
    let output = definitions(&mapper, &usage).unwrap();
    assert!(!output.is_empty());
    assert!(!output.as_str().contains("cpp_interface_names"));
    assert!(!output.as_str().contains("CppInterface"));
}
