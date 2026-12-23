/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::emit::{Ident, Path};
use crate::names::{implementation_path, module_name};
use crate::resolve::{Interface, Model};

#[derive(Default)]
pub struct Inheritance {
    pub parent_id: Option<Path>,
    pub unforgeable_members: Option<Path>,
    pub error_prototype: bool,
    pub descendants: Vec<Descendant>,
}

pub struct Descendant {
    pub name: Ident,
    pub implementation: Path,
    pub intermediate_parents: Vec<Path>,
}

fn interface_id(interface: &Interface<'_>) -> Path {
    let module = module_name(interface.name);
    if interface.implemented_in_rust() {
        Path::new(format!("super::{module}::INTERFACE_NAME"))
    } else {
        Path::new(format!("super::cpp_interface_names::{}", module.to_ascii_uppercase()))
    }
}

fn implementation(interface: &Interface<'_>) -> Path {
    Path::new(implementation_path(interface.name, &interface.definition.source.path))
}

pub fn inheritance(model: &Model<'_>, interface: &Interface<'_>) -> Result<Inheritance, String> {
    let mut unforgeable_members = None;
    for ancestor in model.inheritance_stack(interface) {
        if ancestor.name == "Event" {
            return Err("event wrapper layout".into());
        }
        if ancestor.name == "Location" {
            return Err("cross-origin receiver".into());
        }
        if !ancestor.implemented_in_rust() && ancestor.name != "EventTarget" {
            return Err(format!("unsupported C++ parent {}", ancestor.name));
        }
        if ancestor
            .members
            .iter()
            .any(|usage| usage.extended_attributes.contains("LegacyUnforgeable"))
        {
            if unforgeable_members.is_some() {
                return Err("several interfaces in the inheritance chain declare unforgeable members".into());
            }
            unforgeable_members = Some(if ancestor.name == interface.name {
                Path::new("INTERFACE_NAME")
            } else {
                interface_id(ancestor)
            });
        }
    }

    let mut descendants = Vec::new();
    if let Some(names) = model.descendants.get(interface.name) {
        for &name in names {
            let child = &model.interfaces[name];
            if !child.implemented_in_rust() {
                return Err(format!("C++ descendant {name}"));
            }
            let intermediate_parents = model
                .inheritance_stack(child)
                .into_iter()
                .skip(1)
                .take_while(|ancestor| ancestor.name != interface.name)
                .map(implementation)
                .collect();
            descendants.push(Descendant {
                name: Ident::new(name),
                implementation: implementation(child),
                intermediate_parents,
            });
        }
    }

    Ok(Inheritance {
        parent_id: interface.parent.map(|name| interface_id(&model.interfaces[name])),
        unforgeable_members,
        error_prototype: interface.name == "DOMException",
        descendants,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::SourceFile;
    use crate::resolve::Module;

    fn module(name: &str, body: &str) -> Module {
        Module::parse(SourceFile {
            path: format!("Test/{name}.idl"),
            text: body.into(),
        })
        .unwrap()
    }

    #[test]
    fn resolves_transitive_receivers_and_inherited_registrations() {
        let modules = [
            module("EventTarget", "interface EventTarget {};"),
            module(
                "Base",
                "[ImplementedIn=Rust] interface Base : EventTarget { [LegacyUnforgeable] readonly attribute long id; };",
            ),
            module("Derived", "[ImplementedIn=Rust] interface Derived : Base {};"),
            module("Leaf", "[ImplementedIn=Rust] interface Leaf : Derived {};"),
        ];
        let model = Model::resolve(&modules).unwrap();
        let base = inheritance(&model, &model.interfaces["Base"]).unwrap();
        assert_eq!(
            base.parent_id.unwrap().as_str(),
            "super::cpp_interface_names::EVENT_TARGET"
        );
        assert_eq!(base.descendants.len(), 2);
        assert!(base.descendants[0].intermediate_parents.is_empty());
        assert_eq!(base.descendants[1].name.as_str(), "Leaf");
        assert_eq!(base.descendants[1].implementation.as_str(), "crate::test::leaf::Leaf");
        assert_eq!(
            base.descendants[1].intermediate_parents,
            [Path::new("crate::test::derived::Derived")]
        );
        let leaf = inheritance(&model, &model.interfaces["Leaf"]).unwrap();
        assert_eq!(leaf.parent_id.unwrap().as_str(), "super::derived::INTERFACE_NAME");
        assert_eq!(
            leaf.unforgeable_members.unwrap().as_str(),
            "super::base::INTERFACE_NAME"
        );
        assert!(leaf.descendants.is_empty());
    }
}
