#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import io
import sys
import unittest

from contextlib import redirect_stderr
from pathlib import Path
from tempfile import TemporaryDirectory

sys.path.append(str(Path(__file__).resolve().parents[1]))

import audit_steps

HTML = """
<p>To <dfn id="operation">do something</dfn>:</p>
<div class="example"><ol><li>Ignore.</li></ol></div>
<ol>
  <li><p>Let <var>x</var> be <a href="#value">« »</a>.<a class="self-link">¶</a></p>
      <p class="note"><span class="marker">Note:</span> An empty list.</p></li>
  <li><p>While <var>i</var> ≥ 0:</p>
    <ol start="3">
      <li><p>Set i to i − 1.</p></li>
      <li value="5">If x is <em>true</em>, then:</li>
    </ol>
    <ol type="a"><li>Return “a&amp;b”.</li></ol>
  </li>
  <li>Return <code>x</code>.</li>
</ol>
<ol><li>Unrelated.</li></ol>
"""

SOURCE = """
// https://webidl.spec.whatwg.org/#operation
pub fn operation() {
    // 1. Let x be
    //    « ».
    // Note: An empty list.
    let x = Vec::new();

    // 2. While i ≥ 0:
    while i >= 0 {
        //     3. Set i to i − 1.
        i -= 1;

        // FIXME:     5. If x is true, then:
        // FIXME:     a. Return “a&b”.
    }
    // 3. Return x.
    x
}

fn unrelated() {
    // 1. Ignore this.
}
"""


