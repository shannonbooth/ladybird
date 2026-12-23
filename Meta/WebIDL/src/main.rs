/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Value, json};
use webidl::bindings::Bindings;
use webidl::emit::declarations::{self, declaration};
use webidl::input::read_libweb;
use webidl::inventory::inventory;
use webidl::output::{self, Output};
use webidl::resolve::{Model, Module};
use webidl::usage::DefinitionUsage;

const USAGE: &str = "usage: webidl [--root DIR] <check|inventory|usage|types|coverage|shared|registry>
       webidl [--root DIR] assert-native-types [--from DIR]
       webidl [--root DIR] generate [--format] --output-dir DIR (--all | INTERFACE...)
       webidl [--root DIR] declaration NAME";

fn print_json(value: Value) -> Result<(), String> {
    serde_json::to_writer_pretty(std::io::stdout().lock(), &value).map_err(|error| error.to_string())?;
    println!();
    Ok(())
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut positional = Vec::new();
    let mut format = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--format" => format = true,
            "--root" => root = PathBuf::from(args.next().ok_or(USAGE)?),
            _ => positional.push(arg),
        }
    }
    let (command, args) = positional.split_first().ok_or(USAGE)?;
    if format && command != "generate" {
        return Err("--format requires generate".into());
    }
    let modules = read_libweb(&root.join("Libraries/LibWeb"))?
        .into_iter()
        .map(Module::parse)
        .collect::<Result<Vec<_>, _>>()?;
    let model = Model::resolve(&modules)?;
    let bindings = Bindings::new(&model);
    bindings.mapper.validate_result_policies()?;
    match (command.as_str(), args) {
        ("check", []) => {
            let mut rust = 0;
            let mut deferred = 0;
            for interface in model.interfaces.values().filter(|i| i.implemented_in_rust()) {
                if model.rust_binding(interface).is_err() {
                    deferred += 1;
                    continue;
                }
                bindings.interface(interface.name)?;
                rust += 1;
            }
            println!(
                "{} inputs, {} interfaces and namespaces, {rust} Rust bindings, {deferred} deferred",
                modules.len(),
                model.interfaces.len()
            );
            Ok(())
        }
        ("inventory", []) => print_json(inventory(&modules, &model)),
        ("usage", []) => print_json(DefinitionUsage::collect(&bindings.mapper)?.inventory()),
        ("assert-native-types", []) => {
            print!("{}", declarations::assert_native_types(&bindings.mapper)?);
            Ok(())
        }
        ("assert-native-types", [flag, directory]) if flag == "--from" => {
            print!(
                "{}",
                Output::check_native_files(&bindings, &root, Path::new(directory))?
            );
            Ok(())
        }
        ("types", []) => print_json(bindings.mapper.coverage()?),
        ("registry", []) => print_json(webidl::emit::registry::registry(&model)?),
        ("shared", []) => print_json(output::shared(&bindings)?),
        ("coverage", []) => {
            let mut rows = serde_json::Map::new();
            for entry in model.interfaces.values().filter(|i| i.implemented_in_rust()) {
                let row = match bindings.interface(entry.name) {
                    Ok(_) => json!({"emittable":true}),
                    Err(reason) => json!({"emittable":false,"reason":reason}),
                };
                rows.insert(entry.name.into(), row);
            }
            print_json(Value::Object(rows))
        }
        ("generate", [flag, directory, names @ ..]) if flag == "--output-dir" && !names.is_empty() => {
            let mut output = if names == ["--all"] {
                Output::all(&bindings, &modules)?
            } else {
                Output::selected(&bindings, names)?
            };
            if format {
                output.format(&root)?;
            }
            output.write(Path::new(directory))
        }
        ("declaration", [name]) => {
            print!("{}", declaration(&model, &bindings.mapper, name)?);
            Ok(())
        }
        _ => Err(USAGE.into()),
    }
}

fn main() -> ExitCode {
    if let Err(message) = run() {
        eprintln!("{message}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
