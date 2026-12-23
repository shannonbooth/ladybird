/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::input::SourceFile;
use crate::resolve::{Model, Module};

fn collect(inputs: &[(&str, &str)]) -> DefinitionUsage {
    let modules = inputs
        .iter()
        .map(|(path, text)| {
            Module::parse(SourceFile {
                path: path.to_string(),
                text: text.to_string(),
            })
            .unwrap()
        })
        .collect::<Vec<_>>();
    let model = Model::resolve(&modules).unwrap();
    DefinitionUsage::collect(&TypeMapper::new(&model)).unwrap()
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
            undefined consume(Tree input);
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
fn embedded_rust_steps_and_referenced_external_interfaces_are_counted() {
    let usage = collect(&[
        (
            "External/Widget.idl",
            "interface Widget { undefined set(Thing thing, Options options); };",
        ),
        (
            "Rust/Thing.idl",
            "[ImplementedIn=Rust] interface Thing { readonly attribute Widget widget; };",
        ),
        ("Rust/Options.idl", "dictionary Options {};"),
    ]);
    assert_eq!(usage.dictionaries["Options"], ConversionDirections::FROM_JS);
    assert!(usage.cpp_interfaces_named_by_rust.contains("Widget"));
    assert!(usage.rust_interfaces_named_by_cpp.contains("Thing"));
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
fn only_polymorphic_inputs_need_a_family_converter() {
    let usage = collect(&[(
        "API/Sink.idl",
        "
        [ImplementedIn=Rust] interface Base {};
        [ImplementedIn=Rust] interface Derived : Base {};
        [ImplementedIn=Rust] interface Other {};
        [ImplementedIn=Rust] interface Leaf : Other {};
        [ImplementedIn=Rust] interface Sink { Other test(Base input); };
    ",
    )]);
    assert_eq!(usage.polymorphic_inputs.iter().collect::<Vec<_>>(), ["Base"]);
}
