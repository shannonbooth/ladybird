/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libjs_rust::api::{Attribute, Gc, Object, PropertyAttributes, PropertyKey, RawNativeFunctionPointer, Realm, Vm};

use super::global_object;
use super::interface::{self, NavigatorCompatibilityMode};

pub(crate) enum Condition {
    SecureContext,
    Window,
    WindowOrWorker,
    DedicatedWorker,
    CompatibilityMode(NavigatorCompatibilityMode),
    Experimental(&'static str),
}

impl Condition {
    #[inline(always)]
    pub(crate) fn is_satisfied(&self, realm: Gc<Realm>) -> bool {
        match self {
            Self::SecureContext => interface::realm_is_secure_context(realm),
            Self::Window => interface::realm_is_window(realm),
            Self::WindowOrWorker => {
                global_object::window_or_worker_global_scope_from_global_object(realm.global_object()).is_some()
            }
            Self::DedicatedWorker => global_object::is_dedicated_worker_global_scope(realm.global_object()),
            Self::CompatibilityMode(mode) => interface::navigator_compatibility_mode_is(*mode),
            Self::Experimental(name) => interface::realm_exposes_experimental_member(realm, name),
        }
    }
}

enum Member {
    Attribute {
        getter: RawNativeFunctionPointer,
        setter: RawNativeFunctionPointer,
    },
    Operation {
        function: RawNativeFunctionPointer,
        length: i32,
    },
}

pub(crate) struct Property {
    key: PropertyKey,
    member: Member,
    conditions: &'static [Condition],
}

impl Property {
    pub(crate) const fn attribute(
        name: &'static str,
        getter: RawNativeFunctionPointer,
        setter: RawNativeFunctionPointer,
    ) -> Self {
        Self {
            key: PropertyKey::from_constant_string(name),
            member: Member::Attribute { getter, setter },
            conditions: &[],
        }
    }

    pub(crate) const fn operation(name: &'static str, function: RawNativeFunctionPointer, length: i32) -> Self {
        Self {
            key: PropertyKey::from_constant_string(name),
            member: Member::Operation { function, length },
            conditions: &[],
        }
    }

    pub(crate) const fn when(mut self, conditions: &'static [Condition]) -> Self {
        self.conditions = conditions;
        self
    }

    pub(crate) fn define(vm: &Vm, realm: Gc<Realm>, target: Gc<Object>, properties: &[Self]) {
        for property in properties {
            if !property
                .conditions
                .iter()
                .all(|condition| condition.is_satisfied(realm))
            {
                continue;
            }

            match property.member {
                Member::Attribute { getter, setter } => target.define_native_accessor(
                    vm,
                    realm,
                    &property.key,
                    getter,
                    setter,
                    PropertyAttributes::new(Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                ),
                Member::Operation { function, length } => target.define_native_function(
                    vm,
                    realm,
                    &property.key,
                    function,
                    length,
                    PropertyAttributes::new(Attribute::WRITABLE | Attribute::ENUMERABLE | Attribute::CONFIGURABLE),
                    None,
                ),
            }
        }
    }
}
