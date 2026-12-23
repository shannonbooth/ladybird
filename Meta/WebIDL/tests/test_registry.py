#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import sys
import unittest

from io import StringIO
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parents[1]))

from baseline import load_context
from Generators.generate_libweb_bindings import write_rust_bindings
from Generators.libweb_bindings import rust_bindings
from Generators.libweb_bindings.intrinsics import collect_interface_sets
from Generators.libweb_bindings.rust_usage import DefinitionUsage


class RegistryTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.context = load_context(Path(__file__).resolve().parents[3])
        cls.usage = DefinitionUsage(cls.context)
        cls.interfaces = collect_interface_sets(cls.context.modules)

    def test_comparison_replaces_only_the_rust_owned_parts_in_both_renders(self) -> None:
        keys = (
            "interface_objects",
            "wrapper_classes",
            "serializable_dispatch",
            "definitions",
        )
        registry = {name: f"// replacement {name}\n" for name in keys}
        registry["definitions"] = "pub(crate) mod definitions { /* replacement definitions */ }\n"
        overrides = {"TextEncoder": "// replacement TextEncoder\n"}
        output = StringIO()
        rust_bindings.check_rust_bindings(
            self.context,
            self.usage,
            self.interfaces.intrinsics,
            module_overrides=overrides,
            generated_usage={},
            registry=registry,
        )
        write_rust_bindings(
            output,
            self.context,
            self.usage,
            self.interfaces,
            module_overrides=overrides,
            generated_usage={},
            registry=registry,
        )
        source = output.getvalue()
        for name in keys:
            self.assertEqual(source.count(registry[name]), 1, name)
        self.assertIn("mod deferred_definitions {", source)
        self.assertIn("mod reflected_attributes {", source)
        self.assertIn("static CPP_WRAPPER_CLASSES:", source)
        self.assertIn("static EVENT_TARGET_METADATA:", source)
        self.assertNotIn("static TEXT_ENCODER_METADATA:", source)
        self.assertNotIn("static TEXT_ENCODER_WRAPPER_HOST_CLASS:", source)
        self.assertEqual(source.count("static TEXT_ENCODER_STREAM_WRAPPER_HOST_CLASS:"), 1)
        self.assertEqual(source.count("static HTML_FORM_CONTROLS_COLLECTION_WRAPPER_HOST_CLASS:"), 1)
        self.assertIn("mod cpp_interface_names {", source)

    def test_definitions_require_the_matching_usage(self) -> None:
        with self.assertRaisesRegex(ValueError, "must be supplied together"):
            write_rust_bindings(
                StringIO(),
                self.context,
                self.usage,
                self.interfaces,
                registry={"definitions": "complete"},
            )


if __name__ == "__main__":
    unittest.main()
