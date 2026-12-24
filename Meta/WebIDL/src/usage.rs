/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod families;
mod interfaces;
#[cfg(test)]
mod tests;

use indexmap::{IndexMap, IndexSet, map::Entry};
use serde_json::{Value, json};

use crate::syntax::{DeclarationKind, InterfaceKind, Type, TypeKind};
use crate::types::{RustType, TypeMapper, UseSite};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConversionDirections {
    pub from_js: bool,
    pub to_js: bool,
}

impl ConversionDirections {
    const FROM_JS: Self = Self {
        from_js: true,
        to_js: false,
    };
    const TO_JS: Self = Self {
        from_js: false,
        to_js: true,
    };

    fn merge(&mut self, other: Self) -> bool {
        let previous = *self;
        self.from_js |= other.from_js;
        self.to_js |= other.to_js;
        *self != previous
    }

    fn inventory(self) -> Value {
        json!({"from_js": self.from_js, "to_js": self.to_js})
    }
}

#[derive(Debug)]
pub struct UnionUse {
    pub distinguishes_overloads: bool,
    pub ty: Type,
    pub directions: ConversionDirections,
}

#[derive(Debug, Default)]
pub struct DefinitionUsage {
    pub dictionaries: IndexMap<String, ConversionDirections>,
    pub enumerations: IndexMap<String, ConversionDirections>,
    pub unions: IndexMap<String, UnionUse>,
    pub polymorphic_inputs: IndexSet<String>,
    pub callback_inputs: IndexMap<String, Type>,
}

impl DefinitionUsage {
    pub fn collect(mapper: &TypeMapper<'_, '_>) -> Result<Self, String> {
        let mut usage = Self::default();
        for &name in mapper.model.dictionaries.keys() {
            let attributes = &mapper.model.definitions[name].declaration.extended_attributes;
            let directions = ConversionDirections {
                from_js: attributes.get("ImplementedIn") == Some("Rust") || attributes.contains("GenerateFromJSON"),
                to_js: attributes.contains("GenerateToValue"),
            };
            if (directions.from_js || directions.to_js) && mapper.model.rust_dictionary(name).is_ok() {
                usage.name_dictionary(mapper, name, directions)?;
            }
        }
        for interface in mapper.model.interfaces.values() {
            let Ok(binding) = mapper.model.rust_binding(interface) else {
                continue;
            };
            usage.rust_bindings(mapper, interface).map_err(|error| {
                let origin = interface.definition;
                let location = origin.source.location(origin.declaration.span.start);
                format!("{location}: {}: {error}", interface.name)
            })?;
            for mut ty in binding.distinguishing_unions.iter().cloned() {
                ty.nullable = false;
                if let Some(union) = usage.unions.get_mut(&spelling(&ty)) {
                    union.distinguishes_overloads = true;
                }
            }
        }
        Ok(usage)
    }

    pub fn inventory(&self) -> Value {
        let directions = |types: &IndexMap<String, ConversionDirections>| {
            Value::Object(
                types
                    .iter()
                    .map(|(name, flags)| (name.clone(), flags.inventory()))
                    .collect(),
            )
        };
        let unions: serde_json::Map<_, _> = self
            .unions
            .iter()
            .map(|(name, usage)| (name.clone(), usage.directions.inventory()))
            .collect();
        json!({
            "dictionaries": directions(&self.dictionaries),
            "enumerations": directions(&self.enumerations),
            "unions": unions,
            "polymorphic_inputs": self.polymorphic_inputs.iter().collect::<Vec<_>>(),
        })
    }

