#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

"""Print numbered steps from a rendered specification and audit Rust comments against them."""

import argparse
import difflib
import re
import sys

from html.parser import HTMLParser
from pathlib import Path
from typing import Iterator
from typing import Optional
from xml.etree.ElementTree import Element
from xml.etree.ElementTree import TreeBuilder


class Algorithm(HTMLParser):
    VOID_ELEMENTS = {
        "area",
        "base",
        "br",
        "col",
        "embed",
        "hr",
        "img",
        "input",
        "link",
        "meta",
        "source",
        "track",
        "wbr",
    }

    def __init__(self, anchor: str):
        super().__init__()
        self.anchor = anchor
        self.found = False
        self.depth = 0
        self.ignored = 0
        self.tree = TreeBuilder()
        self.steps: Optional[Element] = None

    def handle_starttag(self, tag: str, attrs: list[tuple[str, Optional[str]]]) -> None:
        if self.steps is not None:
            return

        attributes = {name: value or "" for name, value in attrs}
        if not self.found:
            if attributes.get("id") != self.anchor:
                return
            self.found = True
        elif not self.depth and re.fullmatch(r"h[1-6]", tag):
            raise ValueError(f"No ordered list in the section containing #{self.anchor}")

        if tag in self.VOID_ELEMENTS:
            if tag == "br":
                self.handle_data(" ")
            return

        classes = set(attributes.get("class", "").split())
        if (
            self.ignored
            or classes.intersection(
                {"self-link", "dfn-panel", "example", "issue", "XXX", "mdn-anno", "wpt-tests-block"}
            )
            or "hidden" in attributes
            or attributes.get("aria-hidden") == "true"
            or tag in {"script", "style", "aside", "button"}
        ):
            self.ignored += 1
            return

        if tag == "ol":
            self.depth += 1
        if self.depth:
            self.tree.start(tag, attributes)

    def handle_endtag(self, tag: str) -> None:
        if tag in self.VOID_ELEMENTS:
            return
        if self.ignored:
            self.ignored -= 1
        elif self.depth:
            self.tree.end(tag)
            if tag == "ol":
                self.depth -= 1
                if not self.depth:
                    self.steps = self.tree.close()

    def handle_data(self, data: str) -> None:
        if self.depth and not self.ignored:
            self.tree.data(data)


def normalize(text: str) -> str:
    return " ".join(text.split())


def numbered_steps(ordered_list: Element, depth: int = 0) -> Iterator[str]:
    number = int(ordered_list.get("start", "1"))
    style = ordered_list.get("type", "1")
    if style not in ("1", "a", "A"):
        raise ValueError(f"Unsupported list numbering style {style!r}")

    for item in ordered_list.findall("li"):
        number = int(item.get("value", str(number)))
        marker = str(number) if style == "1" else chr(ord(style) + number - 1)
        number += 1
        text = item.text or ""
        children = []
        for index, child in enumerate(item):
            if (
                child.tag == "ol"
                or "note" in child.get("class", "").split()
                or (child.tag == "p" and index > 0 and item[index - 1].tag == "ol")
            ):
                children.append(child)
            elif child.tag == "dl" and child.find("dd/ol") is not None:
                children.extend(child.findall("dd/ol"))
            elif child.tag in ("dl", "table") or (
                child.tag == "p" and index > 0 and index + 1 < len(item) and item[index + 1].tag in ("dl", "table")
            ):
                # Captions, tables and unnumbered cases need separate review.
                continue
            elif child.tag == "ul":
                text += " " + " ".join("".join(entry.itertext()) for entry in child.findall("li")) + " "
            else:
                text += (" " if child.tag == "p" else "") + "".join(child.itertext())
            text += child.tail or ""

        if not normalize(text):
            raise ValueError(f"No step text for item {marker}")
        indent = "    " * depth
        yield f"{indent}{marker}. {normalize(text)}"
        for child in children:
            if child.tag == "ol":
                yield from numbered_steps(child, depth + 1)
            elif child.tag == "p" and "note" not in child.get("class", "").split():
                yield indent + normalize("".join(child.itertext()))
            else:
                note = normalize("".join(child.itertext()))
                yield indent + (note if note.startswith("Note:") else "Note: " + note)


