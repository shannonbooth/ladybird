#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import json
import subprocess
import sys
import tempfile
import unittest

from io import StringIO
from pathlib import Path
from unittest.mock import patch

sys.path.append(str(Path(__file__).resolve().parents[1]))

import check_bindings

from Generators.generate_libweb_bindings import write_rust_bindings
from Generators.libweb_bindings import rust_bindings
from Generators.libweb_bindings.intrinsics import collect_interface_sets
from Generators.libweb_bindings.rust_usage import DefinitionUsage


class CheckBindingsTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.context = check_bindings.load_context(check_bindings.ROOT)
        cls.usage = DefinitionUsage(cls.context)
        cls.interface_sets = collect_interface_sets(cls.context.modules)

    def test_empty_selection_matches_default(self) -> None:
        default = StringIO()
        write_rust_bindings(default, self.context, self.usage, self.interface_sets)
        empty = StringIO()
        write_rust_bindings(empty, self.context, self.usage, self.interface_sets, {}, {})
        self.assertEqual(default.getvalue(), empty.getvalue())

    def test_conversion_overrides_replace_both_directions_without_touching_other_definitions(self) -> None:
        overrides = {
            "TextDecoderOptions": "// dictionary replacement\n",
            "PredefinedColorSpace": "// enum replacement\n",
        }
        output = StringIO()
        rust_bindings.write_rust_definitions(output, self.context, self.usage, overrides)
        source = output.getvalue()
        for replacement in overrides.values():
            self.assertEqual(source.count(replacement), 1)
        self.assertNotIn("impl FromJs for crate::encoding::text_decoder::TextDecoderOptions", source)
        self.assertNotIn("impl FromJs for crate::html::predefined_color_space::PredefinedColorSpace", source)
        self.assertNotIn("impl ToJs for crate::html::predefined_color_space::PredefinedColorSpace", source)
        self.assertIn("impl ToJs for crate::encoding::text_encoder::TextEncoderEncodeIntoResult", source)

    def test_unrequested_or_missing_conversions_are_errors(self) -> None:
        with self.assertRaisesRegex(ValueError, "No conversion requested for Missing"):
            rust_bindings.write_rust_definitions(StringIO(), self.context, self.usage, {"Missing": "invalid"})
        with patch.object(check_bindings.subprocess, "run") as run:
            run.return_value.stdout = "{}"
            with self.assertRaisesRegex(ValueError, "differ from the requested"):
                check_bindings.conversion_overrides(self.usage)

    def test_both_renders_replace_only_the_selected_module(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "TextEncoder.rs"
            path.touch()
            overrides = check_bindings.module_overrides(self.context, path.parent)
            with patch.object(
                rust_bindings, "write_rust_interface", wraps=rust_bindings.write_rust_interface
            ) as writer:
                rust_bindings.check_rust_bindings(self.context, self.usage, self.interface_sets.intrinsics, overrides)
                output = StringIO()
                write_rust_bindings(output, self.context, self.usage, self.interface_sets, overrides)

            emitted = [call.args[3].name for call in writer.call_args_list]
            self.assertNotIn("TextEncoder", emitted)
            self.assertEqual(emitted.count("TextEncoderStream"), 2)
            source = output.getvalue()
            self.assertEqual(source.count(overrides["TextEncoder"]), 1)
            self.assertIn("mod text_encoder_stream {", source)
            self.assertIn("mod interface_objects {", source)
            self.assertIn("mod wrapper_classes {", source)

    def test_manifest_tracks_the_complete_selection_and_the_shared_interface_ids(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / "manifest.json"
            ids = rust_bindings.interface_name_values(self.interface_sets.intrinsics)
            entry = {"file": "TextEncoder.rs", "source": "Encoding/TextEncoder.idl", "id": ids["TextEncoder"]}
            selection = {"TextEncoder": ""}
            path.write_text(json.dumps({"TextEncoder": entry}), encoding="utf-8")
            check_bindings.check_manifest(path, self.context, self.interface_sets, selection)
            with self.assertRaisesRegex(ValueError, "missing generated modules for TextEncoder"):
                check_bindings.check_manifest(path, self.context, self.interface_sets, {"TextDecoder": ""})
            with self.assertRaisesRegex(ValueError, "unexpected generated modules for TextDecoder"):
                check_bindings.check_manifest(path, self.context, self.interface_sets, {**selection, "TextDecoder": ""})

            for key, value in (("id", 0), ("file", "Old.rs"), ("source", "Old.idl")):
                with self.subTest(key=key):
                    path.write_text(json.dumps({"TextEncoder": {**entry, key: value}}), encoding="utf-8")
                    with self.assertRaisesRegex(ValueError, "TextEncoder has"):
                        check_bindings.check_manifest(path, self.context, self.interface_sets, selection)

    def test_shared_sources_must_account_for_every_requested_section(self) -> None:
        with patch.object(check_bindings.subprocess, "run") as run:
            run.return_value.stdout = '{"cpp_interface_names": "partial"}'
            with self.assertRaisesRegex(ValueError, "differ from the requested set"):
                check_bindings.shared_sources()

    def test_full_build_rejects_an_incomplete_selection_or_shared_table(self) -> None:
        names = [
            module.interface.name
            for module in self.context.modules
            if module.interface is not None and check_bindings.rust_types.is_implemented_in_rust(module.interface)
        ]
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            manifest = directory / "manifest.json"
            manifest.write_text(json.dumps({"modules": names[:-1]}), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "every Rust interface"):
                check_bindings.full_sources(directory, self.context)
            (directory / "modules").mkdir()
            (directory / "modules" / "manifest.json").write_text(json.dumps(dict.fromkeys(names)), encoding="utf-8")
            manifest.write_text(json.dumps({"modules": names, "shared": {}}), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "unexpected shared"):
                check_bindings.full_sources(directory, self.context)

    def test_available_modules_must_match_the_coverage_report(self) -> None:
        coverage = {"TextEncoder": {"emittable": True}, "Event": {"emittable": False}}

        def generate(command, **kwargs):
            if command[-1] == "coverage":
                return check_bindings.subprocess.CompletedProcess(command, 0, stdout=json.dumps(coverage))
            self.assertEqual(command[command.index("--output-dir") + 2 :], ["TextEncoder"])
            output = Path(command[command.index("--output-dir") + 1])
            (output / "manifest.json").write_text("{}", encoding="utf-8")
            return check_bindings.subprocess.CompletedProcess(command, 0)

        with patch.object(check_bindings.subprocess, "run", side_effect=generate):
            with self.assertRaisesRegex(ValueError, "manifest does not match the coverage report"):
                check_bindings.check_available_modules(False)

    def test_native_checks_use_the_declared_files_and_reject_stale_output(self) -> None:
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            command = ["cargo", "run", "--quiet", "--locked", "-p", "webidl", "--"]
            subprocess.run([*command, "generate", "--output-dir", temp, "--all"], cwd=check_bindings.ROOT, check=True)
            manifest = directory / "manifest.json"
            data = json.loads(manifest.read_text(encoding="utf-8"))
            files = data["native"]
            checks = check_bindings.native_assertions(directory)
            self.assertEqual(checks.count("include!("), len(set(files.values())))
            self.assertNotIn("struct TextEncoderEncodeIntoResult", checks)
            self.assertIn("fn check(value: crate::encoding::text_encoder::TextEncoderEncodeIntoResult)", checks)

            path = directory / files["crate::encoding::text_encoder::TextEncoderEncodeIntoResult"]
            original = path.read_text(encoding="utf-8")
            path.write_text('compile_error!("broken declaration");\n', encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "text_encoder.rs: stale or modified"):
                check_bindings.check_full_build(directory, spec=None, check_native_types=True)
            path.write_text(original, encoding="utf-8")

            path = directory / files["crate::html::fetching::FetchPriorityAttribute"]
            original = path.read_text(encoding="utf-8")
            path.write_text(original.replace("    High,", "    OldHigh,"), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "fetching.rs: stale or modified"):
                check_bindings.native_assertions(directory)
            path.write_text(original, encoding="utf-8")

            del files["crate::encoding::text_decoder::TextDecoderOptions"]
            manifest.write_text(json.dumps(data), encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "native declarations differ from the IDL inventory"):
                check_bindings.native_assertions(directory)

    def test_unknown_definitions_and_cpp_interfaces_are_rejected(self) -> None:
        for name in ("NoSuchInterface", "EventTarget"):
            with self.subTest(name=name), tempfile.TemporaryDirectory() as directory:
                path = Path(directory) / f"{name}.rs"
                path.touch()
                with self.assertRaisesRegex(ValueError, name):
                    check_bindings.module_overrides(self.context, path.parent)


if __name__ == "__main__":
    unittest.main()
