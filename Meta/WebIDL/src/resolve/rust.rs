/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::collections::HashSet;

use indexmap::IndexMap;

use super::{Interface, MemberUse, Model, PropertyKey};
use crate::overloads::{OverloadGroup, resolve_overloads};
use crate::syntax::{AttributeModifier, DeclarationKind, InterfaceKind, MemberKind, Type, TypeKind, TypeName};

#[derive(Debug, Default)]
pub struct RustBinding {
    pub(crate) indexed_getter: Option<usize>,
    pub(crate) named_getter: Option<usize>,
    // The first declaration fixes property order, even when only a later overload is implemented.
    pub(crate) overloads: IndexMap<usize, OverloadGroup>,
}

impl<'a> Model<'a> {
    pub fn rust_binding<'m>(&self, interface: &'m Interface<'_>) -> Result<&'m RustBinding, &'m str> {
        interface
            .binding
            .get_or_init(|| self.check_binding(interface))
            .as_ref()
            .map_err(String::as_str)
    }

    pub(crate) fn inherited_attribute<'m>(
        &'m self,
        interface: &'m Interface<'a>,
        name: &str,
    ) -> Result<(Vec<&'m Interface<'a>>, &'m MemberUse<'a>), String> {
        let mut path = Vec::new();
        for base in self.inheritance_stack(interface).into_iter().skip(1) {
            if !base.implemented_in_rust() {
                return Err(format!("{} is not implemented in Rust", base.name));
            }
            path.push(base);
            if let Some(getter) = base.members.iter().find(|usage| {
                matches!(&usage.member.kind, MemberKind::Attribute {
                    name: id, modifier: AttributeModifier::Regular | AttributeModifier::Stringifier, ..
                } if id == name)
            }) {
                return Ok((path, getter));
            }
        }
        Err(format!("no inherited getter for {name}"))
    }

    fn check_binding(&self, interface: &Interface<'_>) -> Result<RustBinding, String> {
        self.rust_family(interface)?;
        let chain = self.inheritance_stack(interface);
        let owner = |key| chain.iter().position(|base| base.has_property_getter(key));
        let mut binding = RustBinding {
            indexed_getter: owner(PropertyKey::Indexed),
            named_getter: owner(PropertyKey::Named),
            ..Default::default()
        };
        for (index, ancestor) in chain.iter().enumerate().skip(1) {
            if !ancestor.implemented_in_rust()
                && (interface.parent == Some(ancestor.name)
                    || ancestor.declares_unforgeable_members()
                    || binding.indexed_getter == Some(index)
                    || binding.named_getter == Some(index))
            {
                return Err(format!("{} is not implemented in Rust", ancestor.name));
            }
        }
        let mut visited = HashSet::new();
        let mut groups = IndexMap::new();
        for (index, usage) in interface.members.iter().enumerate() {
            let member = usage.member;
            if let Some(key) = member.kind.overload_key() {
                let first = *groups.entry(key).or_insert(index);
                let group = binding.overloads.entry(first).or_default();
                if !usage.extended_attributes.contains("FIXME") {
                    group.indices.push(index);
                }
            } else if matches!(member.kind, MemberKind::Operation { name: Some(_), .. }) {
                binding.overloads.entry(index).or_default().indices.push(index);
            }
            if usage.extended_attributes.contains("FIXME") {
                if interface.kind == InterfaceKind::Interface
                    && matches!(
                        &member.kind,
                        MemberKind::Attribute {
                            modifier: AttributeModifier::Regular
                                | AttributeModifier::Inherit
                                | AttributeModifier::Stringifier,
                            ..
                        } | MemberKind::Operation {
                            name: Some(_),
                            is_static: false,
                            special: None,
                            ..
                        }
                    )
                {
                    continue;
                }
                return Err(format!(
                    "{}: unsupported [FIXME] member of {}",
                    usage.location(),
                    interface.name
                ));
            }
            if let MemberKind::Attribute {
                modifier: AttributeModifier::Inherit,
                name,
                ..
            } = &member.kind
            {
                self.inherited_attribute(interface, name)
                    .map_err(|error| format!("{}: {error}", usage.location()))?;
            }
            let mut check = |idl_type: &Type| self.check_rust_type(idl_type, &mut visited);
            let returns_js_value = usage.extended_attributes.contains("ReturnsJSValue");
            match &member.kind {
                MemberKind::Attribute { idl_type, readonly, .. } => {
                    let attribute_type = self.resolve_type(idl_type);
                    if self.is_event_handler(&attribute_type)
                        || (*readonly && returns_js_value && attribute_type.observable_array_element().is_none())
                    {
                        Ok(())
                    } else {
                        check(&attribute_type)
                    }
                }
                MemberKind::Operation { arguments, .. } if returns_js_value => {
                    arguments.iter().try_for_each(|argument| check(&argument.idl_type))
                }
                _ => member.kind.check_types(check),
            }
            .map_err(|error| format!("{}: {error}", usage.location()))?;
        }
        for (&first, group) in &mut binding.overloads {
            if group.indices.is_empty() {
                continue;
            }
            let parameters = group
                .indices
                .iter()
                .map(|&index| match &interface.members[index].member.kind {
                    MemberKind::Constructor { arguments } | MemberKind::Operation { arguments, .. } => {
                        arguments.as_slice()
                    }
                    _ => unreachable!(),
                });
            group.by_arity = resolve_overloads(self, parameters).map_err(|error| {
                let member = &interface.members[first];
                let name = member
                    .member
                    .kind
                    .overload_key()
                    .and_then(|key| key.name)
                    .unwrap_or(interface.name);
                format!("{}: {name} {error}", member.location())
            })?;
        }
        Ok(binding)
    }

    fn rust_family(&self, interface: &Interface<'_>) -> Result<(), String> {
        if !interface.implemented_in_rust() {
            return Err(format!("{} is not implemented in Rust", interface.name));
        }
        if let Some(descendants) = self.descendants.get(interface.name) {
            for name in descendants {
                if !self.interfaces[name].implemented_in_rust() {
                    return Err(format!("{name} is not implemented in Rust"));
                }
            }
        }
        Ok(())
    }

    pub fn rust_dictionary(&self, name: &str) -> Result<(), String> {
        self.check_rust_dictionary(name, &mut HashSet::new())
    }

    fn check_rust_dictionary(&self, name: &str, visited: &mut HashSet<String>) -> Result<(), String> {
        let dictionary = &self.dictionaries[name];
        if let Some(parent) = dictionary.parent {
            self.check_rust_dictionary(parent, visited)?;
        }
        for (_, field) in &dictionary.members {
            self.check_rust_type(&field.idl_type, visited)
                .map_err(|error| format!("{name}.{}: {error}", field.name))?;
        }
        Ok(())
    }

    fn check_rust_type(&self, idl_type: &Type, visited: &mut HashSet<String>) -> Result<(), String> {
        // The native API passes the promise itself without converting its fulfillment value.
        if matches!(idl_type.kind, TypeKind::Promise(_)) {
            return Ok(());
        }
        let TypeKind::Named(TypeName::Identifier(name)) = &idl_type.kind else {
            return idl_type
                .kind
                .children()
                .iter()
                .try_for_each(|idl_type| self.check_rust_type(idl_type, visited));
        };
        if !visited.insert(name.clone()) {
            return Ok(());
        }
        let Some(definition) = self.definitions.get(name.as_str()) else {
            return Err(format!("{name} has no Rust implementation"));
        };
        match &definition.declaration.kind {
            DeclarationKind::Typedef(idl_type) => self.check_rust_type(idl_type, visited),
            DeclarationKind::Dictionary { .. } => self.check_rust_dictionary(name.as_str(), visited),
            DeclarationKind::Callback { return_type, arguments } => {
                if definition
                    .declaration
                    .extended_attributes
                    .contains("LegacyTreatNonObjectAsNull")
                {
                    return Err(format!("unsupported [LegacyTreatNonObjectAsNull] callback {name}"));
                }
                self.check_rust_type(return_type, visited)?;
                arguments
                    .iter()
                    .try_for_each(|arg| self.check_rust_type(&arg.idl_type, visited))
            }
            DeclarationKind::Interface {
                kind: InterfaceKind::CallbackInterface,
                members,
                ..
            } => members.iter().try_for_each(|member| {
                member
                    .kind
                    .check_types(|idl_type| self.check_rust_type(idl_type, visited))
            }),
            DeclarationKind::Interface { .. } => self.rust_family(&self.interfaces[name.as_str()]),
            DeclarationKind::Enumeration(_) => Ok(()),
            DeclarationKind::Includes { .. } => unreachable!(),
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
pub(crate) struct OverloadKey<'a> {
    pub name: Option<&'a str>,
    pub is_static: bool,
}

impl MemberKind {
    fn overload_key(&self) -> Option<OverloadKey<'_>> {
        match self {
            Self::Constructor { .. } => Some(OverloadKey {
                name: None,
                is_static: false,
            }),
            Self::Operation {
                name: Some(name),
                special: None,
                is_static,
                ..
            } => Some(OverloadKey {
                name: Some(name),
                is_static: *is_static,
            }),
            _ => None,
        }
    }

    pub(super) fn check_types(&self, mut check: impl FnMut(&Type) -> Result<(), String>) -> Result<(), String> {
        let arguments = match self {
            Self::Constant { idl_type, .. } | Self::Attribute { idl_type, .. } => return check(idl_type),
            Self::Operation {
                return_type, arguments, ..
            } => {
                check(return_type)?;
                arguments
            }
            Self::Constructor { arguments } => arguments,
            Self::Maplike {
                key_type, value_type, ..
            } => {
                check(key_type)?;
                return check(value_type);
            }
            Self::Setlike { value_type, .. } => return check(value_type),
            Self::Iterable { key_type, value_type }
            | Self::AsyncIterable {
                key_type, value_type, ..
            } => {
                if let Some(key) = key_type {
                    check(key)?;
                }
                check(value_type)?;
                let Self::AsyncIterable { arguments, .. } = self else {
                    return Ok(());
                };
                arguments
            }
            Self::Stringifier => return Ok(()),
        };
        arguments.iter().try_for_each(|arg| check(&arg.idl_type))
    }
}
