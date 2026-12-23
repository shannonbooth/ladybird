#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Run the Web IDL text tests against both generators and restore the normal test-web build."""

import argparse
import difflib
import json
import re
import subprocess
import sys
import tempfile

from pathlib import Path
from typing import Optional

ROOT = Path(__file__).resolve().parents[2]


def build_test_web(build: Path, bindings: Optional[Path] = None) -> None:
    option = f"-DLIBWEB_TEST_RUST_BINDINGS:FILEPATH={bindings}" if bindings else "-ULIBWEB_TEST_RUST_BINDINGS"
    subprocess.run(["cmake", "-S", ROOT, "-B", build, option], check=True)
    subprocess.run(["cmake", "--build", build, "--target", "test-web"], check=True)


def read_results(directory: Path) -> list[str]:
    path = directory / "results.js"
    match = re.fullmatch(r"\s*const RESULTS_DATA = (\{.*\});\s*", path.read_text(encoding="utf-8"), re.DOTALL)
    if not match:
        raise ValueError(f"{path}: expected a test-web results.js file")
    data = json.loads(match[1])
    summary = data["summary"]
    if summary["total"] <= summary["skipped"]:
        raise ValueError(f"{path}: no Web IDL tests ran")

    # Passing tests have no entry. Include actual output when both runs failed the same test.
    lines = [json.dumps(summary, sort_keys=True)]
    lines.extend(sorted(f"{test['name']} ({test['mode']}): {test['result']}" for test in data["tests"]))
    for output in sorted(directory.rglob("*.actual.txt")):
        lines.append(str(output.relative_to(directory)))
        lines.extend(output.read_text(encoding="utf-8").split("\n"))
    return lines


def run_tests(build: Path, directory: Path) -> tuple[int, list[str]]:
    result = subprocess.run(
        [
            build / "bin/test-web",
            "--test-path",
            ROOT / "Tests/LibWeb",
            "--filter",
            "Text/input/WebIDL/*",
            "--results-dir",
            directory,
            "--test-concurrency",
            "3",
            "--per-test-timeout",
            "20",
        ],
        cwd=ROOT,
        check=False,
    )
    return result.returncode, read_results(directory)


def compare_behavior(build: Path, full: Path) -> int:
    if not (build / "CMakeCache.txt").is_file():
        raise ValueError(f"{build}: expected a configured test build")
    directory = Path(tempfile.mkdtemp(prefix="webidl-behavior-", dir=build))
    print(f"Web IDL comparison results in {directory}", flush=True)
    bindings = directory / "RustBindings.rs"
    subprocess.run(
        [
            sys.executable,
            "-B",
            Path(__file__).with_name("check_bindings.py"),
            "--full",
            full,
            "--write-bindings",
            bindings,
        ],
        cwd=ROOT,
        check=True,
    )

    build_test_web(build)
    python_status, python_results = run_tests(build, directory / "python")
    try:
        build_test_web(build, bindings)
        rust_status, rust_results = run_tests(build, directory / "rust")
    finally:
        build_test_web(build)

    if python_results != rust_results:
        diff = difflib.unified_diff(python_results, rust_results, "Python", "Rust", lineterm="")
        print(*diff, sep="\n", file=sys.stderr)
        return 1
    if python_status or rust_status:
        print(f"test-web failed (Python {python_status}, Rust {rust_status})", file=sys.stderr)
        return 1
    print(f"Matching Web IDL results: {python_results[0]}")
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build-dir", type=Path, required=True, help="Configured test build, e.g. Build/release")
    parser.add_argument("--full", type=Path, required=True, help="Full output directory from webidl generate --all")
    args = parser.parse_args()
    try:
        return compare_behavior(args.build_dir.resolve(), args.full.resolve())
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        print(error, file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
