/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{ConversionDirections, DefinitionUsage};
use crate::parser;
use crate::resolve::{Interface, Model};
use crate::syntax::{DeclarationKind, InterfaceKind, MemberKind, SpecialOperation, Type, TypeKind};
use crate::types::TypeMapper;
use indexmap::IndexMap;

// Shared output follows first use in the existing binding sections.
#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
enum Section {
    Attribute,
    StaticAttribute,
    IndexedSetter,
    Operation,
    NamedOperation,
    StaticOperation,
    IndexedGetter,
    Constructor,
    SpecialOperation,
    Collection,
}

impl DefinitionUsage {
    pub(super) fn rust_bindings(
        &mut self,
        mapper: &TypeMapper<'_, '_>,
        interface: &Interface<'_>,
    ) -> Result<(), String> {
        if interface.kind == InterfaceKind::CallbackInterface {
            return Ok(());
        }
        let model = mapper.model;
        let rust = interface.implemented_in_rust();
        let mut references = Vec::new();
        let mut names_receiver = false;
        let mut members = Vec::new();
        for usage in &interface.members {
            let attributes = &usage.extended_attributes;
            if attributes.contains("FIXME") {
                continue;
            }
            let priority = match &usage.member.kind {
                MemberKind::Attribute {
                    ty, is_static: false, ..
                } if !attributes.contains("Reflect") && !model.resolve_type(ty).is_event_handler() => {
                    Section::Attribute
                }
                MemberKind::Operation {
                    special: Some(special),
                    name,
                    arguments,
                    ..
                } => {
                    let indexed = arguments
                        .first()
                        .is_some_and(|argument| model.resolve_type(&argument.ty).is_named("unsigned long"));
                    match (rust, indexed, special, name) {
                        (true, true, SpecialOperation::Setter, _) => Section::IndexedSetter,
                        (true, true, SpecialOperation::Getter, _) => Section::IndexedGetter,
                        (_, _, _, Some(_)) => Section::NamedOperation,
                        _ => continue,
                    }
                }
                MemberKind::Operation { is_static: false, .. } => Section::Operation,
                MemberKind::Operation { is_static: true, .. } => Section::StaticOperation,
                MemberKind::Constructor { .. } if !attributes.contains("HTMLConstructor") => Section::Constructor,
                MemberKind::AsyncIterable { .. } if rust => Section::Collection,
                MemberKind::Stringifier => {
                    names_receiver = true;
                    continue;
                }
                _ => continue,
            };
            members.push((priority, &usage.member.kind));
        }
        members.sort_by_key(|(priority, _)| *priority);
        for (_, member) in members {
            match member {
                MemberKind::Attribute { ty, readonly, .. } => {
                    references.push((
                        ty,
                        ConversionDirections {
                            from_js: !readonly,
                            to_js: true,
                        },
                    ));
                }
                MemberKind::Operation {
                    return_type, arguments, ..
                } => {
                    references.push((return_type, ConversionDirections::TO_JS));
                    references.extend(arguments.iter().map(|arg| (&arg.ty, ConversionDirections::FROM_JS)));
                }
                MemberKind::Constructor { arguments } | MemberKind::AsyncIterable { arguments, .. } => {
                    names_receiver = true;
                    references.extend(arguments.iter().map(|arg| (&arg.ty, ConversionDirections::FROM_JS)));
                }
                _ => unreachable!(),
            }
        }

        if rust {
            if let Some(parent) = interface.parent
                && !model.interfaces[parent].implemented_in_rust()
            {
                self.cpp_interfaces_named_by_rust.insert(parent.to_owned());
            }
        } else {
            let factory = interface.extended_attributes.get("LegacyFactoryFunction");
            if names_receiver || !references.is_empty() || factory.is_some() {
                self.cpp_interfaces_named_by_rust.insert(interface.name.to_owned());
            }
            if let Some(factory) = factory {
                for argument in parser::legacy_factory_arguments(factory).map_err(|error| error.to_string())? {
                    self.name_type(mapper, &model.resolve_type(&argument.ty), ConversionDirections::FROM_JS)?;
                }
            }
        }
        for (ty, directions) in references {
            self.name_type(mapper, &model.resolve_type(ty), directions)?;
        }
        Ok(())
    }

