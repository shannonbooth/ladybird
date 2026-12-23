/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod callbacks;
mod defaults;
mod definitions;
mod dictionaries;
mod dictionary_to_js;
mod enumerations;
mod json;
mod polymorphic;
mod to_js;
mod union_from_js;
mod union_to_js;
mod variants;

pub use defaults::empty_dictionary;
pub use definitions::definitions;
pub use dictionaries::dictionary_from_js;
pub use dictionary_to_js::dictionary_to_js;
pub use enumerations::enumeration_conversions;
pub use json::dictionary_json_conversions;
pub use polymorphic::polymorphic_from_js;
pub use to_js::to_js;
pub use union_from_js::union_from_js;
pub use union_to_js::union_to_js;

use super::{Ident, Literal, Path, Source, Type, rust};
use crate::names::{definition_path, enumeration_variant, module_path, rust_identifier};
use crate::resolve::Model;
use crate::syntax::DeclarationKind;
use crate::types::{RustType, TypeMapper};
use crate::usage::DefinitionUsage;
use indexmap::{IndexMap, IndexSet};

fn declarations(
    mapper: &TypeMapper<'_, '_>,
    usage: &DefinitionUsage,
) -> Result<IndexMap<String, NativeDefinition>, String> {
    let model = mapper.model;
    let mut output = IndexMap::new();
    for (&name, definition) in &model.definitions {
        if model.dictionaries.contains_key(name) && model.rust_dictionary(name).is_err() {
            continue;
        }
        if matches!(
            definition.declaration.kind,
            DeclarationKind::Enumeration(_) | DeclarationKind::Dictionary { .. }
        ) {
            let path = definition_path(name, &definition.source.path);
            let mut definition = named_definition(model, mapper, usage, name)?;
            if !usage.dictionaries.contains_key(name) && !usage.enumerations.contains_key(name) {
                definition.check = Source::default();
            }
            output.insert(path, definition);
        }
    }
    for (path, definition) in additional_definitions(mapper, usage)? {
        if output.insert(path.clone(), definition).is_some() {
            return Err(format!("duplicate native definition {path}"));
        }
    }
    Ok(output)
}

pub fn declaration(model: &Model<'_>, mapper: &TypeMapper<'_, '_>, name: &str) -> Result<Source, String> {
    let usage = DefinitionUsage::collect(mapper)?;
    if model.definitions.get(name).is_some_and(|definition| {
        matches!(
            definition.declaration.kind,
            DeclarationKind::Enumeration(_) | DeclarationKind::Dictionary { .. }
        )
    }) {
        return Ok(named_definition(model, mapper, &usage, name)?.source);
    }
    let mut matches = additional_definitions(mapper, &usage)?
        .into_iter()
        .filter(|(path, _)| path == name || path.rsplit("::").next() == Some(name));
    let Some((_, definition)) = matches.next() else {
        return Err(format!("unknown native definition {name}"));
    };
    if matches.next().is_some() {
        return Err(format!("ambiguous definition {name}, use its full Rust path"));
    }
    Ok(definition.source)
}

fn additional_definitions(
    mapper: &TypeMapper<'_, '_>,
    usage: &DefinitionUsage,
) -> Result<IndexMap<String, NativeDefinition>, String> {
    let mut definitions = IndexMap::new();
    for union in usage.unions.values() {
        let path = mapper.union_path(&union.ty)?;
        let definition = variants::union(mapper, &path, union)?;
        if definitions.insert(path.clone(), definition).is_some() {
            return Err(format!("duplicate native definition {path}"));
        }
    }
    for name in usage.polymorphic_families(mapper)? {
        let interface = &mapper.model.interfaces[name.as_str()];
        let path = definition_path(&format!("Any{name}"), &interface.definition.source.path);
        let definition = variants::family(mapper, &path, &name)?;
        if definitions.insert(path.clone(), definition).is_some() {
            return Err(format!("duplicate native definition {path}"));
        }
    }
    for (name, ty) in &usage.callback_inputs {
        let path = definition_path(name, &mapper.model.definitions[name.as_str()].source.path);
        let definition = callbacks::callback(mapper, name, ty)?;
        if definitions.insert(path.clone(), definition).is_some() {
            return Err(format!("duplicate native definition {path}"));
        }
    }
    Ok(definitions)
}

struct NativeDefinition {
    source: Source,
    check: Source,
}

