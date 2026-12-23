/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::DefinitionUsage;
use crate::names::definition_path;
use crate::syntax::MemberKind;
use crate::types::{RustType, TypeMapper};
use indexmap::IndexSet;

fn collect_paths(native: &RustType, paths: &mut IndexSet<String>) {
    match native {
        RustType::Polymorphic(path) => {
            paths.insert(path.clone());
        }
        RustType::Optional(element) | RustType::Sequence { element, .. } => {
            collect_paths(element, paths);
        }
        RustType::Pair(key, value) => {
            collect_paths(key, paths);
            collect_paths(value, paths);
        }
        _ => {}
    }
}

impl DefinitionUsage {
    pub fn polymorphic_families(&self, mapper: &TypeMapper<'_, '_>) -> Result<IndexSet<String>, String> {
        let model = mapper.model;
        let mut paths = IndexSet::new();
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
                collect_paths(&mapper.result(interface, usage)?, &mut paths);
            }
        }
        for (name, directions) in &self.dictionaries {
            for (_, member) in &model.dictionaries[name.as_str()].members {
                collect_paths(&mapper.definition_member(&member.ty, directions.from_js)?, &mut paths);
            }
        }
        for union in self.unions.values() {
            for member in mapper.union_members(&union.ty) {
                let native = mapper.union_member(&member, union.directions.from_js)?;
                collect_paths(&native, &mut paths);
            }
        }

        let mut families = self.polymorphic_inputs.clone();
        families.retain(|name| !crate::types::borrows_base(name));
        for interface in model
            .interfaces
            .values()
            .filter(|interface| interface.implemented_in_rust())
        {
            let path = definition_path(&format!("Any{}", interface.name), &interface.definition.source.path);
            if paths.swap_remove(&path) {
                families.insert(interface.name.to_owned());
            }
        }
        if let Some(path) = paths.first() {
            return Err(format!("unknown interface family {path}"));
        }
        Ok(families)
    }
}
