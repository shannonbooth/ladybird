/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::path::Path;
use std::process::Command;

#[test]
fn matches_python_inventory() {
    let baseline = Path::new(env!("CARGO_MANIFEST_DIR")).join("baseline.py");
    let python = Command::new("python3")
        .arg("-B")
        .arg(baseline)
        .arg("--inventory-only")
        .output()
        .unwrap();
    assert!(python.status.success(), "{}", String::from_utf8_lossy(&python.stderr));
    let rust = Command::new(env!("CARGO_BIN_EXE_webidl"))
        .arg("inventory")
        .output()
        .unwrap();
    assert!(rust.status.success(), "{}", String::from_utf8_lossy(&rust.stderr));
    let parse = |bytes: &[u8]| serde_json::from_slice::<serde_json::Value>(bytes).unwrap();
    let expected = parse(&python.stdout);
    let actual = parse(&rust.stdout);
    for key in ["inputs", "interfaces"] {
        let expected = expected[key].as_array().unwrap();
        let actual = actual[key].as_array().unwrap();
        assert_eq!(expected.len(), actual.len(), "{key}");
        for (index, (expected, actual)) in expected.iter().zip(actual).enumerate() {
            assert_eq!(actual, expected, "{key}[{index}]");
        }
    }
}
