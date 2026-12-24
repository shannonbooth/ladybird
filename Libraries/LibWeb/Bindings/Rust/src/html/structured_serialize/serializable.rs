/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Dispatch to the steps of serializable interfaces, whose wrappers the generated Rust bindings classify exactly.

use crate::bindings::structured_data::Serializable;

pub(crate) struct SerializableRegistryEntry {
    pub(crate) interface_name: u16,
    pub(crate) storage_identifier: Option<&'static [u8]>,
}

impl SerializableRegistryEntry {
    pub(crate) const fn new<T: Serializable>() -> Self {
        Self {
            interface_name: T::INTERFACE_NAME,
            storage_identifier: T::STORAGE_IDENTIFIER,
        }
    }
}

pub(crate) fn serializable_interface_storage_identifier(interface_name: u16) -> Option<&'static [u8]> {
    SERIALIZABLE_INTERFACES
        .iter()
        .find(|entry| entry.interface_name == interface_name)
        .and_then(|entry| entry.storage_identifier)
}

pub(crate) fn serializable_interface_name_from_storage_identifier(identifier: &[u8]) -> Option<u16> {
    SERIALIZABLE_INTERFACES
        .iter()
        .find(|entry| entry.storage_identifier == Some(identifier))
        .map(|entry| entry.interface_name)
}

pub(crate) fn is_ipc_interface(interface_name: u16) -> bool {
    SERIALIZABLE_INTERFACES
        .iter()
        .any(|entry| entry.interface_name == interface_name)
}

// The version after every serializable object's interface identifier in a storage record. Changing it requires
// migration.
pub(crate) const SERIALIZABLE_PAYLOAD_VERSION: u64 = 1;

#[cfg(web_idl_bindings)]
use crate::bindings::generated::serializable_objects as generated;

// A standalone cargo build has no wrapper classes or interface identifiers to dispatch on.
#[cfg(not(web_idl_bindings))]
mod generated {
    use libjs_rust::api::{Gc, Object, Value};

    use super::SerializableRegistryEntry;
    use crate::bindings::WebIdlResult;
    use crate::bindings::structured_data::{SerializationReader, SerializationWriter};
    use crate::bindings::world::BrandedCallContext;

    pub(crate) const SERIALIZABLE_INTERFACES: &[SerializableRegistryEntry] = &[];

    pub(crate) fn serializable_interface_name(_: Gc<Object>) -> Option<u16> {
        unreachable!("serialization requires the generated bindings")
    }

    pub(crate) fn serialization_steps(
        _: u16,
        _: &BrandedCallContext<'_>,
        _: Gc<Object>,
        _: &mut SerializationWriter,
        _: bool,
    ) -> WebIdlResult<()> {
        unreachable!("serialization requires the generated bindings")
    }

    pub(crate) fn deserialization_steps(
        _: u16,
        _: &BrandedCallContext<'_>,
        _: &mut SerializationReader,
    ) -> WebIdlResult<Value> {
        unreachable!("serialization requires the generated bindings")
    }
}

pub(crate) use generated::{
    SERIALIZABLE_INTERFACES, deserialization_steps, serializable_interface_name, serialization_steps,
};
