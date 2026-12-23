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
        // 3. Set i to i − 1.
        i -= 1;

        // FIXME: 5. If x is true, then:
        // FIXME: a. Return “a&b”.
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

    def test_template_header_and_inlined_algorithm(self) -> None:
        host = SOURCE.replace(
            "pub fn operation() {",
            """pub fn operation() {
    // https://webidl.spec.whatwg.org/#operation
    fn emitted() {
        $body
    }""",
        )
        self.assertEqual(
            list(audit_steps.comment_blocks(SOURCE, "operation")), list(audit_steps.comment_blocks(host, "operation"))
        )
        with TemporaryDirectory() as directory:
            path = Path(directory) / "fixture.rs"
            implementation = Path(directory) / "host.rs"
            implementation.write_text(SOURCE, encoding="utf-8")
            steps = audit_steps.extract_steps(HTML, "operation")
            path.write_text(
                SOURCE + SOURCE.replace("// 3. Return x.", "// 1. Convert.\n    // 3. Return x."), encoding="utf-8"
            )
            self.assertTrue(
                audit_steps.check_comments([implementation, path], "operation", steps, True, {"1. Convert."})
            )
            with redirect_stderr(io.StringIO()):
                self.assertFalse(
                    audit_steps.check_comments([implementation, path], "operation", steps, True, {"1. Convert!"})
                )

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

    def test_repeated_operation_steps_must_match_the_whole_overload_call(self) -> None:
        call = ["6. Initialize.", "7. If true:", "1. Set x.", "8. Otherwise, set y.", "9. Return."]
        steps = ["5. Select.", *call, "6. Return F."]
        self.assertEqual(audit_steps.collapse_overload_calls(steps, ["5. Select.", *call, *call, *call]), steps[:-1])
        for malformed in (call[1:], call[:-1], list(reversed(call)), [*call[:-1], "9. Return!"]):
            comments = ["5. Select.", *call, *malformed]
            self.assertEqual(audit_steps.collapse_overload_calls(steps, comments), comments)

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

    def test_checks_every_linked_function(self) -> None:
        steps = audit_steps.extract_steps(HTML, "operation")
        with TemporaryDirectory() as directory:
            path = Path(directory) / "fixture.rs"
            path.write_text(SOURCE, encoding="utf-8")
            self.assertTrue(audit_steps.check_comments([path], "operation", steps))
            for change in (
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

    def test_specialized_steps_require_an_ordered_subset_and_complete_source(self) -> None:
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
            self.assertTrue(audit_steps.check_comments([source, fixture], "operation", steps, specialized=True))
            with redirect_stderr(io.StringIO()):
                self.assertFalse(audit_steps.check_comments([fixture], "operation", steps, specialized=True))
                self.assertFalse(audit_steps.check_comments([source, fixture], "operation", steps))
                fixture.write_text(body.replace("3. Return x.", "2. While i ≥ 0:"), encoding="utf-8")
                self.assertFalse(audit_steps.check_comments([source, fixture], "operation", steps, specialized=True))


if __name__ == "__main__":
    unittest.main()
