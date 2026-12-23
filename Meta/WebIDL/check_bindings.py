#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Compile generated interface modules and shared conversions against LibWeb in an isolated Cargo build."""

import argparse
import json
import os
import subprocess
import sys
import tempfile

from dataclasses import asdict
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


def conversion_overrides(usage: DefinitionUsage) -> dict[str, str]:
    directions = {
        "dictionaries": {name: asdict(flags) for name, flags in usage.rust_dictionaries.items()},
        "enumerations": {name: asdict(flags) for name, flags in usage.rust_enumerations.items()},
    }
    result = subprocess.run(
        ["cargo", "run", "--quiet", "--locked", "-p", "webidl", "--example", "conversions"],
        cwd=ROOT,
        input=json.dumps(directions),
        stdout=subprocess.PIPE,
        text=True,
        check=True,
    )
    sources = json.loads(result.stdout)
    expected = directions["dictionaries"].keys() | directions["enumerations"].keys()
    if not isinstance(sources, dict) or sources.keys() != expected:
        raise ValueError("Rust conversion definitions differ from the requested dictionaries and enumerations")
    for name, source in sources.items():
        if not isinstance(source, str) or not source.strip():
            raise ValueError(f"No conversion emitted for {name}")
    return sources


SHARED_SECTIONS = {
    "cpp_interface_names",
    "wrap_for_cpp",
    "wrapper_in_realm",
    "serializable_dispatch",
    "reflected_attributes",
    "event_handler_attributes",
    "wrapper_classes",
    "interface_objects",
    "definitions",
}


def full_sources(directory: Path, context: GenerationContext) -> dict[str, str]:
    manifest = json.loads((directory / "manifest.json").read_text(encoding="utf-8"))
    expected = [
        module.interface.name
        for module in context.modules
        if module.interface is not None and rust_types.is_implemented_in_rust(module.interface)
    ]
    if manifest.get("modules") != expected:
        raise ValueError("Full generation must include every Rust interface and namespace in IDL order")
    index = json.loads((directory / "modules" / "manifest.json").read_text(encoding="utf-8"))
    if list(index) != expected:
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
    return validate_shared_sources(
        {name: (directory / path).read_text(encoding="utf-8") for name, path in paths.items()}
    )


def shared_sources() -> dict[str, str]:
    command = ["cargo", "run", "--quiet", "--locked", "-p", "webidl", "--", "shared"]
    result = subprocess.run(command, cwd=ROOT, check=True, stdout=subprocess.PIPE)
    sources = json.loads(result.stdout)
    return validate_shared_sources(sources)


def native_assertions(directory: Optional[Path]) -> str:
    command = ["cargo", "run", "--quiet", "--locked", "-p", "webidl", "--", "assert-native-types"]
    if directory is not None:
        command.extend(["--from", str(directory.resolve())])
    result = subprocess.run(command, cwd=ROOT, capture_output=True, text=True)
    if result.returncode:
        raise ValueError(result.stderr.strip())
    return result.stdout


def validate_shared_sources(sources: dict[str, str]) -> dict[str, str]:
    if not isinstance(sources, dict) or sources.keys() != SHARED_SECTIONS:
        raise ValueError("Shared Rust definitions differ from the requested set")
    for name, source in sources.items():
        if not isinstance(source, str) or not source.strip():
            raise ValueError(f"No source emitted for {name}")
    return sources


def check_bindings(
    directory: Optional[Path],
    conversions: bool = False,
    spec: Optional[Path] = None,
    shared: bool = False,
    check_native_types: bool = False,
    full: bool = False,
) -> int:
    context = load_context(ROOT)
    assertions = ""
    if check_native_types:
        assertions = native_assertions(directory if full else None)
    if full:
        if directory is None:
            raise ValueError("Missing full generation directory")
        registry = full_sources(directory, context)
        directory = directory / "modules"
    else:
        registry = shared_sources() if shared else {}
    if spec is not None:
        audit_steps.check_bindings(spec.read_text(encoding="utf-8"), directory)
        print("Web IDL step comments match the rendered specification.", flush=True)
    overrides = module_overrides(context, directory) if directory is not None else {}
    interface_sets = collect_interface_sets(context.modules)
    if directory is not None:
        manifest = directory / "manifest.json"
        if manifest.exists():
            check_manifest(manifest, context, interface_sets, overrides)
    usage = DefinitionUsage(context)
    definitions = conversion_overrides(usage) if conversions else {}
    rust_bindings.check_rust_bindings(context, usage, interface_sets.intrinsics, overrides, definitions, registry)

    build = ROOT / "Build"
    build.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="webidl-", dir=build) as temporary_directory:
        bindings = Path(temporary_directory) / "RustBindings.rs"
        with bindings.open("w", encoding="utf-8") as file:
            write_rust_bindings(file, context, usage, interface_sets, overrides, definitions, registry)
            file.write(assertions)

        if names := names_that_are_no_constants(context):
            raise ValueError(f"Rust bindings use non-static constant property keys: {names}")
        rust_types.check_raw_script_value_definitions()

        selected = list(overrides) if len(overrides) <= 8 else [f"{len(overrides)} modules"]
        if check_native_types:
            selected.append("native type checks")
        if registry:
            selected.extend(registry)
        if definitions:
            selected.append(f"{len(definitions)} dictionary and enumeration definitions")
        print(f"Checking {', '.join(selected)} against LibWeb", flush=True)
        return subprocess.run(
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
        ).returncode


