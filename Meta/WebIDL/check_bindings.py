#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Compile generated interface modules and shared conversions against LibWeb in an isolated Cargo build."""

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile

from pathlib import Path
from typing import Optional

import audit_steps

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
) -> str:
    manifest = json.loads(path.read_text(encoding="utf-8"))
    if not isinstance(manifest, dict):
        raise ValueError(f"{path}: expected an object keyed by interface name")
    if missing := manifest.keys() - overrides.keys():
        raise ValueError(f"{path}: missing generated modules for {', '.join(sorted(missing))}")
    if extra := overrides.keys() - manifest.keys():
        raise ValueError(f"{path}: unexpected generated modules for {', '.join(sorted(extra))}")

    ids = rust_bindings.interface_name_values(interface_sets.intrinsics)
    members = []
    for name in overrides:
        records = manifest[name].pop("host_members", [])
        if not isinstance(records, list) or not all(
            isinstance(record, str) and re.fullmatch(r"[A-Z0-9_]+_MEMBER", record) for record in records
        ):
            raise ValueError(f"{path}: invalid host members for {name}")
        module = rust_bindings.rust_module_name(context.interfaces[name])
        members.extend(f"        &super::{module}::{record},\n" for record in records)
        expected = {
            "file": f"{name}.rs",
            "source": context.interfaces[name].path.relative_to("LibWeb").as_posix(),
            "id": ids[name],
        }
        if manifest[name] != expected:
            raise ValueError(f"{path}: {name} has {manifest[name]!r}, expected {expected!r}")
    return "".join(members)


SHARED_SECTIONS = {
    "serializable_dispatch",
    "wrapper_classes",
    "interface_objects",
    "definitions",
}


def full_sources(directory: Path, context: GenerationContext) -> tuple[dict[str, str], dict]:
    manifest = json.loads((directory / "manifest.json").read_text(encoding="utf-8"))
    expected = [
        module.interface.name
        for module in context.modules
        if module.interface is not None and rust_types.is_implemented_in_rust(module.interface)
    ]
    selected = manifest.get("modules")
    deferred = manifest.get("deferred")
    if (
        not isinstance(deferred, dict)
        or not all(isinstance(reason, str) and reason.strip() for reason in deferred.values())
        or deferred.keys() - set(expected)
        or selected != [name for name in expected if name not in deferred]
    ):
        raise ValueError("Full generation must account for every Rust interface and namespace in IDL order")
    index = json.loads((directory / "modules" / "manifest.json").read_text(encoding="utf-8"))
    if list(index) != selected:
        raise ValueError("The module index differs from the full output manifest")
    paths = {name: f"shared/{name}.rs" for name in sorted(SHARED_SECTIONS)}
    if manifest.get("shared") != paths:
        raise ValueError("Incomplete or unexpected shared output paths")
    actual = {file.name for file in (directory / "shared").iterdir()}
    if actual != {Path(path).name for path in paths.values()}:
        raise ValueError("Shared directory contents differ from the manifest")
    native = manifest.get("native")
    if not isinstance(native, dict) or not native:
        raise ValueError("Missing native declaration manifest")
    native_paths = {path.relative_to(directory).as_posix() for path in (directory / "native").rglob("*.rs")}
    if native_paths != set(native.values()):
        raise ValueError("Native declaration files differ from the manifest")
    sources = {name: (directory / path).read_text(encoding="utf-8") for name, path in paths.items()}
    for name, source in sources.items():
        if not source.strip():
            raise ValueError(f"No source emitted for {name}")
    if not isinstance(manifest.get("usage"), dict):
        raise ValueError("Missing definition usage")
    return sources, manifest["usage"]


def native_assertions(directory: Optional[Path]) -> str:
    command = ["cargo", "run", "--quiet", "--locked", "-p", "webidl", "--", "assert-native-types"]
    if directory is not None:
        command.extend(["--from", str(directory.resolve())])
    result = subprocess.run(command, cwd=ROOT, capture_output=True, text=True)
    if result.returncode:
        raise ValueError(result.stderr.strip())
    return result.stdout


def check_invalid_bindings(bindings: Path) -> None:
    """Check that the runtime rejects each misuse, including diagnostics inside field macros."""
    fixture = Path(__file__).resolve().parent / "tests/fixtures/invalid_bindings.rs"
    expected = {
        (number, line.split("//~ ")[1])
        for number, line in enumerate(fixture.read_text(encoding="utf-8").splitlines(), 1)
        if "//~ " in line
    }
    with bindings.open("a", encoding="utf-8") as file:
        file.write(f'\n#[path = "{fixture}"] mod invalid_bindings;\n')

    result = subprocess.run(
        [
            "cargo",
            "check",
            "--locked",
            "-p",
            "libweb_bindings_rust",
            "--target-dir",
            ROOT / "Build/webidl-check",
            "--message-format=json",
        ],
        cwd=ROOT,
        env={**os.environ, "LIBWEB_RUST_BINDINGS": str(bindings)},
        capture_output=True,
        text=True,
    )
    for line in result.stdout.splitlines():
        diagnostic = json.loads(line).get("message")
        if not diagnostic or diagnostic["level"] != "error":
            continue
        error = diagnostic["code"]["code"] if diagnostic["code"] else diagnostic["message"]
        for span in diagnostic["spans"]:
            while span:
                if Path(span["file_name"]) == fixture:
                    expected.discard((span["line_start"], error))
                    break
                span = span["expansion"]["span"] if span["expansion"] else None
    if not result.returncode or expected:
        raise ValueError(f"Expected compiler errors in {fixture.name} at {sorted(expected)}\n{result.stderr}")


