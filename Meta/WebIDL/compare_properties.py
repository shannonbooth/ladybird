#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Compare the property installations and native dispatch emitted by both generators."""

import argparse
import json
import re
import sys

from io import StringIO
from pathlib import Path
from typing import Optional

from baseline import load_context
from Generators.generate_libweb_bindings import write_rust_bindings
from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.intrinsics import collect_interface_sets
from Generators.libweb_bindings.rust_usage import DefinitionUsage
from Utils.utils import title_case_to_snake_case
from Utils.webidl_parser import Interface
from Utils.webidl_parser import Operation
from Utils.webidl_parser import Parser
from Utils.webidl_parser import SpecialOperation

ROOT = Path(__file__).resolve().parents[2]

# These are the two generators' output conventions. This checker operates on artifacts, outside either compiler.
MODULE = re.compile(r"^pub\(crate\) mod (\w+) \{\n(.*?)^\}", re.MULTILINE | re.DOTALL)
FUNCTION = re.compile(
    r'^    (?:pub\((?:crate|super)\) )?(?:unsafe )?(?:extern "C" )?fn (\w+)\b(.*?)^    \}', re.MULTILINE | re.DOTALL
)
HOST_MEMBER = re.compile(
    r"^    host_member!\(\s*(\w+),\s*(\w+_NATIVE),\s*(\w+),\s*(\w+) (implementation|receiver|inline),"
    r'\s*(Getter|Setter|Operation),\s*Implementation::NAME,\s*("[^"]+"),\s*\|vm, cx, implementation\| \{(.*?)\}\s*\);',
    re.MULTILINE | re.DOTALL,
)
INSTALLERS = {
    "initialize_namespace",
    "initialize_prototype",
    "initialize_constructor",
    "initialize_iterator_prototype",
    "initialize_async_iterator_prototype",
    "define_unforgeable_members",
}
STRING = r'"(?:\\.|[^"\\])*"'
ARITY = re.compile(r"match vm\.argument_count\(\)\.min\((\d+)\) \{\n( +)\d+ =>")
CALL = re.compile(
    r"\b(?:Implementation::(?:r#)?\w+|this_implementation|event_handler_attribute|set_event_handler_attribute"
    r"|(?:create_default_async_iterator|implementation_of)::<Implementation>|receiver_of|Receiver::from_wrapper"
    r"|crate::[\w:]+::(?:r#)?\w+(?=\(\s*<[\w:]+ as (?:interface::)?Inherits<)|is_supported_property_name)\("
)


def baseline_source(context: GenerationContext) -> str:
    output = StringIO()
    write_rust_bindings(output, context, DefinitionUsage(context), collect_interface_sets(context.modules))
    return output.getvalue()


class NamedSpecial(Operation):
    pass


class PropertyOrderParser(Parser):
    """Keep regular operations declared by a named special in source order for the comparison."""

    def parse_interface_body(self, interface: Interface) -> None:
        self.interface = interface
        super().parse_interface_body(interface)

    def parse_special_operation(self, keyword: str, extended_attributes: dict[str, str]) -> SpecialOperation:
        operation = super().parse_special_operation(keyword, extended_attributes)
        if operation.name:
            self.interface.regular_operations.append(
                NamedSpecial(operation.name, operation.return_type, operation.parameters, operation.extended_attributes)
            )
        return operation


def property_order(interface: Interface) -> dict[str, list[str]]:
    """Extract the expected order, removing the comparison markers before invoking the Python generator."""
    order = {}
    # https://webidl.spec.whatwg.org/#dfn-regular-operation
    operations = interface.regular_operations
    if any(isinstance(op, NamedSpecial) for op in operations):
        interface.regular_operations = [op for op in operations if not isinstance(op, NamedSpecial)]
        names = [
            op.name
            for op in operations
            if "LegacyUnforgeable" not in op.extended_attributes and "FIXME" not in op.extended_attributes
        ]
        names.extend(op.name for op in operations if "FIXME" in op.extended_attributes and op.name not in names)
        if interface.stringifier and "LegacyUnforgeable" not in interface.stringifier.extended_attributes:
            names.append("toString")
        order["initialize_prototype"] = names

    # https://webidl.spec.whatwg.org/#create-an-interface-object
    names = [op.name for op in operations if "LegacyUnforgeable" in op.extended_attributes]
    if names:
        names.extend(
            attr.name for attr in interface.regular_attributes if "LegacyUnforgeable" in attr.extended_attributes
        )
        if interface.stringifier and "LegacyUnforgeable" in interface.stringifier.extended_attributes:
            names.append("toString")
        order["define_unforgeable_members"] = names
    return order