    pub(super) fn cpp_bindings(&mut self, model: &Model<'_>) {
        let mut modules = IndexMap::new();
        for definition in model.definitions.values() {
            modules
                .entry(&definition.source.path)
                .or_insert_with(Vec::new)
                .push(definition.declaration);
        }
        for declarations in modules.values_mut() {
            if declarations.iter().any(|d| {
                model
                    .interfaces
                    .get(d.name.as_str())
                    .is_some_and(Interface::implemented_in_rust)
            }) {
                continue;
            }
            declarations.sort_by_key(|declaration| match declaration.kind {
                DeclarationKind::Interface { .. } => 0,
                DeclarationKind::Typedef(_) => 1,
                DeclarationKind::Callback { .. } => 2,
                _ => 3,
            });
            let mut types = Vec::new();
            for declaration in declarations {
                let name = declaration.name.as_str();
                match &declaration.kind {
                    DeclarationKind::Interface { kind, .. } if *kind != InterfaceKind::Mixin => {
                        let interface = &model.interfaces[name];
                        let mut members = interface
                            .members
                            .iter()
                            .filter(|usage| !usage.extended_attributes.contains("FIXME"))
                            .map(|usage| &usage.member.kind)
                            .collect::<Vec<_>>();
                        members.sort_by_key(|member| match member {
                            MemberKind::Attribute { is_static: false, .. } => Section::Attribute,
                            MemberKind::Attribute { is_static: true, .. } => Section::StaticAttribute,
                            MemberKind::Operation { special: Some(_), .. } => Section::SpecialOperation,
                            MemberKind::Operation { is_static: false, .. } => Section::Operation,
                            MemberKind::Operation { is_static: true, .. } => Section::StaticOperation,
                            MemberKind::Constructor { .. } => Section::Constructor,
                            _ => Section::Collection,
                        });
                        for member in members {
                            match member {
                                MemberKind::Attribute { ty, .. } => types.push(ty),
                                MemberKind::Operation {
                                    return_type, arguments, ..
                                } => {
                                    types.push(return_type);
                                    types.extend(arguments.iter().map(|arg| &arg.ty));
                                }
                                MemberKind::Constructor { arguments } => {
                                    types.extend(arguments.iter().map(|arg| &arg.ty));
                                }
                                MemberKind::Iterable { key_type, value_type }
                                | MemberKind::AsyncIterable {
                                    key_type, value_type, ..
                                } => {
                                    types.extend(key_type);
                                    types.push(value_type);
                                    if let MemberKind::AsyncIterable { arguments, .. } = member {
                                        types.extend(arguments.iter().map(|arg| &arg.ty));
                                    }
                                }
                                MemberKind::Maplike {
                                    key_type, value_type, ..
                                } => types.extend([key_type, value_type]),
                                MemberKind::Setlike { value_type, .. } => types.push(value_type),
                                _ => {}
                            }
                        }
                    }
                    DeclarationKind::Callback { return_type, arguments } => {
                        types.push(return_type);
                        types.extend(arguments.iter().map(|arg| &arg.ty));
                    }
                    DeclarationKind::Typedef(ty) => types.push(ty),
                    _ => {}
                }
            }
            for ty in types {
                self.cpp_type(model, &model.resolve_type(ty));
            }
        }
    }

    fn cpp_type(&mut self, model: &Model<'_>, ty: &Type) {
        match &ty.kind {
            TypeKind::Named(name) => {
                if model
                    .interfaces
                    .get(name.as_str())
                    .is_some_and(Interface::implemented_in_rust)
                {
                    self.rust_interfaces_named_by_cpp.insert(name.clone());
                }
            }
            TypeKind::Union(children)
            | TypeKind::Parameterized {
                parameters: children, ..
            } => {
                for child in children {
                    self.cpp_type(model, child);
                }
            }
        }
    }
}
