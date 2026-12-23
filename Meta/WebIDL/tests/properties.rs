/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use webidl::bindings::Bindings;
use webidl::emit::interface::interface;
use webidl::input::SourceFile;
use webidl::resolve::{Model, Module};

fn emit(name: &str, idl: &str) -> String {
    let modules = [Module::parse(SourceFile {
        path: format!("Example/{name}.idl"),
        text: idl.to_owned(),
    })
    .unwrap()];
    let model = Model::resolve(&modules).unwrap();
    let plan = Bindings::new(&model).interface(name).unwrap();
    interface(&plan).into_string()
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
