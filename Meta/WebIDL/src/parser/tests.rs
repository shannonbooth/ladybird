/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::*;
use crate::syntax::{AttributeModifier, MemberKind, SpecialOperation, TypeKind, TypeName};

#[test]
fn declaration_and_member_spans_are_byte_ranges() {
    let source = r#"// α
        [Exposed=(Window, Worker), ImplementedIn=Rust] interface Example : Parent {
            /* β */ readonly attribute [FlyString] DOMString label;
            [ImplementedAs=add] undefined append(DOMString... items);
        }; // γ
        Example includes More;
    "#;
    let declarations = parse(source).unwrap();
    let text = |span: Span| &source[span.start..span.end];
    let example = &declarations[0];
    assert!(text(example.span).starts_with("[Exposed"));
    assert!(text(example.span).ends_with("};"));
    assert_eq!(example.extended_attributes.get("Exposed"), Some("(Window, Worker)"));
    assert_eq!(example.extended_attributes.get("ImplementedIn"), Some("Rust"));

    let DeclarationKind::Interface { parent, members, .. } = &example.kind else {
        panic!()
    };
    assert_eq!(parent.as_deref(), Some("Parent"));
    assert_eq!(text(members[0].span), "readonly attribute [FlyString] DOMString label;");
    let MemberKind::Attribute {
        idl_type,
        readonly: true,
        ..
    } = &members[0].kind
    else {
        panic!()
    };
    assert_eq!(text(idl_type.span), "[FlyString] DOMString");
    assert!(idl_type.extended_attributes.contains("FlyString"));
    assert_eq!(members[1].extended_attributes.get("ImplementedAs"), Some("add"));
    let MemberKind::Operation { arguments, .. } = &members[1].kind else {
        panic!()
    };
    assert!(arguments[0].is_variadic());
    assert_eq!(text(arguments[0].span), "DOMString... items");
    assert_eq!(text(declarations[1].span), "Example includes More;");
    assert!(matches!(&declarations[1].kind, DeclarationKind::Includes { mixin } if mixin == "More"));
}

#[test]
fn preserves_nested_type_attributes_and_defaults() {
    let source = r#"
        typedef sequence<([AllowShared] ArrayBuffer or DOMString)?> Values;
        partial dictionary Example {
            required [EnforceRange] unsigned long long _namespace;
            unrestricted double scale = -3.4e+38;
            unsigned long mask = 0xFF;
            Values items = [];
        };
        callback Handler = Promise<undefined> (
            optional [Clamp] unsigned short number = 0,
            optional DOMString separators = "// ;,)]",
            optional Example options = {}
        );
    "#;
    let declarations = parse(source).unwrap();
    let DeclarationKind::Typedef(idl_type) = &declarations[0].kind else {
        panic!()
    };
    let TypeKind::Sequence(element) = &idl_type.kind else {
        panic!()
    };
    let TypeKind::Union(types) = &element.kind else {
        panic!()
    };
    assert!(element.nullable);
    assert!(types[0].extended_attributes.contains("AllowShared"));
    assert!(!types[1].extended_attributes.contains("AllowShared"));

    assert!(declarations[1].partial);
    let DeclarationKind::Dictionary { members, .. } = &declarations[1].kind else {
        panic!()
    };
    assert_eq!(members[0].name, "namespace");
    assert!(members[0].required);
    assert!(members[0].extended_attributes.contains("EnforceRange"));
    assert!(members[0].idl_type.is(TypeName::UnsignedLongLong));
    assert_eq!(members[1].default_value, Some(DefaultValue::Number("-3.4e+38".into())));
    assert_eq!(members[2].default_value, Some(DefaultValue::Number("0xFF".into())));
    assert_eq!(members[3].default_value, Some(DefaultValue::EmptySequence));

    let DeclarationKind::Callback { arguments, .. } = &declarations[2].kind else {
        panic!()
    };
    assert!(arguments[0].is_optional());
    assert!(arguments[0].idl_type.extended_attributes.contains("Clamp"));
    assert_eq!(
        arguments[1].default_value(),
        Some(&DefaultValue::String("// ;,)]".into()))
    );
    assert_eq!(arguments[2].default_value(), Some(&DefaultValue::EmptyDictionary));
}

