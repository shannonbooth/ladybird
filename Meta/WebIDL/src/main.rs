/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use webidl::input::read_libweb;
use webidl::inventory::inventory;
use webidl::resolve::{Model, Module};
use webidl::types::TypeMapper;

fn run() -> Result<(), String> {
    let args: Vec<_> = env::args().skip(1).collect();
    let usage = "usage: webidl <check|inventory|types> [--root DIR]";
    let (command, root) = match args.as_slice() {
        [flag] if flag == "--help" => {
            println!("{usage}");
            return Ok(());
        }
        [command] => (command, PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")),
        [command, flag, path] if flag == "--root" => (command, PathBuf::from(path)),
        _ => return Err(usage.into()),
    };

    let modules = read_libweb(&root.join("Libraries/LibWeb"))?
        .into_iter()
        .map(Module::parse)
        .collect::<Result<Vec<_>, _>>()?;
    let model = Model::resolve(&modules)?;
    let mapper = TypeMapper::new(&model);
    mapper.validate_result_policies()?;
    match command.as_str() {
        "check" => {
            let rust = model.interfaces.values().filter(|i| i.implemented_in_rust()).count();
            println!(
                "{} inputs, {} interfaces and namespaces, {rust} implemented in Rust",
                modules.len(),
                model.interfaces.len()
            );
        }
        "inventory" | "types" => {
            let inventory = if command == "types" {
                mapper.coverage()?
            } else {
                inventory(&modules, &model)
            };
            serde_json::to_writer_pretty(std::io::stdout().lock(), &inventory).map_err(|error| error.to_string())?;
            println!();
        }
        _ => return Err(usage.into()),
    }
    Ok(())
}

fn main() -> ExitCode {
    if let Err(message) = run() {
        eprintln!("{message}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