def ordered_registrations(source: str, identifiers: list[str]) -> str:
    """Reorder only the Python baseline. The Rust output must match every call in the specified order."""
    calls = list(
        re.finditer(
            r"define_(?:(?:operation|unforgeable_operation|unforgeable_attribute)\(vm,realm,prototype,(?:INTERFACE_NAME,)?"
            r'|unimplemented_property\(vm,prototype,)"(\w+)"(?:,[^;]*)?\);',
            source,
        )
    )
    calls = [
        call for call in calls if not call[0].startswith("define_unimplemented_property") or call[1] in identifiers
    ]
    by_name = {call[1]: call[0] for call in calls}
    block = "".join(by_name.values())
    if len(by_name) != len(calls) or by_name.keys() != set(identifiers) or block not in source:
        raise ValueError("unrecognized Python registrations")
    ordered = "".join(by_name[name] for name in dict.fromkeys(identifiers))
    return source.replace(block, ordered, 1)


def modules(source: str) -> dict[str, str]:
    result = {}
    for name, body in MODULE.findall(source):
        if "pub(crate) fn initialize_" not in body:
            continue
        if name in result:
            raise ValueError(f"duplicate module {name}")
        result[name] = re.sub(STRING + r"|//[^\n]*", lambda m: "" if m[0].startswith("//") else m[0], body)
    if not result:
        raise ValueError("no generated bindings modules found")
    return result


def normalized(source: str) -> str:
    def replace(match: re.Match[str]) -> str:
        if match[0].startswith('"'):
            return match[0]
        if match[0].startswith("unreachable!"):
            return "unreachable!()"
        return ""

    return re.sub(
        STRING
        + r'|unreachable!\("[^"\n]*"\)'
        + r"|\b(?:crate::bindings::)?(?:interface|iterable|async_iterable|intrinsics|reflection|global_object)::"
        + r"|\b(?:libjs_rust::api|core::ffi)::"
        + r"|,(?=\s*[)}>\]])|\s+",
        replace,
        source,
    )


def descriptor(source: str, implementation: str, subclasses: str) -> str:
    field = re.search(r"let field = Implementation::(\w+);", source)
    kinds = re.search(r"matches!\(field.kind, ([^)]*)\)", source)
    if not field or not kinds or "rust_direct_getter::<Implementation>" not in source:
        raise ValueError(f"unrecognized direct getter for {implementation}")
    shared_layout = "SUBCLASSES_SHARE_LAYOUT" in source
    if shared_layout:
        source = subclasses
    parents = []
    for child, parent in re.findall(r"<([\w:]+) as Inherits<([\w:]+)>>::PARENT_IS_AT_START", source):
        parent = implementation if parent == "Implementation" else parent
        parents.append((child.split("::")[-1], parent.split("::")[-1]))
    if shared_layout:
        offsets = re.findall(
            r"&&\s*Wrapped::<(\w+)>::IMPLEMENTATION_OFFSET_IN_CELL\s*==\s*Wrapped::<Implementation>::IMPLEMENTATION_OFFSET_IN_CELL",
            source,
        )
        if offsets != [child for child, _ in parents]:
            raise ValueError(f"unrecognized direct getter offsets for {implementation}")
    expected_checks = len(parents) * (2 if shared_layout else 1)
    if parents and (source.count("&&") != expected_checks - 1 or "||" in source.split("PARENT_IS_AT_START", 1)[1]):
        raise ValueError(f"unrecognized direct getter conditions for {implementation}")
    if not parents and not re.search(r",\s*false\)", source):
        raise ValueError(f"unrecognized direct getter layout for {implementation}")
    return f"DirectGetter({field[1]}, {kinds[1]}, {parents})"


def property_condition(guard: str) -> str:
    check = {
        "Condition::Window": "realm_is_window(realm)",
        "Condition::SecureContext": "realm_is_secure_context(realm)",
        "Condition::WindowOrWorker": "window_or_worker_global_scope_from_global_object(realm.global_object()).is_some()",
        "Condition::DedicatedWorker": "is_dedicated_worker_global_scope(realm.global_object())",
    }.get(guard)
    if match := re.fullmatch(r"Condition::CompatibilityMode\((\w+::\w+)\)", guard):
        check = f"navigator_compatibility_mode_is({match[1]})"
    if match := re.fullmatch(r'Condition::Experimental\(("[^"]+")\)', guard):
        check = f"realm_exposes_experimental_member(realm,{match[1]})"
    if not check:
        raise ValueError(f"unrecognized property condition {guard}")
    return check


