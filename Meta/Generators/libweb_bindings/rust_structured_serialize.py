# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

from typing import Dict
from typing import List
from typing import TextIO

from Generators.libweb_bindings.rust_types import rust_interface_path
from Utils.webidl_parser import Interface


def write_rust_serializable_dispatch(out: TextIO, interfaces: List[Interface], values: Dict[str, int]) -> None:
    serializable = sorted(
        (interface for interface in interfaces if "Serializable" in interface.extended_attributes),
        key=lambda interface: interface.name,
    )
    out.write(
        """
pub(crate) mod serializable_objects {
    use libjs_rust::api::{Gc, Object, Value, host_class_of};
    use crate::bindings::WebIdlResult;
    use crate::bindings::interface::Interface;
    use crate::bindings::structured_data::{self, SerializationReader, SerializationWriter};
    use crate::bindings::world::BrandedCallContext;
    use crate::html::structured_serialize::serializable::SerializableRegistryEntry;

    pub(crate) fn serializable_interface_name(object: Gc<Object>) -> Option<u16> {
        let class = host_class_of(&object)?;
"""
    )
    for interface in serializable:
        out.write(
            f"""        if core::ptr::eq(class, <{rust_interface_path(interface)} as Interface>::wrapper_class()) {{
            return Some({values[interface.name]});
        }}
"""
        )
    out.write(
        """        None
    }

    pub(crate) fn serialization_steps(
        interface_name: u16,
        cx: &BrandedCallContext<'_>,
        object: Gc<Object>,
        serialized: &mut SerializationWriter,
        for_storage: bool,
    ) -> WebIdlResult<()> {
        match interface_name {
"""
    )
    for interface in serializable:
        out.write(
            f"            {values[interface.name]} => structured_data::serialization_steps::<{rust_interface_path(interface)}>(cx, object, serialized, for_storage),\n"
        )
    out.write(
        """            _ => unreachable!("the interface is a Rust serializable interface"),
        }
    }

    pub(crate) fn deserialization_steps(
        interface_name: u16,
        cx: &BrandedCallContext<'_>,
        serialized: &mut SerializationReader,
    ) -> WebIdlResult<Value> {
        match interface_name {
"""
    )
    for interface in serializable:
        out.write(
            f"            {values[interface.name]} => structured_data::deserialization_steps::<{rust_interface_path(interface)}>(cx, serialized),\n"
        )
    out.write(
        """            _ => unreachable!("the interface is a Rust serializable interface"),
        }
    }

    pub(crate) const SERIALIZABLE_INTERFACES: &[SerializableRegistryEntry] = &[
"""
    )
    for interface in serializable:
        out.write(f"        SerializableRegistryEntry::new::<{rust_interface_path(interface)}>(),\n")
    out.write(
        """    ];
}
"""
    )
