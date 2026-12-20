/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Runs `IteratorNextUnpack` through the generator step stub, with a fake
//! generator whose code is a native function.

use super::*;
use crate::snapshot::CellId;
use crate::snapshot::DynamicCallLayout;
use crate::snapshot::GeneratorStepLayout;
use core::mem::offset_of;
use libjs_abi::CompletionType;

const VM_DEBUGGER_WORD: usize = 9;
const VM_STACK_ENTRIES_WORD: usize = 10;
const VM_STACK_LENGTH_WORD: usize = 11;
const VM_STACK_CAPACITY_WORD: usize = 12;

const GENERATOR_CLASS: u64 = 0x5000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum FakeGeneratorState {
    SuspendedYield = 1,
    Executing,
    Completed,
}

#[repr(C)]
struct FakeGenerator {
    class: u64,
    frame: u64,
    state: FakeGeneratorState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
struct FakeStackEntry {
    execution_context: u64,
    previous_running_execution_context: u64,
    previous_realm: u64,
}

const NOT_COMPILED_ENTRY: u64 = 1;
const ENTRY_SLOT: usize = 2;
/// The code of each slot follows the owners in the fake JIT entry table.
const ENTRY_TABLE_CODE_WORD: usize = 2 * ENTRY_TABLE_OWNERS_WORD;
const CONTINUATION: u32 = 40;
const NO_CONTINUATION: u32 = u32::MAX;

/// The slot of the generator's frame with the value its code returns.
const RESULT_SLOT: usize = 5;
/// The slot of the generator's frame that tells whether its code yields.
const YIELDS_SLOT: usize = 6;

fn argument(index: u32) -> Operand {
    Operand::from_raw(test_layout().arguments_base() + index)
}

/// The generator's code, entered at its resume entry.
extern "sysv64" fn generator_code(vm: *mut u64, frame: *mut u64) -> JitResult {
    // SAFETY: The stub passes the fake VM and the fake frame of the generator.
    let (vm, frame) = unsafe {
        (
            ak::slice_from_raw_parts_mut(vm, VM_WORDS),
            ak::slice_from_raw_parts_mut(frame, FRAME_HEADER_WORDS + 8),
        )
    };
    assert_eq!(vm[0], frame.as_ptr() as u64, "the generator's frame is running");
    assert_eq!(vm[VM_STACK_LENGTH_WORD], 2);
    assert_eq!(frame[0] as u32, CONTINUATION);
    assert_eq!(frame[14] as u32, NO_CONTINUATION);
    assert_eq!(frame[FRAME_HEADER_WORDS], value::int32(CompletionType::Normal as i32));
    assert_eq!(frame[FRAME_HEADER_WORDS + 3], value::UNDEFINED);
    if frame[FRAME_HEADER_WORDS + YIELDS_SLOT] != 0 {
        // NB: The suspend kind in the same word is 0, a yield of a value.
        frame[14] = u64::from(CONTINUATION);
    }
    returned(frame[FRAME_HEADER_WORDS + RESULT_SLOT])
}

#[jit_abi]
extern "C" fn finish_generator_step(vm: *mut u64, pc: u32, values: *mut u64, value: u64, status: u64) -> i64 {
    assert_eq!(status, RETURNED);
    // SAFETY: The stub passes on the record in the JIT frame.
    unsafe {
        assert_eq!(*values.add(1) >> 48, u64::from(value::OBJECT_TAG));
        assert_eq!(*values.add(2) >> 48, u64::from(value::OBJECT_TAG));
        assert_eq!(*values.add(3), value::FALSE);
        *values = value::int32(int(value) + 1000);
        *values.add(3) = value::TRUE;
    }
    continuation_after(vm, pc)
}

#[jit_abi]
extern "C" fn step_generator(vm: *mut u64, pc: u32, values: *mut u64) -> i64 {
    // SAFETY: The stub passes on the record in the JIT frame.
    unsafe {
        assert_eq!(*values.add(1) >> 48, u64::from(value::OBJECT_TAG));
        assert_eq!(*values.add(2) >> 48, u64::from(value::OBJECT_TAG));
        assert_eq!(*values.add(3), value::FALSE);
        *values = value::int32(-2);
    }
    continuation_after(vm, pc)
}

#[jit_abi]
extern "C" fn slow_path(
    vm: *mut u64,
    pc: u32,
    instruction: *const u8,
    record: *mut u64,
    iterator_object: u64,
    iterator_next: u64,
    iterator_done: u64,
) -> i64 {
    // SAFETY: The stub passes on the arguments of compiled code.
    unsafe {
        assert_eq!(*instruction, OpCode::IteratorNextUnpack as u8);
        let iterator_object = scalar_or_record_input(instruction, record, 1, iterator_object);
        let iterator_next = scalar_or_record_input(instruction, record, 2, iterator_next);
        let iterator_done = scalar_or_record_input(instruction, record, 3, iterator_done);
        assert_eq!(iterator_object >> 48, u64::from(value::OBJECT_TAG));
        assert_eq!(iterator_next >> 48, u64::from(value::OBJECT_TAG));
        assert_eq!(iterator_done, value::FALSE);
        *record = value::int32(-1);
        *record.add(1) = iterator_object;
        *record.add(3) = iterator_done;
    }
    continuation_after(vm, pc)
}

struct Step {
    generator: &'static mut FakeGenerator,
    /// The addresses of the builtin next method, and of the one of the step.
    builtin_next: u64,
    next: u64,
    function_realm: Option<u64>,
    frame: Vec<u64>,
    debugger: u64,
    continuation: u32,
    is_compiled: bool,
}

impl Step {
    fn new(result: i32, yields: bool) -> Self {
        let builtin_next = fake_heap::cell(&[0]).as_ptr() as u64;
        let mut frame = vec![0; FRAME_HEADER_WORDS + 8];
        frame[FRAME_HEADER_WORDS + RESULT_SLOT] = value::int32(result);
        frame[FRAME_HEADER_WORDS + YIELDS_SLOT] = u64::from(yields);
        Self {
            generator: fake_heap::cell_of(FakeGenerator {
                class: GENERATOR_CLASS,
                frame: 0,
                state: FakeGeneratorState::SuspendedYield,
            }),
            builtin_next,
            next: builtin_next,
            function_realm: None,
            frame,
            debugger: 0,
            continuation: CONTINUATION,
            is_compiled: true,
        }
    }

