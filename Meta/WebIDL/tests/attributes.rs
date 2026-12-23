/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use webidl::bindings::Bindings;
use webidl::emit::interface::interface;
use webidl::input::SourceFile;
use webidl::resolve::{Model, Module};

fn emit(members: &str) -> Result<String, String> {
    let modules = [Module::parse(SourceFile {
        path: "Example/Control.idl".to_owned(),
        text: format!("[ImplementedIn=Rust] interface Control {{ {members} }};"),
    })?];
    let model = Model::resolve(&modules)?;
    let plan = Bindings::new(&model).interface("Control")?;
    Ok(interface(&plan).into_string())
}

#[test]
fn replaceable_setter_creates_an_own_property_with_the_unconverted_value() {
    let module = emit("[Replaceable] readonly attribute long size;").unwrap();
    assert!(module.contains("web_native!(size_setter)"));
    let setter = module.split_once("fn size_setter(").unwrap().1;
    let check = setter.find("SecurityCheckType::Setter").unwrap();
    let create = setter.find("js_value.create_data_property_or_throw(").unwrap();
    let key = setter.find(r#"from_constant_string("size") }, v)?"#).unwrap();
    assert!(check < create && create < key);
    assert!(!setter.contains("to_long("));
    assert!(!setter.contains("Implementation::set_size"));
}

#[test]
fn legacy_lenient_setter_checks_this_and_ignores_the_assignment() {
    let module = emit("[LegacyLenientSetter] readonly attribute DOMString label;").unwrap();
    assert!(module.contains("web_native!(label_setter)"));
    let setter = module.split_once("fn label_setter(").unwrap().1;
    let check = setter
        .find(r#"this_implementation(vm, "label", SecurityCheckType::Setter)?"#)
        .unwrap();
    assert!(check < setter.find("Ok(Value::UNDEFINED)").unwrap());
    assert!(!setter.contains("to_dom_string("));
    assert!(!setter.contains("create_data_property_or_throw"));
    assert!(!setter.contains("Implementation::set_label"));
}

#[test]
fn read_only_setter_attributes_are_exclusive_and_require_a_regular_attribute() {
    for member in [
        "[Replaceable] attribute long x;",
        "[LegacyLenientSetter] static readonly attribute long x;",
        "[Replaceable, LegacyLenientSetter] readonly attribute long x;",
        "[LegacyLenientSetter, PutForwards=x] readonly attribute Control child;",
        "[Replaceable, PutForwards=x] readonly attribute Control child;",
        "[Replaceable=x] readonly attribute long x;",
        "[LegacyLenientSetter=x] readonly attribute long x;",
    ] {
        assert!(emit(member).is_err(), "{member}");
    }
}
