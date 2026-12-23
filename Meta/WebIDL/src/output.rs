/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::fs;
use std::path::Path;
use std::process::Command;

use indexmap::IndexMap;
use serde_json::{Value, json};

use crate::bindings::Bindings;
use crate::emit::{Source, declarations, interface::interface, registry};
use crate::resolve::Module;
use crate::usage::DefinitionUsage;

pub fn shared(bindings: &Bindings<'_, '_>) -> Result<Value, String> {
    shared_sections(bindings, &DefinitionUsage::collect(&bindings.mapper)?)
}

fn shared_sections(bindings: &Bindings<'_, '_>, usage: &DefinitionUsage) -> Result<Value, String> {
    let mut shared = registry::registry(bindings.model)?;
    shared["reflected_attributes"] = bindings.reflected_attributes()?.into_string().into();
    shared["definitions"] = declarations::definitions(&bindings.mapper, usage)?.into_string().into();
    Ok(shared)
}

#[derive(Default)]
pub struct Output {
    files: IndexMap<String, String>,
}

impl Output {
    fn add_manifest(&mut self, manifest: Value) -> Result<(), String> {
        let json = serde_json::to_string_pretty(&manifest).map_err(|error| error.to_string())?;
        self.files.insert("manifest.json".into(), json + "\n");
        Ok(())
    }

    pub fn selected(bindings: &Bindings<'_, '_>, names: &[String]) -> Result<Self, String> {
        let mut output = Self::default();
        let mut manifest = serde_json::Map::new();
        for name in names {
            let plan = bindings.interface(name)?;
            let file = format!("{name}.rs");
            if output.files.contains_key(&file) {
                return Err(format!("duplicate output {file}"));
            }
            let source = &bindings.model.interfaces[name.as_str()].definition.source.path;
            manifest.insert(name.clone(), json!({"file": file, "source":source, "id":plan.id}));
            output.files.insert(file, interface(&plan).into_string());
        }
        output.add_manifest(Value::Object(manifest))?;
        Ok(output)
    }

    pub fn all(bindings: &Bindings<'_, '_>, modules: &[Module]) -> Result<Self, String> {
        let mut output = Self::default();
        let mut names = Vec::new();
        let mut deferred = serde_json::Map::new();
        for interface in bindings
            .model
            .interfaces
            .values()
            .filter(|interface| interface.implemented_in_rust())
        {
            match bindings.model.rust_binding(interface) {
                Ok(()) => names.push(interface.name.to_owned()),
                Err(reason) => {
                    deferred.insert(interface.name.to_owned(), json!(reason));
                }
            }
        }
        let interfaces = Self::selected(bindings, &names)?;
        for (file, contents) in interfaces.files {
            output.files.insert(format!("modules/{file}"), contents);
        }

        let usage = DefinitionUsage::collect(&bindings.mapper)?;
        let Value::Object(sections) = shared_sections(bindings, &usage)? else {
            return Err("expected named shared sections".into());
        };
        let mut shared = serde_json::Map::new();
        for (name, section) in sections {
            let Value::String(contents) = section else {
                return Err(format!("no source for {name}"));
            };
            let file = format!("shared/{name}.rs");
            shared.insert(name, json!(file));
            output.files.insert(file, contents);
        }

        let native = output.add_native(&declarations::native_modules(&bindings.mapper)?);

        let mut inputs = vec!["idl_files.cmake"];
        for module in modules {
            inputs.push(match module.source.path.as_str() {
                "CSS/GeneratedCSSNumericFactoryMethods.idl" => "CSS/Units.json",
                path => path,
            });
        }
        output.add_manifest(
            json!({"inputs": inputs, "modules": names, "deferred": deferred, "shared": shared, "usage": usage.inventory(), "native": native}),
        )?;
        Ok(output)
    }

    fn add_native(&mut self, modules: &IndexMap<String, declarations::NativeModule>) -> Value {
        let mut native = serde_json::Map::new();
        for (file, module) in modules {
            for path in &module.paths {
                native.insert(path.clone(), json!(file));
            }
            self.files.insert(file.clone(), module.source.as_str().to_owned());
        }
        Value::Object(native)
    }

