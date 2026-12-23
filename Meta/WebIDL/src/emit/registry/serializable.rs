/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::interface_id;
use crate::emit::{Expr, Ident, Literal, Path, Source, rust};
use crate::names::{implementation_path, module_name};
use crate::resolve::Model;

// These identifiers are persisted in storage records independently of [Serializable].
const STORAGE_IDENTIFIERS: &[&str] = &[
    "Blob",
    "CryptoKey",
    "DOMException",
    "DOMMatrix",
    "DOMMatrixReadOnly",
    "DOMPoint",
    "DOMPointReadOnly",
    "DOMQuad",
    "DOMRect",
    "DOMRectReadOnly",
    "File",
    "FileList",
    "FileSystemDirectoryHandle",
    "FileSystemFileHandle",
    "FileSystemHandle",
    "ImageBitmap",
    "ImageData",
    "Module",
    "QuotaExceededError",
];

const IPC_ONLY_INTERFACES: &[&str] = &["Memory", "RTCEncodedAudioFrame"];

pub(super) fn serializable_dispatch(model: &Model<'_>) -> Result<Source, String> {
    let mut serializable: Vec<_> = model
        .interfaces
        .values()
        .filter(|interface| interface.extended_attributes.contains("Serializable"))
        .collect();
    serializable.sort_by_key(|interface| interface.name);

    let mut wrappers = Source::default();
    let mut serialize = Source::default();
    let mut deserialize = Source::default();
    for interface in serializable {
        // RTCCertificate always throws DataCloneError before it can produce a record.
        if !STORAGE_IDENTIFIERS.contains(&interface.name)
            && !IPC_ONLY_INTERFACES.contains(&interface.name)
            && interface.name != "RTCCertificate"
        {
            return Err(format!(
                "{}: [Serializable] {} needs a storage identifier or an IPC-only registration",
                interface.definition.source.path, interface.name
            ));
        }
        let path = Path::new(implementation_path(interface.name, &interface.definition.source.path));
        let id = usize::from(
            interface
                .id
                .ok_or_else(|| format!("Missing ID for {}", interface.name))?,
        );
        let wrapper = Ident::new(module_name(interface.name).to_ascii_uppercase());
        wrappers.append(&rust!("ids::$wrapper => Some($id),"));
        serialize.append(&rust! {r#"
            $id => {
                structured_data::serialization_steps::<$path>(
                    cx, object, serialized, for_storage,
                )
            }
        "#});
        deserialize.append(&rust! {r#"
            $id => {
                structured_data::deserialization_steps::<$path>(cx, serialized)
            }
        "#});
    }

    let mut storage = Source::default();
    for name in STORAGE_IDENTIFIERS {
        let id = interface_id(model, name)?;
        let identifier = Literal(name);
        storage.append(&rust! {r#"
            SerializableRegistryEntry {
                interface_name: $id,
                identifier: b$identifier,
            },
        "#});
    }
    let mut ipc_only = Vec::new();
    for name in IPC_ONLY_INTERFACES {
        ipc_only.push(interface_id(model, name)?.to_string());
    }
    let ipc_only = Expr::new(ipc_only.join(" | "));

    Ok(rust! {r#"
        pub(crate) mod serializable_objects {
            use crate::bindings::WebIdlResult;
            use super::wrapper_classes::ids;
            use crate::bindings::interface::wrapper_id;
            use crate::bindings::structured_data::{self, SerializationReader, SerializationWriter};
            use crate::bindings::world::BrandedCallContext;
            use crate::html::structured_serialize::serializable::SerializableRegistryEntry;
            use libjs_rust::api::{Gc, Object, Value};

            pub(crate) fn serializable_interface_name(object: Gc<Object>) -> Option<u16> {
                match wrapper_id(&object)? {
                    $wrappers
                    _ => None,
                }
            }

            pub(crate) fn serialization_steps(
                interface_name: u16,
                cx: &BrandedCallContext<'_>,
                object: Gc<Object>,
                serialized: &mut SerializationWriter,
                for_storage: bool,
            ) -> WebIdlResult<()> {
                match interface_name {
                    $serialize
                    _ => unreachable!("the interface is a Rust serializable interface"),
                }
            }

            pub(crate) fn deserialization_steps(
                interface_name: u16,
                cx: &BrandedCallContext<'_>,
                serialized: &mut SerializationReader,
            ) -> WebIdlResult<Value> {
                match interface_name {
                    $deserialize
                    _ => unreachable!("the interface is a Rust serializable interface"),
                }
            }

            pub(crate) const STORAGE_INTERFACES: &[SerializableRegistryEntry] = &[
                $storage
            ];

            pub(crate) fn serializable_interface_storage_identifier(interface_name: u16) -> Option<&'static [u8]> {
                STORAGE_INTERFACES
                    .iter()
                    .find(|entry| entry.interface_name == interface_name)
                    .map(|entry| entry.identifier)
            }

            pub(crate) fn serializable_interface_name_from_storage_identifier(identifier: &[u8]) -> Option<u16> {
                STORAGE_INTERFACES
                    .iter()
                    .find(|entry| entry.identifier == identifier)
                    .map(|entry| entry.interface_name)
            }

            pub(crate) fn is_ipc_interface(interface_name: u16) -> bool {
                matches!(interface_name, $ipc_only)
                    || serializable_interface_storage_identifier(interface_name).is_some()
            }
        }
    "#})
}
