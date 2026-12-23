/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::input::SourceFile;
use crate::resolve::Module;

fn module(text: &str) -> Module {
    Module::parse(SourceFile {
        path: "Example/Fixture.idl".to_owned(),
        text: text.to_owned(),
    })
    .unwrap()
}

#[test]
fn results_distinguish_concrete_objects_from_families() {
    let modules = [module(
        "
        [ImplementedIn=Rust] interface Blob {};
        [ImplementedIn=Rust] interface File : Blob {};
        [ImplementedIn=Rust] interface MediaStreamTrack {};
        [ImplementedIn=Rust] interface CanvasCaptureMediaStreamTrack : MediaStreamTrack {};
        typedef sequence<MediaStreamTrack?> Tracks;
        interface Source { Blob create(Blob part); Tracks tracks(); };
    ",
    )];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let members = &model.interfaces["Source"].members;
    let MemberKind::Operation {
        return_type, arguments, ..
    } = &members[0].member.kind
    else {
        panic!()
    };
    assert_eq!(
        mapper.rust_type(return_type, UseSite::Result).unwrap().to_string(),
        "Ref<crate::example::fixture::Blob>"
    );
    assert_eq!(
        mapper.parameter(&arguments[0]).unwrap().to_string(),
        "crate::example::fixture::AnyBlob"
    );
    let MemberKind::Operation { return_type, .. } = &members[1].member.kind else {
        panic!()
    };
    let tracks = mapper.rust_type(return_type, UseSite::Result).unwrap();
    assert_eq!(
        tracks.with_vm_lifetime("'vm"),
        "MarkedVec<'vm, Option<crate::example::fixture::AnyMediaStreamTrack>>"
    );
}

#[test]
fn parameter_presence_and_script_value_storage() {
    let modules = [module(
        "
        interface Sink {
            undefined take(optional object? item, optional boolean flag = false);
            undefined save(Promise<DOMString> promise, any... values);
        };
    ",
    )];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let mut parameters = Vec::new();
    for usage in &model.interfaces["Sink"].members {
        let MemberKind::Operation { arguments, .. } = &usage.member.kind else {
            panic!()
        };
        for argument in arguments {
            parameters.push(mapper.parameter(argument).unwrap().to_string());
        }
    }
    assert_eq!(
        parameters,
        [
            "Option<Option<Object<'w>>>",
            "bool",
            "crate::bindings::world::StoredPromise",
            "MarkedVec<'_, StoredValue>",
        ]
    );
}

#[test]
fn dictionary_roots_survive_nesting_and_inheritance() {
    let modules = [module(
        "
        dictionary Leaf { sequence<object> list; };
        dictionary Middle { Leaf leaf; };
        dictionary Top : Middle {};
        dictionary Recursive { sequence<Recursive> children; };
    ",
    )];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    assert!(mapper.dictionary_borrows_vm("Top"));
    assert!(!mapper.dictionary_borrows_vm("Recursive"));
    let field = &model.dictionaries["Leaf"].members[0].1.ty;
    assert_eq!(
        mapper.rust_type(field, UseSite::DictionaryMember).unwrap().to_string(),
        "MarkedVec<'_, StoredValue>"
    );
}

#[test]
fn unsupported_types_are_errors() {
    let modules = [module("interface Fixture { attribute symbol value; };")];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let MemberKind::Attribute { ty, .. } = &model.interfaces["Fixture"].members[0].member.kind else {
        panic!()
    };
    assert!(mapper.rust_type(ty, UseSite::Result).unwrap_err().contains("symbol"));
}

#[test]
fn node_result_policy_keeps_the_expected_class_and_leaves_arguments_alone() {
    let modules = [module(
        "
        interface Node {};
        interface ShadowRoot : Node {};
        [ImplementedIn=Rust] interface ElementInternals { readonly attribute ShadowRoot? shadowRoot; };
    ",
    )];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let receiver = &model.interfaces["ElementInternals"];
    let usage = &receiver.members[0];
    assert_eq!(
        mapper.result(receiver, usage).unwrap(),
        RustType::DomNode {
            class: "ShadowRoot".to_owned()
        }
        .optional()
    );
    let MemberKind::Attribute { ty, .. } = &usage.member.kind else {
        panic!()
    };
    assert_eq!(mapper.setter(ty).unwrap(), RustType::CppInterface.optional());
}

#[test]
fn getter_policy_must_match_the_declared_result() {
    let modules = [module(
        "[ImplementedIn=Rust] interface CSSUnitValue { readonly attribute DOMString unit; };",
    )];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let receiver = &model.interfaces["CSSUnitValue"];
    let error = mapper.result(receiver, &receiver.members[0]).unwrap_err();
    assert!(error.contains("Fixture.idl:1:"));
    assert!(error.contains("CSSUnitValue.unit: stale result policy: expected USVString"));
}

#[test]
fn getter_storage_does_not_change_arguments() {
    let modules = [module(
        "[ImplementedIn=Rust] interface CSSKeywordValue { attribute USVString value; };",
    )];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let receiver = &model.interfaces["CSSKeywordValue"];
    let usage = &receiver.members[0];
    assert_eq!(mapper.result(receiver, usage).unwrap().to_string(), "Utf16String");
    let MemberKind::Attribute { ty, .. } = &usage.member.kind else {
        panic!()
    };
    assert_eq!(mapper.setter(ty).unwrap().to_string(), "UsvString");
}

#[test]
fn range_methods_exchange_node_handles() {
    let modules = [module(
        "
        interface Node {};
        interface DocumentFragment : Node {};
        [ImplementedIn=Rust] interface Range { DocumentFragment extract(Node root); };
    ",
    )];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let receiver = &model.interfaces["Range"];
    let usage = &receiver.members[0];
    assert_eq!(
        mapper.result(receiver, usage).unwrap(),
        RustType::DomNode {
            class: "DocumentFragment".to_owned()
        }
    );
    let MemberKind::Operation { arguments, .. } = &usage.member.kind else {
        panic!()
    };
    assert_eq!(
        mapper.parameter_for(receiver, &arguments[0]).unwrap(),
        RustType::DomNode {
            class: "Node".to_owned()
        }
    );
}

#[test]
fn a_rooted_union_has_a_lifetime_in_both_conversion_directions() {
    let modules = [module(
        "
        interface Item {};
        dictionary Options { (DOMString or sequence<Item>) items; };
    ",
    )];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let ty = &model.dictionaries["Options"].members[0].1.ty;
    for site in [
        UseSite::Argument,
        UseSite::Conversion,
        UseSite::DictionaryMember,
        UseSite::Result,
    ] {
        assert!(mapper.rust_type(ty, site).unwrap().borrows_vm());
    }
}
