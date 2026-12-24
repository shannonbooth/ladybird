/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::fs;
use std::process::Command;

const WEBIDL: &str = env!("CARGO_BIN_EXE_webidl");

#[test]
fn built_in_options_work_without_idl_files() {
    let root = tempfile::tempdir().unwrap();
    for (flag, expected) in [("--help", "generate"), ("--version", "Version")] {
        let output = Command::new(WEBIDL)
            .current_dir(root.path())
            .args(["--root", ".", flag])
            .output()
            .unwrap();
        assert!(output.status.success());
        assert!(String::from_utf8_lossy(&output.stdout).contains(expected));
    }
}

#[test]
fn generate_accepts_options_before_and_after_the_interface() {
    let root = tempfile::tempdir().unwrap();
    let libweb = root.path().join("Libraries/LibWeb");
    fs::create_dir_all(libweb.join("Test")).unwrap();
    fs::write(libweb.join("idl_files.cmake"), "libweb_js_bindings(Test/Example)\n").unwrap();
    fs::write(
        libweb.join("Test/Example.idl"),
        "[Exposed=*, ImplementedIn=Rust] interface Example { readonly attribute long size; };",
    )
    .unwrap();
    let output = Command::new(WEBIDL)
        .current_dir(root.path())
        .args(["--root=.", "generate", "Example", "--output-dir=generated"])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert!(root.path().join("generated/Example.rs").is_file());
}

#[test]
fn invalid_rust_identifiers_report_the_idl_location() {
    let root = tempfile::tempdir().unwrap();
    let libweb = root.path().join("Libraries/LibWeb");
    fs::create_dir_all(libweb.join("Test")).unwrap();
    fs::write(libweb.join("idl_files.cmake"), "libweb_js_bindings(Test/Example)\n").unwrap();
    fs::write(
        libweb.join("Test/Example.idl"),
        "[Exposed=*, ImplementedIn=Rust] interface Bad-name {};",
    )
    .unwrap();
    let output = Command::new(WEBIDL)
        .current_dir(root.path())
        .args(["--root=.", "generate", "Bad-name", "--output-dir=generated"])
        .output()
        .unwrap();
    let error = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1), "{error}");
    assert!(
        error.contains("Test/Example.idl:1:1: invalid Rust interface name"),
        "{error}"
    );
}

#[test]
fn invalid_options_and_selections_never_publish_output() {
    let root = tempfile::tempdir().unwrap();
    let libweb = root.path().join("Libraries/LibWeb");
    fs::create_dir_all(&libweb).unwrap();
    fs::write(libweb.join("idl_files.cmake"), "").unwrap();
    for args in [
        &["check", "--unknown"][..],
        &["check", "--format"],
        &["check", "--from", "generated"],
        &["generate", "--all"],
        &["generate", "--output-dir"],
        &["generate", "--output-dir=", "--all"],
        &["generate", "--output-dir", "generated"],
        &["generate", "--output-dir", "generated", "--all", "Example"],
    ] {
        let output = Command::new(WEBIDL)
            .current_dir(root.path())
            .args(["--root", "."])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1), "{args:?}");
        assert!(!output.stderr.is_empty(), "{args:?}");
        assert!(!root.path().join("generated").exists(), "{args:?}");
    }
}
