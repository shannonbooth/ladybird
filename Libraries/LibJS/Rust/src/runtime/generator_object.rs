/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use core::mem::offset_of;
use core::ops::Deref;
use core::ptr::NonNull;

use libgc_api::Trace;
use libjs_abi::SuspendKind;

use crate::gc::class::{Class, Finalize, GcCell, define_cell};
use crate::gc::gc_ref_cell::GcRefCell;
use crate::interpreter::execution_context::OwnedExecutionContext;
use crate::interpreter::slow_paths::feedback::record_generator_step;
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::execution_context::ExecutionContext;
use crate::layout::object::Object;
use crate::layout::realm::Realm;
use crate::layout::value::Value;
use crate::runtime::abstract_operations::get_prototype_from_constructor;
use crate::runtime::completion::{Completion, CompletionType, Must, Throw, ThrowCompletionOr};
use crate::runtime::error::ErrorKind;
use crate::runtime::error_types::ErrorType;
use crate::runtime::function_object::FunctionObject;
use crate::runtime::iterator::{BuiltinIteratorNext, BuiltinIteratorStep};
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, ORDINARY_OBJECT_METHODS, ObjectMethods};

/// GeneratorObject::IterationResult: what resuming a generator produced.
#[derive(Clone, Copy, Debug)]
pub struct IterationResult {
    pub done: bool,
    pub value: Value,
    /// Whether `value` already is the iterator result object to hand out, as yield* forwards the results of the
    /// iterator it delegates to.
    pub value_is_iterator_result: bool,
}

impl IterationResult {
    pub fn new(value: Value, done: bool) -> Self {
        Self::new_with_value_is_iterator_result(value, done, false)
    }

    pub fn new_with_value_is_iterator_result(value: Value, done: bool, value_is_iterator_result: bool) -> Self {
        Self {
            done,
            value,
            value_is_iterator_result,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Trace)]
#[repr(u8)]
pub enum GeneratorState {
    SuspendedStart,
    SuspendedYield,
    Executing,
    Completed,
}

/// The virtual GeneratorObject::execute(), which IteratorHelper overrides.
pub type GeneratorExecuteFunction = fn(&GeneratorObject, &Vm, Completion) -> ThrowCompletionOr<IterationResult>;

#[repr(C)]
#[derive(Trace)]
pub struct GeneratorObject {
    base: Object,
    #[gc(owned = "the context is the generator's own, which only its finalizer frees, once the generator is dead")]
    execution_context: GcRefCell<Option<OwnedExecutionContext>>,
    generator_state: Cell<GeneratorState>,
    generator_brand: Option<&'static str>,
    #[gc(untraced)]
    execute: GeneratorExecuteFunction,
}

pub static GENERATOR_OBJECT_METHODS: ObjectMethods = ObjectMethods {
    as_builtin_iterator_if_next_is_not_redefined: GeneratorObject::as_builtin_iterator_if_next_is_not_redefined,
    ..ORDINARY_OBJECT_METHODS
};

define_cell!(GeneratorObject, Object, extends: [Object], methods: GENERATOR_OBJECT_METHODS, finalize: finalize);

impl Deref for GeneratorObject {
    type Target = Object;

    fn deref(&self) -> &Object {
        &self.base
    }
}

impl Finalize for GeneratorObject {
    fn finalize(&self) {
        drop(self.execution_context.replace(None));
    }
}

impl GeneratorObject {
    pub const STATE_OFFSET: usize = offset_of!(GeneratorObject, generator_state);

    /// Where the pointer to the execution context is, which is null once the generator completed.
    pub fn execution_context_offset() -> usize {
        const { assert!(size_of::<Option<OwnedExecutionContext>>() == size_of::<*mut ExecutionContext>()) };
        offset_of!(GeneratorObject, execution_context) + GcRefCell::<Option<OwnedExecutionContext>>::value_offset()
    }

