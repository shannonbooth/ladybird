/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::emit::{HostReceiver, Path};
use crate::names::{definition_path, module_name};
use crate::resolve::{Interface, Model};

#[derive(Default)]
pub struct Inheritance {
    pub parent_id: Option<Path>,
    pub unforgeable_members: Option<Path>,
    pub error_prototype: bool,
    pub descendants: Vec<Descendant>,
}

impl Inheritance {
    pub fn receiver(&self) -> HostReceiver {
        if self.descendants.is_empty() {
            HostReceiver::Exact
        } else {
            HostReceiver::Inline
        }
    }
}

pub struct Descendant {
    pub implementation: Path,
    pub intermediate_parents: Vec<Path>,
}

fn interface_id(interface: &Interface<'_>) -> Path {
    let module = module_name(interface.name);
    Path::new(format!("super::{module}::INTERFACE_NAME"))
}

fn implementation(interface: &Interface<'_>) -> Path {
    Path::new(definition_path(interface.name, &interface.definition.source.path))
}

pub fn inheritance(model: &Model<'_>, interface: &Interface<'_>) -> Result<Inheritance, String> {
    let mut unforgeable_members = None;
    for ancestor in model.inheritance_stack(interface) {
        if ancestor.declares_unforgeable_members() {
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
    if model.descendants.contains_key(interface.name) {
        for path in &model.wrapper_paths {
            let Some((child, parents)) = path.split_last() else {
                continue;
            };
            let Some(index) = parents.iter().position(|&name| name == interface.name) else {
                continue;
            };
            descendants.push(Descendant {
                implementation: implementation(&model.interfaces[*child]),
                intermediate_parents: parents[index + 1..]
                    .iter()
                    .rev()
                    .map(|name| implementation(&model.interfaces[*name]))
                    .collect(),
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
    use crate::resolve::Module;

    fn module(name: &str, body: &str) -> Module {
        Module::fixture(format!("Test/{name}.idl"), body).unwrap()
    }

    #[test]
    fn resolves_transitive_receivers_and_inherited_registrations() {
        let modules = [
            module("Root", "[ImplementedIn=Rust] interface Root {};"),
            module(
                "Base",
                "[ImplementedIn=Rust] interface Base : Root { [LegacyUnforgeable] readonly attribute long id; };",
            ),
            module(
                "Sibling",
                "[ImplementedIn=Rust] interface Sibling : Base { undefined use(External input); }; interface External {};",
            ),
            module("Derived", "[ImplementedIn=Rust] interface Derived : Base {};"),
            module("Leaf", "[ImplementedIn=Rust] interface Leaf : Derived {};"),
        ];
        let model = Model::resolve(&modules).unwrap();
        let base = inheritance(&model, &model.interfaces["Base"]).unwrap();
        assert_eq!(base.parent_id.unwrap().as_str(), "super::root::INTERFACE_NAME");
        assert_eq!(base.descendants.len(), 3);
        assert!(model.rust_binding(&model.interfaces["Sibling"]).is_err());
        assert_eq!(
            base.descendants[2].implementation.as_str(),
            "crate::test::sibling::Sibling"
        );
        assert!(base.descendants[0].intermediate_parents.is_empty());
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