def expand_property_tables(source: str) -> str:
    """Compare each table entry in place against its Python installation."""

    def expand(table: re.Match[str]) -> str:
        target, entries = table.groups()
        result = []
        while entries:
            entry = re.match(
                r'Property::(attribute|operation)\(("[^"]+",(?:[\w:]+!\(\w+\)|\w+_NATIVE|None),(?:web_native!\(\w+\)|\w+_NATIVE|None|\d+))\)'
                r"(?:\.when\(&\[(.*?)\]\))?(?:,|$)",
                entries,
            )
            if not entry:
                raise ValueError(f"unrecognized property table entry {entries[:100]}")
            kind, arguments, guards = entry.groups()
            call = f"define_{kind}(vm,realm,{target},{arguments});"
            if guards:
                checks = [property_condition(guard) for guard in guards.split(",")]
                call = f"if{'&&'.join(checks)}{{{call}}}"
            result.append(call)
            entries = entries[entry.end() :]
        return "".join(result)

    source = re.sub(
        r'(Condition::\w+(?:\((?:[\w:]+|"[^"]+")\))?)\.is_satisfied\(realm\)',
        lambda match: property_condition(match[1]),
        source,
    )
    return re.sub(r"Property::define\(vm,realm,(\w+),const\{&\[(.*?)\]\}\);", expand, source)


def installations(body: str, functions: dict[str, str], implementation: str) -> dict[str, str]:
    # The old generator places a lazy static inline. The new one hoists it and shares the subclass layout check.
    descriptors = {}
    subclasses = re.search(r"const SUBCLASSES_SHARE_LAYOUT: bool = \{(.*?)\n    \};", body, re.DOTALL)
    for match in re.finditer(r"static (\w+_DIRECT_GETTER): .*?\n +\}\);", body, re.DOTALL):
        descriptors[match[1]] = descriptor(match[0], implementation, subclasses[1] if subclasses else "")
    result = {}
    for name in INSTALLERS & functions.keys():
        source = functions[name]
        source = re.sub(
            r"\{ static GETTER: .*?&\*GETTER \}",
            lambda m: descriptor(m[0], implementation, ""),
            source,
            flags=re.DOTALL,
        )
        source = re.sub(r"&\*(\w+_DIRECT_GETTER)\b", lambda m: descriptors[m[1]], source)
        # rustfmt wraps long getter tuples in a block.
        result[name] = re.sub(
            r"\|\|\{(\((?:web_native!|\w+_NATIVE)[^{}]+\))\}", r"||\1", expand_property_tables(normalized(source))
        )
    constants = re.search(r"static CONSTANTS: .*?\]\s*=\s*\[.*?\];", body, re.DOTALL)
    if constants:
        result["constants"] = normalized(constants[0])
    return result


def calls(body: str) -> set[str]:
    result = set()
    for match in CALL.finditer(body):
        depth = 1
        for token in re.finditer(STRING + r"|[()]", body[match.end() :]):
            if token[0] == "(":
                depth += 1
            if token[0] == ")":
                depth -= 1
            if depth == 0:
                call = normalized(body[match.start() : match.end() + token.end()])
                call = call.replace("Implementation::this_implementation(", "this_implementation(")
                call = call.replace("Receiver::from_wrapper(", "receiver_of(")
                call = call.replace("&idl_object,cx", "&implementation,cx")
                if call.startswith("set_event_handler_attribute("):
                    call = call.replace(",value)", ",v)")
                if "_indexed_property(" in call:
                    call = call.replace(",index,value)", ",index,idl_value)")
                result.add(call)
                break
        else:
            raise ValueError(f"unterminated call {match[0]}")
    return result


