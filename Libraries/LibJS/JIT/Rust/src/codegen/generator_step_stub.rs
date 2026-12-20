/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The generator step stub, which JIT code calls in place of the slow path of
//! `IteratorNextUnpack` for generators: it resumes them in their JIT code, and
//! leaves those it cannot resume to the runtime.

use ak::Column;

use super::CONTINUATION_BIT;
use super::Codegen;
use super::call_stub::generate_stub;
use crate::CompileFailure;
use crate::asm::Address;
use crate::asm::Condition;
use crate::asm::Gpr;
use crate::asm::Label;
use crate::asm::PortableMacroAssembler;
use crate::asm::Scale;
use crate::bytecode::ACCUMULATOR_REGISTER;
use crate::bytecode::RETURN_VALUE_REGISTER;
use crate::code::JitStatus;
use crate::ir::value;
use crate::snapshot::RuntimeInfo;

/// Offsets of the stub's locals from the stack pointer.
mod local {
    pub const PC: u32 = 0;
    pub const VALUES: u32 = 8;
    /// The execution context that was running.
    pub const CALLER_FRAME: u32 = 16;
    pub const SIZE: u32 = 24;
}

/// Offsets of the fields of `IteratorNextUnpackValues`.
mod values {
    pub const DST_VALUE: i32 = 0;
    pub const ITERATOR_OBJECT: i32 = 8;
}

/// Generates the stub, or nothing if the runtime does not support it.
pub fn generate_generator_step_stub<M: PortableMacroAssembler>(
    runtime: &RuntimeInfo,
) -> Result<Option<Column<u8>>, CompileFailure> {
    if runtime.generator_steps.generator_object_class == 0 {
        return Ok(None);
    }
    generate_stub::<M>(runtime, local::SIZE, |codegen| {
        codegen.emit_generator_step_stub();
        Ok(())
    })
    .map(Some)
}

fn field(base: Gpr, offset: u32) -> Address {
    Address::new(base, offset as i32)
}

impl<M: PortableMacroAssembler> Codegen<'_, '_, M> {
    /// The stub's arguments are those of a slow path with `SlowPathAbi::Record`.
    fn emit_generator_step_stub(&mut self) {
        let registers = M::ARGUMENT_GPRS;
        let machine_frame = self.frame;
        let slow = self.masm.new_label();
        let leave = self.masm.new_label();
        let pc_local = self.stub_local(local::PC);
        let values_local = self.stub_local(local::VALUES);

        self.masm.emit_prologue(&machine_frame);
        self.masm.store64(&pc_local, registers[1]);
        self.masm.store64(&values_local, registers[3]);
        self.emit_load_generator(registers[0], registers[1], registers[3]);
        self.emit_resume_generator(slow);
        self.emit_finish_generator_step(leave);

        self.masm.bind(slow);
        self.masm.load64(registers[2], &values_local);
        self.masm.load32(registers[1], &pc_local);
        self.masm.move64(registers[0], self.pinned.vm);
        self.masm.call_absolute(self.runtime.generator_steps.step_generator);

        self.masm.bind(leave);
        self.masm.emit_epilogue(&machine_frame);
        self.masm.ret();
    }

    /// Loads the generator of the `IteratorNextUnpackValues` at `values`, and
    /// its frame, which is null once it completed.
    fn emit_load_generator(&mut self, generator: Gpr, frame: Gpr, values: Gpr) {
        self.masm
            .load64(generator, &Address::new(values, values::ITERATOR_OBJECT));
        self.emit_unbox_cell(generator, generator);
        let context = self.runtime.generator_steps.generator_object_execution_context;
        self.masm.load64(frame, &field(generator, context));
    }

