#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Compile generated interface modules against LibWeb in an isolated Cargo build."""

import argparse
import json
import os
import subprocess
import sys
import tempfile

from pathlib import Path

from baseline import load_context
from Generators.generate_libweb_bindings import write_rust_bindings
from Generators.libweb_bindings import rust_bindings
from Generators.libweb_bindings import rust_types
from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.intrinsics import InterfaceSets
from Generators.libweb_bindings.intrinsics import collect_interface_sets
from Generators.libweb_bindings.property_keys import names_that_are_no_constants
from Generators.libweb_bindings.rust_usage import DefinitionUsage

ROOT = Path(__file__).resolve().parents[2]


def module_overrides(context: GenerationContext, directory: Path) -> dict[str, str]:
    overrides = {}
    for path in sorted(directory.glob("*.rs")):
        name = path.stem
        interface = context.interfaces.get(name)
        if not rust_types.is_implemented_in_rust(interface) or rust_types.has_rust_bindings_module(interface):
            raise ValueError(f"{path}: no [ImplementedIn=Rust] interface or namespace named {name}")
        if not path.is_file():
            raise ValueError(f"{path}: expected a regular file")
        filename = json.dumps(path.resolve().as_posix(), ensure_ascii=False)
        overrides[name] = f"\ninclude!({filename});\n"
    if not overrides:
        raise ValueError(f"{directory}: expected one or more Rust modules named after their IDL definitions")
    return overrides


def check_manifest(
    path: Path, context: GenerationContext, interface_sets: InterfaceSets, overrides: dict[str, str]
) -> None:
    manifest = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(manifest, dict):
        raise ValueError(f"{path}: expected an object keyed by interface name")
    if missing := manifest.keys() - overrides.keys():
        raise ValueError(f"{path}: missing generated modules for {', '.join(sorted(missing))}")
    if extra := overrides.keys() - manifest.keys():
        raise ValueError(f"{path}: unexpected generated modules for {', '.join(sorted(extra))}")

    ids = rust_bindings.interface_name_values(interface_sets.intrinsics)
    for name in overrides:
        expected = {
            "file": f"{name}.rs",
            "source": context.interfaces[name].path.relative_to("LibWeb").as_posix(),
            "id": ids[name],
        }
        if manifest[name] != expected:
            raise ValueError(f"{path}: {name} has {manifest[name]!r}, expected {expected!r}")


def check_bindings(directory: Path) -> int:
    context = load_context(ROOT)
    overrides = module_overrides(context, directory)
    interface_sets = collect_interface_sets(context.modules)
    manifest = directory / "manifest.json"
    if manifest.exists():
        check_manifest(manifest, context, interface_sets, overrides)
    usage = DefinitionUsage(context)
    rust_bindings.check_rust_bindings(context, usage, interface_sets.intrinsics, overrides)

    build = ROOT / "Build"
    build.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="webidl-", dir=build) as temporary_directory:
        bindings = Path(temporary_directory) / "RustBindings.rs"
        with bindings.open("w", encoding="utf-8") as file:
            write_rust_bindings(file, context, usage, interface_sets, overrides)

        if names := names_that_are_no_constants(context):
            raise ValueError(f"Rust bindings use non-static constant property keys: {names}")
        rust_types.check_raw_script_value_definitions()

        print(f"Checking {', '.join(overrides)} against LibWeb", flush=True)
        return subprocess.run(
            ["cargo", "check", "--locked", "-p", "libweb_bindings_rust", "--target-dir", build / "webidl-check"],
            cwd=ROOT,
            env={**os.environ, "LIBWEB_RUST_BINDINGS": str(bindings)},
        ).returncode


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="Directory containing generated modules such as TextEncoder.rs")
    arguments = parser.parse_args()
    try:
        return check_bindings(arguments.directory)
    except (OSError, ValueError, rust_bindings.UnsupportedByRustBindings) as error:
        parser.error(str(error))


if __name__ == "__main__":
    sys.exit(main())
