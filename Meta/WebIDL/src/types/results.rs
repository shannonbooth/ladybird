/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{RustType, TypeMapper, UseSite, storage::is_promise};
use crate::resolve::{Interface, MemberUse};
use crate::syntax::{MemberKind, Type, TypeName};

pub enum Return {
    Promise,
    CreatesPromise,
    Undefined,
    FrozenArray(RustType),
    Value(RustType, Type),
}

impl Return {
    pub fn native_type(&self) -> &RustType {
        match self {
            Self::Promise => &RustType::WorldPromise,
            Self::CreatesPromise | Self::Undefined => &RustType::Literal("()"),
            Self::FrozenArray(native) | Self::Value(native, _) => native,
        }
    }

    pub fn is_promise(&self) -> bool {
        matches!(self, Self::Promise | Self::CreatesPromise)
    }
}

impl TypeMapper<'_, '_> {
    pub fn result(&self, interface: &Interface<'_>, usage: &MemberUse<'_>) -> Result<Return, String> {
        let (name, ty) = match &usage.member.kind {
            MemberKind::Attribute { name, ty, .. } => (name.as_str(), ty),
            MemberKind::Operation { name, return_type, .. } => (name.as_deref().unwrap_or("<special>"), return_type),
            _ => return Err("only attributes and operations have an IDL result".to_owned()),
        };
        self.member_result(usage, self.model.resolve_type(ty)).map_err(|error| {
            let location = usage.origin.source.location(usage.member.span.start);
            format!("{location}: {}.{name}: {error}", interface.name)
        })
    }

    fn member_result(&self, usage: &MemberUse<'_>, ty: Type) -> Result<Return, String> {
        let attributes = &usage.extended_attributes;
        let operation = matches!(usage.member.kind, MemberKind::Operation { .. });
        if attributes.contains("ReturnsValuesOfOtherWorlds") {
            if !operation || !ty.is(TypeName::Any) || attributes.contains("CreatesPromise") {
                return Err("[ReturnsValuesOfOtherWorlds] requires an operation returning any".to_owned());
            }
            return Ok(Return::Value(RustType::ValueOfOtherWorlds, ty));
        }
        let promise = is_promise(&ty);
        if promise && ty.nullable {
            return Err("nullable promise".into());
        }
        if attributes.contains("CreatesPromise") {
            if !operation || !promise || attributes.contains("ReturnsJSValue") {
                return Err("[CreatesPromise] requires a promise-returning operation".to_owned());
            }
            return Ok(Return::CreatesPromise);
        }
        if attributes.contains("ReturnsJSValue") && !promise && !ty.is(TypeName::Undefined) {
            let branded = self.brands(&ty)
                || matches!(&usage.member.kind, MemberKind::Operation { arguments, .. }
                    if arguments.iter().any(|arg| self.brands(&arg.ty)));
            let native = if branded { RustType::WorldValue } else { RustType::Value };
            return Ok(Return::Value(native, ty));
        }
        if !operation && ty.is_frozen_array() {
            return Ok(Return::FrozenArray(self.map(&ty, UseSite::Conversion)?));
        }
        let native = self.map(&ty, UseSite::Result)?;
        Ok(if promise {
            Return::Promise
        } else if ty.is(TypeName::Undefined) {
            Return::Undefined
        } else {
            Return::Value(native, ty)
        })
    }
}