def dispatch(name: str, functions: dict[str, str]) -> str:
    body = functions[name]
    # Each descriptor alias passes its own IDL name to the shared security check.
    if alias := re.fullmatch(r"\s*(shared_\w+_(?:getter|setter))\(\s*vm,\s*(" + STRING + r"),?\s*\)\s*", body):
        body = re.sub(r"\bidentifier\b", lambda _: alias[2], functions[alias[1]])
    # Python moves the overload arms into separate helpers. Expand them before comparing each arity.
    for pattern in (r"\b(\w+_overload_resolution)\(vm\)", r"\b(\w+_steps)\(vm(?:, new_target)?(?:, method)?\)"):
        body = re.sub(pattern, lambda m: functions.get(m[1], m[0]), body)
    targets = calls(body)
    if not targets:
        raise ValueError(f"unrecognized dispatch in {name}")
    if "reject_on_exception(vm, steps())" in body:
        targets.add("create_rejected_promise")
    for helper in ("with_custom_element_reactions", "create_rejected_promise", "create_promise"):
        if re.search(r"\b" + helper + r"\(", body):
            targets.add(helper)
    arity = ARITY.search(body)
    if arity:
        arms = re.split(r"^" + arity[2] + r"(\d+|_) =>", body[arity.start() :], flags=re.MULTILINE)
        dispatch_by_count = {}
        for count, arm in zip(arms[1::2], arms[2::2]):
            dispatch_by_count[count] = sorted(call for call in calls(arm) if call.startswith("Implementation::"))
        targets.add(f"min({arity[1]}): {dispatch_by_count}")
    return str(sorted(targets))


def fingerprint(body: str) -> dict[str, str]:
    functions = {}
    for name, definition in FUNCTION.findall(body):
        if name in functions:
            raise ValueError(f"duplicate function {name}")
        functions[name] = definition.split("{", 1)[1]
    implementation = re.search(r"use ([\w:]+) as Implementation;", body)
    if not implementation:
        raise ValueError("missing implementation import")
    result = installations(body, functions, implementation[1])
    if not result:
        raise ValueError("missing property initializers")
    result["implementation"] = implementation[1]
    interface_id = re.search(r"pub\(crate\) const INTERFACE_NAME: u16 = (\d+);", body)
    if interface_id:
        result["interface ID"] = interface_id[1]

    entries = HOST_MEMBER.findall(body)
    if len(entries) != body.count("host_member!("):
        raise ValueError("unrecognized host entry")
    for record, native, entry, wrapper, receiver, kind, identifier, steps in entries:
        # The Rust generator emits the steps as a function. Python puts them in the entry.
        if callback := re.fullmatch(r"\s*(\w+)\(vm, implementation, cx\)\s*", steps):
            steps = functions[callback[1]]
        functions[native] = steps.replace(f"<{implementation[1]} as Inherits", "<Implementation as Inherits")
        # Both forms of inherited dispatch are checked against the complete class list below.
        projection = "exact" if receiver == "implementation" else "inherited"
        result[f"host {native}"] = str((record, entry, wrapper, projection, kind, identifier))
    callbacks = {name for name in functions if name.startswith("web_rust_")}
    if constructor := re.search(r"\bweb_constructor!\((\w+)\);", body):
        result["interface_object_construct_steps"] = constructor[1]
        callbacks.add(constructor[1])
    for installer in INSTALLERS & functions.keys():
        callbacks.update(re.findall(r"web_native!\((\w+)\)", functions[installer]))
        callbacks.update(re.findall(r"\b\w+_NATIVE\b", functions[installer]))
    for callback in callbacks:
        if callback not in functions:
            raise ValueError(f"missing native function {callback}")
        result[f"dispatch {callback}"] = dispatch(callback, functions)
    # Rust inherits the leaf receiver check or specializes the check in an inherent implementation.
    receiver = re.search(r"^        fn this_implementation\b[^{]+\{(.*?)^        \}", body, re.MULTILINE | re.DOTALL)
    if receiver:
        functions["this_implementation"] = receiver[1]
    if "use interface::ExactReceiver;" in body:
        functions["this_implementation"] = (
            "let (object, realm) = this_object(vm, Implementation::wrapper_class(), Implementation::NAME, identifier, check_type)?;"
            "Ok((implementation_of(object), CallContext::new(vm, realm)))"
        )
    projections = re.findall(r"InlineClass::<([\w:]+)>::new\(\)((?:\s*\.parent::<[\w:]+>\(\))+)", normalized(body))
    if projections:
        result["projections"] = str([(child, re.findall(r"parent::<([\w:]+)>", chain)) for child, chain in projections])
    if "Receiver::<Implementation>::this_implementation(" in body:
        result["receiver_of"] = str(sorted([implementation[1], *(child for child, _ in projections)]))
    if "type Receiver = interface::Receiver<Implementation>;" in body:
        layout = re.search(r"const SUBCLASSES_SHARE_LAYOUT: bool = \{(.*?)\n    \};", body, re.DOTALL)
        if not layout or "const _: () = assert!(SUBCLASSES_SHARE_LAYOUT);" not in body:
            raise ValueError("unchecked inherited receiver")
        # Compare the classes checked at compile time with the Python generator's chain of downcasts.
        children = re.findall(r"use (crate::(?!bindings::interface::Inherits;)[\w:]+);", layout[1])
        checked = re.findall(r"<(\w+) as Inherits<\w+>>::PARENT_IS_AT_START", layout[1])
        if not checked or sorted(checked) != sorted(path.split("::")[-1] for path in children):
            raise ValueError("missing inherited receiver checks")
        result["receiver_of"] = str(sorted([implementation[1], *children]))
    if "receiver_of" in functions:
        classes = re.findall(r"implementation_if::<([\w:]+)>\(object\)", normalized(functions["receiver_of"]))
        if not classes or classes[0] != "Implementation":
            raise ValueError("missing base receiver")
        result["receiver_of"] = str(sorted([implementation[1], *classes[1:]]))
    for name in ("cross_origin_function", "this_implementation"):
        if name == "this_implementation" and not re.search(
            r"(?<![\w:])(?:Implementation::)?this_implementation\(\s*vm,", body
        ):
            continue
        if name in functions:
            source = normalized(functions[name])
            source = source.replace("Receiver::<Implementation>::", "Receiver::")
            if source == "Receiver::this_implementation(vm,identifier,check_type)":
                source = (
                    "let(object,realm)=this_object(vm,Implementation::wrapper_class(),Implementation::NAME,identifier,check_type)?;"
                    "Ok((receiver_of(object),CallContext::new(vm,realm)))"
                )
            result[name] = source
    return result


