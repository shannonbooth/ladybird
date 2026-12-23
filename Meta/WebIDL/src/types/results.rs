/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{RustType, TypeMapper, UseSite, storage::is_promise};
use crate::resolve::{Interface, MemberUse};
use crate::syntax::{MemberKind, Type};

impl TypeMapper<'_, '_> {
    pub fn result(&self, interface: &Interface<'_>, usage: &MemberUse<'_>) -> Result<RustType, String> {
        let (name, ty) = match &usage.member.kind {
            MemberKind::Attribute { name, ty, .. } => (name.as_str(), ty),
            MemberKind::Operation { name, return_type, .. } => (name.as_deref().unwrap_or("<special>"), return_type),
            _ => return Err("only attributes and operations have an IDL result".to_owned()),
        };
        let ty = self.model.resolve_type(ty);
        self.member_result(usage, &ty).map_err(|error| {
            let location = usage.origin.source.location(usage.member.span.start);
            format!("{location}: {}.{name}: {error}", interface.name)
        })
    }

    fn member_result(&self, usage: &MemberUse<'_>, ty: &Type) -> Result<RustType, String> {
        let attributes = &usage.extended_attributes;
        let operation = matches!(usage.member.kind, MemberKind::Operation { .. });
        if attributes.contains("ReturnsValuesOfOtherWorlds") {
            if !operation || !ty.is_named("any") || attributes.contains("CreatesPromise") {
                return Err("[ReturnsValuesOfOtherWorlds] requires an operation returning any".to_owned());
            }
            return Ok(RustType::Builtin("ValueOfOtherWorlds"));
        }
        if attributes.contains("CreatesPromise") {
            if !operation || !is_promise(ty) || attributes.contains("ReturnsJSValue") {
                return Err("[CreatesPromise] requires a promise-returning operation".to_owned());
            }
            return Ok(RustType::Builtin("()"));
        }
        if attributes.contains("ReturnsJSValue") {
            let branded = self.brands(ty)
                || matches!(&usage.member.kind, MemberKind::Operation { arguments, .. }
                    if arguments.iter().any(|arg| self.brands(&arg.ty)));
            return Ok(RustType::Builtin(if branded { "Value<'w>" } else { "Value" }));
        }
        if !operation && ty.is_frozen_array() {
            return self.map(ty, UseSite::Conversion);
        }
        self.map(ty, UseSite::Result)
    }
}
