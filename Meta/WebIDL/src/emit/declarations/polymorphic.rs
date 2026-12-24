/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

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
        for &child in descendants {
            if !model.interfaces[child].implemented_in_rust() {
                return Err(format!("cannot borrow a Rust base of {child} implemented in C++"));
            }
        }
        return Ok(rust!("impl crate::bindings::interface::InlineSubclasses for $base {}"));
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

// These families provide their own AnyT::of_wrapper.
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
        // These enums have variants only for concrete descendants.
        if matches!(candidate, "PerformanceEntry" | "FileSystemEntry") {
            continue;
        }
        let id = Ident::new(module_name(candidate).to_ascii_uppercase());
        let variant = Ident::new(candidate);
        if let Some(family) = union {
            let member = Ident::new(name);
            rust! {cases, r#"
                Some(ids::$id) => return Ok(Self::$member($family::$variant(implementation_of(wrapper)))),
            "#}
        } else {
            rust!(
                cases,
                "Some(ids::$id) => return Ok(Self::$variant(implementation_of(wrapper))),"
            );
        }
    }
    cases
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::emit::Bindings;
    use crate::emit::declarations::definitions;
    use crate::resolve::{Model, Module};
    use crate::usage::DefinitionUsage;

    #[test]
    fn selects_the_most_derived_wrapper_with_one_class_lookup() {
        let modules = [Module::fixture(
            "Example/Fixture.idl",
            r#"
                [ImplementedIn=Rust] interface Base {};
                [ImplementedIn=Rust] interface Child : Base {};
                [ImplementedIn=Rust] interface Leaf : Child {};
            "#,
        )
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

    #[test]
    fn borrowing_does_not_change_return_types() {
        let modules = [Module::fixture(
            "Example/Fixture.idl",
            r#"
                [ImplementedIn=Rust] interface DOMMatrixReadOnly {};
                [ImplementedIn=Rust] interface DOMMatrix : DOMMatrixReadOnly {};
                [ImplementedIn=Rust] interface Child : DOMMatrix {};
                [ImplementedIn=Rust] interface Sink {
                    DOMMatrixReadOnly copy(DOMMatrixReadOnly input);
                };
            "#,
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        let usage = DefinitionUsage::collect(&mapper).unwrap();
        let shared = definitions(&mapper, &usage).unwrap().into_string();
        assert_eq!(
            shared
                .matches("impl crate::bindings::interface::InlineSubclasses")
                .count(),
            1
        );
        let sink = Bindings::new(&model).interface("Sink").unwrap().into_string();
        assert!(sink.contains("Receiver<crate::example::fixture::DOMMatrixReadOnly> as conversions::FromJs"));
        assert!(
            sink.contains("let result: crate::bindings::interface::Ref<crate::example::fixture::DOMMatrixReadOnly>")
        );
        assert!(!sink.contains("AnyDOMMatrixReadOnly"));
    }

    #[test]
    fn borrowing_requires_every_subclass_to_have_a_rust_layout() {
        let modules = [Module::fixture(
            "Example/Fixture.idl",
            "[ImplementedIn=Rust] interface FileSystemHandle {}; interface Other : FileSystemHandle {};",
        )
        .unwrap()];
        let model = Model::resolve(&modules).unwrap();
        let mapper = TypeMapper::new(&model);
        assert!(
            polymorphic_from_js(&mapper, "FileSystemHandle")
                .unwrap_err()
                .contains("Other")
        );
    }
}