class AuditTests(unittest.TestCase):
    def test_extracts_steps_with_nested_numbering_and_inline_markup(self) -> None:
        self.assertEqual(
            audit_steps.extract_steps(HTML, "operation"),
            [
                "1. Let x be « ».",
                "Note: An empty list.",
                "2. While i ≥ 0:",
                "    3. Set i to i − 1.",
                "    5. If x is true, then:",
                "    a. Return “a&b”.",
                "3. Return x.",
            ],
        )

    def test_retains_unordered_conditions_and_notes(self) -> None:
        html = """
        <ol id="step"><li><p>If one of:</p><ul><li>x</li><li>y</li></ul>
        <p>then return.</p><div class="note" role="note">A note.</div></li></ol>
        """
        self.assertEqual(audit_steps.extract_steps(html, "step"), ["1. If one of: x y then return.", "Note: A note."])

    def test_note_paragraph_after_nested_steps(self) -> None:
        html = """
        <ol id="step"><li><p>If true:</p><ol><li>Return.</li></ol>
        <p class="note" role="note">Recall that x is true.</p></li></ol>
        """
        self.assertEqual(
            audit_steps.extract_steps(html, "step"), ["1. If true:", "    1. Return.", "Note: Recall that x is true."]
        )

    def test_exception_continuation_between_lists(self) -> None:
        html = """
        <ol id="step"><li><p>Let steps be:</p><ol><li>Try.</li></ol>
        <p>And then, if an exception <var>E</var> was thrown:</p><ol><li>Throw.</li></ol></li></ol>
        """
        self.assertEqual(
            audit_steps.extract_steps(html, "step"),
            ["1. Let steps be:", "    1. Try.", "And then, if an exception E was thrown:", "    1. Throw."],
        )

    def test_template_header_does_not_hide_unrelated_steps(self) -> None:
        host = SOURCE.replace(
            "pub fn operation() {",
            """pub fn operation() {
    // https://webidl.spec.whatwg.org/#operation
    fn emitted() {
        $body
    }""",
        )
        self.assertEqual(
            [comments for _, comments, _ in audit_steps.comment_blocks(SOURCE, "operation")],
            [comments for _, comments, _ in audit_steps.comment_blocks(host, "operation")],
        )
        with TemporaryDirectory() as directory:
            path = Path(directory) / "fixture.rs"
            implementation = Path(directory) / "host.rs"
            implementation.write_text(SOURCE, encoding="utf-8")
            steps = audit_steps.extract_steps(HTML, "operation")
            path.write_text(
                SOURCE + SOURCE.replace("// 3. Return x.", "// 1. Convert.\n    // 3. Return x."), encoding="utf-8"
            )
            with redirect_stderr(io.StringIO()):
                self.assertFalse(audit_steps.check_comments([implementation, path], "operation", steps, True))

    def test_complete_specialization_cannot_hide_a_missing_host_step(self) -> None:
        steps = audit_steps.extract_steps(HTML, "operation")
        with TemporaryDirectory() as directory:
            source = Path(directory) / "host.rs"
            generated = Path(directory) / "generated.rs"
            generated.write_text(SOURCE, encoding="utf-8")
            incomplete = SOURCE.replace("// 3. Return x.", "")
            for host in (incomplete, SOURCE + incomplete):
                source.write_text(host, encoding="utf-8")
                with redirect_stderr(io.StringIO()) as errors:
                    self.assertFalse(
                        audit_steps.check_comments([source, generated], "operation", steps, specialized=True)
                    )
                    self.assertIn(str(source), errors.getvalue())

    def assert_required_steps(self, anchor: str, steps: list[str], code: str, required: list[str]) -> None:
        def function(comments: list[str]) -> str:
            lines = "".join(f"    // {text}\n" for text in comments)
            return f"// https://webidl.spec.whatwg.org/#{anchor}\nfn example() {{\n{lines}    {code}\n}}\n"

        with TemporaryDirectory() as directory:
            host = Path(directory) / "host.rs"
            host.write_text(function(steps), encoding="utf-8")
            output = Path(directory) / "generated.rs"
            output.write_text(function(required), encoding="utf-8")
            self.assertTrue(audit_steps.check_comments([host, output], anchor, steps, specialized=True))
            for index, step in enumerate(required):
                with self.subTest(index=index, step=step), redirect_stderr(io.StringIO()) as errors:
                    output.write_text(function(required[:index] + required[index + 1 :]), encoding="utf-8")
                    self.assertFalse(audit_steps.check_comments([host, output], anchor, steps, specialized=True))
                    self.assertIn(str(output), errors.getvalue())

    def test_repeated_operation_steps_and_default_method(self) -> None:
        anchor = "dfn-create-operation-function"
        prefix = ["    1. Try.", *[f"        {n}. Prepare." for n in range(1, 6)]]
        start = "        6. Initialize."
        default = ["        7. If default:", "            1. Assert.", "            2. Run."]
        ordinary = "        8. Otherwise."
        end = "        9. Return."
        arm = [start, *default, ordinary, end]
        exception = ["And then, if an exception E was thrown:", "    1. Reject.", "    2. Propagate."]
        steps = ["1. Name.", "2. Steps:", *prefix, *arm, *exception]
        self.assert_required_steps(
            anchor,
            steps,
            "Implementation::this_implementation(vm); Implementation::a(); Implementation::b();",
            prefix + arm * 2 + exception,
        )
        self.assert_required_steps(anchor, steps, "default_to_json(vm)?;", prefix + arm + exception)

    def test_constructor_steps_repeat_per_overload(self) -> None:
        constructor = [f"    {n}. Construct." for n in range(1, 14)]
        steps = ["1. Steps:", *constructor]
        self.assert_required_steps(
            "create-an-interface-object",
            steps,
            "prototype_from_new_target(); prototype_from_new_target();",
            constructor[:7] + constructor[7:9] * 2 + constructor[9:],
        )

    def test_each_json_attribute_requires_all_steps(self) -> None:
        body = ["    1. Key.", "    2. Value.", "    3. Add."]
        steps = ["4. Begin.", "5. For each:", *body, "6. End."]
        self.assert_required_steps(
            "default-tojson-steps",
            steps,
            "set_dictionary_member(); set_dictionary_member();",
            ["4. Begin.", *body, *body, "6. End."],
        )

    def test_getter_requires_the_selected_receiver_check(self) -> None:
        prefix = ["    1. Try.", "        1. Initialize.", "        2. If regular:"]
        prefix.extend(f"            {number}. Check." for number in range(1, 4))
        checks = ["                1. If lenient.", "                2. Otherwise."]
        suffix = ["            4. Array.", "            5. Set.", "        3. Get.", "        4. Return."]
        suffix += ["And then, if an exception E was thrown:", "    1. Reject.", "    2. Propagate."]
        steps = ["1. Steps:", *prefix, *checks, *suffix]
        self.assert_required_steps(
            "dfn-attribute-getter",
            steps,
            "fn getter(vm: &Vm, implementation: Ref<Implementation>, cx: CallContext<'_>)",
            [*prefix, checks[1], *suffix],
        )
        for check, code in zip(checks, ("perform_a_security_check();", "")):
            self.assert_required_steps(
                "dfn-attribute-getter", steps, code + "this_implementation();", [*prefix, check, *suffix]
            )

            self.assert_required_steps(
                "dfn-attribute-getter",
                steps,
                code + "Array::backing_array();",
                [*prefix, check, suffix[0], *suffix[4:]],
            )

    def test_setter_requires_steps_through_the_selected_return(self) -> None:
        prefix = [f"    {number}. Prepare." for number in range(1, 6)]
        prefix.extend(f"        {number}. Check." for number in range(1, 5))
        replaceable = ["        5. Replaceable:", "            1. Define.", "            2. Return."]
        lenient = ["        6. If invalid.", "        7. If lenient."]
        forward = ["        8. Forward:", "            1. Set.", "            2. Return."]
        ordinary = ["        9. Set.", "        10. Array.", "    6. Convert.", "    7. Set.", "    8. Return."]
        array = ["            1. Convert sequence.", "            2. Get array.", "            3. Replace."]
        steps = ["4. Steps:", *prefix, *replaceable, *lenient, *forward, *ordinary[:2], *array, *ordinary[2:]]
        for code, suffix in (
            ("create_data_property_or_throw();", replaceable),
            ("if !valid_this {} let _v = value;", lenient),
            ("let forward_id = name;", forward[1:]),
            ("if !valid_this {}", [lenient[0], *ordinary]),
            ("set_value();", ordinary),
            ("Array::backing_array();", [*ordinary[:2], *array]),
        ):
            self.assert_required_steps("dfn-attribute-setter", steps, code, prefix + suffix)

    def test_binding_audit_rejects_missing_interface_anchors(self) -> None:
        with TemporaryDirectory() as directory:
            path = Path(directory) / "Example.rs"
            path.write_text("// https://webidl.spec.whatwg.org/#create-an-interface-object\n", encoding="utf-8")
            with self.assertRaisesRegex(ValueError, "Example.rs: missing interface or namespace algorithm links"):
                audit_steps.check_bindings(HTML, path.parent)

    def test_missing_algorithm(self) -> None:
        with self.assertRaises(ValueError):
            audit_steps.extract_steps(HTML, "missing")
        with self.assertRaises(ValueError):
            audit_steps.extract_steps('<p id="prose">Prose.</p><h2>Next</h2><ol><li>Ignore.</li></ol>', "prose")

    def test_rust_blocks_can_supply_the_step_nesting(self) -> None:
        source = SOURCE.replace("//     ", "// ").replace("FIXME:     ", "FIXME: ")
        steps = audit_steps.extract_steps(HTML, "operation")
        with TemporaryDirectory() as directory:
            path = Path(directory) / "fixture.rs"
            path.write_text(source, encoding="utf-8")
            self.assertTrue(audit_steps.check_comments([path], "operation", steps))

            path.write_text(source.replace("        // 3. Set", "    // 3. Set"), encoding="utf-8")
            with redirect_stderr(io.StringIO()):
                self.assertFalse(audit_steps.check_comments([path], "operation", steps))

    def test_checks_every_linked_function(self) -> None:
        steps = audit_steps.extract_steps(HTML, "operation")
        with TemporaryDirectory() as directory:
            path = Path(directory) / "fixture.rs"
            path.write_text(SOURCE, encoding="utf-8")
            self.assertTrue(audit_steps.check_comments([path], "operation", steps))
            for change in (
                SOURCE.replace("//     3. Set", "// 3. Set"),
                SOURCE.replace("FIXME:     5.", "FIXME: 5."),
                SOURCE.replace("−", "-"),
                SOURCE.replace("5.", "4."),
                SOURCE.replace("Return x.", "Return x"),
                SOURCE.replace("// Note: An empty list.", ""),
                SOURCE + SOURCE.replace("“a&b”", '"a&b"'),
                SOURCE.replace("#operation", "#unrelated"),
            ):
                path.write_text(change, encoding="utf-8")
                with redirect_stderr(io.StringIO()) as errors:
                    self.assertFalse(audit_steps.check_comments([path], "operation", steps))
                    self.assertIn(str(path), errors.getvalue())

    def test_unrecognized_specializations_require_complete_steps(self) -> None:
        steps = audit_steps.extract_steps(HTML, "operation")
        with TemporaryDirectory() as directory:
            source = Path(directory) / "host.rs"
            source.write_text(SOURCE, encoding="utf-8")
            fixture = Path(directory) / "generated.rs"
            body = """// https://webidl.spec.whatwg.org/#operation
fn generated() {
    // FIXME:     a. Return “a&b”.
    // 3. Return x.
}
"""
            fixture.write_text(body, encoding="utf-8")
            with redirect_stderr(io.StringIO()):
                self.assertFalse(audit_steps.check_comments([source, fixture], "operation", steps, specialized=True))
                self.assertFalse(audit_steps.check_comments([fixture], "operation", steps, specialized=True))
                self.assertFalse(audit_steps.check_comments([source, fixture], "operation", steps))
                fixture.write_text(body.replace("3. Return x.", "2. While i ≥ 0:"), encoding="utf-8")
                self.assertFalse(audit_steps.check_comments([source, fixture], "operation", steps, specialized=True))


if __name__ == "__main__":
    unittest.main()