def extract_steps(html: str, anchor: str) -> list[str]:
    algorithm = Algorithm(anchor)
    algorithm.feed(html)
    algorithm.close()
    if algorithm.steps is None or algorithm.steps.find("li") is None:
        raise ValueError(f"No ordered list found for #{anchor}")
    return list(numbered_steps(algorithm.steps))


def comment_blocks(source: str, anchor: str) -> Iterator[tuple[int, list[str], str]]:
    link = re.compile(r"(\s*)// https?://[^\s#]+#" + re.escape(anchor))
    lines = source.splitlines()
    end_of_function = 0
    for line_number, header in enumerate(lines, start=1):
        # A template inside the implementing function can repeat its header and interpolate the entire body.
        # Audit the template with the enclosing function and check the rendered instance separately.
        if line_number <= end_of_function:
            continue
        match = link.fullmatch(header)
        if not match:
            continue
        indent = match[1]
        comments = []
        columns = []
        code = []
        for index, line in enumerate(lines[line_number:], start=line_number + 1):
            if line == indent + "}" or line.startswith(indent + "// https://"):
                end_of_function = index - 1
                break
            comment = line.lstrip()
            if not comment.startswith("//"):
                code.append(comment)
                continue
            text = comment.removeprefix("//").removeprefix(" ").removeprefix("FIXME: ")
            if re.match(r"(?:(?:[0-9]+|[a-zA-Z])\.|Note:|And then,|method is not undefined,)\s", text.lstrip()):
                nesting = text[: len(text) - len(text.lstrip())]
                columns.append(len(line) - len(comment))
                comments.append(nesting + normalize(text))
            elif comments and text.startswith(" "):
                comments[-1] += " " + normalize(text)
        # Handwritten Rust can express nesting in the code instead of the comment text.
        if comments and not any(step.startswith(" ") for step in comments):
            outer = min(columns)
            comments = [" " * (column - outer) + step for column, step in zip(columns, comments)]
        yield line_number, comments, " ".join(code)


def step_sections(steps: list[str]) -> dict[str, list[str]]:
    """Index the rendered list by step number, including each step's nested list."""
    sections: dict[str, list[str]] = {}
    path: list[str] = []
    for line in steps:
        depth = (len(line) - len(line.lstrip())) // 4
        text = normalize(line)
        number = re.match(r"(\d+|[a-zA-Z])\. ", text)
        if number:
            path[depth:] = [number[1]]
        elif text.startswith("And then,"):
            # The exception continuation starts a second list numbered from one.
            path = ["exception"]
        for level in range(1, len(path) + 1):
            sections.setdefault(".".join(path[:level]), []).append(line)
    return sections


