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
