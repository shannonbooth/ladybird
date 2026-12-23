/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod bridges;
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

pub use bridges::{cpp_interface_names, wrap_for_cpp, wrapper_in_realm};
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

use super::{Ident, Source, Type, rust};
use crate::names::{definition_path, enumeration_variant, rust_identifier};
use crate::resolve::Model;
use crate::syntax::DeclarationKind;
use crate::types::{TypeMapper, UseSite};
use indexmap::{IndexMap, IndexSet};

pub fn declarations(model: &Model<'_>, mapper: &TypeMapper<'_, '_>) -> Result<IndexMap<String, Source>, String> {
    let mut output = IndexMap::new();
    for (&name, definition) in &model.definitions {
        if matches!(
            definition.declaration.kind,
            DeclarationKind::Enumeration(_) | DeclarationKind::Dictionary { .. }
        ) {
            let path = definition_path(name, &definition.source.path);
            output.insert(path, declaration(model, mapper, name)?);
        }
    }
    Ok(output)
}

pub fn declaration(model: &Model<'_>, mapper: &TypeMapper<'_, '_>, name: &str) -> Result<Source, String> {
    let definition = model
        .definitions
        .get(name)
        .ok_or_else(|| format!("unknown definition {name}"))?;
    let result = match &definition.declaration.kind {
        DeclarationKind::Enumeration(values) => enumeration(name, values),
        DeclarationKind::Dictionary { .. } => dictionary(model, mapper, name),
        _ => return Err(format!("{name} is neither a dictionary nor an enumeration")),
    };
    result.map_err(|error| {
        let location = definition.source.location(definition.declaration.span.start);
        format!("{location}: {name}: {error}")
    })
}

fn enumeration(name: &str, values: &[String]) -> Result<Source, String> {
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
    }
    Ok(rust! {r#"
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        pub(crate) enum $name {
            $variants
        }
    "#})
}

fn dictionary(model: &Model<'_>, mapper: &TypeMapper<'_, '_>, name: &str) -> Result<Source, String> {
    let dictionary = &model.dictionaries[name];
    let mut fields = Source::default();
    let mut seen = IndexSet::new();
    if let Some(parent) = dictionary.parent {
        let mut path = definition_path(parent, &model.definitions[parent].source.path);
        if mapper.dictionary_borrows_vm(parent) {
            path.push_str("<'vm>");
        }
        let ty = Type::new(path);
        fields.append(&rust!("pub(crate) parent: $ty,"));
        seen.insert("parent".to_owned());
    }
    for (origin, member) in &dictionary.members {
        let identifier = rust_identifier(&member.name);
        if !seen.insert(identifier.clone()) {
            return Err(format!("duplicate Rust field {identifier}"));
        }
        let mut native = mapper
            .rust_type(&member.ty, UseSite::DictionaryMember)
            .map_err(|error| {
                let location = origin.source.location(member.span.start);
                format!("{location}: {}: {error}", member.name)
            })?;
        if !member.required && member.default_value.is_none() {
            native = native.optional();
        }
        let name = Ident::new(identifier);
        let ty = Type::new(native.declaration_type());
        fields.append(&rust!("pub(crate) $name: $ty,"));
    }
    let ty = if mapper.dictionary_borrows_vm(name) {
        Type::new(format!("{name}<'vm>"))
    } else {
        Type::new(name)
    };
    Ok(rust! {r#"
        pub(crate) struct $ty {
            $fields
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
        declarations(&model, &TypeMapper::new(&model))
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
    pub(crate) parent: crate::example::fixture::Parent<'vm>,
    pub(crate) r#type: Option<i32>,
}
"#
        );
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
