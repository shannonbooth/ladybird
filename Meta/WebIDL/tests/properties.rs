/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use webidl::emit::Bindings;
use webidl::input::SourceFile;
use webidl::resolve::{Model, Module};

const GLOBALS: &str = "[Global=Window] interface Window {};
                       [Global=(Worker,DedicatedWorker)] interface DedicatedWorkerGlobalScope {};";

fn emit(name: &str, idl: &str) -> String {
    let modules = [Module::parse(SourceFile {
        path: format!("Example/{name}.idl"),
        text: format!("{GLOBALS} {idl}"),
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
    let branches = members.split("if Condition::").collect::<Vec<_>>();
    assert_eq!(branches.len(), 4);
    assert!(branches[1].starts_with("SecureContext.is_satisfied(realm) {"));
    assert!(branches[1].contains(r#"define_unforgeable_operation(vm, realm, prototype, INTERFACE_NAME, "reset""#));
    assert!(branches[2].starts_with("Globals(&[1]).is_satisfied(realm) {"));
    assert!(branches[2].contains(r#"define_unforgeable_attribute(vm, realm, prototype, INTERFACE_NAME, "id""#));
    assert!(branches[3].starts_with("SecureContext.is_satisfied(realm) {"));
    assert!(branches[3].contains(r#"define_unforgeable_operation(vm, realm, prototype, INTERFACE_NAME, "toString""#));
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
    let second = source.find(r#"Property::attribute("second""#).unwrap();
    let supported = source.find(r#"Property::operation("supported""#).unwrap();
    let later = source
        .find(r#"define_unimplemented_property(vm, prototype, "later")"#)
        .unwrap();
    assert!(first < second && second < supported && supported < later);
    assert_eq!(source.matches("define_unimplemented_property(").count(), 2);
    assert!(!source.contains("Unknown"));
    assert!(!source.contains("Implementation::later"));
}

#[test]
fn observable_arrays_keep_per_attribute_backing_lists_and_convert_before_replacing() {
    let source = emit(
        "Example",
        r#"
        typedef ObservableArray<long> Numbers;
        [ImplementedIn=Rust] interface Example {
            attribute Numbers values;
            readonly attribute ObservableArray<DOMString> labels;
            attribute ObservableArray<(DOMString or undefined)> notes;
            [SecureContext] attribute ObservableArray<long?> extra;
        };"#,
    );
    let (methods, prototype) = source.split_once("fn initialize_prototype(").unwrap();
    assert!(methods.contains("impl ObservableArrayAttribute for ValuesObservableArray"));
    assert!(methods.contains("conversions::to_long(vm, value)"));
    assert!(methods.contains("conversions::to_dom_string(vm, value)"));
    assert!(methods.contains("conversions::nullable_from_js(value, false,"));
    assert!(methods.contains("conversions::MaybeUndefined(idl_value).to_js(cx)"));
    assert!(!methods.contains("fn labels_setter("));
    assert!(!methods.contains("Implementation::values("));
    let (getter, setter) = methods.split_once("fn values_setter(").unwrap();
    assert!(getter.contains("ValuesObservableArray::backing_array(vm, realm, js_value)"));
    let mut remaining = setter;
    for step in [
        "conversions::sequence_from_js(",
        "ValuesObservableArray::convert(",
        "ValuesObservableArray::backing_array(vm, realm, idl_object)",
        "set_the_length::<ValuesObservableArray>",
        "ValuesObservableArray::set_an_indexed_value(",
        "observable_array::append_to_backing_list(",
    ] {
        remaining = remaining.split_once(step).unwrap_or_else(|| panic!("missing {step}")).1;
    }
    assert!(prototype.contains("ValuesObservableArray::backing_array(vm, realm, prototype)"));
    assert!(prototype.contains("LabelsObservableArray::backing_array(vm, realm, prototype)"));
    let secure = prototype
        .split_once("Condition::SecureContext.is_satisfied(realm)")
        .unwrap()
        .1;
    let block = secure.split_once('}').unwrap().0;
    assert!(block.contains("ExtraObservableArray::backing_array(vm, realm, prototype)"));
}

#[test]
fn reflected_attributes_preserve_unscopables_and_reject_unsupported_guards() {
    let module = emit(
        "Element",
        "[ImplementedIn=Rust, Exposed=Window] interface Element { [Exposed=Window, CEReactions, Unscopable, Reflect] attribute DOMString slot; };",
    );
    assert!(module.contains(r#"unscopable_names.push("slot")"#));
    for guard in ["SecureContext", "Experimental", "Exposed=Window"] {
        let modules = [Module::parse(SourceFile {
            path: "DOM/Element.idl".into(),
            text: format!(
                "{GLOBALS} [ImplementedIn=Rust, Exposed=*] interface Element {{ [Reflect, {guard}] attribute DOMString slot; }};"
            ),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let error = Bindings::new(&model).interface("Element").err().unwrap();
        assert!(error.contains("unsupported ["), "{error}");
    }
}

#[test]
fn guarded_entries_stay_in_declaration_order_in_constant_tables() {
    let source = emit(
        "Example",
        "[ImplementedIn=Rust, Exposed=*] interface Example {
        undefined first();
        [Exposed=Window, SecureContext, Experimental] undefined middle();
        undefined last();
    };",
    );
    let table = source
        .split_once("Property::define(vm, realm, prototype, const")
        .unwrap()
        .1;
    let first = table.find(r#"Property::operation("first""#).unwrap();
    let middle = table.find(r#"Property::operation("middle""#).unwrap();
    let conditions = table
        .find(r#".when(&[Condition::SecureContext, Condition::Globals(&[1]), Condition::Experimental("Example.middle")])"#)
        .unwrap();
    let last = table.find(r#"Property::operation("last""#).unwrap();
    assert!(first < middle && middle < conditions && conditions < last);
}
