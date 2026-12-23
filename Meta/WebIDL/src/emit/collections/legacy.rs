/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use crate::emit::{Arguments, Expr, Ident, Source, rust};

#[derive(Default)]
pub struct LegacyProperties {
    pub indexed: Option<IndexedGetter>,
    pub named: Option<NamedGetter>,
    pub indexed_setter: Option<Setter>,
    pub named_setter: Option<Setter>,
    pub deleter: Option<Deleter>,
}

pub struct Setter {
    pub method: Option<Ident>,
    pub conversion: Source,
    pub ce_reactions: bool,
}

pub struct Deleter {
    pub method: Option<Ident>,
    pub ce_reactions: bool,
    pub returns_boolean: bool,
}

pub struct IndexedGetter {
    pub method: Ident,
    pub length: Ident,
    pub nullable: bool,
}

pub struct NamedGetter {
    pub method: Ident,
    pub anonymous: bool,
}

pub(crate) fn entry_point(module: &Ident, hook: &str) -> Ident {
    Ident::new(format!("web_rust_{module}_{hook}"))
}

pub fn indexed_operation(name: &str, function: &Ident, length: usize) -> Source {
    let arguments = Arguments::new([
        Expr::new("vm"),
        Expr::new("realm"),
        Expr::new("prototype"),
        Expr::new(format!("{name:?}")),
        Expr::new(format!("web_native!({function})")),
        Expr::new(length.to_string()),
    ]);
    rust!("interface::define_operation$arguments;")
}