    pub fn create(
        vm: &Vm,
        realm: Gc<Realm>,
        generating_function: Gc<FunctionObject>,
        execution_context: OwnedExecutionContext,
    ) -> Gc<GeneratorObject> {
        debug_assert!(
            execution_context.caller_frame.get().is_null()
                && !execution_context.caller_is_construct.get()
                && !execution_context.caller_is_derived_construct.get(),
            "calls of generators have no inline frame"
        );
        // 2. Let _gen_ be ? OrdinaryCreateFromConstructor(_funcObj_, *"%GeneratorPrototype%"*,
        //    « [[GeneratorState]], [[GeneratorContext]], [[GeneratorBrand]] »).
        let generating_function_prototype_object =
            get_prototype_from_constructor(vm, generating_function, |intrinsics, _| {
                intrinsics.generator_prototype()
            })
            .must();

        realm.create_object(vm, |_| {
            GeneratorObject::new(
                vm,
                Self::CLASS,
                realm,
                Some(generating_function_prototype_object),
                execution_context,
                None,
                GeneratorObject::execute,
            )
        })
    }

    /// The constructor of GeneratorObject, for it and the classes that extend it.
    pub fn new(
        vm: &Vm,
        class: &'static Class,
        realm: Gc<Realm>,
        prototype: Option<Gc<Object>>,
        execution_context: OwnedExecutionContext,
        generator_brand: Option<&'static str>,
        execute: GeneratorExecuteFunction,
    ) -> GeneratorObject {
        GeneratorObject {
            base: Object::new_with_prototype(vm, class, realm, prototype, MayInterfereWithIndexedPropertyAccess::No),
            execution_context: GcRefCell::new(Some(execution_context)),
            generator_state: Cell::new(GeneratorState::SuspendedStart),
            generator_brand,
            execute,
        }
    }

    fn as_builtin_iterator_if_next_is_not_redefined(
        _: &Object,
        next_method: Gc<FunctionObject>,
        realm: Gc<Realm>,
    ) -> Option<BuiltinIteratorNext> {
        (next_method == realm.generator_prototype_next_function()).then_some(GeneratorObject::builtin_next)
    }

    fn builtin_next(object: &Object, vm: &Vm) -> ThrowCompletionOr<BuiltinIteratorStep> {
        let generator_object = object
            .as_gc()
            .downcast::<GeneratorObject>()
            .expect("the builtin step of a GeneratorObject steps a GeneratorObject");
        record_generator_step(vm);

        // 27.5.1.2 Generator.prototype.next ( value ), https://tc39.es/ecma262/#sec-generator.prototype.next
        // 1. Return ? GeneratorResume(this value, value, empty).
        // NB: IteratorStep calls next without arguments, so value is undefined.
        generator_object
            .resume(vm, Value::UNDEFINED, None)
            .map(Self::builtin_iterator_step)
    }

    fn builtin_iterator_step(iteration_result: IterationResult) -> BuiltinIteratorStep {
        if iteration_result.done {
            return BuiltinIteratorStep::Done;
        }
        if iteration_result.value_is_iterator_result {
            return BuiltinIteratorStep::IteratorResult(iteration_result.value.as_object());
        }
        BuiltinIteratorStep::Value(iteration_result.value)
    }

    /// The rest of builtin_next() once the code of the generator's context, which JIT code resumed, stopped with
    /// `result_value`.
    pub fn finish_builtin_next(
        &self,
        vm: &Vm,
        result_value: Result<Value, Value>,
    ) -> ThrowCompletionOr<BuiltinIteratorStep> {
        self.finish_execution(vm, result_value).map(Self::builtin_iterator_step)
    }

    /// [[GeneratorContext]]. It lives out of line until the generator completes or is finalized, so the pointer stays
    /// valid for as long as the generator is not completed.
    pub fn generator_context(&self) -> NonNull<ExecutionContext> {
        self.execution_context
            .borrow()
            .as_ref()
            .expect("a live generator has its execution context")
            .as_non_null()
    }

