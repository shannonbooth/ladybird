/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use libjs_rust::api::{
    ErrorKind, ErrorType, FunctionObject, Gc, IteratorHint, IteratorRecord, NAMES, PropertyKey, ThrowCompletionOr,
    Trace, Value, Vm, call, create_async_from_sync_iterator, get_iterator_from_method, iterator_complete,
    iterator_next, iterator_value,
};

use crate::bindings::Exception;
use crate::bindings::async_iterable::END_OF_ITERATION;
use crate::bindings::conversions::{ToJs, iterator_method};
use crate::bindings::world::{self, BrandedCallContext, StoredPromise, StoredValue, ToWorldValue};

#[derive(Clone, Copy, Trace)]
pub(crate) struct Method {
    function: StoredValue,
    #[gc(untraced)]
    kind: IteratorHint,
}

impl Method {
    fn new(function: Gc<FunctionObject>, kind: IteratorHint) -> Self {
        Self {
            function: Value::from_object(function).into(),
            kind,
        }
    }

    pub(crate) fn lookup(vm: &Vm, v: Value) -> ThrowCompletionOr<Option<Self>> {
        let method = v.get_method(vm, &PropertyKey::from(vm.well_known_symbols().async_iterator))?;
        if let Some(method) = method {
            return Ok(Some(Self::new(method, IteratorHint::Async)));
        }
        Ok(iterator_method(vm, v)?.map(|method| Self::new(method, IteratorHint::Sync)))
    }
}

type Convert<T> = fn(&Vm, StoredValue) -> ThrowCompletionOr<T>;

// https://webidl.spec.whatwg.org/#js-async-iterable
#[derive(Trace)]
pub(crate) struct AsyncSequence<T> {
    object: StoredValue,
    method: Method,
    #[gc(untraced)]
    convert: Convert<T>,
}

impl<T> Copy for AsyncSequence<T> {}

impl<T> Clone for AsyncSequence<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> AsyncSequence<T> {
    pub(crate) fn from_method(v: Value, method: Method, convert: Convert<T>) -> Self {
        Self {
            object: v.into(),
            method,
            convert,
        }
    }

    // https://webidl.spec.whatwg.org/#js-to-async-iterable
    pub(crate) fn from_js(vm: &Vm, v: Value, convert: Convert<T>) -> ThrowCompletionOr<Self> {
        // 1. If V is not an Object, then throw a TypeError.
        if !v.is_object() {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotAnObject, &[&v]);
        }

        // 2. Let method be ? GetMethod(V, %Symbol.asyncIterator%).
        let method = v.get_method(vm, &PropertyKey::from(vm.well_known_symbols().async_iterator))?;

        // 3. If method is undefined:
        let Some(method) = method else {
            //     1. Let syncMethod be ? GetMethod(V, %Symbol.iterator%).
            let sync_method = iterator_method(vm, v)?;

            //     2. If syncMethod is undefined, throw a TypeError.
            let Some(sync_method) = sync_method else {
                return vm.throw_completion(ErrorKind::TypeError, ErrorType::NotIterable, &[&v]);
            };

            //     3. Return an IDL async sequence value with object set to V, method set to syncMethod, and type set
            //        to "sync".
            let method = Method::new(sync_method, IteratorHint::Sync);
            return Ok(Self::from_method(v, method, convert));
        };

        // 4. Return an IDL async sequence value with object set to V, method set to method, and type set to "async".
        let method = Method::new(method, IteratorHint::Async);
        Ok(Self::from_method(v, method, convert))
    }

    // https://webidl.spec.whatwg.org/#async-sequence-open
    pub(crate) fn open(self, vm: &Vm) -> ThrowCompletionOr<AsyncIterator<T>> {
        // 1. Let iterator be ? GetIteratorFromMethod(sequence’s object, sequence’s method).
        let mut iterator = get_iterator_from_method(vm, self.object.raw(), self.method.function.raw().as_function())?;

        // 2. If sequence’s type is "sync", set iterator to CreateAsyncFromSyncIterator(iterator).
        if self.method.kind == IteratorHint::Sync {
            iterator = IteratorRecord::create_from_impl(vm, &create_async_from_sync_iterator(vm, iterator));
        }

        // 3. Return an async iterator value with underlying record set to iterator and type parameter set to T.
        Ok(AsyncIterator {
            underlying_record: iterator,
            type_parameter: self.convert,
        })
    }
}

impl<T> ToJs for AsyncSequence<T> {
    // https://webidl.spec.whatwg.org/#async-sequence-to-js
    fn to_js(self, cx: &BrandedCallContext<'_>) -> ThrowCompletionOr<Value> {
        // 1. Return V’s object.
        Ok(self.object.load(cx).raw())
    }
}