def check_available_modules(
    conversions: bool, spec: Optional[Path] = None, shared: bool = False, check_native_types: bool = False
) -> int:
    command = ["cargo", "run", "--quiet", "--locked", "-p", "webidl", "--"]
    result = subprocess.run([*command, "coverage"], cwd=ROOT, check=True, stdout=subprocess.PIPE)
    coverage = json.loads(result.stdout)
    names = [name for name, row in coverage.items() if row["emittable"]]
    if not names:
        raise ValueError("No emittable WebIDL modules")
    print(f"Rust can emit {len(names)} of {len(coverage)} modules. See webidl coverage for exclusions.", flush=True)
    build = ROOT / "Build"
    build.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="webidl-modules-", dir=build) as temp:
        subprocess.run([*command, "generate", "--output-dir", temp, *names], cwd=ROOT, check=True)
        directory = Path(temp)
        manifest = json.loads((directory / "manifest.json").read_text(encoding="utf-8"))
        if list(manifest) != names:
            raise ValueError("The generated manifest does not match the coverage report")
        return check_bindings(directory, conversions, spec, shared, check_native_types)


def check_full_build(directory: Optional[Path], spec: Optional[Path], check_native_types: bool) -> int:
    if directory is not None:
        return check_bindings(directory, spec=spec, check_native_types=check_native_types, full=True)
    build = ROOT / "Build"
    build.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="webidl-full-", dir=build) as temp:
        command = ["cargo", "run", "--quiet", "--locked", "-p", "webidl", "--"]
        subprocess.run([*command, "generate", "--output-dir", temp, "--all"], cwd=ROOT, check=True)
        return check_bindings(Path(temp), spec=spec, check_native_types=check_native_types, full=True)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, nargs="?", help="Directory containing generated interface modules")
    parser.add_argument("--conversions", action="store_true", help="Generate all used dictionary and enum conversions")
    parser.add_argument(
        "--available", action="store_true", help="Compile every module marked emittable by webidl coverage"
    )
    parser.add_argument("--full", action="store_true", help="Require every Rust module and shared definition together")
    parser.add_argument("--shared", action="store_true", help="Compile Rust-generated shared definitions")
    parser.add_argument(
        "--check-native-types", action="store_true", help="Check IDL declarations against the handwritten Rust types"
    )
    parser.add_argument("--spec", type=Path, help="Audit step comments using this rendered Web IDL HTML file")
    arguments = parser.parse_args()
    if arguments.full and (arguments.available or arguments.conversions or arguments.shared):
        parser.error("--full already requires all modules and shared definitions")
    if arguments.shared and arguments.conversions:
        parser.error("--shared already includes dictionary and enumeration conversions")
    if arguments.available and arguments.directory:
        parser.error("--available generates its own temporary modules")

    if not (
        arguments.directory
        or arguments.full
        or arguments.conversions
        or arguments.available
        or arguments.shared
        or arguments.check_native_types
    ):
        parser.error("Provide a module directory, --full, --available, --conversions, --shared or --check-native-types")
    try:
        if arguments.full:
            return check_full_build(arguments.directory, arguments.spec, arguments.check_native_types)
        if arguments.available:
            return check_available_modules(
                arguments.conversions, arguments.spec, arguments.shared, arguments.check_native_types
            )
        return check_bindings(
            arguments.directory, arguments.conversions, arguments.spec, arguments.shared, arguments.check_native_types
        )
    except (OSError, ValueError, subprocess.CalledProcessError, rust_bindings.UnsupportedByRustBindings) as error:
        parser.error(str(error))


if __name__ == "__main__":
    sys.exit(main())