    /// The Realm of [[GeneratorContext]], until the generator completes.
    pub fn realm_of_context(&self) -> Option<Gc<Realm>> {
        self.execution_context
            .borrow()
            .as_ref()
            .and_then(|context| context.realm_of_resumed_frame())
    }

    /// Once a generator enters the completed state it never leaves it and its associated execution context is never
    /// resumed. Any execution state associated with generator can be discarded at this point.
    /// NB: Freeing the context right away, rather than when the generator is finalized, lets the next generator reuse
    ///     its memory while it is still in the cache.
    fn discard_execution_context(&self) {
        drop(self.execution_context.replace(None));
    }

    pub fn generator_state(&self) -> GeneratorState {
        self.generator_state.get()
    }

    pub fn set_generator_state(&self, generator_state: GeneratorState) {
        self.generator_state.set(generator_state);
    }

    // 27.5.3.2 GeneratorValidate ( generator, generatorBrand ), https://tc39.es/ecma262/#sec-generatorvalidate
    fn validate(&self, vm: &Vm, generator_brand: Option<&str>) -> ThrowCompletionOr<GeneratorState> {
        // 1. Perform ? RequireInternalSlot(generator, [[GeneratorState]]).
        // 2. Perform ? RequireInternalSlot(generator, [[GeneratorBrand]]).
        // NOTE: Already done by the caller of resume or resume_abrupt, as they wouldn't have a GeneratorObject otherwise.

        // 3. If generator.[[GeneratorBrand]] is not the same value as generatorBrand, throw a TypeError exception.
        if self.generator_brand != generator_brand {
            return vm.throw_completion(
                ErrorKind::TypeError,
                ErrorType::GeneratorBrandMismatch,
                &[
                    &self.generator_brand.unwrap_or("<empty>"),
                    &generator_brand.unwrap_or("<empty>"),
                ],
            );
        }

        // 4. Assert: generator also has a [[GeneratorContext]] internal slot.
        // NOTE: Done by already being a GeneratorObject.

        // 5. Let state be generator.[[GeneratorState]].
        let state = self.generator_state.get();

        // 6. If state is executing, throw a TypeError exception.
        if state == GeneratorState::Executing {
            return vm.throw_completion(ErrorKind::TypeError, ErrorType::GeneratorAlreadyExecuting, &[]);
        }

        // 7. Return state.
        Ok(state)
    }

    fn execute(&self, vm: &Vm, completion: Completion) -> ThrowCompletionOr<IterationResult> {
        // Loosely based on step 4 of https://tc39.es/ecma262/#sec-generatorstart mixed with https://tc39.es/ecma262/#sec-generatoryield at the end.

        let result_value = vm.resume_suspended_bytecode(completion);
        self.finish_execution(vm, result_value)
    }

    /// Pops the generator's context, whose code yielded, returned or threw `result_value`.
    /// NB: The generator step stub of the JIT does the same for generators that yield a value.
    #[inline(always)]
    fn finish_execution(&self, vm: &Vm, result_value: Result<Value, Value>) -> ThrowCompletionOr<IterationResult> {
        vm.pop_execution_context();

        let value = match result_value {
            // Uncaught exceptions disable the generator.
            Err(exception) => {
                self.generator_state.set(GeneratorState::Completed);
                self.discard_execution_context();
                return Err(Throw::new(exception));
            }
            Ok(value) => value,
        };

        // SAFETY: The generator still owns its context until it completes below.
        let execution_context = unsafe { self.generator_context().as_ref() };
        let done = !execution_context.is_suspended();
        let value_is_iterator_result =
            !done && execution_context.suspend_kind.get() == SuspendKind::YieldIteratorResult;

        self.generator_state.set(if done {
            GeneratorState::Completed
        } else {
            GeneratorState::SuspendedYield
        });
        if done {
            self.discard_execution_context();
        }

        Ok(IterationResult::new_with_value_is_iterator_result(
            value,
            done,
            value_is_iterator_result,
        ))
    }

