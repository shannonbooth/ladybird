/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use super::overload::{Overload, overload_resolution_algorithm};
use super::{Expr, HostReceiver, Ident, Literal, Path, Return, Source, Target, native_call, rust};
use crate::overloads::compute_the_effective_overload_set;
use crate::types::TypeMapper;

fn receiver_context(target: Target<'_>, context: Expr) -> (Expr, Source) {
    if matches!(
        target,
        Target::InstanceInCallerRealm(_)
            | Target::LegacyLenientThis {
                needs_caller_realm: true,
                ..
            }
    ) {
        let context = rust! {r#"
            let realm = vm.current_realm().expect("a native function runs in a realm");
            let cx = CallContext::new(vm, realm);
        "#};
        (Expr::new("_"), context)
    } else {
        (context, Source::default())
    }
}

pub enum Getter {
    ObservableArray(Ident),
    Method(Path, Return),
    Inherited(Expr, Path, Return),
    EventHandler,
}

impl Getter {
    pub(super) fn method_result(&self) -> Option<&Return> {
        match self {
            Self::Method(_, result) | Self::Inherited(_, _, result) => Some(result),
            Self::ObservableArray(_) | Self::EventHandler => None,
        }
    }
}

pub enum Setter {
    ObservableArray(Ident),
    Replaceable,
    LegacyLenientSetter,
    PutForwards(String),
    Method {
        method: Path,
        conversion: Source,
        script_value: bool,
        ce_reactions: bool,
    },
    EventHandler(Option<Path>),
}

pub(super) fn vm_type(script_arguments: bool) -> &'static str {
    if script_arguments {
        "crate::bindings::world::NativeCall<'_>"
    } else {
        "Vm"
    }
}

