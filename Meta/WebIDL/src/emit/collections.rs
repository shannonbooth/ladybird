/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

pub mod async_iterable;
pub mod iterable;
pub mod legacy;

use super::argument::{Conversion, conversion};
use super::{Arguments, Expr, Ident, Source, rust};
use crate::syntax::{ExtendedAttributes, InterfaceKind, Type, TypeKind};
use crate::types::TypeMapper;

pub fn stringifier(method: &Ident, unforgeable: bool, target: &Expr) -> (Source, Source) {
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
    let registration = if unforgeable {
        rust! {r#"
            interface::define_unforgeable_operation(vm, realm, prototype, INTERFACE_NAME, "toString", web_native!(to_string_function), 0);
        "#}
    } else {
        rust! {r#"
            interface::define_operation(vm, realm, $target, "toString", web_native!(to_string_function), 0);
        "#}
    };
    (native, registration)
}

fn collection_value(mapper: &TypeMapper<'_, '_>, value: &Type) -> Result<Source, String> {
    let interface = matches!(&value.kind, TypeKind::Named(name)
        if mapper.model.interfaces.get(name.as_str()).is_some_and(|i| i.kind == InterfaceKind::Interface));
    if value.nullable || !(value.is_named("DOMString") || interface) {
        return Err("collection values must be non-nullable DOMString or interface types".into());
    }
    let Conversion { function, arguments } = conversion(
        mapper,
        value,
        &ExtendedAttributes::default(),
        "value",
        &Ident::new("value"),
    )?;
    Ok(if value.is_named("DOMString") {
        rust! {r#"
            let converted = $function$arguments?;
            Ok(Value::from_string(libjs_rust::api::PrimitiveString::create(vm, converted)))
        "#}
    } else {
        rust! {r#"
            $function$arguments?;
            Ok(value)
        "#}
    })
}

pub fn maplike(
    mapper: &TypeMapper<'_, '_>,
    value: &Type,
    set: bool,
    delete: bool,
    clear: bool,
    target: &Expr,
) -> Result<(Source, Source), String> {
    let mut registration = rust! {r#"
        crate::bindings::maplike::define_maplike_properties(
            vm,
            realm,
            $target,
            web_native!(crate::bindings::maplike::map_size::<Implementation>),
            web_native!(crate::bindings::maplike::map_iterator_entries::<Implementation>),
            web_native!(crate::bindings::maplike::map_iterator_keys::<Implementation>),
            web_native!(crate::bindings::maplike::map_iterator_values::<Implementation>),
            web_native!(crate::bindings::maplike::map_for_each::<Implementation>),
            web_native!(crate::bindings::maplike::map_get::<Implementation>),
            web_native!(crate::bindings::maplike::map_has::<Implementation>),
        );
    "#};
    let mut native = Source::default();
    if set {
        let convert = collection_value(mapper, value)?;
        native = rust! {r#"
            impl crate::bindings::maplike::MaplikeDeclaration for Implementation {
                fn convert_value(vm: &Vm, value: Value) -> ThrowCompletionOr<Value> {
                    $convert
                }
            }
        "#};
        registration.append(&writable_operation(target, "set", "maplike::map_set", 2));
    }
    if delete {
        registration.append(&writable_operation(target, "delete", "maplike::map_delete", 1));
    }
    if clear {
        registration.append(&writable_operation(target, "clear", "maplike::map_clear", 0));
    }
    Ok((native, registration))
}

pub fn setlike(
    mapper: &TypeMapper<'_, '_>,
    value: &Type,
    add: bool,
    delete: bool,
    clear: bool,
    target: &Expr,
) -> Result<(Source, Source), String> {
    let convert = collection_value(mapper, value)?;
    let native = rust! {r#"
        impl crate::bindings::setlike::SetlikeDeclaration for Implementation {
            fn convert_value(vm: &Vm, value: Value) -> ThrowCompletionOr<Value> {
                $convert
            }
        }
    "#};
    let mut registration = rust! {r#"
        crate::bindings::setlike::define_setlike_properties(
            vm,
            realm,
            $target,
            web_native!(crate::bindings::setlike::set_size::<Implementation>),
            web_native!(crate::bindings::setlike::set_iterator_entries::<Implementation>),
            web_native!(crate::bindings::setlike::set_for_each::<Implementation>),
            web_native!(crate::bindings::setlike::set_has::<Implementation>),
            web_native!(crate::bindings::setlike::set_iterator_values::<Implementation>),
        );
    "#};
    if add {
        registration.append(&writable_operation(target, "add", "setlike::set_add", 1));
    }
    if delete {
        registration.append(&writable_operation(target, "delete", "setlike::set_delete", 1));
    }
    if clear {
        registration.append(&writable_operation(target, "clear", "setlike::set_clear", 0));
    }
    Ok((native, registration))
}

fn writable_operation(target: &Expr, name: &str, function: &str, length: usize) -> Source {
    let arguments = Arguments::new([
        Expr::new("vm"),
        Expr::new("realm"),
        target.clone(),
        Expr::new(format!("{name:?}")),
        Expr::new(format!("web_native!(crate::bindings::{function}::<Implementation>)")),
        Expr::new(length.to_string()),
    ]);
    rust!("interface::define_operation$arguments;")
}
