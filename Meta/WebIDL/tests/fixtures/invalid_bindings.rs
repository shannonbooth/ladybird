/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libjs_rust::api::{Gc, Object, Trace, Vm};

use crate::bindings::interface::{InlineClass, WrapperClass, inherits};
use crate::bindings::world::{self, NativeCall};
use crate::encoding::text_encoder::TextEncoder;
use crate::geometry::dom_point::DOMPoint;

const WRONG_CLASS: &WrapperClass<DOMPoint> = &super::wrapper_classes::TEXT_ENCODER_WRAPPER_HOST_CLASS; //~ E0308
const WRONG_PARENT: InlineClass<DOMPoint> = InlineClass::<TextEncoder>::new().parent(); //~ E0277

#[repr(C)]
#[derive(Trace)]
struct Misplaced {
    other: u64,
    parent: DOMPoint,
}

inherits!(Misplaced, DOMPoint, parent); //~ E0080

#[derive(Trace)]
struct Indirect {
    parent: crate::bindings::interface::Ref<DOMPoint>,
}

inherits!(Indirect, DOMPoint, parent); //~ E0308

fn escape(vm: &Vm) -> world::Value<'static> {
    world::with_native_call(vm, |call| call.script_argument(0)) //~ lifetime may not live long enough
}

fn nested(vm: &Vm, outer: &NativeCall<'_>) {
    fn same_call<'w>(_: &NativeCall<'w>, _: world::Value<'w>) {}
    world::with_native_call(vm, |inner| {
        same_call(outer, inner.script_argument(0)); //~ E0521
    });
}

fn arbitrary_object(object: Gc<Object>) -> world::Object<'static> {
    world::Object::new(object) //~ E0624
}
