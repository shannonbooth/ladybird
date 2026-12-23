/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::io;
use std::path::Path;

use serde_json::{Map, Value};
use webidl::emit::Source;
use webidl::emit::declarations::{dictionary_from_js, dictionary_to_js, empty_dictionary, enumeration_conversions};
use webidl::input::read_libweb;
use webidl::resolve::{Model, Module};
use webidl::types::TypeMapper;

fn main() -> Result<(), String> {
    let libweb = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Libraries/LibWeb");
    let modules = read_libweb(&libweb)?
        .into_iter()
        .map(Module::parse)
        .collect::<Result<Vec<_>, _>>()?;
    let model = Model::resolve(&modules)?;
    let mapper = TypeMapper::new(&model);

    let usage: Value = serde_json::from_reader(io::stdin().lock()).map_err(|error| error.to_string())?;
    let mut output = Map::new();
    for kind in ["dictionaries", "enumerations"] {
        let definitions = usage[kind].as_object().ok_or_else(|| format!("expected {kind}"))?;
        for (name, flags) in definitions {
            let direction = |key: &str| flags[key].as_bool().ok_or_else(|| format!("missing {name}.{key}"));
            let from_js = direction("from_js")?;
            let to_js = direction("to_js")?;
            if !from_js && !to_js {
                return Err(format!("no conversions requested for {name}"));
            }
            let source = if kind == "dictionaries" {
                let mut source = Source::default();
                if from_js {
                    source.append(&dictionary_from_js(&mapper, name)?);
                    source.append(&empty_dictionary(&model, &mapper, name)?);
                }
                if to_js {
                    source.append(&dictionary_to_js(&mapper, name, from_js)?);
                }
                source
            } else {
                enumeration_conversions(&model, name, from_js, to_js)?
            };
            if output
                .insert(name.clone(), Value::String(source.into_string()))
                .is_some()
            {
                return Err(format!("duplicate conversion for {name}"));
            }
        }
    }
    serde_json::to_writer(io::stdout().lock(), &output).map_err(|error| error.to_string())
}
