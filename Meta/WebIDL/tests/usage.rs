/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::path::Path;
use std::process::Command;

use serde_json::Value;
use webidl::input::read_libweb;
use webidl::resolve::{Model, Module};
use webidl::types::TypeMapper;
use webidl::usage::DefinitionUsage;

#[test]
fn shared_conversions_match_python_in_first_use_order() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let baseline = Command::new("python3")
        .arg("-B")
        .arg(root.join("baseline.py"))
        .output()
        .unwrap();
    assert!(
        baseline.status.success(),
        "{}",
        String::from_utf8_lossy(&baseline.stderr)
    );
    let expected: Value = serde_json::from_slice(&baseline.stdout).unwrap();
    let modules = read_libweb(&root.join("../../Libraries/LibWeb"))
        .unwrap()
        .into_iter()
        .map(|source| Module::parse(source).unwrap())
        .collect::<Vec<_>>();
    let model = Model::resolve(&modules).unwrap();
    let usage = DefinitionUsage::collect(&TypeMapper::new(&model)).unwrap();
    let actual = usage.inventory();

    for (name, section) in expected["conversions"].as_object().unwrap() {
        if let Some(map) = section.as_object() {
            let actual = actual[name].as_object().unwrap();
            assert!(map.keys().eq(actual.keys()), "different {name} or first-use order");
        }
        assert_eq!(&actual[name], section, "{name}");
    }
}
