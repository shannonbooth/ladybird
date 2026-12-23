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
fn bigint_and_async_sequences_are_gc_values() {
    let modules = [module(
        "interface Sink {
            undefined consume(sequence<bigint> numbers, async_sequence<any> stream,
                async_sequence<Promise<long>> promises, sequence<async_sequence<long>> streams);
        };",
    )];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let MemberKind::Operation { arguments, .. } = &model.interfaces["Sink"].members[0].member.kind else {
        panic!()
    };
    let native = |index: usize| mapper.parameter(&arguments[index]).unwrap().declaration_type();
    assert_eq!(
        native(0),
        "libjs_rust::api::MarkedVec<'vm, libjs_rust::api::Gc<libjs_rust::api::BigInt>>"
    );
    assert_eq!(
        native(1),
        "crate::bindings::async_sequence::AsyncSequence<libjs_rust::api::Value>"
    );
    assert_eq!(
        native(2),
        "crate::bindings::async_sequence::AsyncSequence<crate::bindings::promise::WebIdlPromise>"
    );
    assert_eq!(
        native(3),
        "libjs_rust::api::MarkedVec<'vm, crate::bindings::async_sequence::AsyncSequence<i32>>"
    );
}

#[test]
fn async_sequences_cannot_retain_an_iteration_vm_borrow() {
    let modules = [module(
        "dictionary Options { async_sequence<sequence<object>> nested; };",
    )];
    let model = Model::resolve(&modules).unwrap();
    let ty = &model.dictionaries["Options"].members[0].1.ty;
    let error = TypeMapper::new(&model).definition_member(ty, true).unwrap_err();
    assert!(error.contains("borrow the VM"), "{error}");
}

#[test]
fn frozen_array_inputs_preserve_identity_and_existing_setters_take_elements() {
    let modules = [module(
        "dictionary Settings { FrozenArray<object> items; };
        interface Metadata { [ReturnsJSValue] attribute FrozenArray<object> artwork; };",
    )];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let ty = &model.dictionaries["Settings"].members[0].1.ty;
    for site in [UseSite::Argument, UseSite::Conversion, UseSite::DictionaryMember] {
        let native = mapper.rust_type(ty, site).unwrap();
        assert_eq!(native.to_string(), "crate::bindings::conversions::FrozenArray");
    }
    assert!(!mapper.dictionary_borrows_vm("Settings"));
    assert!(mapper.holds_cells(ty));
    let attributes = &model.interfaces["Metadata"].members[0].extended_attributes;
    assert_eq!(
        mapper.setter(ty, attributes).unwrap().to_string(),
        "MarkedVec<'_, StoredValue>"
    );
    assert_eq!(
        mapper.definition_member(ty, false).unwrap().to_string(),
        "Vec<StoredValue>"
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
fn non_rust_interfaces_have_no_native_type() {
    let modules = [module("interface External {}; dictionary Options { External? item; };")];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let ty = &model.dictionaries["Options"].members[0].1.ty;
    assert_eq!(
        mapper.setter(ty, &ExtendedAttributes::default()).unwrap_err(),
        "External is not implemented in Rust"
    );
}

#[test]
fn a_rooted_union_has_a_lifetime_in_both_conversion_directions() {
    let modules = [module(
        "
        [ImplementedIn=Rust] interface Item {};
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
