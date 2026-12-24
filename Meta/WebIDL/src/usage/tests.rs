/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::resolve::{Model, Module};

fn collect(inputs: &[(&str, &str)]) -> DefinitionUsage {
    let modules = inputs
        .iter()
        .map(|&(path, text)| Module::fixture(path, text).unwrap())
        .collect::<Vec<_>>();
    let model = Model::resolve(&modules).unwrap();
    DefinitionUsage::collect(&TypeMapper::new(&model)).unwrap()
}

#[test]
fn callback_return_types_request_their_input_conversions_once() {
    let usage = collect(&[(
        "API/Sink.idl",
        r#"
        enum Kind { "leaf" };
        dictionary Options { Kind kind; Produce nested; };
        callback Produce = Options? ();
        [ImplementedIn=Rust] interface Sink { undefined consume(Produce callback); };
        "#,
    )]);
    assert_eq!(usage.dictionaries["Options"], ConversionDirections::FROM_JS);
    assert_eq!(usage.enumerations["Kind"], ConversionDirections::FROM_JS);
}

#[test]
fn directions_merge_across_inheritance_and_recursive_fields() {
    let usage = collect(&[(
        "API/Sink.idl",
        r#"
        enum Kind { "leaf", "branch" };
        dictionary Base { Kind kind; };
        dictionary Tree : Base { sequence<Tree> children; };
        [ImplementedIn=Rust] interface Sink {
            undefined consume(optional Tree input = {});
            readonly attribute Tree output;
        };
    "#,
    )]);
    let both = ConversionDirections {
        from_js: true,
        to_js: true,
    };
    assert_eq!(usage.dictionaries["Tree"], both);
    assert_eq!(usage.dictionaries["Base"], both);
    assert_eq!(usage.enumerations["Kind"], both);
}

#[test]
fn only_distinguishing_arguments_share_iterator_lookups() {
    let modules = [Module::fixture(
        "API/Example.idl",
        r#"
            typedef (sequence<long> or DOMString) Direct;
            typedef (async_sequence<long> or DOMString) Input;
            [ImplementedIn=Rust] interface Example {
                [ImplementedAs=read_first] undefined read(Direct input, boolean flag);
                [ImplementedAs=read_second] undefined read(Direct input, long count);
                [ImplementedAs=write_input] undefined write(Input? input);
                [ImplementedAs=write_flag] undefined write(boolean flag);
            };
        "#,
    )
    .unwrap()];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let usage = DefinitionUsage::collect(&mapper).unwrap();
    let source = crate::emit::declarations::definitions(&mapper, &usage)
        .unwrap()
        .into_string();
    assert_eq!(source.matches("fn from_js_with_method(").count(), 1);
    assert!(source.contains("let method = conversions::iterator_method(vm, v)?;"));
    assert!(source.contains("None => crate::bindings::async_sequence::Method::lookup(vm, v)?"));
}

#[test]
fn readonly_observable_arrays_can_still_replace_elements() {
    let usage = collect(&[(
        "API/Example.idl",
        r#"enum Color { "red", "green" };
           [ImplementedIn=Rust] interface Example {
               readonly attribute ObservableArray<Color> colors;
           };"#,
    )]);
    let directions = usage.enumerations["Color"];
    assert!(directions.to_js && directions.from_js);
}

#[test]
fn promise_types_do_not_request_conversions_for_their_fulfillment_values() {
    let usage = collect(&[(
        "API/Example.idl",
        r#"enum Color { "red", "green" };
           dictionary Item { Color color; };
           [ImplementedIn=Rust] interface Example {
               Promise<Item> read(Promise<(long or Color)> input);
           };"#,
    )]);
    assert!(usage.dictionaries.is_empty());
    assert!(usage.enumerations.is_empty());
    assert!(usage.unions.is_empty());
}

#[test]
fn async_sequences_and_frozen_arrays_need_both_element_conversions() {
    let usage = collect(&[(
        "API/Example.idl",
        r#"enum Color { "red", "green" };
           dictionary Item { long id; };
           [ImplementedIn=Rust] interface Example {
               undefined receive(FrozenArray<Color> colors, async_sequence<Item> items);
           };"#,
    )]);
    let both = ConversionDirections {
        from_js: true,
        to_js: true,
    };
    assert_eq!(usage.enumerations["Color"], both);
    assert_eq!(usage.dictionaries["Item"], both);
}

#[test]
fn placeholders_need_no_input_or_output_conversions() {
    let usage = collect(&[(
        "API/Example.idl",
        "[ImplementedIn=Rust] interface Example {
            [FIXME] (Missing or DOMString) later((Unknown or long) argument);
            [FIXME] readonly attribute (Other or boolean) future;
            undefined now((long or DOMString) argument);
        };",
    )]);
    assert_eq!(usage.unions.len(), 1);
    assert!(usage.unions.contains_key("(long or DOMString)"));
}

