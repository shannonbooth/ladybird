#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import re
import subprocess
import sys
import tempfile
import unittest

from io import StringIO
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parents[1]))

from baseline import load_context
from Generators.libweb_bindings import rust_reflection


class ReflectionTests(unittest.TestCase):
    def test_element_internals_uses_the_mixed_language_table_in_idl_order(self) -> None:
        root = Path(__file__).resolve().parents[3]
        context = load_context(root)
        expected = [
            index
            for index, (interface, _) in enumerate(rust_reflection.reflected_attributes(context))
            if interface.name == "ElementInternals"
        ]
        self.assertTrue(expected)
        original = StringIO()
        rust_reflection.write_rust_reflected_attributes(original, context)
        self.assertNotIn("const ELEMENT_INTERNALS_", original.getvalue())

        mixed = StringIO()
        rust_reflection.write_rust_reflected_attributes(mixed, context, {"ElementInternals": ""})
        slots = dict(re.findall(r"pub\(crate\) const (\w+): usize = (\d+);", mixed.getvalue()))
        self.assertEqual(len(slots), len(expected))

        with tempfile.TemporaryDirectory() as directory:
            libweb = Path(directory) / "Libraries/LibWeb"
            (libweb / "HTML").mkdir(parents=True)
            (libweb / "idl_files.cmake").write_text("libweb_js_bindings(HTML/ElementInternals)\n", encoding="utf-8")
            mixin = (root / "Libraries/LibWeb/ARIA/ARIAMixin.idl").read_text(encoding="utf-8")
            (libweb / "HTML/ElementInternals.idl").write_text(
                "[ImplementedIn=Rust] interface Element {};\n"
                "[ImplementedIn=Rust] interface ElementInternals {};\n"
                "ElementInternals includes ARIAMixin;\n" + mixin,
                encoding="utf-8",
            )
            output = Path(directory) / "generated"
            command = ["cargo", "run", "--quiet", "--locked", "-p", "webidl", "--"]
            subprocess.run(
                command + ["--root", directory, "generate", "--output-dir", str(output), "ElementInternals"],
                cwd=root,
                check=True,
            )
            module = (output / "ElementInternals.rs").read_text(encoding="utf-8")
        symbols = re.findall(r"crate::bindings::generated::reflected_attributes::(\w+)", module)
        self.assertEqual([int(slots[name]) for name in symbols], expected)
        self.assertEqual(module.count("reflection::define_reflected_attribute("), len(expected))


if __name__ == "__main__":
    unittest.main()