    // 27.5.3.3 GeneratorResume ( gen, value, genBrand ), https://tc39.es/ecma262/#sec-generatorresume
    pub fn resume(&self, vm: &Vm, value: Value, generator_brand: Option<&str>) -> ThrowCompletionOr<IterationResult> {
        // 1. Let state be ? GeneratorValidate(gen, genBrand).
        let state = self.validate(vm, generator_brand)?;

        // 2. If state is completed, return CreateIteratorResultObject(undefined, true).
        if state == GeneratorState::Completed {
            return Ok(IterationResult::new(Value::UNDEFINED, true));
        }

        // 3. Assert: state is either suspended-start or suspended-yield.
        assert!(state == GeneratorState::SuspendedStart || state == GeneratorState::SuspendedYield);

        // 4. Let genContext be gen.[[GeneratorContext]].
        // 5. Set gen.[[GeneratorState]] to executing.
        // 6. Return ? RunSuspendedContext(genContext, NormalCompletion(value)).
        self.run_suspended_context(vm, Completion::normal(value))
    }

    // 27.5.3.4 GeneratorResumeAbrupt ( gen, abruptCompletion, genBrand ), https://tc39.es/ecma262/#sec-generatorresumeabrupt
    pub fn resume_abrupt(
        &self,
        vm: &Vm,
        abrupt_completion: Completion,
        generator_brand: Option<&str>,
    ) -> ThrowCompletionOr<IterationResult> {
        // 1. Let state be ? GeneratorValidate(gen, genBrand).
        let mut state = self.validate(vm, generator_brand)?;

        // 2. If state is suspended-start, then
        if state == GeneratorState::SuspendedStart {
            // a. Set gen.[[GeneratorState]] to completed.
            self.generator_state.set(GeneratorState::Completed);

            // b. NOTE: Once a generator enters the completed state it never leaves it and its associated execution
            //    context is never resumed. Any execution state associated with gen can be discarded at this point.
            self.discard_execution_context();

            // c. Set state to completed.
            state = GeneratorState::Completed;
        }

        // 3. If state is completed, then
        if state == GeneratorState::Completed {
            // a. If abruptCompletion is a return completion, then
            if abrupt_completion.completion_type() == CompletionType::Return {
                // i. Return CreateIteratorResultObject(abruptCompletion.[[Value]], true).
                return Ok(IterationResult::new(abrupt_completion.value(), true));
            }

            // b. Return ? abruptCompletion.
            return Err(abrupt_completion.release_error());
        }

        // 4. Assert: state is suspended-yield.
        assert!(state == GeneratorState::SuspendedYield);

        // 5. Let genContext be gen.[[GeneratorContext]].
        // 6. Set gen.[[GeneratorState]] to executing.
        // 7. Return ? RunSuspendedContext(genContext, abruptCompletion).
        self.run_suspended_context(vm, abrupt_completion)
    }

    // 9.4.7 RunSuspendedContext ( context, completionRecord ), https://tc39.es/ecma262/#sec-runsuspendedcontext
    fn run_suspended_context(&self, vm: &Vm, completion: Completion) -> ThrowCompletionOr<IterationResult> {
        let context = self.generator_context();

        // 1. Let callerContext be the running execution context.
        let caller_context = vm.running_execution_context();

        // 2. Suspend callerContext.
        // 3. Push context onto the execution context stack; context is now the running execution context.
        vm.push_resumed_execution_context_checking_stack_space(context)?;

        // NB: Set only after the stack check, so that a stack overflow leaves the generator resumable.
        self.generator_state.set(GeneratorState::Executing);

        // 4. Resume the suspended evaluation of context passing completionRecord as the result of the operation that
        //    suspended it. Let result be the Completion Record passed by the resumed computation.
        let result = (self.execute)(self, vm, completion);

        // 5. Assert: When we reach this step, context has already been removed from the execution context stack and
        //    callerContext is the running execution context again.
        assert!(vm.running_execution_context() == caller_context);

        // 6. Return Completion(result).
        result
    }
}
