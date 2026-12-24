/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#![forbid(unsafe_code)]

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use libcore_rust::args_parser::{ArgsParser, PositionalArgument, option, option_with_value};
use serde_json::{Value, json};
use webidl::emit::Bindings;
use webidl::emit::declarations::{self, declaration};
use webidl::input::read_libweb;
use webidl::inventory::inventory;
use webidl::output::{self, Output};
use webidl::resolve::{Model, Module};
use webidl::usage::DefinitionUsage;

#[derive(Clone, Copy)]
enum OptionTarget {
    Root,
    OutputDirectory,
    All,
    Format,
    From,
}

const ARGS_PARSER: ArgsParser<'static, OptionTarget> = ArgsParser {
    general_help: Some("Inspect Web IDL definitions and generate Rust bindings for LibWeb."),
    options: &[
        option_with_value(
            "Path to the Ladybird source tree",
            "root",
            None,
            Some("DIR"),
            OptionTarget::Root,
        ),
        option_with_value(
            "Write generated files here",
            "output-dir",
            None,
            Some("DIR"),
            OptionTarget::OutputDirectory,
        ),
        option(
            "Generate all eligible Rust bindings and shared definitions",
            "all",
            None,
            OptionTarget::All,
        ),
        option("Run rustfmt on generated files", "format", None, OptionTarget::Format),
        option_with_value(
            "Check native types in a full generation directory",
            "from",
            None,
            Some("DIR"),
            OptionTarget::From,
        ),
    ],
    positional_arguments: &[
        PositionalArgument {
            name: "command",
            help_string: "check, inventory, usage, types, coverage, shared, registry, assert-native-types, generate or declaration",
            required: true,
            variadic: false,
        },
        PositionalArgument {
            name: "name",
            help_string: "Interface names for generate (or use --all), or a type name for declaration",
            required: false,
            variadic: true,
        },
    ],
};

#[derive(Default)]
struct Options {
    root: Option<PathBuf>,
    output_directory: Option<PathBuf>,
    all: bool,
    format: bool,
    from: Option<PathBuf>,
}

fn print_json(value: Value) -> Result<(), String> {
    serde_json::to_writer_pretty(std::io::stdout().lock(), &value).map_err(|error| error.to_string())?;
    println!();
    Ok(())
}

fn print_sections(sections: webidl::emit::registry::Sections) -> Result<(), String> {
    print_json(Value::Object(
        sections
            .into_iter()
            .map(|(name, source)| (name.to_owned(), Value::String(source.into_string())))
            .collect(),
    ))
}

fn run(options: Options, positional: &[String]) -> Result<(), String> {
    let (command, args) = positional.split_first().expect("command is required");
    if command != "generate" && (options.format || options.all || options.output_directory.is_some()) {
        return Err("--format, --all and --output-dir require generate".into());
    }
    if command != "assert-native-types" && options.from.is_some() {
        return Err("--from requires assert-native-types".into());
    }
    let root = options
        .root
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../.."));
    let modules = read_libweb(&root.join("Libraries/LibWeb"))?
        .into_iter()
        .map(Module::parse)
        .collect::<Result<Vec<_>, _>>()?;
    let model = Model::resolve(&modules)?;
    let bindings = Bindings::new(&model);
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
            let assertions = match options.from {
                Some(directory) => Output::check_native_files(&bindings, &root, &directory)?,
                None => declarations::assert_native_types(&bindings.mapper)?,
            };
            print!("{assertions}");
            Ok(())
        }
        ("types", []) => print_json(bindings.mapper.coverage()?),
        ("registry", []) => print_sections(webidl::emit::registry::registry(&model)?),
        ("shared", []) => print_sections(output::shared(&bindings)?),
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
        ("generate", names) => {
            let directory = options.output_directory.ok_or("generate requires --output-dir DIR")?;
            let mut output = match (options.all, names) {
                (true, []) => Output::all(&bindings, &modules)?,
                (false, [_, ..]) => Output::selected(&bindings, names)?,
                _ => return Err("generate requires either --all or one or more interface names".into()),
            };
            if options.format {
                output.format(&root)?;
            }
            output.write(&directory)
        }
        ("declaration", [name]) => {
            print!("{}", declaration(&bindings.mapper, name)?);
            Ok(())
        }
        _ => Err(format!(
            "Invalid command or arguments for '{command}'. See --help for usage."
        )),
    }
}

fn main() -> ExitCode {
    let mut options = Options::default();
    let positional = ARGS_PARSER.parse(
        &env::args().collect::<Vec<_>>(),
        &mut std::io::stdout(),
        |target, value| {
            match target {
                OptionTarget::All => options.all = true,
                OptionTarget::Format => options.format = true,
                _ if value.is_empty() => return false,
                OptionTarget::Root => options.root = Some(value.into()),
                OptionTarget::OutputDirectory => options.output_directory = Some(value.into()),
                OptionTarget::From => options.from = Some(value.into()),
            }
            true
        },
    );
    let positional = match positional {
        Ok(args) => args,
        Err(0) => return ExitCode::SUCCESS,
        Err(_) => return ExitCode::FAILURE,
    };
    if let Err(message) = run(options, &positional) {
        eprintln!("{message}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