def check_bindings(
    directory: Optional[Path],
    spec: Optional[Path] = None,
    check_native_types: bool = False,
    full: bool = False,
    write_bindings: Optional[Path] = None,
) -> int:
    context = load_context(ROOT)
    assertions = ""
    if check_native_types:
        assertions = native_assertions(directory if full else None)
    if full:
        if directory is None:
            raise ValueError("Missing full generation directory")
        registry, generated_usage = full_sources(directory, context)
        directory = directory / "modules"
    else:
        registry, generated_usage = {}, None
    if spec is not None:
        audit_steps.check_bindings(spec.read_text(encoding="utf-8"), directory)
        print("Web IDL step comments match the rendered specification.", flush=True)
    overrides = module_overrides(context, directory) if directory is not None else {}
    interface_sets = collect_interface_sets(context.modules)
    if directory is not None:
        manifest = directory / "manifest.json"
        if manifest.exists():
            registry["host_members"] = check_manifest(manifest, context, interface_sets, overrides)
    usage = DefinitionUsage(context)
    rust_bindings.check_rust_bindings(context, usage, interface_sets.intrinsics, overrides, generated_usage, registry)

    build = ROOT / "Build"
    build.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="webidl-", dir=build) as temporary_directory:
        bindings = write_bindings or Path(temporary_directory) / "RustBindings.rs"
        with bindings.open("w", encoding="utf-8") as file:
            write_rust_bindings(file, context, usage, interface_sets, overrides, generated_usage, registry)
            file.write(assertions)

        if names := names_that_are_no_constants(context):
            raise ValueError(f"Rust bindings use non-static constant property keys: {names}")
        rust_types.check_raw_script_value_definitions()

        selected = list(overrides) if len(overrides) <= 8 else [f"{len(overrides)} modules"]
        if check_native_types:
            selected.append("native type checks")
        if registry:
            selected.extend(registry)
        if write_bindings:
            print(f"Wrote {write_bindings} with {len(overrides)} Rust modules", flush=True)
            return 0
        print(f"Checking {', '.join(selected)} against LibWeb", flush=True)
        result = subprocess.run(
            [
                "cargo",
                "build" if full else "check",
                "--locked",
                "-p",
                "libweb_bindings_rust",
                "--target-dir",
                build / "webidl-check",
            ],
            cwd=ROOT,
            env={**os.environ, "LIBWEB_RUST_BINDINGS": str(bindings)},
        )
        if result.returncode == 0 and full and check_native_types:
            check_invalid_bindings(bindings)
        return result.returncode


def check_full_build(
    directory: Optional[Path], spec: Optional[Path], check_native_types: bool, write_bindings: Optional[Path] = None
) -> int:
    if directory is not None:
        return check_bindings(
            directory, spec=spec, check_native_types=check_native_types, full=True, write_bindings=write_bindings
        )
    build = ROOT / "Build"
    build.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="webidl-full-", dir=build) as temp:
        command = ["cargo", "run", "--quiet", "--locked", "-p", "webidl", "--"]
        subprocess.run([*command, "generate", "--output-dir", temp, "--all"], cwd=ROOT, check=True)
        return check_bindings(Path(temp), spec=spec, check_native_types=check_native_types, full=True)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, nargs="?", help="Directory containing generated interface modules")
    parser.add_argument("--full", action="store_true", help="Require all eligible Rust modules and shared definitions")
    parser.add_argument("--write-bindings", type=Path, help="Write the test assembly instead of invoking Cargo")
    parser.add_argument(
        "--check-native-types", action="store_true", help="Check IDL declarations against the handwritten Rust types"
    )
    parser.add_argument("--spec", type=Path, help="Audit step comments using this rendered Web IDL HTML file")
    arguments = parser.parse_args()
    if arguments.write_bindings and not (arguments.full and arguments.directory):
        parser.error("--write-bindings requires --full with a persistent generation directory")
    if not (arguments.directory or arguments.full or arguments.check_native_types):
        parser.error("Provide a module directory, --full or --check-native-types")
    try:
        if arguments.full:
            return check_full_build(
                arguments.directory, arguments.spec, arguments.check_native_types, arguments.write_bindings
            )
        return check_bindings(arguments.directory, arguments.spec, arguments.check_native_types)
    except (OSError, ValueError, subprocess.CalledProcessError, rust_bindings.UnsupportedByRustBindings) as error:
        parser.error(str(error))


if __name__ == "__main__":
    sys.exit(main())
