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
from Generators.libweb_bindings.rust_bindings import write_rust_operation
from Generators.libweb_bindings.rust_bindings import write_rust_operation_set
from Generators.libweb_bindings.rust_members import RustOperation
from Generators.libweb_bindings.rust_members import RustOperationSet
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
    def test_selected_sequence_reuses_the_iterator_method(self) -> None:
        source = """
            [ImplementedIn=Rust] interface A {
                undefined f(sequence<long> list);
                undefined f(DOMString label);
            };
        """
        context = GenerationContext([parse_module(Path("A.idl"), source)])
        interface = context.interfaces["A"]
        overloads = [
            RustOperation(interface.regular_operations[0], "from_list"),
            RustOperation(interface.regular_operations[1], "from_label"),
        ]
        out = StringIO()
        write_rust_operation_set(out, context, interface, RustOperationSet("f", overloads), write_rust_operation)
        body = out.getvalue()
        self.assertEqual(body.count("iterator_method(vm, value)?"), 1)
        self.assertIn(f"{overloads[0].steps_function}(vm, method)", body)
        self.assertIn("sequence_from_iterable(vm, argument0, method,", body)
        self.assertNotIn("sequence_from_js(", body)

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