def specialized_steps(anchor: str, steps: list[str], code: str) -> list[str]:
    """Select the steps of the emitted function from the code, independently of its comments."""
    sections = step_sections(steps)

    def span(parent: str, first: int, last: int) -> list[str]:
        prefix = parent + "." if parent else ""
        return [text for number in range(first, last + 1) for text in sections[prefix + str(number)]]

    if anchor == "create-an-interface-object":
        if "fn initialize_constructor(" in code:
            return span("", 6, 16)
        # Each constructor arm creates and initializes its own object.
        count = max(1, code.count("prototype_from_new_target("))
        return span("1", 1, 7) + span("1", 8, 9) * count + span("1", 10, 13)

    if anchor == "dfn-create-operation-function":
        # The receiver and argument conversions are shared. Each arm runs the full method steps.
        calls = max(1, len(re.findall(r"\bImplementation::(?!this_implementation\b)(?:r#)?\w+\s*\(", code)))
        body = sections["2.1"]
        split = body.index(sections["2.1.6"][0])
        return body[:split] + body[split:] * calls + sections["exception"]

    if anchor == "dfn-attribute-getter":
        receiver = "1.1.2"
        result = [sections["1.1"][0], sections["1.1.1"][0], sections[receiver][0]]
        if "this_implementation(" in code or "::backing_array(" in code or "implementation: " in code:
            result += span(receiver, 1, 2)
            result.append(sections[receiver + ".3"][0])
            lenient = "perform_a_security_check(" in code
            result += sections[receiver + (".3.1" if lenient else ".3.2")]
            result += sections[receiver + ".4"]
            if "::backing_array(" in code:
                return result + sections["exception"]
            result += sections[receiver + ".5"]
        return result + span("1.1", 3, 4) + sections["exception"]

    if anchor == "dfn-attribute-setter":
        result = span("4", 1, 4) + [sections["4.5"][0]] + span("4.5", 1, 4)
        if "create_data_property_or_throw(" in code:
            return result + sections["4.5.5"]
        if "if !valid_this" in code:
            result += sections["4.5.6"]
        if "let _v =" in code:
            return result + sections["4.5.7"]
        if "let forward_id =" in code:
            return result + sections["4.5.8"][1:]
        if "::backing_array(" in code:
            return result + span("4.5", 9, 10)
        return result + sections["4.5.9"] + [sections["4.5.10"][0]] + span("4", 6, 8)

    if anchor == "default-tojson-steps":
        attributes = code.count("set_dictionary_member(")
        return sections["4"] + sections["5"][1:] * attributes + sections["6"]

    if anchor == "LegacyPlatformObjectGetOwnProperty":
        return span("2.1" if "_named_item_value(" in code else "1.2", 1, 6)

    if anchor == "define-the-asynchronous-iteration-methods":
        if "fn async_entries_function(" in code:
            return sections["3.1"][1:]
        if "fn async_keys_function(" in code:
            return sections["4.1"][1:]
        return sections["5.1"][1:]

    return steps


def check_comments(
    paths: list[Path],
    anchor: str,
    steps: list[str],
    specialized: bool = False,
) -> bool:
    valid = True
    for index, path in enumerate(paths):
        blocks = list(comment_blocks(path.read_text(encoding="utf-8"), anchor))
        if not blocks:
            print(f"{path}: missing spec link for #{anchor}", file=sys.stderr)
            valid = False
        for line, comments, code in blocks:
            expected = steps
            if specialized and index != 0:
                try:
                    expected = specialized_steps(anchor, steps, code)
                except KeyError as error:
                    print(f"{path}:{line}: #{anchor} has no step {error.args[0]}", file=sys.stderr)
                    valid = False
                    continue
            if comments == expected:
                continue
            diff = difflib.unified_diff(expected, comments, f"#{anchor}", f"{path}:{line}", lineterm="")
            print(*diff, sep="\n", file=sys.stderr)
            valid = False
    return valid


