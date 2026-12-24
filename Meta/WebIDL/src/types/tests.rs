/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::emit::Bindings;
use crate::resolve::Module;

fn module(text: &str) -> Module {
    Module::fixture("Example/Fixture.idl", text).unwrap()
}

#[test]
fn infer_polymorphic_types_from_native_signatures() {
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
    assert_eq!(mapper.rust_type(return_type, UseSite::Result).unwrap().to_string(), "_");
    assert_eq!(
        mapper
            .rust_type(&arguments[0].idl_type, UseSite::Argument)
            .unwrap()
            .to_string(),
        "_"
    );
    let MemberKind::Operation { return_type, .. } = &members[1].member.kind else {
        panic!()
    };
    let tracks = mapper
        .rust_type(&model.resolve_type(return_type), UseSite::Result)
        .unwrap();
    assert_eq!(
        tracks.with_vm_lifetime("'vm"),
        "libjs_rust::api::MarkedVec<'vm, Option<_>>"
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
    let native = |index: usize| {
        mapper
            .rust_type(&arguments[index].idl_type, UseSite::Argument)
            .unwrap()
            .with_vm_lifetime("'vm")
    };
    assert_eq!(
        native(0),
        "libjs_rust::api::MarkedVec<'vm, libjs_rust::api::Gc<libjs_rust::api::BigInt>>"
    );
    assert_eq!(native(1), "crate::bindings::async_sequence::AsyncSequence");
    assert_eq!(native(2), native(1));
    assert_eq!(
        native(3),
        "libjs_rust::api::MarkedVec<'vm, crate::bindings::async_sequence::AsyncSequence>"
    );
}

#[test]
fn frozen_array_inputs_preserve_identity() {
    let modules = [module("dictionary Settings { FrozenArray<object> items; };")];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let idl_type = &model.dictionaries["Settings"].members[0].1.idl_type;
    for site in [UseSite::Argument, UseSite::Conversion, UseSite::Stored] {
        let native = mapper.rust_type(idl_type, site).unwrap();
        assert_eq!(native.to_string(), "crate::bindings::conversions::FrozenArray");
    }
    assert!(!mapper.dictionary_borrows_vm("Settings"));
    assert!(mapper.holds_cells(idl_type));
}

#[test]
fn dictionary_roots_survive_nesting_and_inheritance() {
    let modules = [module(
        "
        dictionary Leaf { sequence<object> list; };
        dictionary Middle { Leaf leaf; };
        dictionary Top : Middle {};
        dictionary Cells { object item; };
        dictionary Unrooted { Cells cells; };
        dictionary Rooted : Cells { record<DOMString, Cells> items; };
        dictionary Recursive { sequence<Recursive> children; };
    ",
    )];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    assert!(mapper.dictionary_borrows_vm("Top"));
    let cells = &model.dictionaries["Unrooted"].members[0].1.idl_type;
    assert!(mapper.holds_cells(cells));
    assert!(!mapper.dictionary_borrows_vm("Unrooted"));
    assert!(mapper.dictionary_borrows_vm("Rooted"));
    assert!(!mapper.dictionary_borrows_vm("Recursive"));
    let field = &model.dictionaries["Leaf"].members[0].1.idl_type;
    assert_eq!(
        mapper.rust_type(field, UseSite::Stored).unwrap().to_string(),
        "libjs_rust::api::MarkedVec<'_, crate::bindings::world::StoredValue>"
    );
}

#[test]
fn unsupported_types_are_errors() {
    let modules = [module("interface Fixture { attribute symbol value; };")];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let MemberKind::Attribute { idl_type, .. } = &model.interfaces["Fixture"].members[0].member.kind else {
        panic!()
    };
    assert!(
        mapper
            .rust_type(idl_type, UseSite::Result)
            .unwrap_err()
            .contains("symbol")
    );
}

#[test]
fn non_rust_interfaces_have_no_native_type() {
    let modules = [module("interface External {}; dictionary Options { External? item; };")];
    let model = Model::resolve(&modules).unwrap();
    let mapper = TypeMapper::new(&model);
    let idl_type = &model.dictionaries["Options"].members[0].1.idl_type;
    assert_eq!(
        mapper.rust_type(idl_type, UseSite::Argument).unwrap_err(),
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
    let idl_type = &model.dictionaries["Options"].members[0].1.idl_type;
    for site in [UseSite::Argument, UseSite::Conversion, UseSite::Stored, UseSite::Result] {
        assert!(mapper.rust_type(idl_type, site).unwrap().borrows_vm());
    }
}

#[test]
fn infer_the_implementation_but_check_the_declared_interface() {
    let modules = [module(
        "[ImplementedIn=Rust] interface Base {};
         [ImplementedIn=Rust] interface Derived : Base {};
         [ImplementedIn=Rust] interface Sink {
             Base copy(Base input);
             setlike<Base>;
         };",
    )];
    let model = Model::resolve(&modules).unwrap();
    let source = Bindings::new(&model).interface("Sink").unwrap().into_string();
    assert!(source.contains("to_polymorphic::<crate::example::fixture::Base, _>"));
    assert!(source.contains("let _: interface::Receiver<crate::example::fixture::Base>"));
    assert!(source.contains("let result: _"));
    assert!(!source.contains("AnyBase"));
}

#[test]
fn event_handlers_follow_the_callback_attribute_through_aliases() {
    let modules = [module(
        "[LegacyTreatNonObjectAsNull] callback Handler = undefined();
         typedef Handler? Listener;
         [ImplementedIn=Rust] interface Sink { attribute Listener onpause; };",
    )];
    let model = Model::resolve(&modules).unwrap();
    model.rust_binding(&model.interfaces["Sink"]).unwrap();
    let source = Bindings::new(&model).interface("Sink").unwrap().into_string();
    assert!(source.contains("event_target::event_handler_attribute"));
    assert!(source.contains("event_target::set_event_handler_attribute"));
}
