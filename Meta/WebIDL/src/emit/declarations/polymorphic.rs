/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod borrowed;

use crate::emit::{Ident, Literal, Path, Source, rust};
use crate::names::{definition_path, implementation_path};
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
    let has_wrapper_conversion = matches!(name, "AbstractRange" | "DOMException")
        || model
            .inheritance_stack(interface)
            .iter()
            .any(|parent| parent.name == "Event");
    let mut output = Source::default();
    if !has_wrapper_conversion {
        let mut cases = Source::default();
        for candidate in std::iter::once(interface).chain(descendants.iter().map(|name| &model.interfaces[name])) {
            if matches!(candidate.name, "PerformanceEntry" | "FileSystemEntry") {
                continue;
            }
            let ty = Path::new(implementation_path(candidate.name, &candidate.definition.source.path));
            let variant = Ident::new(candidate.name);
            cases.append(&rust! {r#"
                if core::ptr::eq(class, <$ty as Interface>::wrapper_class()) {
                    return Self::$variant(implementation_of(wrapper));
                }
            "#});
        }
        output.append(&rust! {r#"
            impl $any {
                fn of_wrapper(wrapper: libjs_rust::api::Gc<libjs_rust::api::Object>) -> Self {
                    let class = libjs_rust::api::host_class_of(&wrapper).expect("a wrapper has a host class");
                    $cases
                    unreachable!("expected a wrapper of the interface or one of its descendants")
                }
            }
        "#});
    }
    let name = Literal(name);
    output.append(&rust! {r#"
        impl conversions::FromJs for $any {
            // https://webidl.spec.whatwg.org/#js-to-interface
            fn from_js(vm: &Vm, v: Value) -> ThrowCompletionOr<Self> {
                // 1. If V implements I, then return the IDL interface type value that represents a reference to that platform object.
                if v.is_object() && is_host_instance_of(&v.as_object(), <$base as Interface>::wrapper_class()) {
                    return Ok(Self::of_wrapper(v.as_object()));
                }

                // 2. Throw a TypeError.
                vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObjectOfType, &[&$name])
            }
        }
    "#});
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::{Model, Module};

    #[test]
    fn checks_the_base_before_selecting_the_most_derived_wrapper() {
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
        assert_eq!(source.matches("host_class_of(").count(), 1);
        assert_eq!(source.matches("is_host_instance_of(").count(), 1);
        assert!(source.contains("return Ok(Self::of_wrapper(v.as_object()));"));
        for name in ["Base", "Child", "Leaf"] {
            assert!(source.contains(&format!("return Self::{name}(implementation_of(wrapper));")));
        }
        assert!(polymorphic_from_js(&mapper, "Leaf").is_err());
    }
}