def check_bindings(html: str, directory: Optional[Path]) -> None:
    source = Path(__file__).resolve().parent / "src"
    runtime = source.parents[2] / "Libraries/LibWeb/Bindings/Rust/src"
    conversions = runtime / "bindings/conversions.rs"
    async_sequence = runtime / "bindings/async_sequence.rs"
    observable_array = runtime / "webidl/observable_array.rs"
    platform_object = runtime / "bindings/platform_object.rs"
    algorithms: dict[str, Path] = {
        "js-observable-array-defineProperty": observable_array,
        "js-observable-array-deleteProperty": observable_array,
        "js-observable-array-preventExtensions": observable_array,
        "js-observable-array-set": observable_array,
        "observable-array-exotic-object-set-the-indexed-value": observable_array,
        "observable-array-exotic-object-set-the-length": observable_array,
        "named-properties-object-getownproperty": platform_object,
        "named-properties-object-defineownproperty": platform_object,
        "named-properties-object-delete": platform_object,
        "named-properties-object-preventextensions": platform_object,
        "named-properties-object-setprototypeof": platform_object,
        "js-to-async-iterable": async_sequence,
        "async-sequence-to-js": async_sequence,
        "async-sequence-open": async_sequence,
        "async-iterator-get-next-value": async_sequence,
        "async-iterator-close": async_sequence,
        "record-to-js": conversions,
        "js-frozen-array": conversions,
        "create-frozen-array-from-iterable": conversions,
        "dfn-create-frozen-array": conversions,
        "js-to-byte": conversions,
        "js-to-bigint": conversions,
        "bigint-to-js": conversions,
        "js-to-callback-interface": runtime / "bindings/callback.rs",
        "js-to-nullable": conversions,
        "nullable-to-js": conversions,
        "create-an-inheritance-stack": source / "resolve.rs",
        "dfn-exposure-set": source / "emit/registry/exposures.rs",
        "qualified-name": source / "resolve.rs",
        "collect-attribute-values": source / "emit/interface/json.rs",
        "collect-attribute-values-of-an-inheritance-stack": source / "emit/interface/json.rs",
        "default-tojson-steps": source / "emit/interface/json.rs",
        "compute-the-effective-overload-set": source / "overloads.rs",
        "dfn-distinguishable": source / "overloads.rs",
        "dfn-overload-resolution-algorithm": source / "emit/overload.rs",
        "js-to-dictionary": source / "emit/declarations/dictionaries.rs",
        "dictionary-to-js": source / "emit/declarations/dictionary_to_js.rs",
        "js-to-enumeration": source / "emit/declarations/enumerations.rs",
        "js-to-interface": source / "emit/declarations/polymorphic.rs",
        "js-to-bigint-or-numeric": source / "emit/declarations/union_from_js.rs",
        "js-to-union": source / "emit/declarations/union_from_js.rs",
        "js-stringifier": source / "emit/collections.rs",
        "define-the-attributes": source / "emit/interface/properties.rs",
        "define-the-operations": source / "emit/interface/properties.rs",
        "define-the-iteration-methods": source / "emit/collections/iterable.rs",
        "define-the-asynchronous-iteration-methods": source / "emit/collections/async_iterable.rs",
        "converting-arguments-for-an-asynchronous-iterator-method": source / "emit/collections/async_iterable.rs",
        "LegacyPlatformObjectGetOwnProperty": source / "emit/collections/legacy.rs",
        "invoke-indexed-setter": source / "emit/collections/legacy.rs",
        "invoke-named-setter": source / "emit/collections/legacy.rs",
        "legacy-platform-object-delete": source / "emit/collections/legacy.rs",
        "dfn-attribute-getter": source / "emit/member.rs",
        "dfn-attribute-setter": source / "emit/member.rs",
        "dfn-create-operation-function": source / "emit/member.rs",
        "create-a-named-properties-object": source / "emit/interface/objects.rs",
        "internally-create-a-new-object-implementing-the-interface": source / "emit/interface/objects.rs",
        "create-an-interface-prototype-object": source / "emit/interface/objects.rs",
        "create-an-interface-object": source / "emit/interface/objects.rs",
        "create-a-namespace-object": source / "emit/interface/objects.rs",
    }
    modules: dict[str, list[Path]] = {anchor: [] for anchor in algorithms}
    if directory is not None:
        for path in sorted(directory.glob("*.rs")):
            anchors = set(
                re.findall(r"// https://webidl\.spec\.whatwg\.org/#([\w-]+)", path.read_text(encoding="utf-8"))
            )
            if "create-a-namespace-object" not in anchors and not {
                "create-an-interface-prototype-object",
                "create-an-interface-object",
            }.issubset(anchors):
                raise ValueError(f"{path}: missing interface or namespace algorithm links")
            for anchor in anchors & algorithms.keys():
                modules[anchor].append(path)

    for anchor, filename in algorithms.items():
        steps = extract_steps(html, anchor)
        paths = [filename, *modules[anchor]]
        if not check_comments(paths, anchor, steps, specialized=bool(modules[anchor])):
            raise ValueError(f"Web IDL step comments differ for #{anchor}")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("html", type=Path, help="Local copy of the rendered specification")
    parser.add_argument("anchor", help="Algorithm anchor, e.g. compute-the-effective-overload-set")
    parser.add_argument("--check", type=Path, nargs="+", help="Rust source files or generated fixtures")
    parser.add_argument(
        "--specialized",
        action="store_true",
        help="Check the first file as a complete implementation and the rest as generated specializations",
    )
    args = parser.parse_args()
    anchor = args.anchor.removeprefix("#")
    try:
        html = args.html.read_text(encoding="utf-8")
        steps = extract_steps(html, anchor)
        if args.check:
            return 0 if check_comments(args.check, anchor, steps, args.specialized) else 1
        print(*steps, sep="\n")
        return 0
    except (OSError, ValueError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    sys.exit(main())
