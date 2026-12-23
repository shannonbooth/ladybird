#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import sys
import unittest

from io import StringIO
from pathlib import Path
from unittest.mock import patch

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
            "cpp_interface_names",
            "wrap_for_cpp",
            "wrapper_in_realm",
            "reflected_attributes",
            "event_handler_attributes",
        )
        registry = {name: f"// replacement {name}\n" for name in keys}
        output = StringIO()
        with patch.object(rust_bindings, "write_rust_definitions") as definitions:
            rust_bindings.check_rust_bindings(self.context, self.usage, self.interfaces.intrinsics, registry=registry)
            write_rust_bindings(output, self.context, self.usage, self.interfaces, registry=registry)
            definitions.assert_not_called()
        source = output.getvalue()
        for name, section in registry.items():
            self.assertEqual(source.count(section), 1, name)
        self.assertIn("static CPP_WRAPPER_CLASSES:", source)
        self.assertIn("static EVENT_TARGET_METADATA:", source)
        self.assertNotIn("static TEXT_ENCODER_METADATA:", source)
        self.assertNotIn("static TEXT_ENCODER_WRAPPER_HOST_CLASS:", source)

    def test_a_conversion_cannot_be_owned_twice(self) -> None:
        with self.assertRaisesRegex(ValueError, "individual conversions"):
            write_rust_bindings(
                StringIO(),
                self.context,
                self.usage,
                self.interfaces,
                conversion_overrides={"Example": "individual"},
                registry={"definitions": "complete"},
            )


if __name__ == "__main__":
    unittest.main()