fn named_definition(
    model: &Model<'_>,
    mapper: &TypeMapper<'_, '_>,
    usage: &DefinitionUsage,
    name: &str,
) -> Result<NativeDefinition, String> {
    let definition = model
        .definitions
        .get(name)
        .ok_or_else(|| format!("unknown definition {name}"))?;
    let path = Path::new(definition_path(name, &definition.source.path));
    let result = match &definition.declaration.kind {
        DeclarationKind::Enumeration(values) => enumeration(&path, name, values),
        DeclarationKind::Dictionary { .. } => {
            model.rust_dictionary(name)?;
            dictionary(mapper, usage, &path, name)
        }
        _ => return Err(format!("{name} is neither a dictionary nor an enumeration")),
    };
    result.map_err(|error| {
        let location = definition.source.location(definition.declaration.span.start);
        format!("{location}: {name}: {error}")
    })
}

fn enumeration(path: &Path, name: &str, values: &[String]) -> Result<NativeDefinition, String> {
    let mut arms = Source::default();
    let name = Ident::new(name);
    let mut variants = Source::default();
    let mut seen = IndexSet::new();
    for value in values {
        let variant = enumeration_variant(value)?;
        if !seen.insert(variant.clone()) {
            return Err(format!("duplicate Rust variant {variant} for {value:?}"));
        }
        let variant = Ident::new(variant);
        variants.append(&rust!("$variant,"));
        arms.append(&rust!("$path::$variant => $name::$variant,"));
    }
    let spelling = if seen.iter().any(|name| name.trim_start_matches('_').contains('_')) {
        rust!(r#"#[allow(non_camel_case_types, reason = "IDL enumeration spelling")]"#)
    } else {
        Source::default()
    };
    let source = rust! {r#"
        $spelling
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub(crate) enum $name {
            $variants
        }
    "#};
    let check = rust! {r#"
        fn check(value: $path) -> $name {
            match value {
                $arms
            }
        }
    "#};
    Ok(NativeDefinition { source, check })
}

fn use_local_definitions(model: &Model<'_>, ty: &mut RustType, module: &str) {
    match ty {
        RustType::Definition { path, .. } => {
            if let Some((owner, name)) = path.rsplit_once("::")
                && owner == module
                && model.definitions.get(name).is_some_and(|definition| {
                    matches!(
                        definition.declaration.kind,
                        DeclarationKind::Enumeration(_) | DeclarationKind::Dictionary { .. }
                    )
                })
            {
                *path = name.to_owned();
            }
        }
        // MarkedVec requires the handwritten element's Trace implementation.
        RustType::Optional(inner)
        | RustType::AsyncSequence(inner)
        | RustType::Sequence {
            element: inner,
            rooted: false,
        }
        | RustType::TypedCallback { result: inner, .. } => use_local_definitions(model, inner, module),
        RustType::Pair(key, value) => {
            use_local_definitions(model, key, module);
            use_local_definitions(model, value, module);
        }
        _ => {}
    }
}

fn dictionary(
    mapper: &TypeMapper<'_, '_>,
    usage: &DefinitionUsage,
    path: &Path,
    name: &str,
) -> Result<NativeDefinition, String> {
    let model = mapper.model;
    let input = |name: &str| usage.dictionaries.get(name).is_none_or(|directions| directions.from_js);
    let dictionary = &model.dictionaries[name];
    // Unused dictionaries can reference other previews with no handwritten counterpart.
    let local_module =
        (!usage.dictionaries.contains_key(name)).then(|| module_path(&model.definitions[name].source.path));
    let field_type = |mut ty: RustType| {
        if let Some(module) = &local_module {
            use_local_definitions(model, &mut ty, module);
        }
        Type::new(ty.declaration_type())
    };
    let mut fields = Source::default();
    let mut bindings = Source::default();
    let mut seen = IndexSet::new();
    if let Some(parent) = dictionary.parent {
        let ty = field_type(RustType::Definition {
            path: definition_path(parent, &model.definitions[parent].source.path),
            borrows_vm: input(parent) && mapper.dictionary_borrows_vm(parent),
        });
        fields.append(&rust!("pub(crate) parent: $ty,"));
        bindings.append(&rust!("parent,"));
        seen.insert("parent".to_owned());
    }
    for (origin, member) in &dictionary.members {
        let identifier = rust_identifier(&member.name);
        if !seen.insert(identifier.clone()) {
            return Err(format!("duplicate Rust field {identifier}"));
        }
        let mut native = mapper.definition_member(&member.ty, input(name)).map_err(|error| {
            let location = origin.source.location(member.span.start);
            format!("{location}: {}: {error}", member.name)
        })?;
        if !member.required && member.default_value.is_none() {
            native = native.optional();
        }
        let name = Ident::new(identifier);
        let ty = field_type(native);
        fields.append(&rust!("pub(crate) $name: $ty,"));
        bindings.append(&rust!("$name,"));
    }
    let borrowed = input(name) && mapper.dictionary_borrows_vm(name);
    let ty = with_lifetime(name, borrowed);
    let source = rust! {r#"
        pub(crate) struct $ty {
            $fields
        }
    "#};
    let name = Ident::new(name);
    let body = rust! {r#"
        let $path {
            $bindings
        } = value;
        $name {
            $bindings
        }
    "#};
    let check = check_function(path, &ty, borrowed, &body);
    Ok(NativeDefinition { source, check })
}

fn with_lifetime(name: &str, borrowed: bool) -> Type {
    if borrowed {
        Type::new(format!("{name}<'vm>"))
    } else {
        Type::new(name)
    }
}

fn check_function(path: &Path, target: &Type, borrowed: bool, body: &Source) -> Source {
    if borrowed {
        rust! {r#"
            fn check<'vm>(value: $path<'vm>) -> $target {
                $body
            }
        "#}
    } else {
        rust! {r#"
            fn check(value: $path) -> $target {
                $body
            }
        "#}
    }
}

#[derive(Default)]
pub(crate) struct NativeModule {
    pub paths: Vec<String>,
    pub source: Source,
    checks: Source,
}

pub(crate) fn native_modules(mapper: &TypeMapper<'_, '_>) -> Result<IndexMap<String, NativeModule>, String> {
    let usage = DefinitionUsage::collect(mapper)?;
    let mut modules = IndexMap::<String, NativeModule>::new();
    for (path, NativeDefinition { source, check }) in declarations(mapper, &usage)? {
        let (module, _) = path
            .rsplit_once("::")
            .ok_or_else(|| format!("unqualified type {path}"))?;
        let module = module
            .strip_prefix("crate::")
            .ok_or_else(|| format!("external type {path}"))?;
        let file = format!("native/{}.rs", module.replace("::", "/"));
        let module = modules.entry(file).or_default();
        module.paths.push(path);
        if !module.source.is_empty() {
            module.source.newline();
        }
        module.source.append(&source);
        if !check.is_empty() {
            module.checks.append(&rust! {r#"
                const _: () = {
                    $check
                };
            "#});
        }
    }
    Ok(modules)
}

pub fn assert_native_types(mapper: &TypeMapper<'_, '_>) -> Result<Source, String> {
    native_assertions(native_modules(mapper)?, None)
}

pub(crate) fn native_assertions(
    modules: IndexMap<String, NativeModule>,
    directory: Option<&std::path::Path>,
) -> Result<Source, String> {
    let mut checks = Source::default();
    for (file, module) in modules {
        let source = if let Some(directory) = directory {
            let path = directory.join(file);
            let filename = Literal(
                path.to_str()
                    .ok_or_else(|| format!("invalid UTF-8 path: {}", path.display()))?,
            );
            rust!("include!($filename);")
        } else {
            module.source
        };
        let assertions = module.checks;
        checks.append(&rust! {r#"
            const _: () = {
                mod preview {
                    use super::*;

                    $source

                    $assertions
                }
            };
        "#});
    }

    Ok(rust! {r#"
        #[allow(dead_code)]
        mod checked_native_types {
            #![allow(unused_imports)]

            use libjs_rust::api::{ThrowCompletionOr, Value, Vm};
            use crate::bindings::conversions;

            $checks
        }
    "#})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::Module;

    fn emit(text: &str) -> Result<IndexMap<String, Source>, String> {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: text.to_owned(),
        })?];
        let model = Model::resolve(&modules)?;
        let mapper = TypeMapper::new(&model);
        let usage = DefinitionUsage::collect(&mapper)?;
        Ok(declarations(&mapper, &usage)?
            .into_iter()
            .map(|(path, definition)| (path, definition.source))
            .collect())
    }

    #[test]
    fn absent_members_are_distinct_from_null_and_false() {
        let output = emit("dictionary Options { boolean? a; boolean b = false; required boolean c; };").unwrap();
        assert_eq!(
            output["crate::example::fixture::Options"].as_str(),
            r#"pub(crate) struct Options {
    pub(crate) a: Option<Option<bool>>,
    pub(crate) b: bool,
    pub(crate) c: bool,
}
"#
        );
    }

    #[test]
    fn parent_stores_roots_for_the_vm_lifetime() {
        let output =
            emit("dictionary Parent { sequence<any> values = []; }; dictionary Child : Parent { long type; };")
                .unwrap();
        assert_eq!(
            output["crate::example::fixture::Parent"].as_str(),
            r#"pub(crate) struct Parent<'vm> {
    pub(crate) values: libjs_rust::api::MarkedVec<'vm, crate::bindings::world::StoredValue>,
}
"#
        );
        assert_eq!(
            output["crate::example::fixture::Child"].as_str(),
            r#"pub(crate) struct Child<'vm> {
    pub(crate) parent: Parent<'vm>,
    pub(crate) r#type: Option<i32>,
}
"#
        );
    }

    #[test]
    fn unused_dictionaries_resolve_other_previews_in_their_module() {
        let output = emit(
            r#"enum Mode { "first", "second" };
               dictionary Options { sequence<Mode> modes; };
               dictionary Active { Mode mode; };
               [ImplementedIn=Rust] interface Source { undefined run(optional Active input = {}); };"#,
        )
        .unwrap();
        assert!(
            output["crate::example::fixture::Options"]
                .as_str()
                .contains("modes: Option<Vec<Mode>>")
        );
        assert!(
            output["crate::example::fixture::Active"]
                .as_str()
                .contains("mode: Option<crate::example::fixture::Mode>")
        );
    }

    #[test]
    fn previews_exclude_non_rust_fields_and_their_derived_dictionaries() {
        let output = emit(
            "interface Widget {};
             dictionary Base { Widget widget; };
             dictionary Child : Base { long x; };
             dictionary Nested { sequence<Child> children; };
             dictionary Plain { long value; };",
        )
        .unwrap();
        assert_eq!(output.keys().collect::<Vec<_>>(), ["crate::example::fixture::Plain"]);
    }

    #[test]
    fn unused_previews_refer_to_native_owned_unions_and_traced_elements() {
        let output = emit(
            "typedef (long or DOMString) Choice;
             dictionary Row { object handle; };
             dictionary Table { Choice choice; sequence<Row> rows; };",
        )
        .unwrap();
        let table = output["crate::example::fixture::Table"].as_str();
        assert!(table.contains("crate::example::fixture::Choice"), "{table}");
        assert!(
            table.contains("MarkedVec<'vm, crate::example::fixture::Row>"),
            "{table}"
        );
    }

    #[test]
    fn preview_groups_include_unused_types_without_requiring_native_implementations() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: r#"dictionary Used { boolean active; };
                     dictionary Unused { Used input; };
                     [ImplementedIn=Rust] interface Fixture { undefined run(optional Used input = {}); };"#
                .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let checks = assert_native_types(&TypeMapper::new(&model)).unwrap();
        let source = checks.as_str();
        assert_eq!(source.matches("mod preview").count(), 1);
        assert!(source.contains("struct Used"));
        assert!(source.contains("struct Unused"));
        assert!(source.contains("fn check(value: crate::example::fixture::Used)"));
        assert!(!source.contains("crate::example::fixture::Unused"));
    }

    #[test]
    fn output_only_objects_are_rooted_at_conversion() {
        let output = emit(
            r#"
            [ImplementedIn=Rust] interface Range {};
            dictionary Hit { sequence<Range> ranges; ArrayBuffer data; };
            [ImplementedIn=Rust] interface Source { sequence<Hit> hits(); };
        "#,
        )
        .unwrap();
        let source = output["crate::example::fixture::Hit"].as_str();
        assert!(
            source.contains("ranges: Option<Vec<crate::bindings::interface::Ref<crate::example::fixture::Range>>>")
        );
        assert!(source.contains("data: Option<crate::bindings::world::StoredValue>"));
        assert!(!source.contains("'vm"));
    }

    #[test]
    fn enum_variants_keep_declaration_order() {
        let output = emit(r#"enum Choice { "z", "", "2d", "a" };"#).unwrap();
        assert!(
            output["crate::example::fixture::Choice"]
                .as_str()
                .ends_with("    Z,\n    Empty,\n    _2d,\n    A,\n}\n")
        );
    }

    #[test]
    fn duplicate_native_names_do_not_emit_invalid_rust() {
        assert!(
            emit(r#"enum Choice { "upper-case", "upperCase" };"#)
                .unwrap_err()
                .contains("duplicate Rust variant")
        );
        assert!(
            emit("dictionary Options { long myField; long my_field; };")
                .unwrap_err()
                .contains("duplicate Rust field")
        );
    }
}
