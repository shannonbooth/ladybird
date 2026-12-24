/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::path::Path;
use webidl::input::{SourceFile, read_libweb};
use webidl::resolve::{Model, Module};
use webidl::syntax::{DeclarationKind, MemberKind, TypeKind};

fn module(path: &str, text: &str) -> Module {
    Module::parse(SourceFile {
        path: path.into(),
        text: text.into(),
    })
    .unwrap()
}

#[test]
fn resolves_libweb() {
    let inputs = read_libweb(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Libraries/LibWeb")).unwrap();
    let modules = inputs
        .into_iter()
        .map(Module::parse)
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let model = Model::resolve(&modules).unwrap();
    assert!(model.interfaces["TextEncoder"].implemented_in_rust());
    assert!(
        model.interfaces["TextEncoder"]
            .members
            .iter()
            .any(|usage| usage.origin.declaration.name == "TextEncoderCommon")
    );
    assert_eq!(model.interfaces["EventListener"].id, None);
    assert!(model.interfaces["NodeFilter"].id.is_some());
    assert!(model.descendants["Blob"].contains(&"File"));
}

#[test]
fn rejects_invalid_property_keys_after_resolving_typedefs() {
    for operation in [
        "getter DOMString (short index)",
        "getter DOMString (NullableKey key)",
        "setter undefined (InvalidKey key, DOMString value)",
        "deleter boolean (Index index)",
        "getter DOMString (optional DOMString key)",
        "getter DOMString (DOMString... keys)",
    ] {
        let text = format!(
            "interface A {{ {operation}; }};
            typedef DOMString? NullableKey; typedef short InvalidKey; typedef unsigned long Index;"
        );
        let modules = [module("DOM/A.idl", &text)];
        let error = Model::resolve(&modules).unwrap_err();
        assert!(
            error.contains("invalid identifier type for special operation"),
            "{error}"
        );
    }
}

#[test]
fn resolves_partial_mixins_and_distinct_installation_sites() {
    let modules = [
        module(
            "a.idl",
            "A includes M; B includes M; [SecureContext] partial interface mixin M { attribute double c; };",
        ),
        module(
            "b.idl",
            "interface A {}; interface B : A {}; interface mixin M { attribute double b; };",
        ),
        module(
            "c.idl",
            "partial interface A { attribute double a; }; [Exposed=Nobody] partial interface A { attribute double x; };",
        ),
    ];
    let model = Model::resolve(&modules).unwrap();
    let a = &model.interfaces["A"];
    let b = &model.interfaces["B"];
    assert_eq!(a.members.len(), 3);
    assert_eq!(b.members.len(), 2);
    assert_eq!(a.members[2].origin.source.path, "a.idl");
    assert!(std::ptr::eq(a.members[2].member, b.members[1].member));
    assert!(b.members[1].extended_attributes.contains("SecureContext"));
    assert!(!b.members[0].extended_attributes.contains("SecureContext"));
    assert_eq!(
        model.inheritance_stack(b).iter().map(|i| i.name).collect::<Vec<_>>(),
        ["B", "A"]
    );
}

#[test]
fn alias_resolution_keeps_use_site_information() {
    let modules = [module(
        "a.idl",
        "typedef unsigned long Count; typedef sequence<[Clamp] Count?> Counts; interface A { attribute Counts items; };",
    )];
    let model = Model::resolve(&modules).unwrap();
    let MemberKind::Attribute { idl_type, .. } = &model.interfaces["A"].members[0].member.kind else {
        panic!()
    };
    let resolved = model.resolve_type(idl_type);
    assert!(matches!(&idl_type.kind,TypeKind::Named(name) if name.as_str()=="Counts"));
    assert!(matches!(
        &model.definitions["Count"].declaration.kind,
        DeclarationKind::Typedef(_)
    ));
    let TypeKind::Sequence(element) = resolved.kind else {
        panic!()
    };
    assert!(matches!(&element.kind,TypeKind::Named(name) if name.as_str()=="unsigned long"));
    assert!(element.nullable);
    assert!(element.extended_attributes.contains("Clamp"));
}

#[test]
fn reports_invalid_relationships() {
    for (text, message) in [
        ("interface X {}; interface X {};", "duplicate definition"),
        ("interface X { static undefined prototype(); };", "reserved member"),
        ("interface X { static attribute long prototype; };", "reserved member"),
        ("interface X { const long length = 1; };", "reserved member"),
        (
            "interface X { undefined forEach(); iterable<long>; };",
            "conflicts with",
        ),
        (
            "interface X { async iterable<long>; attribute long keys; };",
            "conflicts with",
        ),
        (
            "interface X { readonly maplike<DOMString, long>; long get(); };",
            "conflicts with",
        ),
        ("interface X { attribute long add; setlike<long>; };", "conflicts with"),
        (
            "interface X : Y { iterable<long>; }; interface Y { long keys(); };",
            "conflicts with",
        ),
        (
            "dictionary A { long x; }; dictionary B : A {}; dictionary C : B { double x; };",
            "duplicate member C.x",
        ),
        ("interface X : Y {}; interface Y : X {};", "inheritance cycle"),
        ("dictionary A : B {}; dictionary B : A {};", "inheritance cycle"),
        ("typedef sequence<A> B; typedef (B or double) A;", "recursive typedef"),
        ("interface A : Other {};", "unknown Other"),
        ("interface A {}; A includes Other;", "unknown Mixin"),
        ("partial interface X {};", "partial definition"),
        (
            "dictionary A { double x; }; partial dictionary A { double x; };",
            "duplicate member",
        ),
    ] {
        let modules = [module("test.idl", text)];
        let error = Model::resolve(&modules).unwrap_err();
        assert!(error.contains("test.idl:1:") && error.contains(message), "{error}");
    }
}

#[test]
fn member_names_are_checked_after_merging_declarations() {
    for source in [
        "interface X { attribute long value; undefined value(); };",
        "interface X { undefined value(); static attribute long value; };",
        "interface X { const long value = 0; attribute long value; };",
        "namespace X { readonly attribute long value; undefined value(); };",
        "callback interface X { const long value = 1; long value(); };",
        "interface mixin X { attribute long value; }; partial interface mixin X { attribute long value; };",
        "interface X { attribute long value; }; partial interface X { getter long value(unsigned long index); };",
    ] {
        let modules = [module("test.idl", source)];
        let error = Model::resolve(&modules).unwrap_err();
        assert!(error.contains("duplicate member X.value"), "{error}");
    }

    let modules = [
        module("base.idl", "interface X { attribute long value; }; X includes M;"),
        module("mixin.idl", "interface mixin M { undefined value(); };"),
    ];
    let error = Model::resolve(&modules).unwrap_err();
    assert!(error.starts_with("mixin.idl:1:"), "{error}");
    assert!(error.contains("first defined at base.idl:1:"), "{error}");
}

#[test]
fn overloads_and_inherited_names_remain_distinct() {
    let modules = [module(
        "test.idl",
        "interface Base { attribute long value; };
         interface Derived : Base { long value(); long value(long index); static long value(); };",
    )];
    Model::resolve(&modules).unwrap();
}

#[test]
fn trailing_dictionary_arguments_need_an_optional_default() {
    let types = "dictionary Base {}; dictionary Options : Base {};
         typedef Options Alias;
         typedef (DOMString or Alias) Choice;";
    for member in [
        "undefined run(Options options);",
        "undefined run(optional Options options);",
        "undefined run(Alias options, optional boolean flag);",
        "undefined run(Choice options, DOMString... rest);",
        "undefined run((Choice or long) options);",
        "constructor(Options options);",
        "async_iterable<long>(optional Options options);",
    ] {
        let body = module("sink.idl", &format!("interface Sink {{\n    {member}\n}};"));
        let error = Model::resolve(&[module("types.idl", types), body]).unwrap_err();
        assert!(error.starts_with("sink.idl:2:"), "{error}");
        assert!(
            error.contains("dictionary argument options must be optional and have a default value"),
            "{error}"
        );
    }
}

#[test]
fn dictionary_defaults_depend_on_required_members_and_following_arguments() {
    let modules = [module(
        "test.idl",
        r#"
        dictionary Options {};
        dictionary Base {};
        partial dictionary Base { required long id; };
        dictionary WithIdentifier : Base {};
        typedef (Options or DOMString) Choice;
        callback Received = undefined(Options options);
        interface Sink {
            constructor(WithIdentifier input);
            undefined consume(Options options, long requiredArgument);
            undefined configure(optional Options options = {});
            undefined choose(optional Choice choice = "");
            undefined multiple(sequence<Options> options);
            Options? result();
        };
        "#,
    )];
    Model::resolve(&modules).unwrap();
}

#[test]
fn union_members_must_remain_distinguishable_after_expanding_typedefs() {
    let prefix = "
        interface Base {};
        interface Child : Base {};
        dictionary Options {};
        callback interface Handler { undefined notify(); };
        typedef (boolean or DOMString) Scalar;
        typedef long? Number;
        typedef any Anything;
        typedef Promise<long> Pending;
    ";
    for idl_type in [
        "(double or float)",
        "(Base or Child)",
        "(Scalar or (boolean or long))",
        "(Anything or long)",
        "(Pending or long)",
        "(Number or DOMString?)",
        "(Number or Options)",
        "(Options or Handler)",
        "(Handler or undefined)",
        "(FrozenArray<long> or async_sequence<long>)",
    ] {
        let modules = [module("test.idl", &format!("{prefix} typedef {idl_type} Choice;"))];
        let error = Model::resolve(&modules).unwrap_err();
        assert!(
            error.contains("union members must be distinguishable"),
            "{idl_type}: {error}"
        );
    }
    let modules = [module(
        "test.idl",
        &format!("{prefix} typedef (Scalar? or bigint or long or undefined) Choice;"),
    )];
    Model::resolve(&modules).unwrap();
}

#[test]
fn nullable_types_cannot_hide_invalid_inner_types_in_aliases() {
    let prefix = "
        dictionary Options {};
        typedef (boolean or long?) Scalar;
        typedef (DOMString or Options) Choice;
        typedef long? Number;
        typedef any Anything;
        typedef Promise<long> Pending;
    ";
    for idl_type in [
        "Scalar?",
        "Choice?",
        "Number?",
        "Anything?",
        "Pending?",
        "(Options? or long)",
    ] {
        let modules = [module("test.idl", &format!("{prefix} typedef {idl_type} Invalid;"))];
        let error = Model::resolve(&modules).unwrap_err();
        assert!(error.contains("nullable"), "{idl_type}: {error}");
    }
}

#[test]
fn async_sequences_are_not_attribute_or_constant_types() {
    for member in [
        "attribute async_sequence<long> values;",
        "readonly attribute Stream? values;",
        "static attribute Stream values;",
        "const Stream INVALID = 1;",
    ] {
        let modules = [module(
            "test.idl",
            &format!("typedef async_sequence<long> Stream; interface Example {{ {member} }};"),
        )];
        let error = Model::resolve(&modules).unwrap_err();
        assert!(error.contains("async_sequence"), "{member}: {error}");
    }
}

#[test]
fn operation_arguments_cannot_hide_a_nullable_dictionary_behind_a_typedef() {
    for idl_type in ["Options?", "Alias?", "NullableOptions"] {
        let modules = [module(
            "test.idl",
            &format!(
                "dictionary Options {{ required long id; }};
                 typedef Options Alias;
                 typedef Options? NullableOptions;
                 interface Sink {{ undefined run({idl_type} options, long count); }};"
            ),
        )];
        let error = Model::resolve(&modules).unwrap_err();
        assert!(
            error.contains("dictionary argument options must not be nullable"),
            "{error}"
        );
    }
}

#[test]
fn observable_arrays_are_regular_interface_attributes() {
    let modules = [module(
        "array.idl",
        "typedef ObservableArray<DOMString?> Names;
         interface Group { readonly attribute Names names; };
         partial interface Group { attribute ObservableArray<long> values; };
         interface mixin Labels { attribute Names labels; };
         Group includes Labels;",
    )];
    Model::resolve(&modules).unwrap();

    for source in [
        "interface Group { static attribute Names names; };",
        "namespace Group { readonly attribute Names names; };",
        "interface Group { Names names(); };",
        "interface Group { undefined append(Names names); };",
        "interface Group { constructor(ObservableArray<DOMString> names); };",
        "[LegacyFactoryFunction=Make(Names names)] interface Group {};",
        "interface Group { attribute (Names or long) names; };",
        "interface Group { attribute FrozenArray<Names> names; };",
        "interface Group { iterable<Names>; };",
        "dictionary Group { Names names; };",
        "callback Group = undefined(Names names);",
        "typedef Promise<Names> Group;",
    ] {
        let modules = [
            module("types.idl", "typedef ObservableArray<DOMString> Names;"),
            module("group.idl", source),
        ];
        let error = Model::resolve(&modules).unwrap_err();
        assert!(error.starts_with("group.idl:1:"), "{error}");
        assert!(
            error.contains("ObservableArray requires a regular interface attribute"),
            "{source}: {error}"
        );
    }
}

#[test]
fn observable_arrays_check_the_resolved_element_and_outer_nullability() {
    for element in [
        "Options",
        "Alias",
        "sequence<long>",
        "Values",
        "record<DOMString, boolean>",
        "ObservableArray<long>",
        "Numbers",
    ] {
        let modules = [module(
            "array.idl",
            &format!(
                "dictionary Options {{}};
                 typedef Options Alias;
                 typedef sequence<long> Values;
                 typedef ObservableArray<double> Numbers;
                 interface Group {{ attribute ObservableArray<{element}> entries; }};"
            ),
        )];
        let error = Model::resolve(&modules).unwrap_err();
        assert!(error.contains("ObservableArray cannot contain"), "{element}: {error}");
    }
    for idl_type in ["ObservableArray<long>?", "Numbers?"] {
        let modules = [module(
            "array.idl",
            &format!("typedef ObservableArray<long> Numbers; interface Group {{ attribute {idl_type} values; }};"),
        )];
        let error = Model::resolve(&modules).unwrap_err();
        assert!(error.contains("ObservableArray must not be nullable"), "{error}");
    }
}

#[test]
fn unknown_types_are_diagnosed_at_their_use_site() {
    for (source, message) in [
        ("typedef sequence<Missing> Items;", "18: unknown type Missing"),
        (
            "callback Handler = undefined(Missing input);",
            "30: unknown type Missing",
        ),
        (
            "interface mixin M {}; dictionary D { M value; };",
            "M does not name a type",
        ),
    ] {
        let modules = [module("bad.idl", source)];
        let error = Model::resolve(&modules).unwrap_err();
        assert!(error.starts_with("bad.idl:1:") && error.ends_with(message), "{error}");
    }
    let modules = [module("todo.idl", "interface X { [FIXME] attribute FutureType x; };")];
    Model::resolve(&modules).unwrap();
}

#[test]
fn opaque_promises_do_not_require_a_native_fulfillment_type() {
    let modules = [module(
        "Example/Test.idl",
        "interface External {};
         typedef Promise<External> Pending;
         [ImplementedIn=Rust] interface Opaque { Pending forward(Promise<External> input); };
         [ImplementedIn=Rust] interface Direct { Pending forward(External input); };",
    )];
    let model = Model::resolve(&modules).unwrap();
    model.rust_binding(&model.interfaces["Opaque"]).unwrap();
    let error = model.rust_binding(&model.interfaces["Direct"]).unwrap_err();
    assert!(error.contains("External is not implemented in Rust"), "{error}");

    let modules = [module("bad.idl", "interface X { Promise<Missing> get(); };")];
    assert!(Model::resolve(&modules).unwrap_err().contains("unknown type Missing"));
}

#[test]
fn rust_bindings_require_the_ancestors_used_by_inherited_getters() {
    for (members, inherited) in [
        (
            "readonly attribute unsigned long length; getter DOMString (unsigned long index);",
            "",
        ),
        ("getter DOMString (DOMString name);", ""),
        ("readonly attribute long x;", "inherit attribute long x;"),
    ] {
        let modules = [module(
            "Example/Test.idl",
            &format!(
                "interface External {{ {members} }};
             [ImplementedIn=Rust] interface Mid : External {{}};
             [ImplementedIn=Rust] interface Leaf : Mid {{ {inherited} }};"
            ),
        )];
        let model = Model::resolve(&modules).unwrap();
        let error = model.rust_binding(&model.interfaces["Leaf"]).unwrap_err();
        assert!(error.contains("External is not implemented in Rust"), "{error}");
    }
}

#[test]
fn rust_bindings_require_a_complete_native_api() {
    let modules = [module(
        "Example/Test.idl",
        "
        interface External {};
        [ImplementedIn=Rust] interface Base {};
        interface ExternalChild : Base {};
        [ImplementedIn=Rust] interface Child : External {};
        [ImplementedIn=Rust] interface Grandchild : Child {};
        interface Owner { [LegacyUnforgeable] readonly attribute long id; };
        [ImplementedIn=Rust] interface Parent : Owner {};
        [ImplementedIn=Rust] interface InheritsId : Parent {};
        [ImplementedIn=Rust] interface Factory { Child create(); };
        [ImplementedIn=Rust] interface Item {};
        typedef Item Alias;
        dictionary Tree { sequence<Tree> children; Alias item; };
        dictionary Options : Tree { sequence<(long or External)> values; };
        callback Handler = undefined(Options options);
        [ImplementedIn=Rust] interface Complete { constructor(optional Tree tree = {}); };
        [ImplementedIn=Rust] interface Incomplete { undefined listen(Handler handler); };
        [ImplementedIn=Rust] interface Placeholder { [FIXME] undefined later(); };
        [ImplementedIn=Rust] interface Consumer { undefined inspect(Base base); };
    ",
    )];
    let model = Model::resolve(&modules).unwrap();
    model.rust_binding(&model.interfaces["Grandchild"]).unwrap();
    model.rust_binding(&model.interfaces["Factory"]).unwrap();
    model.rust_binding(&model.interfaces["Complete"]).unwrap();
    model.rust_binding(&model.interfaces["Placeholder"]).unwrap();
    for (name, reason) in [
        ("External", "External is not implemented in Rust"),
        ("Base", "ExternalChild is not implemented in Rust"),
        ("Child", "External is not implemented in Rust"),
        ("InheritsId", "Owner is not implemented in Rust"),
        ("Incomplete", "Options.values: External is not implemented in Rust"),
        ("Consumer", "ExternalChild is not implemented in Rust"),
    ] {
        let error = model.rust_binding(&model.interfaces[name]).unwrap_err();
        assert!(error.contains(reason), "{name}: {error}");
    }
}

#[test]
fn raw_js_results_only_skip_the_return_conversion() {
    let modules = [module(
        "Example/Test.idl",
        "
        interface External {};
        [ImplementedIn=Rust] interface Ready {
            [ReturnsJSValue] readonly attribute External? target;
            [ReturnsJSValue] sequence<External> path();
        };
        [ImplementedIn=Rust] interface Writable { [ReturnsJSValue] attribute External target; };
        [ImplementedIn=Rust] interface Consumer { [ReturnsJSValue] External inspect(External input); };
        ",
    )];
    let model = Model::resolve(&modules).unwrap();
    model.rust_binding(&model.interfaces["Ready"]).unwrap();
    for name in ["Writable", "Consumer"] {
        let error = model.rust_binding(&model.interfaces[name]).unwrap_err();
        assert!(error.contains("External is not implemented in Rust"), "{error}");
    }
}

#[test]
fn legacy_callback_conversion_requires_a_supported_handler() {
    let modules = [module(
        "test.idl",
        "[LegacyTreatNonObjectAsNull] callback Fn = undefined();
         [ImplementedIn=Rust] interface X { undefined run(Fn? handler); };",
    )];
    let model = Model::resolve(&modules).unwrap();
    let error = model.rust_binding(&model.interfaces["X"]).unwrap_err();
    assert!(error.contains("[LegacyTreatNonObjectAsNull] callback Fn"), "{error}");
}

#[test]
fn exposure_is_intersected_per_host_after_including_mixins() {
    let modules = [module(
        "test.idl",
        "
        [Global=Window, Exposed=Window] interface Window {};
        [Global=(Worker,DedicatedWorker), Exposed=DedicatedWorker] interface Dedicated {};
        [Global=(Worker,SharedWorker), Exposed=SharedWorker] interface Shared {};
        interface mixin M {
            [Exposed=Window] attribute long windowOnly;
            [Exposed=(Window,Worker), SecureContext] attribute long both;
            [Exposed=DedicatedWorker] undefined dedicatedOnly();
        };
        [ImplementedIn=Rust, Exposed=Worker] interface A {};
        [ImplementedIn=Rust, Exposed=Window] interface B {};
        A includes M;
        B includes M;
    ",
    )];
    let model = Model::resolve(&modules).unwrap();
    let worker = &model.interfaces["A"].members;
    assert_eq!(worker.len(), 2);
    assert!(worker[0].exposure.is_none());
    assert!(worker[0].extended_attributes.contains("Exposed"));
    assert!(worker[0].extended_attributes.contains("SecureContext"));
    assert_eq!(
        worker[1].exposure.as_ref().unwrap().iter().copied().collect::<Vec<_>>(),
        [model.interfaces["Dedicated"].id.unwrap()]
    );
    let window = &model.interfaces["B"].members;
    assert_eq!(window.len(), 2);
    assert!(window.iter().all(|member| member.exposure.is_none()));
    assert!(
        window
            .iter()
            .all(|member| member.extended_attributes.contains("Exposed"))
    );
}

#[test]
fn undeclared_globals_are_reported_before_intersection() {
    for idl in [
        "[Exposed=Widnow] interface A {};",
        "[Exposed=Window, ImplementedIn=Rust] interface A { [Exposed=(Window,Widnow)] undefined f(); };",
        "[Exposed=Window, ImplementedIn=Rust] interface A {}; [Exposed=Widnow] partial interface A { undefined f(); };",
    ] {
        let modules = [module(
            "A.idl",
            &format!("[Global=Window] interface Window {{}}; {idl}"),
        )];
        let model = Model::resolve(&modules).unwrap();
        assert!(model.undeclared_globals["Widnow"].starts_with("A.idl:1:"));
    }
}
