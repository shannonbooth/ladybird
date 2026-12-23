#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import json
import sys
import unittest

from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parents[1]))

import baseline


class BaselineTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        root = Path(__file__).resolve().parents[3]
        context = baseline.load_context(root)
        cls.model = json.loads(json.dumps(baseline.baseline(context)))
        cls.interfaces = {item["name"]: item for item in cls.model["interfaces"]}
        cls.bindings = cls.model["bindings"]

    def test_inventory(self) -> None:
        ids = [item["id"] for item in self.model["interfaces"] if item["id"] is not None]
        self.assertEqual(ids, list(range(1, len(ids) + 1)))
        self.assertIsNone(self.interfaces["EventListener"]["id"])
        self.assertIsNotNone(self.interfaces["NodeFilter"]["id"])
        self.assertFalse(self.interfaces["EventTarget"]["rust"])
        self.assertNotIn("EventTarget", self.bindings)
        self.assertEqual(self.interfaces["AbortSignal"]["parent"], "EventTarget")

    def test_generated_idl(self) -> None:
        self.assertIn("CSS/GeneratedCSSNumericFactoryMethods.idl", self.model["inputs"])
        css = self.bindings["CSS"]["properties"]["namespace"]
        self.assertIn("number", css)
        self.assertIn("px", css)

    def test_mixin_and_conversion(self) -> None:
        for name in ("TextEncoder", "TextEncoderStream"):
            self.assertIn("encoding", self.bindings[name]["properties"]["prototype"])
        operations = self.bindings["TextEncoder"]["members"]["operation_sets"]
        encode_into = next(group for group in operations if group["name"] == "encodeInto")
        overload = encode_into["overloads"][0]
        self.assertEqual(overload["method"], "encode_into")
        self.assertIn("AllowShared", overload["operation"]["parameters"][1]["extended_attributes"])
        result = self.model["conversions"]["dictionaries"]["TextEncoderEncodeIntoResult"]
        self.assertEqual(result, {"from_js": False, "to_js": True})

    def test_overloads(self) -> None:
        self.assertEqual(self.interfaces["AudioNode"]["operations"].count("connect"), 2)
        audio_node = self.bindings["AudioNode"]
        self.assertEqual(audio_node["properties"]["prototype"].count("connect"), 1)
        self.assertEqual(audio_node["operation_lengths"]["connect_function"], 1)

    def test_unforgeable_and_constant_properties(self) -> None:
        properties = self.bindings["Event"]["properties"]
        self.assertIn("isTrusted", properties["own"])
        self.assertNotIn("isTrusted", properties["prototype"])
        self.assertIn("AT_TARGET", properties["prototype"])
        self.assertIn("AT_TARGET", properties["constructor"])


if __name__ == "__main__":
    unittest.main()
