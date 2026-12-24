/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{RustType, TypeMapper, UseSite, storage::is_promise};
use crate::resolve::MemberUse;
use crate::syntax::{MemberKind, Type, TypeName};

pub enum Return {
    Promise,
    CreatesPromise,
    Undefined,
    FrozenArray(RustType),
    Value(RustType, Type),
}

impl Return {
    pub fn is_promise(&self) -> bool {
        matches!(self, Self::Promise | Self::CreatesPromise)
    }
}

impl TypeMapper<'_, '_> {
    pub fn result(&self, usage: &MemberUse<'_>) -> Result<Return, String> {
        let result_type = match &usage.member.kind {
            MemberKind::Attribute { idl_type, .. } => idl_type,
            MemberKind::Operation { return_type, .. } => return_type,
            _ => return Err("only attributes and operations have an IDL result".to_owned()),
        };
        let return_type = self.model.resolve_type(result_type);
        let attributes = &usage.extended_attributes;
        let operation = matches!(usage.member.kind, MemberKind::Operation { .. });
        if attributes.contains("ReturnsValuesOfOtherWorlds") {
            if !operation || !return_type.is(TypeName::Any) || attributes.contains("CreatesPromise") {
                return Err("[ReturnsValuesOfOtherWorlds] requires an operation returning any".to_owned());
            }
            return Ok(Return::Value(RustType::ValueOfOtherWorlds, return_type));
        }
        let promise = is_promise(&return_type);
        if promise && return_type.nullable {
            return Err("nullable promise".into());
        }
        if attributes.contains("CreatesPromise") {
            if !operation || !promise || attributes.contains("ReturnsJSValue") {
                return Err("[CreatesPromise] requires a promise-returning operation".to_owned());
            }
            return Ok(Return::CreatesPromise);
        }
        if attributes.contains("ReturnsJSValue") && !promise && !return_type.is(TypeName::Undefined) {
            let branded = self.needs_world_brand(&return_type)
                || matches!(&usage.member.kind, MemberKind::Operation { arguments, .. }
                    if arguments.iter().any(|arg| self.needs_world_brand(&arg.idl_type)));
            let native = if branded { RustType::WorldValue } else { RustType::Value };
            return Ok(Return::Value(native, return_type));
        }
        if !operation && return_type.is_frozen_array() {
            return Ok(Return::FrozenArray(self.rust_type(&return_type, UseSite::Conversion)?));
        }
        return_type.check_type_attributes()?;
        Ok(if promise {
            Return::Promise
        } else if return_type.is(TypeName::Undefined) {
            Return::Undefined
        } else {
            Return::Value(self.rust_type(&return_type, UseSite::Result)?, return_type)
        })
    }
}