    /// Runs the step in compiled code, and returns the value it unpacked.
    fn run(&mut self) -> u64 {
        let realm = fake_heap::cell(&[0]).as_ptr() as u64;
        let array_iterator_next = fake_heap::cell(&[0]).as_ptr() as u64;
        let shape = fake_heap::cell(&[fake_heap::compressed(self.function_realm.unwrap_or(realm))]);
        let function = fake_heap::cell(&[fake_heap::compressed(shape.as_ptr() as u64)]);
        let executable = fake_heap::cell(&[7, 0, 0, 0, 0, 0]);
        executable[EXECUTABLE_JIT_ENTRY_SLOT_WORD] = ENTRY_SLOT as u64;
        self.frame[3] = 1;
        self.frame[4] = executable.as_ptr() as u64;
        self.frame[8] = function.as_ptr() as u64;
        self.frame[14] = u64::from(self.continuation);
        self.generator.frame = self.frame.as_ptr() as u64;

        let resume_entries = [
            [8, NOT_COMPILED_ENTRY],
            [u64::from(CONTINUATION), generator_code as *const () as u64],
            [u64::from(NO_CONTINUATION), 0],
        ];
        let code = [resume_entries.as_ptr() as u64];
        let mut entry_table = [0u64; 3 * ENTRY_TABLE_OWNERS_WORD];
        entry_table[0] = NOT_COMPILED_ENTRY;
        entry_table[ENTRY_SLOT] = NOT_COMPILED_ENTRY + u64::from(self.is_compiled);
        entry_table[ENTRY_TABLE_OWNERS_WORD + ENTRY_SLOT] = executable.as_ptr() as u64;
        entry_table[ENTRY_TABLE_CODE_WORD + ENTRY_SLOT] = code.as_ptr() as u64;

        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::IteratorNextUnpack {
                    dst_value: r(5),
                    iterator_object: argument(0),
                    iterator_next: argument(1),
                    iterator_done: argument(2),
                },
                Instruction::Return { value: r(5) },
            ]
        });
        let layout = FrameLayout {
            number_of_arguments: 3,
            ..test_layout()
        };
        let mut stub = None;
        let (snapshot, compiled) = compile_program_with(&program, layout, &[], |snapshot| {
            snapshot.executables[0].feedback.stepped_generator = true;
            let runtime = &mut snapshot.runtime;
            fake_heap::use_in(runtime);
            runtime.layout.cell_block_mask = u64::MAX;
            runtime.layout.block_class_offset = offset_of!(FakeGenerator, class) as u32;
            runtime.layout.block_class_tail_tag = 1;
            let mut slow_paths = runtime.slow_paths.to_vec();
            slow_paths[OpCode::IteratorNextUnpack as usize] = fake_slow_path(slow_path as *const () as u64);
            runtime.slow_paths = slow_paths.leak();
            runtime.dynamic_calls = DynamicCallLayout {
                shape_realm: 0,
                no_yield_continuation: NO_CONTINUATION,
                ..DynamicCallLayout::default()
            };
            use_entry_table(runtime, &entry_table);
            runtime.array_iterator_next = Some(CellId::from_address(array_iterator_next));
            runtime.generator_next = Some(CellId::from_address(self.builtin_next));
            runtime.generator_steps = GeneratorStepLayout {
                generator_object_class: GENERATOR_CLASS,
                generator_object_execution_context: offset_of!(FakeGenerator, frame) as u32,
                generator_object_state: offset_of!(FakeGenerator, state) as u32,
                state_suspended_yield: FakeGeneratorState::SuspendedYield as u8,
                state_executing: FakeGeneratorState::Executing as u8,
                vm_debugger: 8 * VM_DEBUGGER_WORD as u32,
                vm_execution_context_stack_entries: 8 * VM_STACK_ENTRIES_WORD as u32,
                vm_execution_context_stack_length: 8 * VM_STACK_LENGTH_WORD as u32,
                vm_execution_context_stack_capacity: 8 * VM_STACK_CAPACITY_WORD as u32,
                stack_entry_execution_context: offset_of!(FakeStackEntry, execution_context) as u32,
                stack_entry_previous_running_execution_context: offset_of!(
                    FakeStackEntry,
                    previous_running_execution_context
                ) as u32,
                stack_entry_previous_realm: offset_of!(FakeStackEntry, previous_realm) as u32,
                jit_entry_table_code: 8 * ENTRY_TABLE_CODE_WORD as u32,
                jit_code_first_osr_entry: 0,
                normal_completion: value::int32(CompletionType::Normal as i32),
                iterator_next_unpack_length: program.offsets[2] - program.offsets[1],
                step_generator: step_generator as *const () as u64,
                finish_generator_step: finish_generator_step as *const () as u64,
                stub: 0,
            };
            let code = crate::codegen::generate_generator_step_stub::<crate::asm::MacroAssembler>(runtime)
                .expect("the stub can be generated")
                .expect("the runtime has a stub");
            let code = stub.insert(crate::asm::executable_code::ExecutableCode::new(&code));
            runtime.generator_steps.stub = code.address();
        });

        let arguments = [
            fake_heap::object_value(&raw const *self.generator as u64),
            fake_heap::object_value(self.next),
            value::FALSE,
        ];
        let mut machine = Machine::new(layout, &arguments);
        let mut stack_entries = [FakeStackEntry::default(); 3];
        machine.vm[VM_CURRENT_REALM_WORD] = realm;
        machine.vm[VM_DEBUGGER_WORD] = self.debugger;
        machine.vm[VM_STACK_ENTRIES_WORD] = stack_entries.as_mut_ptr() as u64;
        machine.vm[VM_STACK_LENGTH_WORD] = 1;
        machine.vm[VM_STACK_CAPACITY_WORD] = 3;
        let result = machine.run(&snapshot, &compiled);
        assert_eq!(result.status, RETURNED);

        let caller_frame = machine.frame.as_ptr() as u64;
        if self.frame[0] == 0 {
            assert_eq!(
                stack_entries,
                [FakeStackEntry::default(); 3],
                "the slow path ran before the stub did anything"
            );
            assert_eq!(executable[0], 7);
        } else {
            let pushed = FakeStackEntry {
                execution_context: self.frame.as_ptr() as u64,
                previous_running_execution_context: caller_frame,
                previous_realm: realm,
            };
            assert_eq!(stack_entries[1], pushed);
            assert_eq!(executable[0], 0, "the executable did not stay idle");
        }
        if self.generator.state == FakeGeneratorState::SuspendedYield {
            assert_eq!(machine.vm[0], caller_frame);
            assert_eq!(machine.vm[VM_STACK_LENGTH_WORD], 1);
        }
        result.value
    }
}