#[test]
fn interface_members_keep_their_declaration_kind() {
    let source = r#"
        [LegacyFactoryFunction=Image(optional unsigned long width, optional unsigned long height)]
        interface Example {
            constructor();
            stringifier attribute DOMString name;
            getter DOMString? (unsigned long index);
            async iterable<DOMString, Item>(optional Options options = {});
        };
        partial interface mixin Extra { const unsigned short MASK = 0x30; };
        namespace Helper { readonly attribute boolean enabled; };
        enum State { "on", "off", };
    "#;
    let declarations = parse(source).unwrap();
    assert_eq!(
        declarations[0].extended_attributes.get("LegacyFactoryFunction"),
        Some("Image(optional unsigned long width, optional unsigned long height)")
    );
    let DeclarationKind::Interface { members, .. } = &declarations[0].kind else {
        panic!()
    };
    assert!(matches!(members[0].kind, MemberKind::Constructor { .. }));
    assert!(matches!(
        members[1].kind,
        MemberKind::Attribute {
            modifier: AttributeModifier::Stringifier,
            ..
        }
    ));
    assert!(matches!(
        members[2].kind,
        MemberKind::Operation {
            name: None,
            special: Some(SpecialOperation::Getter),
            ..
        }
    ));
    assert!(matches!(
        members[3].kind,
        MemberKind::AsyncIterable { key_type: Some(_), .. }
    ));
    assert!(declarations[1].partial);
    assert!(matches!(
        declarations[1].kind,
        DeclarationKind::Interface {
            kind: InterfaceKind::Mixin,
            ..
        }
    ));
    assert!(matches!(
        declarations[2].kind,
        DeclarationKind::Interface {
            kind: InterfaceKind::Namespace,
            ..
        }
    ));
    assert!(matches!(&declarations[3].kind, DeclarationKind::Enumeration(values) if values == &["on", "off"]));
}

#[test]
fn type_productions_limit_nullability_and_union_members() {
    for idl_type in [
        "any?",
        "Promise<long>?",
        "Promise<[Clamp] long>",
        "sequence<any?>",
        "(any or DOMString)",
        "(long or Promise<DOMString>)",
        "([Clamp] (short or DOMString) or boolean)",
    ] {
        assert!(parse(&format!("typedef {idl_type} Alias;")).is_err(), "{idl_type}");
    }
    for idl_type in [
        "any",
        "Promise<any>",
        "Promise<DOMString?>",
        "sequence<any>?",
        "((short or DOMString) or boolean)?",
    ] {
        parse(&format!("typedef {idl_type} Alias;")).unwrap();
    }
}

#[test]
fn generic_types_enforce_their_own_parameter_grammar() {
    for idl_type in [
        "sequence",
        "Promise<>",
        "Promise<long, long>",
        "FrozenArray<DOMString, boolean>",
        "record<DOMString>",
        "record<DOMString?, long>",
        "record<long, DOMString>",
        "record<DOMString, long, boolean>",
        "Foo<long>",
    ] {
        assert!(parse(&format!("typedef {idl_type} Alias;")).is_err(), "{idl_type}");
    }
    for key in ["ByteString", "DOMString", "USVString"] {
        let source = format!("typedef record<{key}, [Clamp] unsigned long>? Alias;");
        let declarations = parse(&source).unwrap();
        let DeclarationKind::Typedef(idl_type) = &declarations[0].kind else {
            panic!()
        };
        assert!(idl_type.nullable);
        let TypeKind::Record(parameters) = &idl_type.kind else {
            panic!()
        };
        assert!(parameters[1].extended_attributes.contains("Clamp"));
    }
}

#[test]
fn keywords_are_allowed_only_in_their_name_productions() {
    let declarations = parse(
        "interface Example {
            attribute boolean required;
            boolean includes(object _object, DOMString constructor, long unrestricted);
        };",
    )
    .unwrap();
    let DeclarationKind::Interface { members, .. } = &declarations[0].kind else {
        panic!()
    };
    let MemberKind::Operation { arguments, .. } = &members[1].kind else {
        panic!()
    };
    assert_eq!(arguments[0].name, "object");
    for source in [
        "interface long {};",
        "dictionary D { long readonly; };",
        "interface A { attribute long constructor; };",
        "interface A { undefined getter(); };",
        "interface A { undefined f(object object); };",
        "interface A { undefined f(long optional); };",
        "typedef long Uint8Array;",
    ] {
        assert!(parse(source).is_err(), "{source}");
    }
}

