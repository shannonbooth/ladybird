#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import sys
import unittest

from io import StringIO
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parents[2]))

from Generators.libweb_bindings.context import GenerationContext
from Generators.libweb_bindings.rust_overloads import write_operation_overload_resolution
from Utils.webidl_parser import parse_module


def dispatch(first: str, second: str) -> str:
    source = f"""
        dictionary Options {{}};
        callback Action = undefined ();
        interface A {{
            undefined f({first} a);
            undefined f({second} b);
        }};
    """
    context = GenerationContext(
        [
            parse_module(Path("A.idl"), source),
            parse_module(Path("Listener.idl"), "callback interface Listener { undefined handle(); };"),
        ]
    )
    interface = context.interfaces["A"]
    out = StringIO()
    write_operation_overload_resolution(
        out, context, interface, "f", "f_function", interface.regular_operations, ["first", "second"]
    )
    return out.getvalue()


class OverloadTests(unittest.TestCase):
    def test_dictionary_in_a_union_matches_null_before_string_fallback(self) -> None:
        body = dispatch("DOMString", "(Options or long)")
        self.assertIn("if value.is_nullish() {\n                    return second(vm);", body)

    def test_callable_matches_before_dictionary_like_objects(self) -> None:
        for object_type in ("Options", "record<DOMString, long>", "Listener"):
            with self.subTest(object_type):
                body = dispatch(object_type, "Action")
                callable_test = body.index("if value.is_function() {\n                    return second(vm);")
                object_test = body.index("if value.is_object() {\n                    return first(vm);")
                self.assertLess(callable_test, object_test)
