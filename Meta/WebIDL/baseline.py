#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Export the Python bindings model for comparison with the Rust generator."""

import argparse
import json
import sys

from contextlib import nullcontext
from dataclasses import asdict
from io import StringIO
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parents[1]))

from Generators.generate_libweb_css_numeric_factory_methods import write_idl_file
from Generators.libweb_bindings import rust_bindings
from Generators.libweb_bindings import rust_types
from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.intrinsics import collect_interface_sets
from Generators.libweb_bindings.property_keys import IDL_FILES_LIST_ENTRY
from Generators.libweb_bindings.rust_members import RustMembers
from Generators.libweb_bindings.rust_members import rust_members
from Generators.libweb_bindings.rust_usage import DefinitionUsage
from Utils.css_dimensions import get_css_dimensions
from Utils.css_dimensions import load_css_dimensions
from Utils.webidl_parser import Interface
from Utils.webidl_parser import Parser


def load_context(root: Path, parser: type[Parser] = Parser) -> GenerationContext:
    libweb = root / "Libraries/LibWeb"
    manifest = (libweb / "idl_files.cmake").read_text(encoding="utf-8")
    modules = []
    for name in dict.fromkeys(IDL_FILES_LIST_ENTRY.findall(manifest)):
        path = Path("LibWeb") / f"{name}.idl"
        if name == "CSS/GeneratedCSSNumericFactoryMethods":
            load_css_dimensions(str(libweb / "CSS/Units.json"))
            source = StringIO()
            write_idl_file(source, get_css_dimensions())
            text = source.getvalue()
        else:
            text = (libweb.parent / path).read_text(encoding="utf-8")
        modules.append(parser(path, text).parse())
    return GenerationContext(modules)


def inventory(context: GenerationContext) -> dict:
    intrinsics = collect_interface_sets(context.modules).intrinsics
    ids = rust_bindings.interface_name_values(intrinsics)
    return {
        "inputs": [module.path.relative_to("LibWeb").as_posix() for module in context.modules],
        "interfaces": [
            {
                "name": interface.name,
                "kind": interface.kind.value,
                "parent": interface.parent_name,
                "rust": rust_types.is_implemented_in_rust(interface),
                "id": ids.get(interface.name),
                "attributes": [attribute.name for attribute in interface.regular_attributes],
                "operations": [operation.name for operation in interface.regular_operations],
                "static_attributes": [attribute.name for attribute in interface.static_attributes],
                "static_operations": [operation.name for operation in interface.static_operations],
                "constants": [constant.name for constant in interface.constants],
                "constructors": len(interface.constructors),
            }
            for interface in context.interfaces.values()
        ],
    }


def properties(interface: Interface, members: RustMembers) -> dict:
    if interface.is_namespace:
        return {"namespace": members.property_names()}

    own = [
        attribute.attribute.name
        for attribute in members.attributes
        if "LegacyUnforgeable" in attribute.attribute.extended_attributes
    ]
    own.extend(group.name for group in members.operation_sets if group.is_unforgeable)
    if members.stringifier and members.stringifier.is_unforgeable:
        own.append("toString")

    return {
        "prototype": members.property_names(),
        "unimplemented": members.unimplemented_property_names(),
        "own": own,
        "constructor": [
            *(constant.name for constant in members.constants),
            *(attribute.attribute.name for attribute in members.static_attributes),
            *(group.name for group in members.static_operation_sets),
        ],
    }


def binding(context: GenerationContext, interface: Interface) -> dict:
    members = rust_members(interface)
    if interface.is_namespace:
        signatures = rust_bindings.namespace_function_signatures(context, interface, members)
    else:
        with rust_types.dom_node_handles() if rust_types.holds_dom_node_handles(interface, context) else nullcontext():
            signatures = rust_bindings.implementation_method_signatures(context, interface, members)

    return {
        "path": interface.path.relative_to("LibWeb").as_posix(),
        "name": interface.namespaced_name,
        "module": rust_bindings.rust_module_name(interface),
        "implementation": rust_types.rust_interface_path(interface),
        "extended_attributes": interface.extended_attributes,
        "properties": properties(interface, members),
        "members": asdict(members),
        "constructor_length": members.constructor_length,
        "operation_lengths": {
            group.function: group.length for group in members.operation_sets + members.static_operation_sets
        },
        "signatures": signatures,
    }


def baseline(context: GenerationContext) -> dict:
    usage = DefinitionUsage(context)
    sets = collect_interface_sets(context.modules)
    return {
        **inventory(context),
        "bindings": {
            interface.name: binding(context, interface)
            for interface in context.interfaces.values()
            if rust_types.is_implemented_in_rust(interface)
        },
        "exposed": {
            "Window": [interface.name for interface in sets.window_exposed],
            "DedicatedWorker": [interface.name for interface in sets.dedicated_worker_exposed],
            "SharedWorker": [interface.name for interface in sets.shared_worker_exposed],
            "ServiceWorker": [interface.name for interface in sets.service_worker_exposed],
            "AudioWorklet": [interface.name for interface in sets.audio_worklet_exposed],
        },
        "definitions": {
            kind: {
                name: {**asdict(definition), "path": definition.path.relative_to("LibWeb").as_posix()}
                for name, definition in definitions.items()
            }
            for kind, definitions in [
                ("callbacks", context.callback_functions),
                ("dictionaries", context.dictionaries),
                ("enumerations", context.enumerations),
                ("typedefs", context.typedefs),
            ]
        },
        "conversions": {
            "dictionaries": {name: asdict(directions) for name, directions in usage.rust_dictionaries.items()},
            "enumerations": {name: asdict(directions) for name, directions in usage.rust_enumerations.items()},
            "unions": {str(union): asdict(directions) for union, directions in usage.rust_unions.items()},
            "polymorphic_inputs": list(usage.rust_any_interfaces),
            "cpp_interfaces_named_by_rust": list(usage.cpp_interfaces_named_by_rust),
            "rust_interfaces_named_by_cpp": list(usage.rust_interfaces_named_by_cpp),
        },
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=Path(__file__).resolve().parents[2], help="Ladybird source root")
    parser.add_argument(
        "--inventory-only", action="store_true", help="Only emit ordered inputs and resolved interfaces"
    )
    args = parser.parse_args()
    context = load_context(args.root)
    result = inventory(context) if args.inventory_only else baseline(context)
    json.dump(result, sys.stdout, indent=2)
    print()


if __name__ == "__main__":
    main()
