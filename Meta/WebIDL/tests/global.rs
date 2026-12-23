/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::path::Path;

use webidl::emit::Bindings;
use webidl::emit::registry::registry;
use webidl::input::{SourceFile, read_libweb};
use webidl::parser;
use webidl::resolve::{Model, Module};

fn fixture(idl: &str) -> Module {
    Module::parse(SourceFile {
        path: "Example/Realm.idl".to_owned(),
        text: idl.to_owned(),
    })
    .unwrap()
}

#[test]
fn global_requires_an_identifier_or_identifier_list() {
    for attribute in [
        "Global",
        "Global=*",
        "Global=42",
        "Global=(Name, 42)",
        "Global=\"Name\"",
    ] {
        assert!(parser::parse(&format!("[{attribute}] interface Realm {{}};")).is_err());
    }
}

#[test]
fn global_rejects_constructors_and_incompatible_property_hooks() {
    for (member, reason) in [
        ("constructor();", "a constructor"),
        ("getter long (unsigned long key);", "an indexed property getter"),
        ("setter undefined (unsigned long key, long value);", "a property setter"),
        ("setter undefined (DOMString key, long value);", "a property setter"),
    ] {
        let modules = [fixture(&format!("[Global=Realm] interface Realm {{ {member} }};"))];
        let error = Model::resolve(&modules).unwrap_err();
        assert!(
            error.contains(&format!("[Global] interface Realm cannot define {reason}")),
            "{error}"
        );
    }
}

#[test]
fn global_limits_inheritance() {
    let modules = [fixture(
        "[Global=Realm] interface Realm {}; interface Derived : Realm {};",
    )];
    let error = Model::resolve(&modules).unwrap_err();
    assert!(error.contains("Derived cannot inherit from [Global] interface Realm"));

    for declarations in [
        "[Global=Realm, LegacyOverrideBuiltIns] interface Realm { getter long (DOMString key); };",
        "[LegacyOverrideBuiltIns] interface Base { getter long (DOMString key); };
         interface Middle : Base {};
         [Global=Realm] interface Realm : Middle {};",
    ] {
        let modules = [fixture(declarations)];
        let error = Model::resolve(&modules).unwrap_err();
        assert!(error.contains("[Global] on Realm conflicts with [LegacyOverrideBuiltIns]"));
    }
}

#[test]
fn global_on_a_partial_interface_belongs_to_the_interface_defining_the_named_getter() {
    let modules = [fixture(
        r#"[ImplementedIn=Rust, Exposed=Example] interface Realm {};
           [Global=Example] partial interface Realm { getter DOMString (DOMString key); };"#,
    )];
    let model = Model::resolve(&modules).unwrap();
    assert_eq!(
        model.interfaces["Realm"].extended_attributes.get("Global"),
        Some("Example")
    );
    let module = Bindings::new(&model).interface("Realm").unwrap().into_string();
    assert!(module.contains("fn create_named_properties_object("));

    let modules = [fixture(
        r#"interface Realm { getter DOMString (DOMString key); };
           [Global=Example] partial interface Realm {};"#,
    )];
    let error = Model::resolve(&modules).unwrap_err();
    assert!(error.contains("[Global] requires a named getter on the same partial interface"));
}

#[test]
fn global_members_belong_to_the_instance_and_the_named_getter_to_its_prototype_chain() {
    let modules = [fixture(
        r#"[ImplementedIn=Rust] interface Base {};
           [ImplementedIn=Rust, Global=Example, Exposed=Example] interface Realm : Base {
               readonly attribute long size;
               undefined reset();
               getter DOMString (DOMString key);
               const long ANSWER = 42;
               iterable<DOMString, DOMString>;
           };"#,
    )];
    let model = Model::resolve(&modules).unwrap();
    let module = Bindings::new(&model).interface("Realm").unwrap().into_string();
    let named = module.split_once("fn create_named_properties_object(").unwrap().1;
    let (named, rest) = named.split_once("fn initialize_global_object(").unwrap();
    assert!(named.contains(r#"NamedPropertiesObjectClass::new("RealmProperties")"#));
    assert!(named.contains("interface::interface_prototype_object(realm, super::base::INTERFACE_NAME)"));
    let (instance, rest) = rest.split_once("fn initialize_prototype(").unwrap();
    let operations = instance
        .find(r#"define_operation(vm, realm, instance, "reset""#)
        .unwrap();
    let attributes = instance
        .find(r#"define_attribute(vm, realm, instance, "size""#)
        .unwrap();
    let iterator = instance.find("iterable::define_pair_iterator_properties(").unwrap();
    let references = instance
        .find("define_exposed_interfaces(vm, realm, instance, exposed)")
        .unwrap();
    assert!(operations < attributes && attributes < iterator && iterator < references);
    let prototype = rest.split_once("fn initialize_constructor(").unwrap().0;
    assert!(prototype.contains("intrinsics::named_properties_object(vm, realm, INTERFACE_NAME)"));
    assert!(prototype.contains("interface::define_constants(vm, prototype, &CONSTANTS)"));
    assert!(!prototype.contains("define_attribute("));
    assert!(!prototype.contains("define_operation("));
    assert!(!prototype.contains("define_pair_iterator_properties("));
}

#[test]
fn global_registry_uses_ordinary_hooks_and_installs_a_separate_named_properties_object() {
    let libweb = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Libraries/LibWeb");
    let mut modules = read_libweb(&libweb)
        .unwrap()
        .into_iter()
        .map(Module::parse)
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    modules.push(fixture(
        r#"[ImplementedIn=Rust, Global=(Example,Test), Exposed=Example] interface Realm {
               getter DOMString (DOMString key);
           };
           [ImplementedIn=Rust, Global=Other, Exposed=Other] interface Other {};"#,
    ));
    let model = Model::resolve(&modules).unwrap();
    let bindings = Bindings::new(&model);
    let global = bindings.interface("Realm").unwrap().into_string();
    assert!(global.contains("let proto = realm.intrinsics().object_prototype(vm);"));
    let ordinary = bindings.interface("Other").unwrap().into_string();
    assert!(!ordinary.contains("named_properties_object("));
    let storage = bindings.interface("Storage").unwrap().into_string();
    assert!(!storage.contains("named_properties_object("));
    assert!(!storage.contains("initialize_global_object("));

    let registry = registry(&model).unwrap();
    let objects = registry["interface_objects"].as_str().unwrap();
    assert!(objects.contains(r#"interface_prototype_object_host_class("Realm", true)"#));
    assert!(objects.contains("create_named_properties_object: Some(super::realm::create_named_properties_object)"));
    assert!(objects.contains("super::realm::initialize_global_object(vm, realm, global, &REALM_EXPOSED_INTERFACES)"));
    let classes = registry["wrapper_classes"].as_str().unwrap();
    let global = classes
        .split_once("static REALM_WRAPPER_LEGACY_PLATFORM_OBJECT_INFO")
        .unwrap()
        .1;
    assert!(global.contains("has_global_interface_extended_attribute: true"));
    assert!(global.contains("super::realm::web_rust_realm_named_item_value"));
    assert!(global.contains("super::realm::web_rust_realm_is_supported_property_name"));
    assert!(global.contains("web_bindings_global_platform_object_hooks"));
    assert!(global.contains("JS_HOST_CLASS_IMMUTABLE_PROTOTYPE"));
    assert!(global.contains("JS_HOST_CLASS_IS_GLOBAL_OBJECT"));
    assert!(!global.contains("web_bindings_legacy_platform_object_hooks"));
}
