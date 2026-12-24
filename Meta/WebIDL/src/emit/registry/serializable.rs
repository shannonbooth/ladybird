/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::emit::{Ident, Path, Source, rust};
use crate::names::{definition_path, module_name};
use crate::resolve::Model;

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
    let mut entries = Source::default();
    for interface in serializable {
        let path = Path::new(definition_path(interface.name, &interface.definition.source.path));
        let id = usize::from(
            interface
                .id
                .ok_or_else(|| format!("Missing ID for {}", interface.name))?,
        );
        let wrapper = Ident::new(module_name(interface.name).to_ascii_uppercase());
        rust!(wrappers, "ids::$wrapper => Some($id),");
        rust! {serialize, r#"
            $id => {
                structured_data::serialization_steps::<$path>(
                    cx, object, serialized, for_storage,
                )
            }
        "#}
        rust! {deserialize, r#"
            $id => {
                structured_data::deserialization_steps::<$path>(cx, serialized)
            }
        "#}
        rust!(entries, "SerializableRegistryEntry::new::<$path>(),");
    }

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

            pub(crate) const SERIALIZABLE_INTERFACES: &[SerializableRegistryEntry] = &[
                $entries
            ];
        }
    "#})
}