pub(super) fn with_context(script_arguments: bool, body: Source) -> Source {
    if script_arguments {
        rust! {r#"
            vm.with_context(&cx, |cx| {
                $body
            })
        "#}
    } else {
        rust! {r#"
            cx.with_brand(|cx| {
                $body
            })
        "#}
    }
}

fn signature(function: &Ident, target: Target<'_>, script_arguments: bool) -> Expr {
    let vm = vm_type(script_arguments);
    let receiver = match target {
        Target::Host(_, HostReceiver::Exact) => ", implementation: Ref<Implementation>, cx: CallContext<'_>",
        Target::Host(_, _) => ", implementation: Receiver, cx: CallContext<'_>",
        _ => "",
    };
    Expr::new(format!("{function}(vm: &{vm}{receiver})"))
}

// https://webidl.spec.whatwg.org/#dfn-attribute-getter
pub fn attribute_getter(
    mapper: &TypeMapper<'_, '_>,
    target: Target<'_>,
    getter: &Ident,
    implementation: Getter,
) -> Result<Source, String> {
    let getter = signature(getter, target, false);
    let id = Literal(target.name());
    let promise = implementation.method_result().is_some_and(Return::is_promise);
    let event_handler = matches!(implementation, Getter::EventHandler);
    let observable_array = matches!(implementation, Getter::ObservableArray(_));
    // 1. Let steps be the following series of steps:
    let mut receiver = rust! {r#"
        //     1. Try running the following steps:
        //         1. Let idlObject be null.
        //         2. If target is an interface, and attribute is a regular attribute:
    "#};
    if target.is_instance() {
        rust! {receiver, r#"
            //             1. Let jsValue be the this value, if it is not null or undefined, or realm’s global object
            //                otherwise. (This will subsequently cause a TypeError in a few steps, if the global
            //                object does not implement target and [LegacyLenientThis] is not specified.)
        "#}
        let lenient = matches!(target, Target::LegacyLenientThis { .. });
        if lenient {
            rust! {receiver, r#"
                let mut js_value = vm.this_value();
                if js_value.is_nullish() {
                    let realm = vm.current_realm().expect("a native function runs in a realm");
                    js_value = Value::from_object(realm.global_object());
                }
            "#}
        }
        rust! {receiver, r#"
            //             2. If jsValue is a platform object, then perform a security check, passing jsValue,
            //                attribute’s identifier, and "getter".
        "#}
        if lenient {
            rust! {receiver, r#"
                interface::perform_a_security_check(vm, js_value, $id, SecurityCheckType::Getter)?;
            "#}
        }
        rust! {receiver, r#"
            //             3. If jsValue does not implement target, then:
        "#}
        if lenient {
            rust! {receiver, r#"
                if !js_value.is_object() || !interface::is_wrapper_of::<Implementation>(&js_value.as_object()) {
                    //                 1. If attribute was specified with the [LegacyLenientThis] extended attribute,
                    //                    then return undefined.
                    return Ok(Value::UNDEFINED);
                }
            "#}
        } else {
            rust! {receiver, r#"
                //                 2. Otherwise, throw a TypeError.
            "#}
        }
        if observable_array {
            rust! {receiver, r#"
                let (js_value, realm) = this_object(
                    vm, Implementation::wrapper_class(), Implementation::NAME, $id, SecurityCheckType::Getter,
                )?;
            "#}
        }
        rust! {receiver, r#"
            //             4. If attribute’s type is an observable array type, then return jsValue’s backing
            //                observable array exotic object for attribute.
        "#}
        if !observable_array {
            rust! {receiver, r#"
                //             5. Set idlObject to the IDL interface type value that represents a reference to jsValue.
            "#}
            if !matches!(target, Target::Host(..)) {
                let context = Expr::new(if event_handler { "_" } else { "cx" });
                let (context, caller_realm) = receiver_context(target, context);
                rust! {receiver, r#"
                    let (implementation, $context) = Implementation::this_implementation(vm, $id, SecurityCheckType::Getter)?;
                    $caller_realm
                "#}
            }
        }
    } else {
        rust! {receiver, r#"
            let cx = CallContext::new(vm, vm.current_realm().expect("a native function runs in a realm"));
        "#}
    }
    let body = if let Getter::ObservableArray(array) = implementation {
        rust! {r#"
            let oa = $array::backing_array(vm, realm, js_value);
            Ok(Value::from_object(oa.upcast::<Object>()))
        "#}
    } else {
        let (call, conversion) = match implementation {
            Getter::Method(method, result) => native_call(mapper, target.receiver(), &method, &[], result, false)?,
            Getter::Inherited(receiver, method, result) => {
                native_call(mapper, Some(receiver), &method, &[], result, false)?
            }
            Getter::ObservableArray(_) => unreachable!(),
            Getter::EventHandler => {
                let event_type = Literal(target.name().strip_prefix("on").unwrap());
                let call = rust! {r#"
                    let object: &Implementation = &implementation;
                    let result = crate::bindings::event_target::event_handler_attribute(vm, object, $event_type);
                "#};
                (call, rust!("Ok(result)"))
            }
        };

        let body = rust! {r#"
            //         3. Let R be the result of running the getter steps of attribute with idlObject as this.
            $call

            //         4. Return the result of converting R to a JavaScript value of the type attribute is declared
            //            as.
            $conversion
        "#};
        if event_handler {
            body
        } else {
            rust! {r#"
                cx.with_brand(|cx| {
                    $body
                })
            "#}
        }
    };
    let steps = rust! {r#"
        $receiver

        $body
    "#};
    let exception = rust! {r#"
        // And then, if an exception E was thrown:
        //     1. If attribute’s type is a promise type, then return ! Call(%Promise.reject%, %Promise%, «E»).
        //     2. Otherwise, end these steps and allow the exception to propagate.
    "#};
    let steps = if promise {
        rust! {r#"
            let steps = || -> ThrowCompletionOr<Value> {
                $steps
            };
            $exception
            // AD-HOC: Reject a fresh promise capability directly instead of calling %Promise.reject%.
            crate::bindings::promise::reject_on_exception(vm, steps())
        "#}
    } else {
        rust! {r#"
            $steps
            $exception
        "#}
    };
    let steps = rust! {r#"
        // https://webidl.spec.whatwg.org/#dfn-attribute-getter
        pub(super) fn $getter -> ThrowCompletionOr<Value> {
            $steps
        }
    "#};

    // 2. Let name be the string "get " prepended to attribute’s identifier.
    // 3. Let F be CreateBuiltinFunction(steps, 0, name, « », realm).
    // 4. Return F.
    // NB: define_attribute creates the built-in function when installing the property.
    Ok(steps)
}

pub enum Operation {
    DefaultToJson,
    Method {
        method: Path,
        arguments: Vec<Expr>,
        result: Return,
        ce_reactions: bool,
    },
}

impl Operation {
    pub(super) fn returns_promise(&self) -> bool {
        matches!(self, Self::Method { result, .. } if result.is_promise())
    }
}

// https://webidl.spec.whatwg.org/#dfn-create-operation-function
pub fn create_operation_function(
    mapper: &TypeMapper<'_, '_>,
    target: Target<'_>,
    function: &Ident,
    operations: Vec<Overload<'_, Operation>>,
) -> Result<(Source, usize), String> {
    // 1. Let id be op’s identifier.
    let promise = operations[0].call.returns_promise();
    let script_arguments = operations
        .iter()
        .any(|operation| super::argument::has_script_arguments(mapper.model, operation.parameters));
    let signature = signature(function, target, script_arguments);
    let id = Literal(target.name());

    // 2. Let steps be the following series of steps, given function argument values args:
    let mut receiver = rust! {r#"
        //     1. Try running the following steps:
        //         1. Let idlObject be null.
        //         2. If target is an interface, and op is not a static operation:
        //             1. Let jsValue be the this value, if it is not null or undefined, or realm’s global object
        //                otherwise. (This will subsequently cause a TypeError in a few steps, if the global
        //                object does not implement target.)
        //             2. If jsValue is a platform object, then perform a security check, passing jsValue, id, and
        //                "method".
        //             3. If jsValue does not implement the interface target, throw a TypeError.
        //             4. Set idlObject to the IDL interface type value that represents a reference to jsValue.
    "#};
    if matches!(target, Target::Host(..)) {
        // NB: The entry receives the checked implementation from the adapter or JIT.
    } else if target.is_instance() {
        let (context, caller_realm) = receiver_context(target, Expr::new("cx"));
        rust! {receiver, r#"
            let (implementation, $context) = Implementation::this_implementation(vm, $id, SecurityCheckType::Method)?;
            $caller_realm
        "#}
    } else {
        rust! {receiver, r#"
            let realm = vm.current_realm().expect("a native function runs in a realm");
        "#}
    }
    let mut steps = rust! {r#"
        $receiver

        //         3. Let n be the size of args.
        //         4. Compute the effective overload set for regular operations (if op is a regular operation) or for
        //            static operations (if op is a static operation) with identifier id on target and with argument
        //            count n, and let S be the result.
        //         5. Let <operation, values> be the result of passing S and args to the overload resolution
        //            algorithm.
    "#};
    let mut calls = Vec::new();
    for Overload {
        parameters,
        call: operation,
    } in operations
    {
        let start = rust! {r#"
            //         6. Let R be null.
            //         7. If operation is declared with a [Default] extended attribute, then:
            //             1. Assert: operation has default method steps.
            //             2. Set R to the result of running the default method steps for operation, with
            //                idlObject as this and values as the argument values.
        "#};
        let otherwise = rust! {r#"
            //         8. Otherwise, set R to the result of running the method steps of operation, with idlObject as
            //            this and values as the argument values.
        "#};
        let end = rust! {r#"
            //         9. Return R, converted to a JavaScript value.
        "#};
        let body = match operation {
            Operation::DefaultToJson => rust! {r#"
                $start
                let result = default_to_json(&implementation, cx)?;
                $otherwise
                $end
                Ok(Value::from_object(result))
            "#},
            Operation::Method {
                method,
                arguments,
                result,
                ce_reactions,
            } => {
                let brands = super::argument::branded_arguments(mapper.model, parameters)?;
                let (call, conversion) =
                    native_call(mapper, target.receiver(), &method, &arguments, result, ce_reactions)?;
                let context = if target.is_instance() {
                    Source::default()
                } else {
                    rust!("let cx = CallContext::new(vm, realm);")
                };
                let invoke = with_context(
                    script_arguments,
                    rust! {r#"
                    $brands
                    $start
                    $otherwise
                    $call

                    $end
                    $conversion
                "#},
                );
                rust! {r#"
                    $context
                    $invoke
                "#}
            }
        };
        calls.push(Overload { parameters, call: body });
    }
    steps.append(&overload_resolution_algorithm(mapper, &calls, target.name())?);

    let exception = rust! {r#"
        // And then, if an exception E was thrown:
        //     1. If op has a return type that is a promise type, then return ! Call(%Promise.reject%, %Promise%, «E»).
        //     2. Otherwise, end these steps and allow the exception to propagate.
    "#};
    let steps = if promise {
        rust! {r#"
            let steps = || -> ThrowCompletionOr<Value> {
                $steps
            };
            $exception
            // AD-HOC: Reject a fresh promise capability directly instead of calling %Promise.reject%.
            crate::bindings::promise::reject_on_exception(vm, steps())
        "#}
    } else {
        rust! {r#"
            $steps
            $exception
        "#}
    };

    // 3. Compute the effective overload set for regular operations (if op is a regular operation) or for static
    //    operations (if op is a static operation) with identifier id on target and with argument count 0, and let
    //    S be the result.
    let s = compute_the_effective_overload_set(calls.iter().map(|overload| overload.parameters), 0);

    // 4. Let length be the length of the shortest type list of the entries in S.
    let length = s.iter().map(|entry| entry.types.len()).min().unwrap();

    // 5. Let F be CreateBuiltinFunction(steps, length, id, « », realm).
    // 6. Return F.
    // NB: define_operation creates the built-in function when installing the property.
    let function = rust! {r#"
        // https://webidl.spec.whatwg.org/#dfn-create-operation-function
        fn $signature -> ThrowCompletionOr<Value> {
            $steps
        }
    "#};
    Ok((function, length))
}

// https://webidl.spec.whatwg.org/#dfn-attribute-setter
pub fn attribute_setter(target: Target<'_>, setter: &Ident, implementation: Setter) -> Source {
    let script_value = matches!(
        implementation,
        Setter::EventHandler(Some(_)) | Setter::Method { script_value: true, .. }
    );
    let setter = signature(setter, target, script_value);
    let id = Literal(target.name());
    let read = if script_value {
        Expr::new("vm.script_argument(0)")
    } else {
        Expr::new("vm.argument(0)")
    };
    // 1. If target is a namespace:
    //     1. Assert: attribute is read only.
    //     2. Return undefined.
    // NB: The caller rejects writable namespace attributes and installs only the getter.
    // 2. If attribute is read only and does not have a [LegacyLenientSetter], [PutForwards] or [Replaceable]
    //    extended attribute, return undefined; there is no attribute setter function.
    // 3. Assert: attribute’s type is not a promise type.
    // 4. Let steps be the following series of steps:
    let value = Ident::new(if matches!(implementation, Setter::LegacyLenientSetter) {
        "_v"
    } else {
        "v"
    });
    let mut body = rust! {r#"
        //     1. Let V be undefined.
        //     2. If any arguments were passed, then set V to the value of the first argument passed.
        let $value = $read;

        //     3. Let id be attribute’s identifier.
        //     4. Let idlObject be null.
        //     5. If attribute is a regular attribute:
        //         1. Let jsValue be the this value, if it is not null or undefined, or realm’s global object
        //            otherwise. (This will subsequently cause a TypeError in a few steps, if the global object
        //            does not implement target and [LegacyLenientThis] is not specified.)
    "#};
    let lenient = matches!(target, Target::LegacyLenientThis { .. });
    let replaceable = matches!(implementation, Setter::Replaceable);
    if lenient {
        rust! {body, r#"
            let mut js_value = vm.this_value();
            if js_value.is_nullish() {
                let realm = vm.current_realm().expect("a native function runs in a realm");
                js_value = Value::from_object(realm.global_object());
            }
        "#}
    }
    rust! {body, r#"
        //         2. If jsValue is a platform object, then perform a security check, passing jsValue, id, and
        //            "setter".
    "#}
    if lenient {
        rust! {body, r#"
            interface::perform_a_security_check(vm, js_value, $id, SecurityCheckType::Setter)?;
        "#}
    }
    rust! {body, r#"
        //         3. Let validThis be true if jsValue implements target, or false otherwise.
    "#}
    if lenient && !replaceable {
        rust! {body, r#"
            let valid_this = js_value.is_object() && interface::is_wrapper_of::<Implementation>(&js_value.as_object());
        "#}
    }
    rust! {body, r#"
        //         4. If validThis is false and attribute was not specified with the [LegacyLenientThis] extended
        //            attribute, then throw a TypeError.
    "#}
    if !lenient
        && matches!(
            implementation,
            Setter::Replaceable | Setter::PutForwards(_) | Setter::LegacyLenientSetter
        )
    {
        let js_value = Ident::new(if matches!(implementation, Setter::LegacyLenientSetter) {
            "_js_value"
        } else {
            "js_value"
        });
        rust! {body, r#"
            let ($js_value, _) = this_object(
                vm,
                Implementation::wrapper_class(),
                Implementation::NAME,
                $id,
                SecurityCheckType::Setter,
            )?;
        "#}
    }
    if replaceable {
        let object = if lenient {
            rust!("let js_value = crate::bindings::conversions::to_object(vm, js_value)?;")
        } else {
            Source::default()
        };
        rust! {body, r#"
            //         5. If attribute is declared with the [Replaceable] extended attribute, then:
            //             1. Perform ? CreateDataPropertyOrThrow(jsValue, id, V).
            $object
            js_value.create_data_property_or_throw(vm, const { &libjs_rust::api::PropertyKey::from_constant_string($id) }, v)?;
            //             2. Return undefined.
            Ok(Value::UNDEFINED)
        "#}
    } else if lenient {
        rust! {body, r#"
            //         6. If validThis is false, then return undefined.
            if !valid_this {
                return Ok(Value::UNDEFINED);
            }
        "#}
    }
    if matches!(implementation, Setter::LegacyLenientSetter) {
        rust! {body, r#"
            //         7. If attribute is declared with a [LegacyLenientSetter] extended attribute, then return
            //            undefined.
            Ok(Value::UNDEFINED)
        "#}
    //         8. If attribute is declared with a [PutForwards] extended attribute, then:
    } else if let Setter::PutForwards(forward_id) = &implementation {
        let forward_id = Literal(forward_id);
        if lenient {
            rust!(body, "let js_value = js_value.as_object();");
        }
        rust! {body, r#"

            //             1. Let Q be ? Get(jsValue, id).
            let q = js_value.get(vm, const { &libjs_rust::api::PropertyKey::from_constant_string($id) })?;

            //             2. If Q is not an Object, then throw a TypeError.
            if !q.is_object() {
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&$id]);
            }

            //             3. Let forwardId be the identifier argument of the [PutForwards] extended attribute.
            let forward_id = const { &libjs_rust::api::PropertyKey::from_constant_string($forward_id) };

            //             4. Perform ? Set(Q, forwardId, V, false).
            q.as_object().set(vm, forward_id, v, libjs_rust::api::ShouldThrowExceptions::No)?;

            //             5. Return undefined.
            Ok(Value::UNDEFINED)
        "#}
    } else if !replaceable {
        rust! {body, r#"
            //         9. Set idlObject to the IDL interface type value that represents a reference to jsValue.
        "#}
        if matches!(implementation, Setter::ObservableArray(_)) {
            rust! {body, r#"
                let (idl_object, realm) = this_object(
                    vm, Implementation::wrapper_class(), Implementation::NAME, $id, SecurityCheckType::Setter,
                )?;
            "#}
        } else if !matches!(target, Target::Host(..)) {
            let context = Expr::new(if matches!(implementation, Setter::EventHandler(None)) {
                "_"
            } else {
                "cx"
            });
            let (context, caller_realm) = receiver_context(target, context);
            rust! {body, r#"
                let (implementation, $context) = Implementation::this_implementation(vm, $id, SecurityCheckType::Setter)?;
                $caller_realm
            "#}
        }
        rust! {body, r#"
            //         10. If attribute’s type is an observable array type with type argument T:
        "#}
        if let Setter::ObservableArray(array) = implementation {
            rust! {body, r#"
                use crate::webidl::observable_array::{self, ObservableArrayType};

                //             1. Let newValues be the result of converting V to an IDL value of type sequence<T>.
                let new_values = conversions::sequence_from_js(vm, v, libjs_rust::api::MarkedVec::new(vm), |value| {
                    $array::convert(vm, realm, value)
                })?;

                //             2. Let oa be idlObject’s attribute’s backing observable array exotic object.
                let oa = $array::backing_array(vm, realm, idl_object);

                //             3. Set the length of oa.[[ProxyHandler]] to 0.
                observable_array::set_the_length::<$array>(vm, oa, Value::from_i32(0))?;

                //             4. Let i be 0.
                //             5. While i < newValues’s size:
                for i in 0..new_values.len() {
                    //                 1. Perform the algorithm steps given by oa.[[ProxyHandler]].[[SetAlgorithm]],
                    //                    given newValues[i] and i.
                    let value = new_values.get(i).unwrap();
                    $array::set_an_indexed_value(vm, oa, &value, i as u32)?;

                    //                 2. Append newValues[i] to oa.[[ProxyHandler]].[[BackingList]].
                    observable_array::append_to_backing_list(oa, value);
                }
                //             6. Return undefined.
                Ok(Value::UNDEFINED)
            "#}
        } else {
            let (conversion, call) = match implementation {
                Setter::Replaceable
                | Setter::LegacyLenientSetter
                | Setter::PutForwards(_)
                | Setter::ObservableArray(_) => unreachable!(),
                Setter::Method {
                    method,
                    conversion,
                    script_value,
                    ce_reactions,
                } => {
                    let mut invoke = if !script_value {
                        rust!("cx.with_brand(|cx| $method(&implementation, cx, idl_value))")
                    } else {
                        rust! {r#"
                            vm.with_context(&cx, |cx| $method(&implementation, cx, idl_value))
                        "#}
                    };
                    if ce_reactions {
                        invoke = rust! {r#"
                            crate::bindings::with_custom_element_reactions(|| {
                                $invoke
                            })
                        "#};
                    }
                    invoke.chain(&rust!(".or_throw(cx.vm())?;"));
                    (conversion, invoke)
                }
                Setter::EventHandler(None) => {
                    let event_type = Literal(target.name().strip_prefix("on").unwrap());
                    let call = rust! {r#"
                        let object: &Implementation = &implementation;
                        crate::bindings::event_target::set_event_handler_attribute(vm, object, $event_type, v);
                    "#};
                    (Source::default(), call)
                }
                Setter::EventHandler(Some(method)) => {
                    let call = rust! {r#"
                        vm.with_context(&cx, |cx| $method(&implementation, cx, v));
                    "#};
                    (Source::default(), call)
                }
            };
            rust! {body, r#"
                //     6. Let idlValue be determined as follows:
                // attribute’s type is an enumeration
                //         1. Let S be ? ToString(V).
                //         2. If S is not one of the enumeration’s values, then return undefined.
                //         3. Otherwise, idlValue is the enumeration value equal to S.
                // Otherwise
                // idlValue is the result of converting V to an IDL value of attribute’s type.
                $conversion

                //     7. Perform the setter steps of attribute, with idlObject as this and idlValue as the given value.
                $call

                //     8. Return undefined
                Ok(Value::UNDEFINED)
            "#}
        }
    }
    let steps = rust! {r#"
        // https://webidl.spec.whatwg.org/#dfn-attribute-setter
        fn $setter -> ThrowCompletionOr<Value> {
            $body
        }
    "#};

    // 5. Let name be the string "set " prepended to attribute’s identifier.
    // 6. Let F be CreateBuiltinFunction(steps, 1, name, « », realm).
    // 7. Return F.
    // NB: define_attribute creates the built-in function when installing the property.
    steps
}

pub fn css_property_accessors() -> Source {
    rust! {r#"
        fn property_getter(
            vm: &Vm,
            property: &crate::css::css_style_properties::CSSPropertyAccessor,
        ) -> ThrowCompletionOr<Value> {
            let (implementation, cx) = Implementation::this_implementation(vm, property.property_name(), SecurityCheckType::Getter)?;
            cx.with_brand(|cx| {
                let result = Implementation::property_value(&implementation, cx, property)
                    .or_throw(cx.vm())?;
                result.to_js(cx)
            })
        }

        fn property_setter(
            vm: &Vm,
            property: &crate::css::css_style_properties::CSSPropertyAccessor,
        ) -> ThrowCompletionOr<Value> {
            let value = vm.argument(0);
            let (implementation, cx) = Implementation::this_implementation(vm, property.property_name(), SecurityCheckType::Setter)?;
            let idl_value = conversions::to_dom_string_treating_null_as_empty(vm, value)?;
            crate::bindings::with_custom_element_reactions(|| {
                cx.with_brand(|cx| Implementation::set_property_value(&implementation, cx, property, idl_value))
            })
            .or_throw(cx.vm())?;
            Ok(Value::UNDEFINED)
        }
    "#}
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn promise_getter_rejects_exceptions_from_the_entire_call() {
        let model = crate::resolve::Model::resolve(&[]).unwrap();
        let getter = attribute_getter(
            &TypeMapper::new(&model),
            Target::Instance("ready"),
            &Ident::new("ready_getter"),
            Getter::Method(Path::new("Implementation::ready"), Return::Promise),
        )
        .unwrap();
        let source = getter.as_str();
        let start = source.find("let steps = ||").unwrap();
        let receiver = source.find("this_implementation(").unwrap();
        let call = source.find("Implementation::ready(").unwrap();
        let result = source.find("cx.return_value(result)").unwrap();
        let reject = source.find("reject_on_exception(vm, steps())").unwrap();
        assert!(start < receiver && receiver < call && call < result && result < reject);
        assert_eq!(source.matches("reject_on_exception(").count(), 1);
    }
}
