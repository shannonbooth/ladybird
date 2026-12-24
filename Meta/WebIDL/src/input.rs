/*
 * Copyright (c) 2025-2026, Sam Atkins <sam@ladybird.org>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::fmt::Write;
use std::fs;
use std::path::Path;

use indexmap::IndexSet;
use serde_json::Value;

use crate::resolve::Module;

#[derive(Debug)]
pub struct SourceFile {
    pub path: String,
    pub text: String,
}

impl SourceFile {
    pub fn location(&self, offset: usize) -> String {
        let prefix = &self.text[..offset];
        let line = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
        let column = prefix.rsplit('\n').next().unwrap().chars().count() + 1;
        format!("{}:{line}:{column}", self.path)
    }
}

fn manifest_entries(manifest: &str) -> Result<IndexSet<&str>, String> {
    let mut entries = IndexSet::new();
    for (index, line) in manifest.lines().enumerate() {
        let line = line.split('#').next().unwrap().trim();
        if line.is_empty() {
            continue;
        }
        let Some(name) = line
            .strip_prefix("libweb_js_bindings(")
            .and_then(|s| s.strip_suffix(')'))
            .filter(|s| {
                s.split('/')
                    .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'))
            })
        else {
            return Err(format!("idl_files.cmake:{}: unexpected entry {line:?}", index + 1));
        };
        entries.insert(name);
    }
    Ok(entries)
}

fn css_numeric_factories(units: &str) -> Result<String, String> {
    let dimensions: serde_json::Map<String, Value> = serde_json::from_str(units).map_err(|error| error.to_string())?;
    let mut idl = String::from(
        "\npartial namespace CSS {\n    CSSUnitValue number(double value);\n    CSSUnitValue percent(double value);\n\n",
    );
    for (dimension, units) in dimensions {
        writeln!(idl, "\n    // <{dimension}>").unwrap();
        let units = units
            .as_object()
            .ok_or_else(|| format!("expected units for {dimension}"))?;
        for unit in units.keys() {
            let method = unit.to_ascii_lowercase();
            writeln!(idl, "    [ImplementedAs={method}] CSSUnitValue {unit}(double value);").unwrap();
        }
    }
    idl.push_str("\n};\n");
    Ok(idl)
}

pub struct Inputs {
    pub modules: Vec<Module>,
    pub dependencies: Vec<String>,
}

pub fn read_libweb(libweb: &Path) -> Result<Inputs, String> {
    let mut dependencies = Vec::new();
    let mut read = |file: &str| {
        dependencies.push(file.to_owned());
        let path = libweb.join(file);
        fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))
    };
    let manifest = read("idl_files.cmake")?;
    let mut modules = Vec::new();
    for name in manifest_entries(&manifest)? {
        let path = format!("{name}.idl");
        let text = if name == "CSS/GeneratedCSSNumericFactoryMethods" {
            css_numeric_factories(&read("CSS/Units.json")?).map_err(|error| format!("CSS/Units.json: {error}"))?
        } else {
            read(&path)?
        };
        modules.push(Module::parse(SourceFile { path, text })?);
    }
    Ok(Inputs { modules, dependencies })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_preserves_first_use_order() {
        let entries =
            manifest_entries("# IDL\nlibweb_js_bindings(Z)\nlibweb_js_bindings(A/B) # comment\nlibweb_js_bindings(Z)")
                .unwrap();
        assert_eq!(entries.into_iter().collect::<Vec<_>>(), ["Z", "A/B"]);
        assert!(manifest_entries("libweb_js_bindings(../Other)").is_err());
        assert!(manifest_entries("include(other.cmake)").is_err());
    }

    #[test]
    fn css_preserves_unit_order_and_spelling() {
        let idl = css_numeric_factories(r#"{"frequency":{"kHz":{},"Hz":{}}}"#).unwrap();
        assert!(idl.contains("[ImplementedAs=khz] CSSUnitValue kHz(double value);"));
        assert!(idl.find(" kHz(") < idl.find(" Hz("));
    }
}
