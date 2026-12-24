#!/usr/bin/env python3

# Copyright (c) 2026-present, the Ladybird developers.
#
# SPDX-License-Identifier: BSD-2-Clause

import sys
import tempfile
import unittest

from contextlib import redirect_stderr
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path

sys.path.append(str(Path(__file__).resolve().parents[1]))

import compare_properties

from Generators.libweb_bindings.context import GenerationContext

SOURCE = """
pub(crate) mod sample {
    use crate::sample::Sample as Implementation;
    pub(crate) const INTERFACE_NAME: u16 = 15;

    static CONSTANTS: [(&str, f64); 1] = [
        ("INDEX", 2.0),
    ];

    fn this_implementation(vm: &Vm, name: &str, check_type: SecurityCheckType) {
        this_object(vm, Implementation::wrapper_class(), Implementation::NAME, name, check_type)?;
    }

    fn item_function(vm: &Vm) {
        let (implementation, cx) = this_implementation(vm, "item", SecurityCheckType::Method)?;
        Implementation::item(&implementation, cx, idl_index)
    }

    pub(super) fn length_getter(vm: &Vm) {
        let (implementation, cx) = this_implementation(vm, "length", SecurityCheckType::Getter)?;
        Implementation::len(&implementation, cx)
    }

    pub(crate) fn initialize_prototype(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {
        define_attribute(vm, realm, prototype, "length", web_native!(length_getter), None);
        if realm_is_window(realm) {
            define_operation(vm, realm, prototype, "item", web_native!(item_function), 1);
        }
        define_indexed_properties_iterator(vm, realm, prototype);
        define_to_string_tag(vm, prototype, "Namespace.Sample");
    }

    pub(crate) fn initialize_constructor(vm: &Vm, realm: Gc<Realm>, constructor: Gc<Object>) {
        define_interface_object_properties(vm, realm, constructor, "Sample", 2, INTERFACE_NAME, None);
    }
}
"""


def fingerprint(source: str) -> dict[str, str]:
    return compare_properties.fingerprint(compare_properties.modules(source)["sample"])


