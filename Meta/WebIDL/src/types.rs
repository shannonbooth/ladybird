/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

mod unions;

use crate::resolve::Model;
use crate::syntax::{Type, TypeKind};
use unions::Unions;

pub struct TypeMapper<'m, 'a> {
    model: &'m Model<'a>,
    unions: Unions<'a>,
}

impl<'m, 'a> TypeMapper<'m, 'a> {
    pub fn new(model: &'m Model<'a>) -> Self {
        Self {
            model,
            unions: Unions::new(model),
        }
    }

    pub fn union_path(&self, ty: &Type) -> Result<String, String> {
        let ty = self.model.resolve_type(ty);
        if !matches!(ty.kind, TypeKind::Union(_)) {
            return Err("expected a union type".to_owned());
        }
        if let Some(name) = self.unions.runtime_type(&ty) {
            return Ok(name.to_owned());
        }
        self.unions.path(self.model, &ty)
    }

    pub fn union_variant(&self, ty: &Type) -> Result<String, String> {
        self.unions.variant(&self.model.resolve_type(ty))
    }

    pub fn union_members(&self, ty: &Type) -> Vec<Type> {
        self.unions
            .members(&self.model.resolve_type(ty))
            .into_iter()
            .cloned()
            .collect()
    }
}
