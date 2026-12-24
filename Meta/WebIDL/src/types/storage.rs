/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{TypeMapper, native::plain_data};
use crate::syntax::{DeclarationKind, Type, TypeKind, TypeName};

pub(super) fn is_promise(ty: &Type) -> bool {
    matches!(&ty.kind, TypeKind::Promise(_))
}

pub(super) fn is_script_value(ty: &Type) -> bool {
    is_promise(ty) || ty.is_any_or_object()
}

pub(super) fn stored_collection(ty: &Type) -> bool {
    match &ty.kind {
        TypeKind::Sequence(element) | TypeKind::FrozenArray(element) => element.is_any_or_object(),
        TypeKind::Record(pair) => is_script_value(&pair[1]),
        _ => false,
    }
}

#[derive(Default)]
struct Storage {
    holds_cells: bool,
    borrows_vm: bool,
}

impl Storage {
    const CELL: Self = Self {
        holds_cells: true,
        borrows_vm: false,
    };

    fn combine(members: impl Iterator<Item = Self>) -> Self {
        let mut storage = Self::default();
        for member in members {
            storage.holds_cells |= member.holds_cells;
            storage.borrows_vm |= member.borrows_vm;
            if storage.holds_cells && storage.borrows_vm {
                break;
            }
        }
        storage
    }
}

impl TypeMapper<'_, '_> {
    pub fn needs_world_brand(&self, ty: &Type) -> bool {
        let ty = self.model.resolve_type(ty);
        is_script_value(&ty) || stored_collection(&ty)
    }

    pub fn holds_cells(&self, ty: &Type) -> bool {
        self.storage(&self.model.resolve_type(ty), &mut Vec::new()).holds_cells
    }

    pub fn dictionary_borrows_vm(&self, name: &str) -> bool {
        self.dictionary_storage(name, &mut Vec::new()).borrows_vm
    }

    fn storage(&self, ty: &Type, enclosing: &mut Vec<String>) -> Storage {
        match &ty.kind {
            TypeKind::Named(name) if self.model.dictionaries.contains_key(name.as_str()) => {
                self.dictionary_storage(name.as_str(), enclosing)
            }
            TypeKind::Named(name) => {
                if plain_data(name).is_some()
                    || self.model.definitions.get(name.as_str()).is_some_and(|definition| {
                        matches!(definition.declaration.kind, DeclarationKind::Enumeration(_))
                    })
                {
                    Storage::default()
                } else {
                    Storage::CELL
                }
            }
            kind @ (TypeKind::Sequence(_) | TypeKind::Record(_)) => {
                // A collection of cells uses MarkedVec, which borrows the VM.
                let holds_cells = kind.children().iter().any(|ty| self.storage(ty, enclosing).holds_cells);
                Storage {
                    holds_cells,
                    borrows_vm: holds_cells,
                }
            }
            TypeKind::Promise(_)
            | TypeKind::AsyncSequence(_)
            | TypeKind::FrozenArray(_)
            | TypeKind::ObservableArray(_) => Storage::CELL,
            TypeKind::Union(members) => {
                if self.unions.runtime_type(ty).is_some() {
                    return Storage::CELL;
                }
                if self.unions.aliases(ty).is_empty()
                    && matches!(members.as_slice(), [node, string] if node.is_identifier("Node") && string.is(TypeName::DomString))
                {
                    return Storage::default();
                }
                Storage::combine(members.iter().map(|member| self.storage(member, enclosing)))
            }
        }
    }

    fn dictionary_storage(&self, name: &str, enclosing: &mut Vec<String>) -> Storage {
        if enclosing.iter().any(|definition| definition == name) {
            return Storage::default();
        }
        enclosing.push(name.to_owned());
        let dictionary = &self.model.dictionaries[name];
        let parent = dictionary
            .parent
            .map(|parent| self.dictionary_storage(parent, enclosing));
        let members = dictionary
            .members
            .iter()
            .map(|(_, member)| self.storage(&self.model.resolve_type(&member.ty), enclosing));
        let storage = Storage::combine(parent.into_iter().chain(members));
        enclosing.pop();
        storage
    }
}
