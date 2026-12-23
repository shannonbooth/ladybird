#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import io
import json
import subprocess
import sys
import unittest

from contextlib import redirect_stderr
from contextlib import redirect_stdout
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

sys.path.append(str(Path(__file__).resolve().parents[1]))

import compare_behavior


class CompareBehaviorTests(unittest.TestCase):
    def setUp(self) -> None:
        temporary = TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.build = Path(temporary.name)
        (self.build / "CMakeCache.txt").touch()

    def test_only_failures_are_listed(self) -> None:
        path = self.build / "results.js"
        data = {"summary": {"total": 25, "skipped": 0, "fail": 0}, "tests": []}
        path.write_text(f"const RESULTS_DATA = {json.dumps(data)};\n", encoding="utf-8")
        results = compare_behavior.read_results(self.build)
        self.assertEqual(json.loads(results[0]), data["summary"])
        path.write_text('const RESULTS_DATA = {"summary": {"total": 1, "skipped": 1}, "tests": []};', encoding="utf-8")
        with self.assertRaisesRegex(ValueError, "no Web IDL tests ran"):
            compare_behavior.read_results(self.build)

    def test_compares_named_failures_and_text_even_if_counts_match(self) -> None:
        path = self.build / "results.js"
        tests = [
            {"name": "a", "mode": "Text", "result": "Fail"},
            {"name": "b", "mode": "Text", "result": "Timeout"},
        ]
        data = {"summary": {"total": 3, "skipped": 0, "fail": 1, "timeout": 1}, "tests": tests}
        path.write_text(f"const RESULTS_DATA = {json.dumps(data)};", encoding="utf-8")
        output = self.build / "a.actual.txt"
        output.write_text("first\n", encoding="utf-8")
        expected = compare_behavior.read_results(self.build)
        tests.reverse()
        path.write_text(f"const RESULTS_DATA = {json.dumps(data)};", encoding="utf-8")
        self.assertEqual(compare_behavior.read_results(self.build), expected)
        output.write_text("second\n", encoding="utf-8")
        self.assertNotEqual(compare_behavior.read_results(self.build), expected)
        output.write_text("first\n", encoding="utf-8")
        tests[0]["name"] = "c"
        path.write_text(f"const RESULTS_DATA = {json.dumps(data)};", encoding="utf-8")
        self.assertNotEqual(compare_behavior.read_results(self.build), expected)

    def test_restores_python_after_a_failed_comparison_build(self) -> None:
        error = subprocess.CalledProcessError(1, ["cmake", "--build"])
        with (
            patch.object(subprocess, "run") as run,
            patch.object(compare_behavior, "run_tests", return_value=(0, ["pass"])),
            redirect_stdout(io.StringIO()),
        ):

            def fail_rust_build(command: list[str], **kwargs: object) -> None:
                if command[0] == "cmake" and str(command[-1]).startswith("-DLIBWEB_TEST_RUST_BINDINGS:"):
                    raise error

            run.side_effect = fail_rust_build
            with self.assertRaises(subprocess.CalledProcessError):
                compare_behavior.compare_behavior(self.build, self.build / "full")
            commands = [call.args[0] for call in run.call_args_list]
            self.assertIn("--write-bindings", commands[0])
            self.assertEqual(commands[3][-1], f"-DLIBWEB_TEST_RUST_BINDINGS:FILEPATH={commands[0][-1]}")
            self.assertEqual(commands[-2][-1], "-ULIBWEB_TEST_RUST_BINDINGS")
            self.assertEqual(commands[-1], ["cmake", "--build", self.build, "--target", "test-web"])

    def test_returns_failure_for_differences_or_nonzero_status(self) -> None:
        for result, status in [((0, ["same"]), 0), ((0, ["different"]), 1), ((1, ["same"]), 1)]:
            with (
                self.subTest(result=result),
                patch.object(subprocess, "run"),
                patch.object(compare_behavior, "run_tests", side_effect=[(0, ["same"]), result]),
                redirect_stdout(io.StringIO()),
                redirect_stderr(io.StringIO()),
            ):
                self.assertEqual(compare_behavior.compare_behavior(self.build, self.build / "full"), status)


if __name__ == "__main__":
    unittest.main()