#[test]
fn a_generator_that_yields_is_stepped_in_compiled_code() {
    let mut step = Step::new(42, true);
    assert_eq!(step.run(), value::int32(42));
    assert_eq!(step.frame[0] as u32, CONTINUATION, "the stub resumed the generator");
    assert_eq!(step.generator.state, FakeGeneratorState::SuspendedYield);
}

#[test]
fn the_runtime_finishes_a_generator_that_does_not_yield() {
    let mut step = Step::new(42, false);
    assert_eq!(step.run(), value::int32(1042));
}

/// Asserts that a step of a generator, changed by `change`, does not resume it but unpacks `value`.
fn assert_not_resumed(value: i32, change: impl FnOnce(&mut Step)) {
    let mut step = Step::new(42, true);
    change(&mut step);
    assert_eq!(step.run(), value::int32(value));
    assert_eq!(step.frame[0], 0, "the generator was not resumed");
}

#[test]
fn other_iterators_take_the_slow_path() {
    assert_not_resumed(-1, |step| step.generator.class = 0x6000);
    assert_not_resumed(-1, |step| step.next = fake_heap::cell(&[0]).as_ptr() as u64);
}

#[test]
fn the_runtime_steps_generators_the_stub_cannot_resume() {
    assert_not_resumed(-2, |step| step.generator.state = FakeGeneratorState::Executing);
    assert_not_resumed(-2, |step| step.generator.state = FakeGeneratorState::Completed);
    assert_not_resumed(-2, |step| {
        step.function_realm = Some(fake_heap::cell(&[0]).as_ptr() as u64);
    });
    assert_not_resumed(-2, |step| step.debugger = 1);
    assert_not_resumed(-2, |step| step.continuation = 24);
    assert_not_resumed(-2, |step| step.is_compiled = false);
}
