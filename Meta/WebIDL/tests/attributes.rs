/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use webidl::emit::Bindings;
use webidl::input::SourceFile;
use webidl::resolve::{Model, Module};

fn emit(members: &str) -> Result<String, String> {
    let modules = [Module::parse(SourceFile {
        path: "Example/Control.idl".to_owned(),
        text: format!("[ImplementedIn=Rust] interface Control {{ {members} }};"),
    })?];
    let model = Model::resolve(&modules)?;
    Ok(Bindings::new(&model).interface("Control")?.into_string())
}

#[test]
fn descriptor_aliases_share_accessors_but_keep_their_own_security_identifiers() {
    let modules = [Module::parse(SourceFile {
        path: "Example/Control.idl".to_owned(),
        text: r#"
            typedef DOMString CSSOMString;
            [ImplementedIn=Rust] interface Control {
                [AttributeCallbackName=width, ImplementedAs=font_width] attribute CSSOMString fontWidth;
                [AttributeCallbackName=stretch, ImplementedAs=font_width] attribute CSSOMString fontStretch;
                [AttributeCallbackName=dashed, ImplementedAs=font_width] attribute CSSOMString font-width;
                [LegacyNullToEmptyString, AttributeCallbackName=size, ImplementedAs=font_size] attribute CSSOMString fontSize;
                [AttributeCallbackName=size_dashed, ImplementedAs=font_size] attribute CSSOMString font-size;
            };
        "#.to_owned(),
    }).unwrap()];
    let model = Model::resolve(&modules).unwrap();
    let source = Bindings::new(&model).interface("Control").unwrap().into_string();
    assert_eq!(source.matches("Implementation::font_width(").count(), 1);
    assert_eq!(source.matches("Implementation::set_font_width(").count(), 1);
    for (callback, name) in [
        ("width", "fontWidth"),
        ("stretch", "fontStretch"),
        ("dashed", "font-width"),
    ] {
        for kind in ["getter", "setter"] {
            assert!(source.contains(&format!("web_native!({callback}_{kind})")));
            let body = source.split_once(&format!("fn {callback}_{kind}(")).unwrap().1;
            let body = body.split_once('}').unwrap().0;
            assert!(body.contains(&format!("shared_font_width_{kind}(vm, {name:?})")));
        }
    }
    for kind in ["Getter", "Setter"] {
        assert!(source.contains(&format!(
            "this_implementation(vm, identifier, SecurityCheckType::{kind})"
        )));
    }
    assert_eq!(source.matches("Implementation::set_font_size(").count(), 2);
    assert_eq!(source.matches("to_dom_string_treating_null_as_empty(").count(), 1);
}

#[test]
fn frozen_array_attributes_return_the_array_held_by_the_implementation() {
    let source = emit("[SameObject] readonly attribute FrozenArray<long> items;").unwrap();
    assert!(source.contains("let result: crate::bindings::conversions::FrozenArray"));
    assert!(source.contains("result.to_js(cx)"));
    assert!(!source.contains("frozen_array_to_js("));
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
    let check = setter.find("SecurityCheckType::Setter").unwrap();
    assert!(check < setter.find("Ok(Value::UNDEFINED)").unwrap());
    assert!(!setter.contains("to_dom_string("));
    assert!(!setter.contains("create_data_property_or_throw"));
    assert!(!setter.contains("Implementation::set_label"));
}

#[test]
fn lenient_array_setters_need_no_native_receiver() {
    let source = emit("[LegacyLenientSetter] readonly attribute ObservableArray<long> items;").unwrap();
    assert!(source.contains("fn items_setter("));
    assert!(source.contains("SecurityCheckType::Setter"));
    assert!(!source.contains("this_implementation("));
    assert!(!source.contains("sequence_from_js("));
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
        "[LegacyLenientThis=x] attribute long x;",
        "[LegacyLenientThis] static readonly attribute long x;",
    ] {
        assert!(emit(member).is_err(), "{member}");
    }
}

#[test]
fn legacy_lenient_this_preserves_security_errors_before_ignoring_the_wrong_receiver() {
    let module = emit("[LegacyLenientThis] attribute long size;").unwrap();
    for (function, check) in [("size_getter", "Getter"), ("size_setter", "Setter")] {
        let body = module.split_once(&format!("fn {function}(")).unwrap().1;
        let fallback = body.find("realm.global_object()").unwrap();
        let security = body
            .find(&format!(
                r#"perform_a_security_check(vm, js_value, "size", SecurityCheckType::{check})?"#
            ))
            .unwrap();
        let brand = body.find("interface::is_wrapper_of::<Implementation>(").unwrap();
        let ignored = body.find("return Ok(Value::UNDEFINED);").unwrap();
        let invoke = body.find("this_implementation(").unwrap();
        assert!(fallback < security && security < brand && brand < ignored && ignored < invoke);
    }
}

#[test]
fn replaceable_precedes_the_lenient_receiver_return() {
    let module = emit("[LegacyLenientThis, Replaceable] readonly attribute long size;").unwrap();
    let setter = module.split_once("fn size_setter(").unwrap().1;
    let security = setter.find("perform_a_security_check(").unwrap();
    let create = setter.find("create_data_property_or_throw(").unwrap();
    assert!(security < create);
    assert!(!setter[..create].contains("return Ok(Value::UNDEFINED)"));
    assert!(!setter[..create].contains("this_object("));
}

#[test]
fn namespace_attributes_have_no_setter() {
    let modules = [Module::parse(SourceFile {
        path: "Example/Control.idl".to_owned(),
        text: "[ImplementedIn=Rust] namespace Control { readonly attribute long size; };".to_owned(),
    })
    .unwrap()];
    let model = Model::resolve(&modules).unwrap();
    let bindings = Bindings::new(&model);
    let module = bindings.interface("Control").unwrap().into_string();
    assert!(module.contains("size_getter"));
    assert!(!module.contains("size_setter"));
}
