/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::emit::{Expr, Ident, Path, Source, argument::default_value, rust};
use crate::names::{definition_path, rust_identifier};
use crate::resolve::Model;
use crate::syntax::DictionaryMember;
use crate::types::TypeMapper;

pub(super) fn member_default(
    model: &Model<'_>,
    mapper: &TypeMapper<'_, '_>,
    member: &DictionaryMember,
) -> Result<Expr, String> {
    let literal = member
        .default_value
        .as_deref()
        .ok_or_else(|| format!("no default for {}", member.name))?;
    let ty = model.resolve_type(&member.ty);
    if ty.is_named("any") && matches!(literal, "null" | "undefined") {
        let constant = literal.to_ascii_uppercase();
        return Ok(Expr::new(format!("crate::bindings::world::StoredValue::{constant}")));
    }
    default_value(model, mapper, &ty, literal)
}

pub fn empty_dictionary(model: &Model<'_>, mapper: &TypeMapper<'_, '_>, name: &str) -> Result<Source, String> {
    let dictionary = model
        .dictionaries
        .get(name)
        .ok_or_else(|| format!("unknown dictionary {name}"))?;
    let mut current = Some(dictionary);
    while let Some(ancestor) = current {
        if ancestor.members.iter().any(|(_, field)| field.required) {
            return Ok(Source::default());
        }
        current = ancestor.parent.map(|parent| &model.dictionaries[parent]);
    }

    let path = Path::new(definition_path(name, &model.definitions[name].source.path));
    let mut fields = Source::default();
    let mut needs_vm = false;
    if let Some(parent) = dictionary.parent {
        let parent_path = Path::new(definition_path(parent, &model.definitions[parent].source.path));
        if mapper.dictionary_borrows_vm(parent) {
            fields.append(&rust!("parent: $parent_path::empty(vm),"));
            needs_vm = true;
        } else {
            fields.append(&rust!(
                "parent: <$parent_path as conversions::EmptyDictionary>::empty(),"
            ));
        }
    }
    for (origin, member) in &dictionary.members {
        let field = Ident::new(rust_identifier(&member.name));
        let value = match member.default_value.as_deref() {
            None => Expr::new("None"),
            Some(literal) => {
                if matches!(literal, "[]" | "{}")
                    && mapper
                        .rust_type(&member.ty, crate::types::UseSite::DictionaryMember)?
                        .borrows_vm()
                {
                    needs_vm = true;
                }
                member_default(model, mapper, member).map_err(|error| {
                    let location = origin.source.location(member.span.start);
                    format!("{location}: {name}.{}: {error}", member.name)
                })?
            }
        };
        fields.append(&rust!("$field: $value,"));
    }
    if mapper.dictionary_borrows_vm(name) {
        let vm = Ident::new(if needs_vm { "vm" } else { "_vm" });
        return Ok(rust! {r#"
            impl<'vm> $path<'vm> {
                pub(crate) fn empty($vm: &'vm libjs_rust::api::Vm) -> Self {
                    Self {
                        $fields
                    }
                }
            }
        "#});
    }
    Ok(rust! {r#"
        impl conversions::EmptyDictionary for $path {
            fn empty() -> Self {
                Self {
                    $fields
                }
            }
        }
    "#})
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::Module;

    fn emit(text: &str) -> Result<Source, String> {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: text.to_owned(),
        })?];
        let model = Model::resolve(&modules)?;
        empty_dictionary(&model, &TypeMapper::new(&model), "Options")
    }

    #[test]
    fn inherited_required_members_preclude_the_empty_value() {
        let source = emit("dictionary Base { required long id; }; dictionary Options : Base {};").unwrap();
        assert_eq!(source.as_str(), "");
    }

    #[test]
    fn defaults_are_stored_in_the_dictionary_representation() {
        let source = emit(
            "
            enum Mode { \"enabled\", \"disabled\" };
            dictionary Options {
                any data = null;
                long? count = 1;
                Mode mode = \"disabled\";
                boolean flag;
                sequence<any> values = [];
            };
        ",
        )
        .unwrap()
        .into_string();
        assert!(source.contains("fn empty(vm: &'vm libjs_rust::api::Vm)"));
        assert!(source.contains("count: Some(1_i32),"));
        assert!(source.contains("data: crate::bindings::world::StoredValue::NULL,"));
        assert!(source.contains("flag: None,"));
        assert!(source.contains("mode: crate::example::fixture::Mode::Disabled,"));
        assert!(source.contains("values: libjs_rust::api::MarkedVec::new(vm),"));
    }
}
