/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod borrowed;

use crate::emit::{Ident, Literal, Path, Source, rust};
use crate::names::{definition_path, implementation_path, module_name};
use crate::resolve::Model;
use crate::types::TypeMapper;

pub fn polymorphic_from_js(mapper: &TypeMapper<'_, '_>, name: &str) -> Result<Source, String> {
    let model = mapper.model;
    let interface = model
        .interfaces
        .get(name)
        .ok_or_else(|| format!("{name} is not a Rust interface"))?;
    let descendants = model
        .descendants
        .get(name)
        .ok_or_else(|| format!("{name} has no derived interfaces"))?;
    let file = &interface.definition.source.path;
    let base = Path::new(implementation_path(name, file));
    if crate::types::borrows_base(name) {
        return borrowed::layout(mapper, &base, descendants);
    }
    let any = Path::new(definition_path(&format!("Any{name}"), file));
    let conversion = if has_wrapper_conversion(model, name) {
        rust! {r#"
            if v.is_object() && interface::is_wrapper_of::<$base>(&v.as_object()) {
                return Ok(Self::of_wrapper(v.as_object()));
            }
        "#}
    } else {
        let cases = variant_cases(model, name, None);
        rust! {r#"
            if v.is_object() {
                let wrapper = v.as_object();
                match wrapper_id(&wrapper) {
                    $cases
                    _ => {}
                }
            }
        "#}
    };
    let name = Literal(name);
    Ok(rust! {r#"
        impl conversions::FromJs for $any {
            // https://webidl.spec.whatwg.org/#js-to-interface
            fn from_js(vm: &Vm, v: Value) -> ThrowCompletionOr<Self> {
                // 1. If V implements I, then return the IDL interface type value that represents a reference to that platform object.
                $conversion

                // 2. Throw a TypeError.
                vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&$name])
            }
        }
    "#})
}

pub(super) fn has_wrapper_conversion(model: &Model<'_>, name: &str) -> bool {
    matches!(name, "AbstractRange" | "DOMException")
        || model
            .inheritance_stack(&model.interfaces[name])
            .iter()
            .any(|parent| parent.name == "Event")
}

pub(super) fn variant_cases(model: &Model<'_>, name: &str, union: Option<&Path>) -> Source {
    let mut cases = Source::default();
    for candidate in std::iter::once(name).chain(model.descendants[name].iter().copied()) {
        if matches!(candidate, "PerformanceEntry" | "FileSystemEntry") {
            continue;
        }
        let id = Ident::new(module_name(candidate).to_ascii_uppercase());
        let variant = Ident::new(candidate);
        if let Some(family) = union {
            let member = Ident::new(name);
            cases.append(&rust! {r#"
                Some(ids::$id) => return Ok(Self::$member($family::$variant(implementation_of(wrapper)))),
            "#});
        } else {
            cases.append(&rust!(
                "Some(ids::$id) => return Ok(Self::$variant(implementation_of(wrapper))),"
            ));
        }
    }
    cases
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};

    #[test]
    fn selects_the_most_derived_wrapper_with_one_class_lookup() {
        let modules = [Module::parse(SourceFile {
            path: "Example/Fixture.idl".to_owned(),
            text: r#"
                [ImplementedIn=Rust] interface Base {};
                [ImplementedIn=Rust] interface Child : Base {};
                [ImplementedIn=Rust] interface Leaf : Child {};
            "#
            .to_owned(),
        })
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let source = polymorphic_from_js(&mapper, "Base").unwrap().into_string();
        assert_eq!(source.matches("wrapper_id(&wrapper)").count(), 1);
        assert!(!source.contains("is_host_instance_of("));
        for name in ["Base", "Child", "Leaf"] {
            let id = name.to_ascii_uppercase();
            assert!(source.contains(&format!(
                "Some(ids::{id}) => return Ok(Self::{name}(implementation_of(wrapper)))"
            )));
        }
        assert!(polymorphic_from_js(&mapper, "Leaf").is_err());
    }
}