    /// Pushes the frame of the generator (see `emit_load_generator()`, in the
    /// first two argument registers) and enters its JIT code, or branches to
    /// `slow` before it changed anything.
    fn emit_resume_generator(&mut self, slow: Label) {
        let layout = self.runtime.generator_steps;
        let offsets = self.runtime.offsets;
        let registers = M::ARGUMENT_GPRS;
        let (generator, frame, executable) = (registers[0], registers[1], registers[2]);
        let (entry, pc, temp) = (registers[3], registers[4], registers[5]);
        let scratch = self.pinned.scratch;
        let vm = self.pinned.vm;

        self.masm.load8(temp, &field(generator, layout.generator_object_state));
        self.masm
            .branch32_imm(Condition::Above, temp, i32::from(layout.state_suspended_yield), slow);
        // The runtime resumes the generators of other realms, which changes the current realm.
        self.masm
            .load64(temp, &field(frame, offsets.execution_context_function));
        self.emit_load_function_realm(temp, temp);
        self.masm
            .branch64_memory(Condition::NotEqual, &field(vm, offsets.vm_current_realm), temp, slow);

        self.masm
            .branch64_memory_imm(Condition::NotEqual, &field(vm, layout.vm_debugger), 0, slow);
        self.emit_native_stack_check(slow);
        self.masm.load64(temp, &field(vm, offsets.vm_interpreter_stack_top));
        self.masm.branch64_memory(
            Condition::BelowOrEqual,
            &field(vm, offsets.vm_interpreter_stack_limit),
            temp,
            slow,
        );
        self.masm.branch_test8_memory(
            Condition::Zero,
            &field(frame, offsets.execution_context_frame_initialized),
            slow,
        );
        self.masm
            .load64(executable, &field(frame, offsets.execution_context_executable));
        self.masm
            .load32(pc, &field(frame, offsets.execution_context_yield_continuation));
        self.emit_find_resume_entry(entry, executable, pc, temp, slow);

        // Push the frame like Vm::push_execution_context_in_realm(), except for the fields about its caller, which the
        // frames of generators never set.
        self.masm
            .load64(temp, &field(vm, layout.vm_execution_context_stack_length));
        self.masm.branch64_memory(
            Condition::Equal,
            &field(vm, layout.vm_execution_context_stack_capacity),
            temp,
            slow,
        );
        self.masm
            .add64_to_memory_imm(&field(vm, layout.vm_execution_context_stack_length), 1);
        self.masm
            .load_effective_address(temp, &Address::indexed(temp, temp, Scale::Two, 0));
        self.masm
            .load64(scratch, &field(vm, layout.vm_execution_context_stack_entries));
        self.masm
            .load_effective_address(temp, &Address::indexed(scratch, temp, Scale::Eight, 0));
        self.masm
            .store64(&field(temp, layout.stack_entry_execution_context), frame);
        self.masm
            .load64(scratch, &field(vm, offsets.vm_running_execution_context));
        self.masm.store64(
            &field(temp, layout.stack_entry_previous_running_execution_context),
            scratch,
        );
        let caller_local = self.stub_local(local::CALLER_FRAME);
        self.masm.store64(&caller_local, scratch);
        self.masm.load64(scratch, &field(vm, offsets.vm_current_realm));
        self.masm
            .store64(&field(temp, layout.stack_entry_previous_realm), scratch);
        self.masm
            .store64(&field(vm, offsets.vm_running_execution_context), frame);

        // Resume it with a normal completion like Vm::resume_suspended_bytecode().
        self.masm
            .store_imm8(&field(generator, layout.generator_object_state), layout.state_executing);
        self.masm.store_imm32(
            &field(frame, offsets.execution_context_yield_continuation),
            self.runtime.dynamic_calls.no_yield_continuation,
        );
        self.masm
            .store32(&field(frame, offsets.execution_context_program_counter), pc);
        let slot = |index: u32| field(frame, offsets.execution_context_slots + 8 * index);
        self.masm
            .store_imm64(&slot(ACCUMULATOR_REGISTER), layout.normal_completion);
        self.masm.store_imm64(&slot(RETURN_VALUE_REGISTER), value::UNDEFINED);
        self.masm
            .store_imm8(&field(executable, offsets.executable_idle_collection_count), 0);
        self.masm
            .store_imm8(&field(frame, offsets.execution_context_runs_jit_code), 1);
        self.masm.move64(registers[0], vm);
        self.masm.call_register(entry);
    }