// https://webidl.spec.whatwg.org/#LegacyPlatformObjectGetOwnProperty
pub fn legacy_platform_object_get_own_property(
    module: &Ident,
    properties: &LegacyProperties,
    has_descendants: bool,
) -> Source {
    let mut hooks = Source::default();
    let receiver = if has_descendants {
        Expr::new("receiver_of(wrapper)")
    } else {
        Expr::new("interface::implementation_of::<Implementation>(wrapper)")
    };

    // 1. If O supports indexed properties and P is an array index, then:
    if let Some(operation) = &properties.indexed {
        let hook = entry_point(module, "item_value");
        let method = &operation.method;
        let length = &operation.length;
        // 1. Let index be the result of calling ! ToUint32(P).
        // 2. If index is a supported property index, then:
        // NB: The wrapper passes a converted index. A nullable getter reports unsupported indices with None.
        let bounds = if operation.nullable {
            Source::default()
        } else {
            rust! {r#"
                let length = cx.with_brand(|cx| Implementation::$length(&implementation, cx)).ok()?;
                if index >= length {
                    return None;
                }
            "#}
        };
        let value = if operation.nullable {
            Expr::new("Some(value)")
        } else {
            Expr::new("value")
        };
        hooks.append(&rust! {r#"
            /// # Safety
            /// The wrapper must be a live wrapper of this interface in the given VM.
            // https://webidl.spec.whatwg.org/#LegacyPlatformObjectGetOwnProperty
            pub(crate) unsafe fn $hook(vm: &Vm, wrapper: Gc<Object>, index: u32) -> Option<Value> {
                let implementation = $receiver;
                let cx = CallContext::new(vm, wrapper.shape().realm());
                $bounds

                // 1. Let operation be the operation used to declare the indexed property getter.
                // 2. Let value be an uninitialized variable.
                // 3. If operation was defined without an identifier, then set value to the result of performing the
                //    steps listed in the interface description to determine the value of an indexed property with
                //    index as the index.
                // 4. Otherwise, operation was defined with an identifier. Set value to the result of performing the
                //    method steps of operation with O as this and « index » as the argument values.
                let Ok($value) = cx.with_brand(|cx| Implementation::$method(&implementation, cx, index)) else {
                    return None;
                };

                // 5. Let desc be a newly created Property Descriptor with no fields.
                // 6. Set desc.[[Value]] to the result of converting value to a JavaScript value.
                Some(cx.with_brand(|cx| value.to_js(cx)).expect("an indexed property converts to a JS value"))
            }
        "#});

        //     7. If O implements an interface with an indexed property setter, then set desc.[[Writable]] to true,
        //        otherwise set it to false.
        //     8. Set desc.[[Enumerable]] and desc.[[Configurable]] to true.
        //     9. Return desc.
        // 3. Set ignoreNamedProps to true.
        // NB: The wrapper constructs the descriptor and handles unsupported indices.
    }

    // 2. If O supports named properties and ignoreNamedProps is false, then:
    if let Some(operation) = &properties.named {
        let hook = entry_point(module, "named_item_value");
        let method = &operation.method;
        // 1. If the result of running the named property visibility algorithm with property name P and object O is
        //    true, then:
        let value = if operation.anonymous {
            Expr::new("value")
        } else {
            Expr::new("Some(value)")
        };
        if !hooks.is_empty() {
            hooks.newline();
        }
        hooks.append(&rust! {r#"
            use ak::{Utf16FlyString, Utf16String};
            use core::ffi::c_void;

            /// # Safety
            /// The caller passes a live wrapper of this interface and a live fly string.
            // https://webidl.spec.whatwg.org/#LegacyPlatformObjectGetOwnProperty
            pub(crate) unsafe extern "C" fn $hook(
                wrapper: *mut c_void,
                name: usize,
                out_value: &mut u64,
            ) -> bool {
                // SAFETY: The caller passes a live wrapper.
                let (vm, realm, wrapper) = unsafe { interface::wrapper_entry_point_arguments(wrapper) };
                // SAFETY: The caller passes a live fly string.
                let name = Utf16String::from(unsafe { Utf16FlyString::from_raw_borrowed(name) });
                let implementation = $receiver;
                let cx = crate::bindings::CallContext::new(vm, realm);

                // 1. Let operation be the operation used to declare the named property getter.
                // 2. Let value be an uninitialized variable.
                // 3. If operation was defined without an identifier, then set value to the result of performing the
                //    steps listed in the interface description to determine the value of a named property with P as
                //    the name.
                // 4. Otherwise, operation was defined with an identifier. Set value to the result of performing the
                //    method steps of operation with O as this and « P » as the argument values.
                let Ok($value) = cx.with_brand(|cx| Implementation::$method(&implementation, cx, name)) else {
                    return false;
                };

                // 5. Let desc be a newly created Property Descriptor with no fields.
                // 6. Set desc.[[Value]] to the result of converting value to a JavaScript value.
                let value = cx
                    .with_brand(|cx| value.to_js(cx))
                    .expect("a named property converts to a JS value");
                *out_value = value.to_raw();
                true
            }
        "#});

        //     7. If O implements an interface with a named property setter, then set desc.[[Writable]] to true,
        //        otherwise set it to false.
        //     8. If O implements an interface with the [LegacyUnenumerableNamedProperties] extended attribute, then
        //        set desc.[[Enumerable]] to false, otherwise set it to true.
        //     9. Set desc.[[Configurable]] to true.
        //     10. Return desc.
        // NB: The wrapper constructs the descriptor.
    }

    // 3. Return OrdinaryGetOwnProperty(O, P).
    // NB: The wrapper performs the ordinary lookup.
    hooks
}

pub fn supported_property_names(module: &Ident, has_descendants: bool) -> Source {
    let names = entry_point(module, "supported_property_names");
    let supported = entry_point(module, "is_supported_property_name");
    let receiver = if has_descendants {
        Expr::new("receiver_of(wrapper)")
    } else {
        Expr::new("interface::implementation_of::<Implementation>(wrapper)")
    };
    rust! {r#"
        /// # Safety
        /// The wrapper must be live and append must accept names and take ownership of each string.
        pub(crate) unsafe extern "C" fn $names(
            wrapper: *mut c_void,
            names: *mut c_void,
            append: unsafe extern "C" fn(*mut c_void, usize),
        ) {
            // SAFETY: The caller passes a live wrapper.
            let (vm, realm, wrapper) = unsafe { interface::wrapper_entry_point_arguments(wrapper) };
            let implementation = $receiver;
            let cx = crate::bindings::CallContext::new(vm, realm);
            for name in cx.with_brand(|cx| Implementation::supported_property_names(&implementation, cx)) {
                // SAFETY: append takes the reference handed out by into_raw().
                unsafe { append(names, Utf16FlyString::from_utf16_string(&name).into_raw()) };
            }
        }

        /// # Safety
        /// The caller passes a live wrapper of this interface and a live fly string.
        pub(crate) unsafe extern "C" fn $supported(
            wrapper: *mut c_void,
            name: usize,
        ) -> bool {
            // SAFETY: The caller passes a live wrapper.
            let (vm, realm, wrapper) = unsafe { interface::wrapper_entry_point_arguments(wrapper) };
            // SAFETY: The caller passes a live fly string.
            let name = Utf16String::from(unsafe { Utf16FlyString::from_raw_borrowed(name) });
            let implementation = $receiver;
            let cx = crate::bindings::CallContext::new(vm, realm);
            cx.with_brand(|cx| {
                <Implementation as interface::Wrappable>::is_supported_property_name(&implementation, cx, &name)
                    .unwrap_or_else(|| Implementation::supported_property_names(&implementation, cx).contains(&name))
            })
        }
    "#}
}

// https://webidl.spec.whatwg.org/#invoke-indexed-setter
pub fn invoke_indexed_setter(module: &Ident, operation: &Setter) -> Source {
    // 1. Let index be the result of calling ? ToUint32(P).
    // 2. Let creating be true if index is not a supported property index, and false otherwise.
    // 3. Let operation be the operation used to declare the indexed property setter.
    // NB: The wrapper passes a converted index and selects the hook according to whether the property exists.
    let mut hooks = Source::default();
    // 4. Let T be the type of the second argument of operation.
    // 5. Let value be the result of converting V to an IDL value of type T.
    let conversion = &operation.conversion;

    // 6. If operation was defined without an identifier, then:
    let names: &[&str] = if operation.method.is_none() {
        //     1. If creating is true, then perform the steps listed in the interface description to set the value of a
        //        new indexed property with index as the index and value as the value.
        //     2. Otherwise, creating is false. Perform the steps listed in the interface description to set the value
        //        of an existing indexed property with index as the index and value as the value.
        &[
            "set_value_of_new_indexed_property",
            "set_value_of_existing_indexed_property",
        ]
    // 7. Otherwise, operation was defined with an identifier. Perform the method steps of operation with O as this and
    //    « index, value » as the argument values.
    } else {
        &["set_value_of_indexed_property"]
    };
    for &name in names {
        let hook = entry_point(module, name);
        let method = operation.method.clone().unwrap_or_else(|| Ident::new(name));
        let call = property_call(&method, &["index", "idl_value"], operation.ce_reactions);
        if !hooks.is_empty() {
            hooks.newline();
        }
        hooks.append(&rust! {r#"
            /// # Safety
            /// The caller passes a live wrapper of this interface and the raw bits of a live value.
            pub(crate) unsafe extern "C" fn $hook(
                wrapper: *mut core::ffi::c_void,
                index: u32,
                value: u64,
            ) -> libjs_rust::api::RawNativeFunctionResult {
                // SAFETY: The caller passes a live wrapper.
                let (vm, realm, wrapper) = unsafe { interface::wrapper_entry_point_arguments(wrapper) };
                // SAFETY: The caller passes the raw bits of a live value.
                let v = unsafe { Value::from_raw(value) };
                let steps = || -> ThrowCompletionOr<Value> {
                    let implementation = interface::implementation_of::<Implementation>(wrapper);
                    let cx = crate::bindings::CallContext::new(vm, realm);
                    $conversion
                    $call
                    result.map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
                    Ok(Value::UNDEFINED)
                };
                libjs_rust::api::RawNativeFunctionResult::from_completion(steps())
            }
        "#});
    }
    hooks
}

// https://webidl.spec.whatwg.org/#invoke-named-setter
pub fn invoke_named_setter(module: &Ident, operation: &Setter) -> Source {
    // 1. Let creating be true if P is not a supported property name, and false otherwise.
    // 2. Let operation be the operation used to declare the named property setter.
    // NB: The wrapper selects the hook according to whether the property exists.
    let mut hooks = Source::default();

    // 3. Let T be the type of the second argument of operation.
    // 4. Let value be the result of converting V to an IDL value of type T.
    let conversion = &operation.conversion;

    // 5. If operation was defined without an identifier, then:
    let names: &[&str] = if operation.method.is_none() {
        // 1. If creating is true, then perform the steps listed in the interface description to set the value of a new
        //    named property with P as the name and value as the value.
        // 2. Otherwise, creating is false. Perform the steps listed in the interface description to set the value of
        //    an existing named property with P as the name and value as the value.
        &[
            "set_value_of_new_named_property",
            "set_value_of_existing_named_property",
        ]
    // 6. Otherwise, operation was defined with an identifier. Perform the method steps of operation with O as this and
    //    « P, value » as the argument values.
    } else {
        &["set_value_of_named_property"]
    };
    for &name in names {
        let hook = entry_point(module, name);
        let method = operation.method.clone().unwrap_or_else(|| Ident::new(name));
        let call = property_call(&method, &["name", "idl_value"], operation.ce_reactions);
        if !hooks.is_empty() {
            hooks.newline();
        }
        hooks.append(&rust! {r#"
            /// # Safety
            /// The caller passes a live wrapper of this interface, a live fly string and a live value.
            pub(crate) unsafe extern "C" fn $hook(
                wrapper: *mut c_void,
                name: usize,
                value: u64,
            ) -> libjs_rust::api::RawNativeFunctionResult {
                // SAFETY: The caller passes a live wrapper.
                let (vm, realm, wrapper) = unsafe { interface::wrapper_entry_point_arguments(wrapper) };
                // SAFETY: The caller passes a live fly string.
                let name = Utf16String::from(unsafe { Utf16FlyString::from_raw_borrowed(name) });
                // SAFETY: The caller passes the raw bits of a live value.
                let v = unsafe { Value::from_raw(value) };
                let implementation = interface::implementation_of::<Implementation>(wrapper);
                let cx = crate::bindings::CallContext::new(vm, realm);
                let steps = || -> ThrowCompletionOr<Value> {
                    $conversion
                    $call
                    result.map_err(|exception| exception.throw_in_current_realm(cx.vm()))?;
                    Ok(Value::UNDEFINED)
                };
                libjs_rust::api::RawNativeFunctionResult::from_completion(steps())
            }
        "#});
    }
    hooks
}

// https://webidl.spec.whatwg.org/#legacy-platform-object-delete
pub fn legacy_platform_object_delete(module: &Ident, operation: &Deleter) -> Source {
    // 1. If O supports indexed properties and P is an array index, then:
    //     1. Let index be the result of calling ! ToUint32(P).
    //     2. If index is not a supported property index, then return true.
    //     3. Return false.
    // 2. If O supports named properties, O does not implement an interface with the [Global] extended attribute and
    //    the result of calling the named property visibility algorithm with property name P and object O is true,
    //    then:
    //     1. If O does not implement an interface with a named property deleter, then return false.
    // NB: The wrapper calls this hook only for a visible named property with a deleter.

    //     2. Let operation be the operation used to declare the named property deleter.
    //     3. If operation was defined without an identifier, then:
    let method = if operation.method.is_none() {
        //         1. Perform the steps listed in the interface description to delete an existing named property with P
        //            as the name.
        //         2. If the steps indicated that the deletion failed, then return false.
        Ident::new("delete_existing_named_property")
    //     4. Otherwise, operation was defined with an identifier:
    } else {
        //         1. Perform method steps of operation with O as this and « P » as the argument values.
        //         2. If operation was declared with a return type of boolean and the steps returned false, then
        //            return false.
        operation.method.clone().unwrap()
    };
    let hook = entry_point(module, "delete_value");
    let call = property_call(&method, &["name"], operation.ce_reactions);

    //     5. Return true.
    // NB: The wrapper treats a false completion as failure and undefined as success.
    let outcome = if operation.returns_boolean {
        Expr::new("libjs_rust::api::Value::from_bool")
    } else {
        Expr::new("|()| libjs_rust::api::Value::UNDEFINED")
    };
    let deleter = rust! {r#"
        /// # Safety
        /// The caller passes a live wrapper of this interface and a live fly string.
        pub(crate) unsafe extern "C" fn $hook(
            wrapper: *mut c_void,
            name: usize,
        ) -> libjs_rust::api::RawNativeFunctionResult {
            // SAFETY: The caller passes a live wrapper.
            let (vm, realm, wrapper) = unsafe { interface::wrapper_entry_point_arguments(wrapper) };
            // SAFETY: The caller passes a live fly string.
            let name = Utf16String::from(unsafe { Utf16FlyString::from_raw_borrowed(name) });
            let implementation = interface::implementation_of::<Implementation>(wrapper);
            let cx = crate::bindings::CallContext::new(vm, realm);
            $call
            let result = result
                .map($outcome)
                .map_err(|exception| exception.throw_in_current_realm(cx.vm()));
            libjs_rust::api::RawNativeFunctionResult::from_completion(result)
        }
    "#};

    // 3. If O has an own property with name P, then:
    //     1. If the property is not configurable, then return false.
    //     2. Otherwise, remove the property from O.
    // 4. Return true.
    // NB: The wrapper handles ordinary deletion.
    deleter
}

fn property_call(method: &Ident, values: &[&str], ce_reactions: bool) -> Source {
    let arguments = Arguments::new(
        ["&implementation", "cx"]
            .into_iter()
            .chain(values.iter().copied())
            .map(Expr::new),
    );
    if ce_reactions {
        rust! {r#"
            let result = crate::bindings::with_custom_element_reactions(|| {
                cx.with_brand(|cx| Implementation::$method$arguments)
            });
        "#}
    } else {
        rust!("let result = cx.with_brand(|cx| Implementation::$method$arguments);")
    }
}
