/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use indexmap::IndexMap;
use serde_json::{Value, json};
use webidl::bindings::Bindings;
use webidl::emit::declarations::{self, declaration};
use webidl::emit::interface::interface;
use webidl::input::read_libweb;
use webidl::inventory::inventory;
use webidl::resolve::{Model, Module};
use webidl::usage::DefinitionUsage;

const USAGE: &str = "usage: webidl [--root DIR] <check|inventory|usage|types|coverage|shared|registry|assert-native-types>
       webidl [--root DIR] generate --output-dir DIR INTERFACE...
       webidl [--root DIR] declaration NAME";

fn print_json(value: Value) -> Result<(), String> {
    serde_json::to_writer_pretty(std::io::stdout().lock(), &value).map_err(|error| error.to_string())?;
    println!();
    Ok(())
}

fn generate(bindings: &Bindings<'_, '_>, directory: &Path, names: &[String]) -> Result<(), String> {
    let mut files = IndexMap::new();
    let mut manifest = serde_json::Map::new();
    for name in names {
        let plan = bindings.interface(name)?;
        let file = format!("{name}.rs");
        if files.contains_key(&file) {
            return Err(format!("duplicate output {file}"));
        }
        let source = &bindings.model.interfaces[name.as_str()].definition.source.path;
        manifest.insert(name.clone(), json!({"file": file, "source":source, "id":plan.id}));
        files.insert(file, interface(&plan).into_string());
    }
    let manifest = serde_json::to_string_pretty(&manifest).map_err(|error| error.to_string())?;
    files.insert("manifest.json".into(), manifest + "\n");

    fs::create_dir_all(directory).map_err(|error| format!("{}: {error}", directory.display()))?;
    for entry in fs::read_dir(directory).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let file = entry.file_name();
        if !files.contains_key(file.to_string_lossy().as_ref())
            || !entry.file_type().map_err(|error| error.to_string())?.is_file()
        {
            return Err(format!(
                "unexpected file {} in output directory",
                entry.path().display()
            ));
        }
    }
    for (name, contents) in files {
        let path = directory.join(name);
        if fs::read(&path).is_ok_and(|bytes| bytes == contents.as_bytes()) {
            continue;
        }
        fs::write(&path, contents).map_err(|error| format!("{}: {error}", path.display()))?;
    }
    Ok(())
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut positional = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--root" => root = PathBuf::from(args.next().ok_or(USAGE)?),
            _ => positional.push(arg),
        }
    }
    let (command, args) = positional.split_first().ok_or(USAGE)?;
    let modules = read_libweb(&root.join("Libraries/LibWeb"))?
        .into_iter()
        .map(Module::parse)
        .collect::<Result<Vec<_>, _>>()?;
    let model = Model::resolve(&modules)?;
    let bindings = Bindings::new(&model);
    bindings.mapper.validate_result_policies()?;
    match (command.as_str(), args) {
        ("check", []) => {
            let rust = model.interfaces.values().filter(|i| i.implemented_in_rust()).count();
            println!(
                "{} inputs, {} interfaces and namespaces, {rust} implemented in Rust",
                modules.len(),
                model.interfaces.len()
            );
            Ok(())
        }
        ("inventory", []) => print_json(inventory(&modules, &model)),
        ("usage", []) => print_json(DefinitionUsage::collect(&bindings.mapper)?.inventory()),
        ("assert-native-types", []) => {
            let usage = DefinitionUsage::collect(&bindings.mapper)?;
            print!("{}", declarations::assert_native_types(&bindings.mapper, &usage)?);
            Ok(())
        }
        ("types", []) => print_json(bindings.mapper.coverage()?),
        ("registry", []) => print_json(webidl::emit::registry::registry(&model)?),
        ("shared", []) => {
            let mapper = &bindings.mapper;
            let usage = DefinitionUsage::collect(mapper)?;
            let mut shared = webidl::emit::registry::registry(&model)?;
            shared["event_handler_attributes"] = webidl::emit::event_handlers::event_handler_attributes(&model)
                .into_string()
                .into();
            shared["reflected_attributes"] = bindings.reflected_attributes()?.into_string().into();
            shared["definitions"] = declarations::definitions(mapper, &usage)?.into_string().into();
            shared["cpp_interface_names"] = declarations::cpp_interface_names(mapper, &usage)?.into_string().into();
            shared["wrap_for_cpp"] = declarations::wrap_for_cpp(mapper, &usage)?.into_string().into();
            shared["wrapper_in_realm"] = declarations::wrapper_in_realm(mapper)?.into_string().into();
            print_json(shared)
        }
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
            generate(&bindings, Path::new(directory), names)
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