#[test]
fn each_declaration_allows_only_its_member_productions() {
    for source in [
        "partial interface A { constructor(); };",
        "interface mixin M { constructor(); };",
        "interface mixin M { static undefined f(); };",
        "interface mixin M { getter DOMString (unsigned long index); };",
        "namespace N { attribute long value; };",
        "partial namespace N { stringifier; };",
        "namespace N { static long f(); };",
        "callback interface C { readonly attribute long value; };",
        "callback interface C { iterable<long>; };",
    ] {
        assert!(parse(source).is_err(), "{source}");
    }
    parse(
        "partial interface A { static long f(); };
         interface mixin M { stringifier; attribute long value; };
         namespace N { readonly attribute long value; };
         callback interface C { const long VALUE = 1; undefined f(); };
         interface Async { async_iterable<long>(optional boolean reverse = false); };",
    )
    .unwrap();
}

#[test]
fn constants_and_default_values_have_different_grammars() {
    for constant in [
        "long? X = 1",
        "any X = 1",
        "DOMString X = 1",
        "long X = null",
        "long X = undefined",
    ] {
        assert!(
            parse(&format!("interface A {{ const {constant}; }};")).is_err(),
            "{constant}"
        );
    }
    parse(
        "interface A {
            const unrestricted double MINUS_INFINITY = -Infinity;
            undefined f(optional any value = undefined, optional long? count = null);
        };",
    )
    .unwrap();
}

#[test]
fn tokenization_uses_the_longest_match() {
    let declarations = parse(
        "interface -InfinityTest {
            const long MASK = -077;
            const unrestricted double MINUS_INFINITY = -Infinity;
            const double EXPONENT = 09e2;
            const double FRACTION = 08.5;
        };",
    )
    .unwrap();
    assert_eq!(declarations[0].name, "-InfinityTest");
}

#[test]
fn enumeration_values_are_distinct_case_sensitive_strings() {
    parse(r#"enum Choice { "on", "ON", "", };"#).unwrap();
    for duplicate in ["on", ""] {
        let source = format!(r#"enum Choice {{ "{duplicate}", "off", "{duplicate}" }};"#);
        let error = parse(&source).unwrap_err();
        assert_eq!(error.offset, source.rfind(&format!(r#""{duplicate}""#)).unwrap());
        assert!(error.message.contains("duplicate enumeration value"));
        assert!(error.message.contains("Choice"));
    }
}

#[test]
fn reports_invalid_token_offsets() {
    for test in [
        "[^Unsure] interface A {};",
        "[^EnforceRange] typedef long A;",
        "typedef [^SecureContext] long A;",
        "dictionary A { [^SecureContext] long x; };",
        "dictionary A { required [^FIXME] long x; };",
        "[^LegacyTreatNonObjectAsNull] interface A {};",
        "interface A { undefined f([^Exposed=Window] long a); };",
        "interface A { [^CreatesPromise] constructor(); };",
        "[Clamp, ^Clamp] typedef long A;",
        "[Exposed=(Window,^)] interface A {};",
        "dictionary A { required long value ^= 1; };",
        "dictionary A { double value = ^-3e; };",
        "dictionary A { long value = ^-08; };",
        "interface A { const long VALUE = ^019; };",
        "interface^\u{000c}A {};",
        "enum A { ^\"unterminated };",
        "interface A { ^/* unterminated",
        "typedef (DOMString ^) A;",
        "interface X { iterable<record<DOMString^>>; };",
        "interface X { attribute Foo^<long> x; };",
        "interface X { undefined f(any^? arg); };",
        "interface X { Promise<long>^? f(); };",
        "interface A { undefined f(any... items^, any another); };",
        "interface A { undefined f(long a,^); };",
        "interface A { constructor(optional long a = 1, /* comment */ ^); };",
        "callback F = undefined(long a,^, long b);",
        "[LegacyFactoryFunction=Make(long a,^)] interface A {};",
        "interface A { setlike<DOMString^, long>; };",
        "interface A { constructor(); }^",
    ] {
        let offset = test.find('^').unwrap();
        let error = parse(&test.replace('^', "")).unwrap_err();
        assert_eq!(error.offset, offset, "{test}: {error}");
    }
}

#[test]
fn legacy_factory_arguments_use_the_operation_grammar() {
    let arguments = legacy_factory_arguments("Make(optional sequence<DOMString> names = [])").unwrap();
    assert_eq!(arguments[0].name, "names");
    assert_eq!(arguments[0].default_value(), Some(&DefaultValue::EmptySequence));
    assert!(legacy_factory_arguments("Make() suffix").is_err());
    assert!(legacy_factory_arguments("Make(long a,)").is_err());
}