def differences(expected: dict[str, str], actual: dict[str, str]) -> list[str]:
    errors = []
    for key in sorted(expected.keys() | actual.keys()):
        left = expected.get(key, "<missing>")
        right = actual.get(key, "<missing>")
        if left == right:
            continue
        prefix = next((i for i, (a, b) in enumerate(zip(left, right)) if a != b), min(len(left), len(right)))
        region = slice(max(0, prefix - 48), prefix + 80)
        errors.append(f"{key}\n  Python: {left[region]}\n  Rust:   {right[region]}")
    return errors


def compare(directory: Path, baseline: Optional[Path] = None) -> int:
    context = load_context(ROOT, PropertyOrderParser)
    order = {
        title_case_to_snake_case(name): property_order(interface) for name, interface in context.interfaces.items()
    }
    expected = modules(baseline.read_text(encoding="utf-8") if baseline else baseline_source(context))
    if (directory / "modules").is_dir():
        manifest = json.loads((directory / "manifest.json").read_text(encoding="utf-8"))
        selected = {title_case_to_snake_case(name) for name in manifest["modules"]}
        deferred = {title_case_to_snake_case(name) for name in manifest["deferred"]}
        if selected & deferred or selected | deferred != expected.keys():
            raise ValueError("Selected and deferred interfaces do not match the baseline")
        expected = {name: expected[name] for name in selected}
        directory = directory / "modules"
    actual = modules("\n".join(path.read_text(encoding="utf-8") for path in sorted(directory.glob("*.rs"))))
    failures = 0
    for name in sorted(expected.keys() | actual.keys()):
        if name not in actual or name not in expected:
            print(f"{name}: {'missing' if name not in actual else 'unexpected'} module", file=sys.stderr)
            failures += 1
            continue
        try:
            reference = fingerprint(expected[name])
            for installer, identifiers in order.get(name, {}).items():
                reference[installer] = ordered_registrations(reference[installer], identifiers)
            errors = differences(reference, fingerprint(actual[name]))
        except (ValueError, KeyError) as error:
            raise ValueError(f"{name}: {error}") from error
        for difference in errors:
            print(f"{name}::{difference}", file=sys.stderr)
            failures += 1
    print(f"Compared {len(expected)} modules, found {failures} differences.")
    return int(failures != 0)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="Directory containing all generated Rust binding modules")
    parser.add_argument("--baseline", type=Path, help="Use an existing Python-generated RustBindings.rs")
    args = parser.parse_args()
    try:
        return compare(args.directory, args.baseline)
    except (OSError, ValueError, KeyError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    sys.exit(main())
