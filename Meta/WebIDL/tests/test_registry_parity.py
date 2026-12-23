#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Compare the standalone Rust registry with the Python bindings used by LibWeb."""

import json
import re
import subprocess
import sys
import unittest

from io import StringIO
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parents[1]))

from baseline import load_context
from Generators.generate_libweb_bindings import write_rust_bindings
from Generators.libweb_bindings import rust_bindings
from Generators.libweb_bindings import rust_interface_objects
from Generators.libweb_bindings import rust_structured_serialize
from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.intrinsics import collect_interface_sets
from Generators.libweb_bindings.rust_types import is_implemented_in_rust
from Generators.libweb_bindings.rust_types import rust_interface_path
from Generators.libweb_bindings.rust_types import rust_union_path
from Generators.libweb_bindings.rust_types import union_typedef_names
from Generators.libweb_bindings.rust_usage import DefinitionUsage
from Utils.webidl_parser import parse_module


def compact(source: str) -> str:
    """Ignore comments, whitespace and trailing commas outside strings in generated tables."""
    tokens = re.findall(r'"[^"]*"|//[^\n]*|\S', source)
    return re.sub(r",(?=[)}\]])", "", "".join(token for token in tokens if not token.startswith("//")))


def statics(source: str) -> dict[str, str]:
    result = {}
    for name, value in re.findall(r"static (\w+): [^=]+=(.*?);", source, re.DOTALL):
        if name in result:
            raise ValueError(f"Duplicate registry static {name}")
        value = compact(value)
        if name.endswith("_LEGACY_PLATFORM_OBJECT_INFO"):
            # The order of named fields is immaterial.
            fields = value.removeprefix("LegacyPlatformObjectInfo{").removesuffix("}").split(",")
            value = ",".join(sorted(fields))
        result[name] = value
    return result


class RegistryParityTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        root = Path(__file__).resolve().parents[3]
        cls.context = load_context(root)
        cls.interfaces = collect_interface_sets(cls.context.modules)
        cls.ids = rust_bindings.interface_name_values(cls.interfaces.intrinsics)
        output = subprocess.check_output(
            ["cargo", "run", "--quiet", "--locked", "-p", "webidl", "--", "shared"], cwd=root
        )
        cls.registry = json.loads(output)
        coverage = subprocess.check_output(
            ["cargo", "run", "--quiet", "--locked", "-p", "webidl", "--", "coverage"], cwd=root
        )
        cls.eligible = {name for name, row in json.loads(coverage).items() if row["emittable"]}

    def test_frozen_array_getters_document_and_return_the_native_array(self) -> None:
        module = parse_module(
            Path("Libraries/LibWeb/Example/Control.idl"),
            """
            [ImplementedIn=Rust] interface Control {
                [SameObject] readonly attribute FrozenArray<long> sizes;
                static readonly attribute FrozenArray<DOMString>? names;
                readonly attribute FrozenArray<object> items;
            };
            """,
        )
        context = GenerationContext([module])
        output = StringIO()
        rust_bindings.write_rust_interface(output, context, module, context.interfaces["Control"], 1)
        source = output.getvalue()
        self.assertIn("WebIdlResult<crate::bindings::conversions::FrozenArray>", source)
        self.assertIn("WebIdlResult<Option<crate::bindings::conversions::FrozenArray>>", source)
        self.assertEqual(source.count("result.to_js(cx)"), 3)
        self.assertNotIn("frozen_array_to_js(", source)

    def test_unscopables_follow_member_exposure(self) -> None:
        source = """
            [ImplementedIn=Rust] interface Control {
                [Unscopable] attribute DOMString label;
                attribute boolean enabled;
                [Unscopable, SecureContext] undefined select();
            };
        """
        module = parse_module(Path("Libraries/LibWeb/Example/Control.idl"), source)
        context = GenerationContext([module])
        output = StringIO()
        rust_bindings.write_rust_interface(output, context, module, context.interfaces["Control"], 1)
        body = compact(output.getvalue())
        self.assertIn('unscopable_names.push("label");', body)
        self.assertIn('ifrealm_is_secure_context(realm){unscopable_names.push("select");}', body)
        self.assertEqual(body.count("unscopable_names.push("), 2)
        self.assertLess(body.index("define_unscopables("), body.index("define_attribute("))

    def test_worker_exposure_does_not_include_worklets(self) -> None:
        for scope in (
            self.interfaces.dedicated_worker_exposed,
            self.interfaces.shared_worker_exposed,
            self.interfaces.service_worker_exposed,
        ):
            self.assertIn("WorkerLocation", {interface.name for interface in scope})

        worklet = {interface.name for interface in self.interfaces.audio_worklet_exposed}
        self.assertNotIn("WorkerLocation", worklet)
        self.assertNotIn("Blob", worklet)
        self.assertTrue({"Event", "WorkletGlobalScope", "MessagePort", "AudioWorkletProcessor"} <= worklet)

    def test_intrinsics_and_global_tables(self) -> None:
        reference = StringIO()
        rust_interface_objects.write_rust_interface_objects(reference, self.context, self.interfaces, self.ids)
        original = reference.getvalue()
        self.assertIn('interface_prototype_object_host_class("WorkletGlobalScope", true)', original)
        self.assertIn('interface_prototype_object_host_class("AudioWorkletProcessor", false)', original)
        emitted = self.registry["interface_objects"]
        for interface in self.interfaces.intrinsics:
            if "LegacyNamespace" in interface.extended_attributes:
                number = self.ids[interface.name]
                entry = f'({number},"{interface.name}",interface_object_accessor::<{number}>)'
                self.assertIn(entry, compact(emitted))
                self.assertIn(entry, compact(original))
        marker = "pub(crate) static INTRINSIC_DEFINITIONS:"
        # Python retains the enclosing module, along with all C++ definitions.
        expected = compact(original.split(marker)[1]).removesuffix("}").split("},")
        actual = compact(emitted.split(marker)[1]).split("},")
        self.assertEqual(len(expected), len(actual))
        for index, (original_entry, emitted_entry) in enumerate(zip(expected, actual)):
            self.assertEqual(original_entry, emitted_entry, f"Registry entry {index}")

    def test_rust_definitions_and_wrapper_classes(self) -> None:
        definitions = StringIO()
        wrappers = StringIO()
        writer = rust_interface_objects.Writer(definitions, self.context, self.ids)
        for interface in self.interfaces.intrinsics:
            if not is_implemented_in_rust(interface):
                continue
            if interface.is_namespace:
                writer.write_namespace(interface, self.interfaces.intrinsics)
            else:
                writer.write_definition(interface)
                if interface.name in self.eligible:
                    rust_bindings.write_rust_wrapper_host_class(wrappers, self.context, interface)
        objects = self.registry["interface_objects"].split("pub(crate) static INTRINSIC_DEFINITIONS:")[0]
        self.assertEqual(statics(definitions.getvalue()), statics(objects))
        self.assertEqual(statics(wrappers.getvalue()), statics(self.registry["wrapper_classes"]))

    def test_assembled_wrappers_match_all_python_statics(self) -> None:
        reference = StringIO()
        rust_interface_objects.write_rust_wrapper_classes(reference, self.context, self.interfaces, self.ids)
        output = StringIO()
        write_rust_bindings(
            output,
            self.context,
            DefinitionUsage(self.context),
            self.interfaces,
            module_overrides={name: "" for name in self.eligible},
            registry={"wrapper_classes": self.registry["wrapper_classes"]},
        )
        wrappers = output.getvalue().split("pub(crate) mod wrapper_classes {", 1)[1]
        self.assertEqual(statics(reference.getvalue()), statics(wrappers))

    def test_partial_definitions_keep_each_requested_conversion_once(self) -> None:
        root = Path(__file__).resolve().parents[3]
        generated = subprocess.check_output(
            ["cargo", "run", "--quiet", "--locked", "-p", "webidl", "--", "usage"],
            cwd=root,
        )
        usage = DefinitionUsage(self.context)
        reference = StringIO()
        rust_bindings.write_rust_definitions(reference, self.context, usage)
        assembled = StringIO()
        assembled.write(self.registry["definitions"])
        rust_bindings.write_rust_definitions(assembled, self.context, usage, generated_usage=json.loads(generated))

        for name in ("DOMMatrixReadOnly", "DOMRectReadOnly", "FileSystemHandle", "HTMLCollection", "SourceBuffer"):
            path = rust_interface_path(self.context.interfaces[name])
            proof = f"unsafe impl crate::bindings::interface::InlineSubclasses for {path}"
            for source in (reference.getvalue(), assembled.getvalue()):
                self.assertEqual(source.count(proof), 1, name)
                self.assertNotIn(f"::Any{name} ", source)

        module = root / "Libraries/LibWeb/Bindings/Rust/src/bindings/anonymous_unions.rs"
        reexports = {
            name: f"{path}::{name}"
            for path, group in re.findall(r"pub\(crate\) use ([\w:]+)::([^;]+);", module.read_text(encoding="utf-8"))
            for name in re.findall(r"\w+", group)
        }
        anonymous = {
            rust_union_path(union, self.context, "anonymous union")
            for union in usage.rust_unions
            if not union_typedef_names(union, self.context)
        }
        self.assertLessEqual(anonymous, set(reexports.values()))

        def implementations(source: str) -> list[str]:
            source = re.sub(r"crate::bindings::anonymous_unions::(\w+)", lambda m: reexports[m[1]], source)
            # Rust shares of_wrapper between FromJs and union conversions. Python inlines it.
            wrappers = re.findall(r"^    impl ([\w:]+) \{\n        fn of_wrapper\(", source, re.MULTILINE)
            self.assertEqual(len(wrappers), len(set(wrappers)))
            for wrapper in wrappers:
                self.assertIn(f"impl conversions::FromJs for {wrapper} {{", source)
            source = re.sub(r"^    impl [\w:]+ \{\n(?=        fn of_wrapper\()", "", source, flags=re.MULTILINE)
            return [
                line.strip().replace("conversions::", "")
                for line in source.splitlines()
                if line.startswith("    impl ")
            ]

        self.assertCountEqual(implementations(reference.getvalue()), implementations(assembled.getvalue()))

    def test_serialization_wire_identifiers_and_dispatch(self) -> None:
        dispatch = compact(self.registry["serializable_dispatch"])
        self.assertEqual(dispatch.count("host_class_of(&object)"), 1)
        storage = re.findall(r'SerializableRegistryEntry\{interface_name:(\d+),identifier:b"(\w+)"\}', dispatch)
        self.assertEqual(
            storage, [(str(self.ids[name]), name) for name in rust_structured_serialize.STORAGE_IDENTIFIERS]
        )
        ipc = "|".join(str(self.ids[name]) for name in rust_structured_serialize.IPC_ONLY_INTERFACES)
        self.assertIn(f"matches!(interface_name,{ipc})", dispatch)
        for interface in self.interfaces.intrinsics:
            if "Serializable" not in interface.extended_attributes:
                continue
            path = rust_interface_path(interface)
            value = self.ids[interface.name]
            self.assertIn(
                f"core::ptr::eq(class,<{path}asInterface>::wrapper_class()){{returnSome({value});}}", dispatch
            )
            self.assertIn(f"{value}=>{{structured_data::serialization_steps::<{path}>", dispatch)
            self.assertIn(f"{value}=>{{structured_data::deserialization_steps::<{path}>", dispatch)


if __name__ == "__main__":
    unittest.main()
