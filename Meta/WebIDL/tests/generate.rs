/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use proc_macro2::{TokenStream, TokenTree};
use serde_json::Value;

fn generate(directory: &Path, names: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_webidl"))
        .args(["generate", "--output-dir"])
        .arg(directory)
        .args(names)
        .output()
        .unwrap()
}

#[test]
fn encoding_modules_are_reproducible_and_keep_the_existing_native_api() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("output");
    let output = generate(&directory, &["TextEncoder", "TextDecoder"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let manifest: Value = serde_json::from_slice(&fs::read(directory.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["TextEncoder"]["source"], "Encoding/TextEncoder.idl");
    let file = directory.join("TextEncoder.rs");
    let encoder = fs::read_to_string(&file).unwrap();
    assert!(encoder.contains("pub(crate) mod text_encoder {"));
    assert!(encoder.contains("Implementation::encoding(&implementation, cx)"));
    assert!(encoder.contains("Implementation::encode(&implementation, cx, idl_input)"));
    assert!(encoder.contains("Implementation::encode_into(&implementation, cx, idl_source, idl_destination)"));
    assert!(encoder.contains("allow_shared: true"));
    assert!(encoder.contains("allow_resizable: false"));
    assert!(encoder.contains("ENCODE_FUNCTION_NATIVE, 0"));
    assert!(encoder.contains("ENCODE_INTO_FUNCTION_NATIVE, 2"));
    assert_eq!(
        manifest["TextEncoder"]["host_members"],
        serde_json::json!(["ENCODE_MEMBER", "ENCODE_INTO_MEMBER", "ENCODING_GETTER_MEMBER"])
    );
    assert!(!encoder.contains("this_implementation("));
    let receiver = encoder
        .find(r#"implementation, Operation, Implementation::NAME, "encodeInto""#)
        .unwrap();
    let arity = encoder.find("if vm.argument_count() < 2").unwrap();
    let source = encoder.find("let idl_source").unwrap();
    let destination = encoder.find("let idl_destination").unwrap();
    assert!(receiver < arity && arity < source && source < destination);

    let decoder = fs::read_to_string(directory.join("TextDecoder.rs")).unwrap();
    assert!(decoder.contains("Implementation::decode(&implementation, cx, idl_input, idl_options)"));
    assert!(decoder.contains("Implementation::construct(cx, idl_label, idl_options)"));
    assert!(decoder.contains("TextDecodeOptions as conversions::EmptyDictionary"));
    assert!(decoder.contains("AllowSharedBufferSource as conversions::FromJs"));
    let modified = file.metadata().unwrap().modified().unwrap();
    assert!(generate(&directory, &["TextEncoder", "TextDecoder"]).status.success());
    assert_eq!(file.metadata().unwrap().modified().unwrap(), modified);
    assert_eq!(fs::read_to_string(&file).unwrap(), encoder);

    let failure = generate(&directory, &["TextEncoder"]);
    assert!(!failure.status.success());
    assert_eq!(fs::read_to_string(directory.join("TextDecoder.rs")).unwrap(), decoder);
}

#[test]
fn invalid_selection_cannot_publish_a_partial_set() {
    let root = tempfile::tempdir().unwrap();
    let libweb = root.path().join("Libraries/LibWeb");
    fs::create_dir_all(libweb.join("Test")).unwrap();
    fs::write(libweb.join("idl_files.cmake"), "libweb_js_bindings(Test/Example)\n").unwrap();
    fs::write(
        libweb.join("Test/Example.idl"),
        "
        interface External {};
        [ImplementedIn=Rust] interface Ready {};
        [ImplementedIn=Rust] interface Child : External {};
        dictionary Options { External? root; };
        [ImplementedIn=Rust] interface Consumer { undefined use(optional Options options = {}); };
    ",
    )
    .unwrap();
    for (name, reason) in [
        ("External", "not implemented in Rust"),
        ("Child", "External is not implemented in Rust"),
        ("Consumer", "Options.root: External is not implemented in Rust"),
        ("UnknownInterface", "unknown interface"),
        ("Ready", "duplicate output"),
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_webidl"))
            .current_dir(root.path())
            .args(["--root=.", "generate", "--output-dir=generated", "Ready", name])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(reason), "{error}");
        assert!(!root.path().join("generated").exists());
    }
}

fn block<'a>(source: &'a str, signature: &str) -> &'a str {
    let (before, body) = source.split_once(signature).unwrap();
    let line = before.rsplit('\n').next().unwrap();
    let indent = &line[..line.len() - line.trim_start().len()];
    body.split_once(&format!("\n{indent}}}")).unwrap().0
}