    /// Loads where a frame of `executable` suspended at `pc` enters its JIT
    /// code into `entry`, or branches to `slow` if it has none. Clobbers `temp`
    /// and the scratch register.
    fn emit_find_resume_entry(&mut self, entry: Gpr, executable: Gpr, pc: Gpr, temp: Gpr, slow: Label) {
        let layout = self.runtime.generator_steps;
        let scratch = self.pinned.scratch;
        let in_slot = |array: u32| Address::indexed(scratch, temp, Scale::Eight, array as i32);
        self.branch_on_jit_entry_slot_owner(Condition::NotEqual, scratch, temp, executable, slow);
        // Slot 0 has the entry of executables without code, or with code that was discarded.
        self.masm.load64(entry, &in_slot(0));
        self.masm
            .branch64_memory(Condition::Equal, &field(scratch, 0), entry, slow);
        self.masm.load64(temp, &in_slot(layout.jit_entry_table_code));
        self.masm.load64(temp, &field(temp, layout.jit_code_first_osr_entry));

        let next = self.masm.new_label();
        let found = self.masm.new_label();
        self.masm.bind(next);
        self.masm.load32(scratch, &field(temp, 0));
        self.masm.branch32(Condition::Equal, scratch, pc, found);
        let no_continuation = self.runtime.dynamic_calls.no_yield_continuation as i32;
        self.masm.branch32_imm(Condition::Equal, scratch, no_continuation, slow);
        self.masm.add64_imm(temp, temp, 16);
        self.masm.jump(next);
        self.masm.bind(found);
        self.masm.load64(entry, &field(temp, 8));
    }

    /// Finishes the instruction, for which the generator's code returned, and
    /// jumps to `leave` with a control word in the first return register.
    fn emit_finish_generator_step(&mut self, leave: Label) {
        let layout = self.runtime.generator_steps;
        let offsets = self.runtime.offsets;
        let registers = M::ARGUMENT_GPRS;
        let [yielded_value, status] = M::RETURN_GPRS;
        let (values, generator, frame) = (registers[3], registers[4], registers[5]);
        let vm = self.pinned.vm;
        let pc_local = self.stub_local(local::PC);
        let values_local = self.stub_local(local::VALUES);
        let in_runtime = self.masm.new_label();

        self.masm
            .branch64_imm(Condition::NotEqual, status, JitStatus::Returned as i64, in_runtime);
        self.masm.load64(values, &values_local);
        self.emit_load_generator(generator, frame, values);
        self.masm.branch32_memory_imm(
            Condition::Equal,
            &field(frame, offsets.execution_context_yield_continuation),
            self.runtime.dynamic_calls.no_yield_continuation as i32,
            in_runtime,
        );
        self.masm.branch_test8_memory(
            Condition::NonZero,
            &field(frame, offsets.execution_context_suspend_kind),
            in_runtime,
        );

        // The generator yielded a value: pop its frame, whose realm is that of its caller.
        self.masm
            .store64(&Address::new(values, values::DST_VALUE), yielded_value);
        self.masm
            .store_imm8(&field(frame, offsets.execution_context_runs_jit_code), 0);
        self.masm.store_imm8(
            &field(generator, layout.generator_object_state),
            layout.state_suspended_yield,
        );
        self.masm
            .add64_to_memory_imm(&field(vm, layout.vm_execution_context_stack_length), -1);
        let caller_frame = frame;
        let caller_local = self.stub_local(local::CALLER_FRAME);
        self.masm.load64(caller_frame, &caller_local);
        self.emit_return_to_frame(caller_frame);
        let control = M::RETURN_GPRS[0];
        self.masm.load32(control, &pc_local);
        self.masm
            .add64_imm(control, control, i64::from(layout.iterator_next_unpack_length));
        self.masm.or64_imm(control, control, CONTINUATION_BIT);
        self.masm.jump(leave);

        self.masm.bind(in_runtime);
        self.masm.move64(registers[4], status);
        self.masm.move64(registers[3], yielded_value);
        self.masm.load64(registers[2], &values_local);
        self.masm.load32(registers[1], &pc_local);
        self.masm.move64(registers[0], vm);
        self.masm.call_absolute(layout.finish_generator_step);
        self.masm.jump(leave);
    }
}
