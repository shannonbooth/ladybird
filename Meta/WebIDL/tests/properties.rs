/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use webidl::emit::Bindings;
use webidl::input::SourceFile;
use webidl::resolve::{Model, Module};

fn emit(name: &str, idl: &str) -> String {
    let modules = [Module::parse(SourceFile {
        path: format!("Example/{name}.idl"),
        text: idl.to_owned(),
    })
    .unwrap()];
    let model = Model::resolve(&modules).unwrap();
    Bindings::new(&model).interface(name).unwrap().into_string()
}

#[test]
fn named_special_operations_keep_their_declaration_order() {
    let module = emit("Storage", include_str!("../../../Libraries/LibWeb/HTML/Storage.idl"));
    let prototype = module.split_once("fn initialize_prototype(").unwrap().1;
    let mut remaining = prototype;
    for property in ["length", "key", "getItem", "setItem", "removeItem", "clear"] {
        let name = format!("{property:?}");
        assert_eq!(prototype.matches(&name).count(), 1);
        remaining = remaining.split_once(&name).unwrap().1;
    }
}

#[test]
fn unforgeable_members_check_exposure_and_install_operations_before_attributes() {
    let module = emit(
        "Example",
        r#"[ImplementedIn=Rust, Exposed=(Window,Worker)] interface Example {
            [LegacyUnforgeable, Exposed=Window] readonly attribute long id;
            [LegacyUnforgeable, SecureContext] undefined reset();
            [LegacyUnforgeable, SecureContext] stringifier;
        };"#,
    );
    let members = module.split_once("fn define_unforgeable_members(").unwrap().1;
    let (members, prototype) = members.split_once("fn initialize_prototype(").unwrap();
    let branches = members.split("if interface::").collect::<Vec<_>>();
    assert_eq!(branches.len(), 4);
    assert!(branches[1].starts_with("realm_is_secure_context(realm) {"));
    assert!(branches[1].contains(r#"define_unforgeable_operation(vm, realm, prototype, "reset""#));
    assert!(branches[2].starts_with("realm_is_window(realm) {"));
    assert!(branches[2].contains(r#"define_unforgeable_attribute(vm, realm, prototype, INTERFACE_NAME, "id""#));
    assert!(branches[3].starts_with("realm_is_secure_context(realm) {"));
    assert!(branches[3].contains(r#"define_unforgeable_operation(vm, realm, prototype, "toString""#));
    assert!(!prototype.contains("define_unforgeable_"));
}

#[test]
fn placeholders_keep_their_property_slots_and_need_no_native_types() {
    let source = emit(
        "Example",
        "
        [ImplementedIn=Rust] interface Example {
            [FIXME] readonly attribute Unknown first;
            readonly attribute long second;
            [FIXME] Unknown later(Unknown value);
            [FIXME] Unknown later();
            [FIXME] Unknown supported(Unknown value);
            undefined supported();
        };
    ",
    );
    let first = source
        .find(r#"define_unimplemented_property(vm, prototype, "first")"#)
        .unwrap();
    let second = source
        .find(r#"define_attribute(vm, realm, prototype, "second""#)
        .unwrap();
    let supported = source
        .find(r#"define_operation(vm, realm, prototype, "supported""#)
        .unwrap();
    let later = source
        .find(r#"define_unimplemented_property(vm, prototype, "later")"#)
        .unwrap();
    assert!(first < second && second < supported && supported < later);
    assert_eq!(source.matches("define_unimplemented_property(").count(), 2);
    assert!(!source.contains("Unknown"));
    assert!(!source.contains("Implementation::later"));
}
