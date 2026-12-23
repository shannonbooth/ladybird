/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{TypeMapper, native::plain_data};
use crate::syntax::{DeclarationKind, Type, TypeKind};

pub(super) fn is_promise(ty: &Type) -> bool {
    matches!(&ty.kind, TypeKind::Parameterized { name, .. } if name == "Promise")
}

pub(super) fn is_script_value(ty: &Type) -> bool {
    is_promise(ty) || matches!(&ty.kind, TypeKind::Named(name) if matches!(name.as_str(), "any" | "object"))
}

pub(super) fn stored_collection(ty: &Type) -> bool {
    let TypeKind::Parameterized { name, parameters } = &ty.kind else {
        return false;
    };
    match (name.as_str(), parameters.as_slice()) {
        ("sequence" | "FrozenArray", [element]) => {
            matches!(&element.kind, TypeKind::Named(name) if matches!(name.as_str(), "any" | "object"))
        }
        ("record", [_, value]) => is_promise(value),
        _ => false,
    }
}

#[derive(Clone, Copy)]
enum Storage {
    ContainsCells,
    BorrowsVm,
}

impl TypeMapper<'_, '_> {
    pub fn brands(&self, ty: &Type) -> bool {
        let ty = self.model.resolve_type(ty);
        is_script_value(&ty) || stored_collection(&ty)
    }

    pub fn holds_cells(&self, ty: &Type) -> bool {
        self.storage(&self.model.resolve_type(ty), Storage::ContainsCells, &mut Vec::new())
    }

    pub fn dictionary_borrows_vm(&self, name: &str) -> bool {
        self.dictionary_storage(name, Storage::BorrowsVm, &mut Vec::new())
    }

    pub(super) fn borrows_vm(&self, ty: &Type) -> bool {
        self.storage(ty, Storage::BorrowsVm, &mut Vec::new())
    }

    fn storage(&self, ty: &Type, query: Storage, enclosing: &mut Vec<String>) -> bool {
        match &ty.kind {
            TypeKind::Named(name) if self.model.dictionaries.contains_key(name.as_str()) => {
                self.dictionary_storage(name, query, enclosing)
            }
            TypeKind::Named(name) => {
                matches!(query, Storage::ContainsCells)
                    && plain_data(name).is_none()
                    && !self.model.definitions.get(name.as_str()).is_some_and(|definition| {
                        matches!(definition.declaration.kind, DeclarationKind::Enumeration(_))
                    })
            }
            TypeKind::Parameterized { name, parameters }
                if matches!(name.as_str(), "sequence" | "FrozenArray" | "record") =>
            {
                parameters
                    .iter()
                    .any(|ty| self.storage(ty, Storage::ContainsCells, enclosing))
            }
            TypeKind::Parameterized { .. } => matches!(query, Storage::ContainsCells),
            TypeKind::Union(members) => {
                if self.unions.runtime_type(ty).is_some() {
                    return matches!(query, Storage::ContainsCells);
                }
                if self.unions.aliases(ty).is_empty()
                    && matches!(members.as_slice(), [node, string] if node.is_named("Node") && string.is_named("DOMString"))
                {
                    return false;
                }
                members.iter().any(|ty| self.storage(ty, query, enclosing))
            }
        }
    }

    fn dictionary_storage(&self, name: &str, query: Storage, enclosing: &mut Vec<String>) -> bool {
        if enclosing.iter().any(|definition| definition == name) {
            return false;
        }
        enclosing.push(name.to_owned());
        let dictionary = &self.model.dictionaries[name];
        let found = dictionary
            .parent
            .is_some_and(|parent| self.dictionary_storage(parent, query, enclosing))
            || dictionary.members.iter().any(|(_, member)| {
                let ty = self.model.resolve_type(&member.ty);
                self.storage(&ty, query, enclosing)
            });
        enclosing.pop();
        found
    }
}
