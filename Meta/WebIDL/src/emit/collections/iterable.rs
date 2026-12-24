/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::emit::{Expr, Ident, Literal, Source, rust};
use crate::names::module_name;

pub fn iterator_prototype(name: &str) -> Source {
    let class = Ident::new(format!(
        "{}_ITERATOR_HOST_CLASS",
        module_name(name).to_ascii_uppercase()
    ));
    let tag = Literal(&format!("{name} Iterator"));
    rust! {r#"
        use crate::bindings::iterable::{self, DefaultIterator, DefaultIteratorClasses};

        use libjs_rust::api::{EmbedderClass, JSHostClass};

        static ITERATOR_CELL_CLASS: EmbedderClass<DefaultIterator<Implementation>> = EmbedderClass::new($tag);

        impl DefaultIteratorClasses for Implementation {
            const ITERATOR_CELL_CLASS: &'static EmbedderClass<DefaultIterator<Self>> = &ITERATOR_CELL_CLASS;

            fn iterator_class() -> &'static JSHostClass {
                &super::wrapper_classes::$class
            }
        }

        pub(crate) fn initialize_iterator_prototype(vm: &Vm, realm: Gc<Realm>, prototype: Gc<Object>) {
            interface::define_operation(
                vm,
                realm,
                prototype,
                "next",
                web_native!(iterable::iterator_next::<Implementation>),
                0,
            );
            interface::define_to_string_tag(vm, prototype, $tag);
        }
    "#}
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum IteratorKind {
    Value,
    Pair,
}

// https://webidl.spec.whatwg.org/#define-the-iteration-methods
pub fn define_the_iteration_methods(
    indexed_property_getter: bool,
    iterator: Option<IteratorKind>,
    target: &Expr,
) -> Source {
    let mut methods = Source::default();

    // 1. If definition has an indexed property getter, then:
    if indexed_property_getter {
        //     1. Perform DefineMethodProperty(target, %Symbol.iterator%, %Array.prototype.values%, false).
        rust!(
            methods,
            "interface::define_indexed_properties_iterator(vm, realm, $target);"
        );

        //     2. If definition has a value iterator, then:
        if iterator == Some(IteratorKind::Value) {
            //         1. Perform ! CreateDataPropertyOrThrow(target, "entries", %Array.prototype.entries%).
            //         2. Perform ! CreateDataPropertyOrThrow(target, "keys", %Array.prototype.keys%).
            //         3. Perform ! CreateDataPropertyOrThrow(target, "values", %Array.prototype.values%).
            //         4. Perform ! CreateDataPropertyOrThrow(target, "forEach", %Array.prototype.forEach%).
            rust!(
                methods,
                "interface::define_value_iterator_properties(vm, realm, $target);"
            );
        }
    // 2. Otherwise, if definition has a pair iterator, then:
    } else if iterator == Some(IteratorKind::Pair) {
        //     1. Define the %Symbol.iterator% and entries methods:
        //         1. Let steps be the following series of steps:
        //             1. Let jsValue be ? ToObject(this value).
        //             2. If jsValue is a platform object, then perform a security check, passing jsValue,
        //                "%Symbol.iterator%", and "method".
        //             3. If jsValue does not implement definition, then throw a TypeError.
        //             4. Return a newly created default iterator object for definition, with jsValue as its target,
        //                "key+value" as its kind, and index set to 0.
        let entries = Expr::new("web_native!(iterable::entries::<Implementation>)");
        //         2. Let F be CreateBuiltinFunction(steps, 0, "entries", « », realm).
        //         3. Perform DefineMethodProperty(target, %Symbol.iterator%, F, false).
        //         4. Perform ! CreateDataPropertyOrThrow(target, "entries", F).

        //     2. Define the keys method:
        //         1. Let steps be the following series of steps:
        //             1. Let jsValue be ? ToObject(this value).
        //             2. If jsValue is a platform object, then perform a security check, passing jsValue, "keys", and
        //                "method".
        //             3. If jsValue does not implement definition, then throw a TypeError.
        //             4. Return a newly created default iterator object for definition, with jsValue as its target, "key"
        //                as its kind, and index set to 0.
        let keys = Expr::new("web_native!(iterable::keys::<Implementation>)");
        //         2. Let F be CreateBuiltinFunction(steps, 0, "keys", « », realm).
        //         3. Perform ! CreateDataPropertyOrThrow(target, "keys", F).

        //     3. Define the values method:
        //         1. Let steps be the following series of steps:
        //             1. Let jsValue be ? ToObject(this value).
        //             2. If jsValue is a platform object, then perform a security check, passing jsValue, "values", and
        //                "method".
        //             3. If jsValue does not implement definition, then throw a TypeError.
        //             4. Return a newly created default iterator object for definition, with jsValue as its target,
        //                "value" as its kind, and index set to 0.
        let values = Expr::new("web_native!(iterable::values::<Implementation>)");
        //         2. Let F be CreateBuiltinFunction(steps, 0, "values", « », realm).
        //         3. Perform ! CreateDataPropertyOrThrow(target, "values", F).

        //     4. Define the forEach method:
        //         1. Let steps be the following series of steps, given function argument values callback and thisArg:
        //             1. Let jsValue be ? ToObject(this value).
        //             2. If jsValue is a platform object, then perform a security check, passing jsValue, "forEach", and
        //                "method".
        //             3. If jsValue does not implement definition, then throw a TypeError.
        //             4. Let idlCallback be callback, converted to a Function.
        //             5. Let idlObject be the IDL interface type value that represents a reference to jsValue.
        //             6. Let pairs be idlObject’s list of value pairs to iterate over.
        //             7. Let i be 0.
        //             8. While i < pairs’s size:
        //                 1. Let pair be pairs[i].
        //                 2. Invoke idlCallback with « pair’s value, pair’s key, idlObject » and with thisArg as the
        //                    callback this value.
        //                 3. Set pairs to idlObject’s current list of value pairs to iterate over. (It might have
        //                    changed.)
        //                 4. Set i to i + 1.
        let for_each = Expr::new("web_native!(iterable::for_each::<Implementation>)");
        //         2. Let F be CreateBuiltinFunction(steps, 1, "forEach", « », realm).
        //         3. Perform ! CreateDataPropertyOrThrow(target, "forEach", F).
        // NB: The runtime creates and installs all four functions together.
        rust! {methods, r#"
            iterable::define_pair_iterator_properties(
                vm,
                realm,
                $target,
                $entries,
                $keys,
                $values,
                $for_each,
            );
        "#}
    }

    methods
}