// https://webidl.spec.whatwg.org/#async-iterator
#[derive(Trace)]
pub(crate) struct AsyncIterator<T> {
    underlying_record: Gc<IteratorRecord>,
    #[gc(untraced)]
    type_parameter: Convert<T>,
}

impl<T> Copy for AsyncIterator<T> {}

impl<T> Clone for AsyncIterator<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> AsyncIterator<T> {
    // https://webidl.spec.whatwg.org/#async-iterator-get-next-value
    pub(crate) fn get_next_value(self, cx: &BrandedCallContext<'_>) -> StoredPromise
    where
        T: ToJs + 'static,
    {
        let vm = cx.vm();

        // 1. Let nextResult be IteratorNext(iterator’s underlying record).
        let next_result = iterator_next(vm, &self.underlying_record, None);

        // 2. If nextResult is an abrupt completion, return a promise rejected with nextResult.[[Value]].
        let next_result = match next_result {
            Ok(result) => result,
            Err(throw) => return StoredPromise::create_rejected(vm, cx.realm(), throw.value()),
        };

        // 3. Let nextPromise be a promise resolved with nextResult.[[Value]].
        let next_promise = StoredPromise::create_resolved(vm, cx.realm(), Value::from_object(next_result));

        // 4. Return the result of reacting to nextPromise with the following fulfillment steps, given iterResult:
        next_promise.upon_fulfillment(vm, self, |cx, iterator, iter_result| {
            //     1. If iterResult is not an Object, throw a TypeError.
            let Some(iter_result) = iter_result.as_object() else {
                return Err(Exception::type_error("iterResult is not an Object"));
            };

            //     2. Let done be ? IteratorComplete(iterResult).
            let done = iterator_complete(cx.vm(), iter_result.raw())?;

            //     3. If done is true:
            if done {
                //         1. Return end of iteration.
                Ok(END_OF_ITERATION.to_world_value(cx))
            }
            //     4. Otherwise:
            else {
                //         1. Let V be ? IteratorValue(iterResult).
                let v = iterator_value(cx.vm(), iter_result.raw())?;

                //         2. Let value be the result of converting V to an IDL value of type iterator’s type parameter.
                let value = (iterator.type_parameter)(cx.vm(), v.into())?;

                //         3. Return value.
                Ok(value.to_js(cx)?.to_world_value(cx))
            }
        })
    }

    // https://webidl.spec.whatwg.org/#async-iterator-close
    pub(crate) fn close(self, cx: &BrandedCallContext<'_>, reason: Value) -> StoredPromise {
        let vm = cx.vm();

        // 1. Let iteratorRecord be iterator’s underlying record.
        let iterator_record = self.underlying_record;

        // 2. Let iteratorObj be iteratorRecord.[[Iterator]].
        let iterator_obj = Value::from_object(iterator_record.iterator());

        // 3. Let returnMethod be GetMethod(iteratorObj, "return").
        let return_method = iterator_obj.get_method(vm, &NAMES.return_);

        // 4. If returnMethod is an abrupt completion, return a promise rejected with returnMethod.[[Value]].
        let return_method = match return_method {
            Ok(method) => method,
            Err(throw) => return StoredPromise::create_rejected(vm, cx.realm(), throw.value()),
        };

        // 5. If returnMethod is undefined, return a promise resolved with undefined.
        let Some(return_method) = return_method else {
            return StoredPromise::create_resolved(vm, cx.realm(), world::Value::UNDEFINED);
        };

        // 6. Let returnResult be Call(returnMethod.[[Value]], iteratorObj, « reason »).
        let return_result = call(vm, Value::from_object(return_method), iterator_obj, &[reason]);

        // 7. If returnResult is an abrupt completion, return a promise rejected with returnResult.[[Value]].
        let return_result = match return_result {
            Ok(result) => result,
            Err(throw) => return StoredPromise::create_rejected(vm, cx.realm(), throw.value()),
        };

        // 8. Let returnPromise be a promise resolved with returnResult.[[Value]].
        let return_promise = StoredPromise::create_resolved(vm, cx.realm(), return_result);

        // 9. Return the result of reacting to returnPromise with the following fulfillment steps, given
        //    returnPromiseResult:
        return_promise.upon_fulfillment(vm, (), |_, (), return_promise_result| {
            //     1. If returnPromiseResult is not an Object, throw a TypeError.
            if return_promise_result.as_object().is_none() {
                return Err(Exception::type_error("returnPromiseResult is not an Object"));
            }

            //     2. Return undefined.
            Ok(world::Value::UNDEFINED)
        })
    }
}