    fn name_type(
        &mut self,
        mapper: &TypeMapper<'_, '_>,
        ty: &Type,
        directions: ConversionDirections,
    ) -> Result<(), String> {
        let model = mapper.model;
        match &ty.kind {
            TypeKind::Named(crate::syntax::TypeName::Identifier(name)) => {
                if directions.from_js
                    && model.definitions.get(name.as_str()).is_some_and(|definition| {
                        matches!(
                            definition.declaration.kind,
                            DeclarationKind::Callback { .. }
                                | DeclarationKind::Interface {
                                    kind: InterfaceKind::CallbackInterface,
                                    ..
                                }
                        )
                    })
                {
                    if let Entry::Vacant(entry) = self.callback_inputs.entry(name.clone()) {
                        let mut callback = ty.clone();
                        callback.nullable = false;
                        entry.insert(callback);
                        if let Some((_, result)) = mapper.typed_callback_signature(name) {
                            self.name_type(mapper, &result, ConversionDirections::FROM_JS)?;
                        }
                    }
                } else if directions.from_js && model.descendants.contains_key(name.as_str()) {
                    self.polymorphic_inputs.insert(name.clone());
                } else if model.dictionaries.contains_key(name.as_str()) {
                    self.name_dictionary(mapper, name, directions)?;
                } else if model
                    .definitions
                    .get(name.as_str())
                    .is_some_and(|definition| matches!(definition.declaration.kind, DeclarationKind::Enumeration(_)))
                {
                    self.enumerations.entry(name.clone()).or_default().merge(directions);
                }
            }
            // A promise crosses the native boundary without converting its fulfillment value.
            TypeKind::Named(_) | TypeKind::Promise(_) => {}
            kind @ (TypeKind::Sequence(_)
            | TypeKind::FrozenArray(_)
            | TypeKind::AsyncSequence(_)
            | TypeKind::ObservableArray(_)
            | TypeKind::Record(_)) => {
                let mut directions = directions;
                if directions.from_js && matches!(kind, TypeKind::FrozenArray(_) | TypeKind::AsyncSequence(_)) {
                    directions.to_js = true;
                }
                for parameter in kind.children() {
                    self.name_type(mapper, parameter, directions)?;
                }
            }
            TypeKind::Union(_) => {
                let mut union = ty.clone();
                union.nullable = false;
                match mapper.rust_type(&union, UseSite::Conversion)? {
                    RustType::Buffer(_) => return Ok(()),
                    RustType::Definition { .. } => {
                        // Outer attributes are applied by the caller. Member attributes belong to the shared converter.
                        union.extended_attributes = Default::default();
                        match self.unions.entry(spelling(&union)) {
                            Entry::Vacant(entry) => {
                                entry.insert(UnionUse {
                                    distinguishes_overloads: false,
                                    ty: union,
                                    directions,
                                });
                            }
                            Entry::Occupied(mut entry) => {
                                if !crate::overloads::same_type(&entry.get().ty, &union) {
                                    return Err(format!("conflicting member annotations for union {}", entry.key()));
                                }
                                entry.get_mut().directions.merge(directions);
                            }
                        }
                    }
                    RustType::Optional(_) => {}
                    _ => return Err(format!("unexpected representation for {}", spelling(ty))),
                }
                for member in mapper.union_members(ty) {
                    self.name_type(mapper, &member, directions)?;
                }
            }
        }
        Ok(())
    }

    fn name_dictionary(
        &mut self,
        mapper: &TypeMapper<'_, '_>,
        name: &str,
        mut directions: ConversionDirections,
    ) -> Result<(), String> {
        let model = mapper.model;
        let attributes = &model.definitions[name].declaration.extended_attributes;
        directions.from_js |= attributes.contains("GenerateFromJSON");
        directions.to_js |= attributes.contains("GenerateToValue");
        // Mark before visiting fields, as a dictionary may contain a sequence of itself.
        if !self.dictionaries.entry(name.to_owned()).or_default().merge(directions) {
            return Ok(());
        }
        let dictionary = &model.dictionaries[name];
        let mut current = Some(dictionary);
        while let Some(ancestor) = current {
            for (_, member) in &ancestor.members {
                self.name_type(mapper, &model.resolve_type(&member.ty), directions)?;
            }
            current = ancestor.parent.map(|parent| &model.dictionaries[parent]);
        }
        if let Some(parent) = dictionary.parent {
            self.name_dictionary(mapper, parent, directions)?;
        }
        Ok(())
    }
}

fn spelling(ty: &Type) -> String {
    let mut result = match &ty.kind {
        TypeKind::Named(name) => name.to_string(),
        TypeKind::Union(members) => {
            let members = members.iter().map(spelling).collect::<Vec<_>>().join(" or ");
            format!("({members})")
        }
        kind => {
            let name = kind.name();
            let parameters = kind.children().iter().map(spelling).collect::<Vec<_>>().join(", ");
            format!("{name}<{parameters}>")
        }
    };
    if ty.nullable {
        result.push('?');
    }
    result
}