    pub fn check_native_files(bindings: &Bindings<'_, '_>, root: &Path, directory: &Path) -> Result<Source, String> {
        let directory = directory
            .canonicalize()
            .map_err(|error| format!("{}: {error}", directory.display()))?;
        let path = directory.join("manifest.json");
        let contents = fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))?;
        let manifest: Value =
            serde_json::from_slice(&contents).map_err(|error| format!("{}: {error}", path.display()))?;
        let modules = declarations::native_modules(&bindings.mapper)?;
        let mut output = Self::default();
        if manifest["native"] != output.add_native(&modules) {
            return Err(format!(
                "{}: native declarations differ from the IDL inventory",
                path.display()
            ));
        }
        output.validate_directory(&directory.join("native"), "native/")?;

        // Check the unformatted output first so raw builds can run without rustfmt.
        let mut mismatches = IndexMap::new();
        for (file, expected) in &output.files {
            let path = directory.join(file);
            let actual = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
            if &actual != expected {
                mismatches.insert(file.clone(), actual);
            }
        }
        if !mismatches.is_empty() {
            output.files.retain(|file, _| mismatches.contains_key(file));
            output.format(root)?;
            for (file, actual) in mismatches {
                if actual != output.files[&file] {
                    return Err(format!(
                        "{}: stale or modified native declarations",
                        directory.join(file).display()
                    ));
                }
            }
        }

        declarations::native_assertions(modules, Some(&directory))
    }

    fn validate_directory(&self, directory: &Path, prefix: &str) -> Result<(), String> {
        let entries = match fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(format!("{}: {error}", directory.display())),
        };
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            let ty = entry.file_type().map_err(|error| error.to_string())?;
            let name = format!("{prefix}{}", entry.file_name().to_string_lossy());
            if ty.is_file() && self.files.contains_key(&name) {
                continue;
            }
            let child = format!("{name}/");
            if ty.is_dir() && self.files.keys().any(|file| file.starts_with(&child)) {
                self.validate_directory(&entry.path(), &child)?;
                continue;
            }
            return Err(format!(
                "unexpected file {} in output directory",
                entry.path().display()
            ));
        }
        Ok(())
    }

    pub fn format(&mut self, root: &Path) -> Result<(), String> {
        let scratch = tempfile::tempdir().map_err(|error| error.to_string())?;
        self.write(scratch.path())?;
        let config = root
            .join("rustfmt.toml")
            .canonicalize()
            .map_err(|error| error.to_string())?;
        let sources = self
            .files
            .keys()
            .filter(|path| path.ends_with(".rs"))
            .collect::<Vec<_>>();
        // NB: Bound the command line length when invoking rustfmt on Windows.
        for paths in sources.chunks(128) {
            let status = Command::new("rustfmt")
                .current_dir(scratch.path())
                .arg("--config-path")
                .arg(&config)
                .args(["--config", "skip_children=true"])
                .args(paths)
                .status()
                .map_err(|error| format!("could not run rustfmt: {error}"))?;
            if !status.success() {
                return Err(format!("rustfmt failed: {status}"));
            }
        }
        for (file, contents) in &mut self.files {
            if file.ends_with(".rs") {
                *contents =
                    fs::read_to_string(scratch.path().join(file)).map_err(|error| format!("{file}: {error}"))?;
            }
        }
        Ok(())
    }

    pub fn write(&self, directory: &Path) -> Result<(), String> {
        self.validate_directory(directory, "")?;
        for (file, contents) in &self.files {
            let path = directory.join(file);
            if fs::read(&path).is_ok_and(|bytes| bytes == contents.as_bytes()) {
                continue;
            }
            let parent = path.parent().unwrap();
            fs::create_dir_all(parent).map_err(|error| format!("{}: {error}", parent.display()))?;
            fs::write(&path, contents).map_err(|error| format!("{}: {error}", path.display()))?;
        }
        Ok(())
    }
}