#[test]
fn skipped_bindings_do_not_contribute_conversions() {
    let usage = collect(&[
        (
            "External/Widget.idl",
            "interface Widget { undefined set(Thing thing, Options options); };",
        ),
        (
            "Rust/Thing.idl",
            "[ImplementedIn=Rust] interface Thing { readonly attribute Widget widget; undefined run(Options options); };",
        ),
        ("Rust/Options.idl", "dictionary Options { required long id; };"),
    ]);
    assert!(usage.dictionaries.is_empty());
}

#[test]
fn a_rust_dictionary_with_an_unported_dependency_is_skipped() {
    let usage = collect(&[(
        "API/Options.idl",
        "interface Widget {};
         [ImplementedIn=Rust] dictionary Options { Widget widget; };
         [ImplementedIn=Rust] dictionary Plain { boolean active; };",
    )]);
    assert!(!usage.dictionaries.contains_key("Options"));
    assert_eq!(usage.dictionaries["Plain"], ConversionDirections::FROM_JS);
}

#[test]
fn static_attributes_contribute_their_result_conversions() {
    let usage = collect(&[(
        "API/Control.idl",
        r#"enum Mode { "idle" };
           [ImplementedIn=Rust] interface Control { static readonly attribute Mode mode; };"#,
    )]);
    assert_eq!(usage.enumerations["Mode"], ConversionDirections::TO_JS);
}

#[test]
fn shared_union_converters_cannot_silently_drop_member_annotations() {
    for (plain, annotated) in [
        ("long", "[EnforceRange] long"),
        ("DOMString", "[LegacyNullToEmptyString] DOMString"),
        ("ArrayBuffer", "[AllowShared] ArrayBuffer"),
        ("sequence<ArrayBuffer>", "sequence<[AllowResizable] ArrayBuffer>"),
    ] {
        let modules = [Module::fixture(
            "API/Example.idl",
            format!(
                "[ImplementedIn=Rust] interface Example {{
                undefined read((boolean or {plain}) value);
                undefined write((boolean or {annotated}) value);
            }};"
            ),
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let error = DefinitionUsage::collect(&TypeMapper::new(&model)).unwrap_err();
        assert!(error.contains("conflicting member annotations"), "{error}");
    }
}

#[test]
fn runtime_and_optional_unions_need_no_new_enum() {
    let usage = collect(&[(
        "API/Sink.idl",
        r#"
        typedef (ArrayBuffer or DataView) BufferSource;
        typedef (BufferSource or DOMString) Input;
        [ImplementedIn=Rust] interface Sink {
            undefined consume(Input? input);
            (DOMString or undefined) lookup();
        };
    "#,
    )]);
    assert_eq!(usage.unions.len(), 1);
    assert_eq!(
        usage.unions["((ArrayBuffer or DataView) or DOMString)"].directions,
        ConversionDirections::FROM_JS
    );
}

#[test]
fn observable_arrays_require_both_element_conversions_even_for_raw_results() {
    let modules = [Module::fixture(
        "API/Example.idl",
        r#"
        enum Color { "red" };
        interface External {};
        [ImplementedIn=Rust] interface Ready {
            [ReturnsJSValue] readonly attribute ObservableArray<Color> colors;
        };
        [ImplementedIn=Rust] interface Deferred {
            [ReturnsJSValue] readonly attribute ObservableArray<External> items;
        };
    "#,
    )
    .unwrap()];
    let model = Model::resolve(&modules).unwrap();
    model.rust_binding(&model.interfaces["Ready"]).unwrap();
    assert!(model.rust_binding(&model.interfaces["Deferred"]).is_err());
    let usage = DefinitionUsage::collect(&TypeMapper::new(&model)).unwrap();
    assert_eq!(
        usage.enumerations["Color"],
        ConversionDirections {
            from_js: true,
            to_js: true
        }
    );
}

#[test]
fn raw_js_results_do_not_require_shared_conversions() {
    let usage = collect(&[(
        "API/Example.idl",
        "
        dictionary Output {};
        dictionary Input {};
        [ImplementedIn=Rust] interface Example {
            [ReturnsJSValue] readonly attribute Output target;
            [ReturnsJSValue] attribute Input data;
            [ReturnsJSValue] Output inspect(optional Input options = {});
        };
        ",
    )]);
    assert!(!usage.dictionaries.contains_key("Output"));
    assert_eq!(usage.dictionaries["Input"], ConversionDirections::FROM_JS);
}
