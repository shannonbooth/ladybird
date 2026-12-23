/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::{Ident, Source, rust};

pub fn stringifier(method: &Ident, unforgeable: bool) -> (Source, Source) {
    let native = rust! {r#"
        // https://webidl.spec.whatwg.org/#js-stringifier
        fn to_string_function(vm: &Vm) -> ThrowCompletionOr<Value> {
            // 1. Let thisValue be the this value.
            // 2. Let O be ? ToObject(thisValue).
            // 3. If O is a platform object, then perform a security check, passing: the platform object O,
            //    the identifier of the stringifier, and the type "method".
            // 4. If O does not implement the interface on which the stringifier was declared, then throw a TypeError.
            let (implementation, cx) = this_implementation(vm, "toString", SecurityCheckType::Method)?;

            // 5. Let V be an uninitialized variable.
            // 6. Depending on how stringifier was specified:
            let v = cx
                .with_brand(|cx| Implementation::$method(&implementation, cx))
                .map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;

            // 7. Return the result of converting V to a String value.
            cx.with_brand(|cx| v.to_js(cx))
        }
    "#};
    let define = if unforgeable {
        Ident::new("define_unforgeable_operation")
    } else {
        Ident::new("define_operation")
    };
    let registration = rust! {r#"
        interface::$define(vm, realm, prototype, "toString", web_native!(to_string_function), 0);
    "#};
    (native, registration)
}