#[test]
fn enumeration_setters_propagate_string_conversion_errors() {
    use webidl::emit::Bindings;
    use webidl::input::SourceFile;
    use webidl::resolve::{Model, Module};

    let modules = [Module::parse(SourceFile {
        path: "Example/Control.idl".to_owned(),
        text: r#"enum Mode { "idle", "active" };
            [ImplementedIn=Rust] interface Control { attribute Mode mode; };"#
            .to_owned(),
    })
    .unwrap()];
    let model = Model::resolve(&modules).unwrap();
    let module = Bindings::new(&model).interface("Control").unwrap().into_string();
    let setter = block(&module, "fn mode_setter(");
    let conversion = setter.find("let s = v.to_utf16_string(vm)?;").unwrap();
    let lookup = setter
        .find("Mode as conversions::Enumeration>::from_string(&s)")
        .unwrap();
    let ignored = setter.find("return Ok(Value::UNDEFINED);").unwrap();
    let call = setter.find("Implementation::set_mode").unwrap();
    assert!(conversion < lookup && lookup < ignored && ignored < call);
}

#[test]
fn caller_realm_members_keep_the_receiver_check() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("output");
    let output = generate(&directory, &["IDBRecord", "WebAssembly", "CSS"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let record = fs::read_to_string(directory.join("IDBRecord.rs")).unwrap();
    let record = block(&record, "fn key_getter(");
    let receiver = record.find(r#"this_implementation(vm, "key""#).unwrap();
    let current = record.find("vm.current_realm()").unwrap();
    let invoke = record.find("Implementation::key(").unwrap();
    assert!(receiver < current && current < invoke);
    let namespace = fs::read_to_string(directory.join("WebAssembly.rs")).unwrap();
    assert!(namespace.contains("Implementation::instantiate_bytes("));
    assert!(namespace.contains("Implementation::instantiate_module("));
    assert!(!namespace.contains("this_implementation("));
    let css = fs::read_to_string(directory.join("CSS.rs")).unwrap();
    assert!(css.contains("Implementation::supports_property("));
    assert!(css.contains("Implementation::supports_condition("));
}

#[test]
fn location_members_always_use_the_checked_receiver() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("output");
    let output = generate(&directory, &["Location"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let source = fs::read_to_string(directory.join("Location.rs")).unwrap();
    let manifest: Value = serde_json::from_slice(&fs::read(directory.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["Location"]["host_members"], serde_json::json!([]));
    assert!(!source.contains("rust_direct_getter"));
    assert!(source.contains("use interface::ExactReceiver;"));
    for (function, identifier, kind) in [
        ("fn href_getter(", "href", "Getter"),
        ("pub(crate) fn href_setter(", "href", "Setter"),
        ("pub(crate) fn replace_function(", "replace", "Method"),
        ("fn assign_function(", "assign", "Method"),
    ] {
        let body = block(&source, function);
        assert!(body.contains(&format!(
            r#"Implementation::this_implementation(vm, "{identifier}", SecurityCheckType::{kind})"#
        )));
    }
}

#[test]
fn reaction_scope_surrounds_the_setter_after_argument_conversion() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("output");
    let output = generate(&directory, &["CSSStyleProperties"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let source = fs::read_to_string(directory.join("CSSStyleProperties.rs")).unwrap();
    assert!(source.contains("Implementation::initialize(cx, prototype)"));
    assert!(!source.contains("fn property_getter("));
    let setter = block(&source, "fn css_float_setter(");
    let conversion = setter.find("to_dom_string_treating_null_as_empty(vm, v)?").unwrap();
    let reactions = setter.find("with_custom_element_reactions(||").unwrap();
    let call = setter.find("Implementation::set_css_float(").unwrap();
    assert!(conversion < reactions && reactions < call);
}

fn contains_unsafe_code(tokens: TokenStream) -> bool {
    let mut tokens = tokens.into_iter().peekable();
    while let Some(token) = tokens.next() {
        match token {
            TokenTree::Group(group) if contains_unsafe_code(group.stream()) => return true,
            TokenTree::Ident(name) if name == "unsafe" => return true,
            TokenTree::Punct(star) if star.as_char() == '*' => {
                if matches!(tokens.peek(), Some(TokenTree::Ident(name)) if name == "const" || name == "mut") {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

fn check_safe_source(path: &Path) {
    // Check the generated tokens before expansion of the runtime's ABI macros.
    let tokens = fs::read_to_string(path).unwrap().parse().unwrap();
    assert!(!contains_unsafe_code(tokens), "unsafe code in {}", path.display());
}

#[test]
fn unsafe_code_check_includes_macro_arguments_and_ignores_literals() {
    for source in [
        "unsafe impl Sync for Entry {}",
        "entry!({ unsafe { call() } })",
        "fn f(_: *mut ()) {}",
        "type Ptr = *const u8;",
    ] {
        assert!(contains_unsafe_code(source.parse().unwrap()));
    }
    assert!(!contains_unsafe_code(
        r#"fn remove_unsafe() { let _ = "unsafe"; }"#.parse().unwrap()
    ));
}

#[test]
fn full_generation_publishes_all_groups_only_after_validation() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path().join("output");
    let output = generate(&directory, &["--all"]);
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    let manifest: Value = serde_json::from_slice(&fs::read(directory.join("manifest.json")).unwrap()).unwrap();
    let modules = directory.join("modules");
    let names = manifest["modules"].as_array().unwrap();
    let index: Value = serde_json::from_slice(&fs::read(modules.join("manifest.json")).unwrap()).unwrap();
    assert_eq!(names.len(), index.as_object().unwrap().len());
    let pattern = fs::read_to_string(modules.join("URLPattern.rs")).unwrap();
    let construct = block(&pattern, "fn construct(");
    let two = block(construct, "2 => {");
    let (input, rest) = two.split_once("let v = vm.argument(1);").unwrap();
    assert!(input.contains("if v.is_undefined()"));
    assert!(input.contains("URLPatternInput::URLPatternInit("));
    assert!(rest.contains("Implementation::construct_with_base_url("));
    assert!(rest.contains("Implementation::construct("));
    for name in names {
        let file = index[name.as_str().unwrap()]["file"].as_str().unwrap();
        check_safe_source(&modules.join(file));
    }
    let libweb = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Libraries/LibWeb");
    for input in manifest["inputs"].as_array().unwrap() {
        assert!(libweb.join(input.as_str().unwrap()).is_file());
    }
    for path in manifest["shared"].as_object().unwrap().values() {
        check_safe_source(&directory.join(path.as_str().unwrap()));
    }
    let encoder = modules.join("TextEncoder.rs");
    let stamp = fs::metadata(&encoder).unwrap().modified().unwrap();
    let removed = modules.join("TextDecoder.rs");
    fs::remove_file(&removed).unwrap();
    assert!(generate(&directory, &["--all"]).status.success());
    assert!(removed.is_file());
    assert_eq!(fs::metadata(&encoder).unwrap().modified().unwrap(), stamp);

    fs::write(&encoder, "previous output").unwrap();
    fs::write(directory.join("shared/Extra.rs"), "unexpected").unwrap();
    let result = generate(&directory, &["--all"]);
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("Extra.rs"));
    assert_eq!(fs::read_to_string(&encoder).unwrap(), "previous output");
}

#[test]
fn unscopables_follow_member_exposure_and_idl_order() {
    use webidl::emit::Bindings;
    use webidl::input::SourceFile;
    use webidl::resolve::{Model, Module};

    let modules = [Module::parse(SourceFile {
        path: "Example/Control.idl".to_owned(),
        text: "[ImplementedIn=Rust] interface Control {
                   [Unscopable] attribute DOMString label;
                   attribute boolean enabled;
                   [Unscopable, SecureContext, ImplementedAs=by_name] undefined select(DOMString name);
                   [Unscopable, SecureContext, ImplementedAs=by_index] undefined select(long index);
               };"
        .to_owned(),
    })
    .unwrap()];
    let model = Model::resolve(&modules).unwrap();
    let module = Bindings::new(&model).interface("Control").unwrap().into_string();
    let module = block(&module, "fn initialize_prototype(");
    let label = module.find(r#"unscopable_names.push("label")"#).unwrap();
    let guard = module.find("if Condition::SecureContext.is_satisfied(realm)").unwrap();
    let select = module.find(r#"unscopable_names.push("select")"#).unwrap();
    let define = module.find("interface::define_unscopables(").unwrap();
    let attribute = module.find("Property::attribute(").unwrap();
    assert!(label < guard && guard < select && select < define && define < attribute);
    assert_eq!(module.matches("unscopable_names.push(").count(), 2);
}
