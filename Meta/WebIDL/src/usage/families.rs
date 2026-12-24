/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::DefinitionUsage;
use crate::syntax::MemberKind;
use crate::types::{RustType, TypeMapper};
use indexmap::IndexSet;

fn collect_names(native: &RustType, names: &mut IndexSet<String>) {
    match native {
        RustType::Polymorphic { interface, .. } => {
            names.insert(interface.clone());
        }
        RustType::Optional(element) | RustType::Sequence { element, .. } => {
            collect_names(element, names);
        }
        RustType::Pair(key, value) => {
            collect_names(key, names);
            collect_names(value, names);
        }
        _ => {}
    }
}

impl DefinitionUsage {
    pub fn polymorphic_families(&self, mapper: &TypeMapper<'_, '_>) -> Result<IndexSet<String>, String> {
        let model = mapper.model;
        let mut names = IndexSet::new();
        for interface in model
            .interfaces
            .values()
            .filter(|interface| model.rust_binding(interface).is_ok())
        {
            for usage in &interface.members {
                if usage.extended_attributes.contains("FIXME") {
                    continue;
                }
                match &usage.member.kind {
                    MemberKind::Attribute { ty, inherit: false, .. } => {
                        let ty = model.resolve_type(ty);
                        if ty.is_event_handler() || ty.observable_array_element().is_some() {
                            continue;
                        }
                    }
                    MemberKind::Operation { .. } => {}
                    _ => continue,
                }
                collect_names(mapper.result(interface, usage)?.native_type(), &mut names);
            }
        }
        for (name, directions) in &self.dictionaries {
            for (_, member) in &model.dictionaries[name.as_str()].members {
                collect_names(&mapper.definition_member(&member.ty, directions.from_js)?, &mut names);
            }
        }
        for union in self.unions.values() {
            for member in mapper.union_members(&union.ty) {
                let native = mapper.union_member(&member, union.directions.from_js)?;
                collect_names(&native, &mut names);
            }
        }

        let mut families = self.polymorphic_inputs.clone();
        families.retain(|name| !crate::types::borrows_base(name));
        names.sort_by_key(|name| model.interfaces.get_index_of(name.as_str()));
        families.extend(names);
        Ok(families)
    }
}