class PropertyTests(unittest.TestCase):
    def test_descriptor_aliases_preserve_the_security_check_identifier(self) -> None:
        start = SOURCE.index("    pub(super) fn length_getter")
        end = SOURCE.index("    pub(crate) fn initialize_prototype")
        shared = (
            SOURCE[:start]
            + """
    pub(super) fn shared_length_getter(vm: &Vm, identifier: &str) {
        let (implementation, cx) = Implementation::this_implementation(vm, identifier, SecurityCheckType::Getter)?;
        Implementation::len(&implementation, cx)
    }

    pub(super) fn length_getter(vm: &Vm) {
        shared_length_getter(vm, "length")
    }
"""
            + SOURCE[end:]
        )
        self.assertEqual(fingerprint(SOURCE), fingerprint(shared))
        for change in (
            shared.replace('getter(vm, "length")', 'getter(vm, "other")'),
            shared.replace("Implementation::len", "Implementation::other"),
        ):
            self.assertNotEqual(fingerprint(SOURCE), fingerprint(change))

    def test_constructor_entry_point_selects_the_compared_callback(self) -> None:
        module = SOURCE.replace(
            "    static CONSTANTS",
            """
    fn construct(vm: &Vm, new_target: Gc<Object>) {
        Implementation::create(cx)
    }

    crate::bindings::world_boundary::web_constructor!(construct);

    static CONSTANTS""",
        )
        for change in (
            module.replace("web_constructor!(construct);", ""),
            module.replace("web_constructor!(construct);", "web_constructor!(item_function);"),
            module.replace("Implementation::create", "Implementation::other"),
        ):
            self.assertNotEqual(fingerprint(module), fingerprint(change))

    def test_host_entries_check_both_the_record_and_its_dispatch(self) -> None:
        source = SOURCE.replace("web_native!(length_getter)", "LENGTH_GETTER_NATIVE")
        record = """
    host_member!(LENGTH_GETTER_MEMBER, LENGTH_GETTER_NATIVE, length_getter_entry,
        SAMPLE_WRAPPER_HOST_CLASS implementation, Getter, Implementation::NAME, "length",
        |vm, cx, implementation| { STEPS }
    );
"""
        source = source.replace("    fn item_function", record + "    fn item_function")
        inline = source.replace("STEPS", "Implementation::len(&implementation, cx)")
        forwarded = source.replace("STEPS", "length_getter(vm, implementation, cx)").replace(
            'let (implementation, cx) = this_implementation(vm, "length", SecurityCheckType::Getter)?;', ""
        )
        self.assertEqual(fingerprint(inline), fingerprint(forwarded))
        for original, change in (
            ("SAMPLE_WRAPPER_HOST_CLASS", "OTHER_WRAPPER_HOST_CLASS"),
            ("Getter,", "Setter,"),
            ('"length",', '"size",'),
            ("Implementation::len(", "Implementation::other("),
        ):
            with self.subTest(change=change):
                self.assertNotEqual(fingerprint(inline), fingerprint(forwarded.replace(original, change)))

    def test_inline_conditions_preserve_the_guard(self) -> None:
        guarded = SOURCE.replace("realm_is_window(realm)", "Condition::Window.is_satisfied(realm)")
        self.assertEqual(fingerprint(SOURCE), fingerprint(guarded))
        self.assertNotEqual(fingerprint(SOURCE), fingerprint(guarded.replace("::Window", "::SecureContext")))
        unguarded = guarded.replace("Condition::Window.is_satisfied(realm)", "true")
        self.assertNotEqual(fingerprint(SOURCE), fingerprint(unguarded))

    def test_constant_tables_preserve_guard_order_and_signatures(self) -> None:
        start = SOURCE.index("        define_attribute(")
        end = SOURCE.index("        define_indexed_properties_iterator(")
        table = (
            SOURCE[:start]
            + """
        Property::define(vm, realm, prototype, const { &[
            Property::attribute("length", web_native!(length_getter), None),
            Property::operation("item", web_native!(item_function), 1).when(&[Condition::Window]),
        ] });
"""
            + SOURCE[end:]
        )
        self.assertEqual(fingerprint(SOURCE), fingerprint(table))
        for change in (table.replace("Window", "DedicatedWorker"), table.replace("), 1)", "), 2)")):
            self.assertNotEqual(fingerprint(SOURCE), fingerprint(change))

    def test_exact_receivers_compare_the_trait_call(self) -> None:
        start = SOURCE.index("    fn this_implementation")
        end = SOURCE.index("    fn item_function")
        rust = SOURCE[:start] + "    use interface::ExactReceiver;\n" + SOURCE[end:].replace(
            "this_implementation(", "Implementation::this_implementation("
        )
        python = (
            SOURCE[:start]
            + """
    fn this_implementation(vm: &Vm, identifier: &str, check_type: SecurityCheckType) {
        <Implementation as ExactReceiver>::this_implementation(vm, identifier, check_type)
    }
"""
            + SOURCE[end:]
        )
        self.assertEqual(fingerprint(python), fingerprint(rust))
        self.assertNotEqual(fingerprint(python.replace("identifier, check_type", "identifier, None")), fingerprint(rust))

    def test_receivers_compare_checked_classes(self) -> None:
        start = SOURCE.index("    fn this_implementation")
        end = SOURCE.index("    fn item_function")
        classes = (
            "    const SUBCLASSES: &[InlineClass<Self>] = "
            "&[InlineClass::<crate::sample::Child>::new().parent::<Self>()];\n"
        )
        python = (
            SOURCE[:start]
            + classes
            + """
    fn receiver_of(object: Gc<Object>) -> Receiver {
        if let Some(object) = implementation_if::<Implementation>(object) { return Receiver::Sample(object); }
        if let Some(object) = implementation_if::<crate::sample::Child>(object) { return Receiver::Child(object); }
        unreachable!()
    }
"""
            + SOURCE[end:]
        )
        rust = SOURCE[:start] + classes + "    type Receiver = interface::Receiver<Implementation>;\n" + SOURCE[end:]
        self.assertEqual(fingerprint(python), fingerprint(rust))
        wrapped = python.replace("::<crate::sample::Child>", "::<\n            crate::sample::Child,\n        >")
        self.assertEqual(fingerprint(python), fingerprint(wrapped))
        self.assertNotEqual(fingerprint(python), fingerprint(rust.replace("Child", "Other")))
        with self.assertRaisesRegex(ValueError, "unchecked inherited receiver"):
            fingerprint(rust.replace(classes, ""))

    def test_templates_may_change_layout_and_imports(self) -> None:
        source = SOURCE.replace("define_operation(vm,", "interface::define_operation(\n                vm,")
        source = source.replace("), 1);", "), 1,\n            ); // generated")
        self.assertEqual(fingerprint(SOURCE), fingerprint(source))

    def test_observable_changes_are_not_ignored(self) -> None:
        mutations = [
            ("Sample as Implementation", "Other as Implementation"),
            ("u16 = 15", "u16 = 16"),
            ('"INDEX", 2.0', '"INDEX", 1.0'),
            ('"Namespace.Sample"', '"Sample"'),
            ('"Namespace.Sample"', '"Namespace. Sample"'),
            ("realm_is_window", "realm_is_secure_context"),
            ("define_attribute(", "define_cached_attribute("),
            ('prototype, "item"', 'constructor, "item"'),
            ("item_function), 1", "item_function), 0"),
            ('"Sample", 2', '"Sample", 3'),
            ("length_getter), None", "length_getter), web_native!(item_function)"),
            ("SecurityCheckType::Getter", "SecurityCheckType::Setter"),
            ("this_object(vm,", "other_object(vm,"),
            ("Implementation::item(&implementation, cx, idl_index)", "Implementation::item(cx, idl_index)"),
            ("Implementation::len(", "Implementation::size("),
        ]
        for before, after in mutations:
            with self.subTest(before=before):
                changed = SOURCE.replace(before, after)
                self.assertTrue(compare_properties.differences(fingerprint(SOURCE), fingerprint(changed)))

    def test_installation_order_is_significant(self) -> None:
        lines = SOURCE.splitlines()
        first = next(i for i, line in enumerate(lines) if "define_indexed_properties_iterator" in line)
        lines[first], lines[first + 1] = lines[first + 1], lines[first]
        self.assertNotEqual(fingerprint(SOURCE), fingerprint("\n".join(lines)))

    def test_named_special_positions_come_from_the_idl(self) -> None:
        module = compare_properties.PropertyOrderParser(
            Path("Sample.idl"),
            """
                interface Sample {
                    getter DOMString? getItem(DOMString key);
                    undefined clear();
                };
                partial interface Sample {
                    setter undefined setItem(DOMString key, DOMString value);
                };
            """,
        ).parse()
        interface = GenerationContext([module]).interfaces["Sample"]
        order = compare_properties.property_order(interface)["initialize_prototype"]
        self.assertEqual(order, ["getItem", "clear", "setItem"])
        self.assertEqual([op.name for op in interface.regular_operations], ["clear"])

        get = 'define_operation(vm,realm,prototype,"getItem",web_native!(get_item),1);'
        clear = 'define_operation(vm,realm,prototype,"clear",web_native!(clear),0);'
        set_item = 'define_operation(vm,realm,prototype,"setItem",web_native!(set_item),2);'
        python = clear + get + set_item
        expected = compare_properties.ordered_registrations(python, order)
        self.assertEqual(expected, get + clear + set_item)
        for change in (python, expected.replace(",2);", ",1);"), expected.replace("get_item", "set_item")):
            self.assertTrue(compare_properties.differences({"prototype": expected}, {"prototype": change}))
        for invalid in (get + clear, python + get, clear + "if secure {" + get + "}" + set_item):
            with self.assertRaisesRegex(ValueError, "unrecognized Python registrations"):
                compare_properties.ordered_registrations(invalid, order)

    def test_unforgeables_install_operations_before_attributes(self) -> None:
        module = compare_properties.PropertyOrderParser(
            Path("Sample.idl"),
            """
                interface Sample {
                    [LegacyUnforgeable] stringifier attribute DOMString value;
                    [LegacyUnforgeable] undefined reset();
                };
            """,
        ).parse()
        assert module.interface is not None
        order = compare_properties.property_order(module.interface)["define_unforgeable_members"]
        self.assertEqual(order, ["reset", "value", "toString"])

    def test_descriptor_layout_and_field_are_compared_at_the_use_site(self) -> None:
        field = "let field = Implementation::LENGTH_GETTER; assert!(matches!(field.kind, Uint32)); field"
        inline = (
            "{ static GETTER: Lazy = new(|| rust_direct_getter::<Implementation>(const { "
            + field
            + " }, false)); &*GETTER }"
        )
        python = SOURCE.replace("web_native!(length_getter)", f"|| (web_native!(length_getter), {inline})")
        rust = python.replace(inline, "&*LENGTH_DIRECT_GETTER").replace(
            "    pub(super) fn length_getter",
            "    static LENGTH_DIRECT_GETTER: Lazy = new(|| {\n"
            f"            let field = const {{ {field} }};\n"
            "            interface::rust_direct_getter::<Implementation>(field, false)\n"
            "        });\n"
            "    pub(super) fn length_getter",
        )
        self.assertEqual(fingerprint(python), fingerprint(rust))
        self.assertNotEqual(fingerprint(python), fingerprint(rust.replace("LENGTH_GETTER", "WIDTH_GETTER")))
        with self.assertRaisesRegex(ValueError, "layout"):
            fingerprint(rust.replace("field, false", "field, true"))

    def test_direct_getters_cover_the_registered_subclasses(self) -> None:
        field = "let field = Implementation::LENGTH_GETTER; assert!(matches!(field.kind, Uint32));"
        getter = field + " rust_direct_getter::<Implementation>(field, true)"
        python = getter.replace("true", "<Child as Inherits<Implementation>>::PARENT_IS_AT_START")
        self.assertEqual(
            compare_properties.descriptor(getter, "Sample", {"Child"}),
            compare_properties.descriptor(python, "Sample", {"Child"}),
        )
        with self.assertRaisesRegex(ValueError, "conditions"):
            compare_properties.descriptor(python, "Sample", {"Other"})

    def test_overloads_compare_targets_per_argument_count(self) -> None:
        functions = {
            "call": """
        match vm.argument_count().min(2) {
            1 => one_steps(vm),
            2 => two_steps(vm, method),
            _ => unreachable!(),
        }
""",
            "one_steps": "Implementation::one(&implementation, cx, idl_a)",
            "two_steps": "Implementation::two(&implementation, cx, idl_a, Some(idl_b))",
        }
        reference = compare_properties.dispatch("call", functions)
        self.assertIn("Implementation::two(", reference)
        inlined = functions["call"].replace("one_steps(vm)", functions["one_steps"])
        self.assertEqual(reference, compare_properties.dispatch("call", {**functions, "call": inlined}))
        functions["one_steps"], functions["two_steps"] = functions["two_steps"], functions["one_steps"]
        self.assertNotEqual(reference, compare_properties.dispatch("call", functions))

    def test_missing_modules_and_natives_are_reported(self) -> None:
        with self.assertRaisesRegex(ValueError, "missing native function"):
            fingerprint(SOURCE.replace("web_native!(item_function)", "web_native!(other_function)"))
        with self.assertRaisesRegex(ValueError, "duplicate module"):
            compare_properties.modules(SOURCE + SOURCE)
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            baseline = directory / "reference.txt"
            baseline.write_text(SOURCE + SOURCE.replace("mod sample", "mod second"), encoding="utf-8")
            (directory / "Sample.rs").write_text(SOURCE, encoding="utf-8")
            errors = StringIO()
            with redirect_stdout(StringIO()), redirect_stderr(errors):
                self.assertEqual(compare_properties.compare(directory, baseline), 1)
            self.assertIn("second: missing module", errors.getvalue())


if __name__ == "__main__":
    unittest.main()
