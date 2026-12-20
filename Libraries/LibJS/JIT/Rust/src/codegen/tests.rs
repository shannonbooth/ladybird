/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Compiles hand-assembled bytecode and runs it natively (on x86-64) against
//! a fake runtime: a fake VM, frame and executable laid out with made up
//! offsets, and Rust functions standing in for the slow paths and helpers.

use super::*;
use crate::artifact::Layout;
use crate::bytecode::FrameLayout;
use crate::bytecode::Instruction;
use crate::bytecode::NUM_OPCODES;
use crate::bytecode::OpCode;
use crate::bytecode::Operand;
use crate::bytecode::test_support::*;
use crate::code::CompiledCode;
use crate::code::ExitKind;
use crate::code::ValueLocation;
use crate::compile_for;
use crate::snapshot::FunctionFrameFields;
use crate::snapshot::RuntimeLayout;
use crate::snapshot::RuntimeOffsets;
use crate::snapshot::Snapshot;
use libjs_runtime_macros::jit_abi;
use std::cell::RefCell;
use std::mem::offset_of;
use std::ops::Deref;
use std::ops::DerefMut;

const FLAG_IS_EXTENSIBLE: u16 = 1 << 0;
const FLAG_HAS_MAGICAL_LENGTH: u16 = 1 << 2;
const FLAG_IS_FUNCTION: u16 = 1 << 3;
const FLAG_MAY_INTERFERE: u16 = 1 << 4;
const FLAG_IS_TYPED_ARRAY: u16 = 1 << 5;
const FLAG_IS_ECMASCRIPT_FUNCTION: u16 = 1 << 6;
const FLAG_IS_RAW_NATIVE_FUNCTION: u16 = 1 << 7;
const FLAG_REQUIRES_SLOW_ADD_OWN_PROPERTY: u16 = 1 << 8;
const FLAG_IS_PLATFORM_OBJECT: u16 = 1 << 9;
const FLAG_IS_GLOBAL_OBJECT: u16 = 1 << 10;
const FLAG_IS_HTMLDDA: u16 = 1 << 13;
/// The bit of the class bits of an ECMAScript function with a private environment.
const HAS_RARE_DATA: u8 = 8;
const PACKED: u8 = 1;
const HOLEY: u8 = 2;
const STRING_IS_INTERNED: u8 = 1;

/// The address of `fake`. Fakes are `Copy`, which a `Box` or a `Vec` of one is not.
fn address<T: Copy>(fake: &T) -> u64 {
    std::ptr::from_ref(fake) as u64
}

/// The value of the object at `address`.
fn object_value(address: u64) -> u64 {
    value::tagged(value::OBJECT_TAG) | address
}

/// The value of the string at `address`.
fn string_value(address: u64) -> u64 {
    value::tagged(value::STRING_TAG) | address
}

/// The id of the cell that `fake` is.
fn cell_id<T: Copy>(fake: &T) -> crate::snapshot::CellId {
    crate::snapshot::CellId::from_address(address(fake))
}

/// The address of the cell that `value` holds.
fn cell_address(value: u64) -> u64 {
    value & ((1 << 48) - 1)
}

fn offsets() -> RuntimeOffsets {
    RuntimeOffsets {
        execution_context_program_counter: offset_of!(FakeFrameHeader, program_counter) as u32,
        execution_context_lexical_environment: offset_of!(FakeFrameHeader, lexical_environment) as u32,
        execution_context_private_environment: offset_of!(FakeFrameHeader, private_environment) as u32,
        execution_context_frame_initialized: offset_of!(FakeFrameHeader, frame_initialized) as u32,
        execution_context_executable: offset_of!(FakeFrameHeader, executable) as u32,
        executable_idle_collection_count: offset_of!(FakeExecutable, idle_collection_count) as u32,
        execution_context_slots: size_of::<FakeFrameHeader>() as u32,
        vm_running_execution_context: offset_of!(FakeVm, running_frame) as u32,
        vm_current_realm: offset_of!(FakeVm, current_realm) as u32,
        vm_jit_native_stack_limit: offset_of!(FakeVm, native_stack_limit) as u32,
        private_environment_outer: 0,
        object_shape: offset_of!(FakeObject, shape) as u32,
        object_flags: offset_of!(FakeObject, flags) as u32,
        vm_interpreter_stack_top: offset_of!(FakeVm, interpreter_stack_top) as u32,
        vm_interpreter_stack_limit: offset_of!(FakeVm, interpreter_stack_limit) as u32,
        object_named_properties: offset_of!(FakeObject, named_properties) as u32,
        shape_dictionary_generation: offset_of!(FakeShape, dictionary_generation) as u32,
        prototype_chain_validity_valid: 0,
        accessor_getter: offset_of!(FakeAccessor, getter) as u32,
        accessor_setter: offset_of!(FakeAccessor, setter) as u32,
        execution_context_function: offset_of!(FakeFrameHeader, function) as u32,
        execution_context_realm_without_function: offset_of!(FakeFrameHeader, realm_without_function) as u32,
        execution_context_variable_environment: offset_of!(FakeFrameHeader, variable_environment) as u32,
        execution_context_frame_id: offset_of!(FakeFrameHeader, frame_id) as u32,
        execution_context_yield_continuation: offset_of!(FakeFrameHeader, yield_continuation) as u32,
        execution_context_suspend_kind: offset_of!(FakeFrameHeader, suspend_kind) as u32,
        execution_context_caller_is_construct: offset_of!(FakeFrameHeader, caller_is_construct) as u32,
        execution_context_this_value: offset_of!(FakeFrameHeader, this_value) as u32,
        execution_context_caller_frame: offset_of!(FakeFrameHeader, caller_frame) as u32,
        execution_context_passed_argument_count: offset_of!(FakeFrameHeader, passed_argument_count) as u32,
        execution_context_caller_return_pc: offset_of!(FakeFrameHeader, caller_return_pc) as u32,
        execution_context_caller_dst_raw: offset_of!(FakeFrameHeader, caller_dst_raw) as u32,
        execution_context_slot_count: offset_of!(FakeFrameHeader, slot_count) as u32,
        execution_context_argument_count: offset_of!(FakeFrameHeader, argument_count) as u32,
        execution_context_returns_to_native_caller: offset_of!(FakeFrameHeader, returns_to_native_caller) as u32,
        execution_context_runs_jit_code: offset_of!(FakeFrameHeader, runs_jit_code) as u32,
        execution_context_caller_is_derived_construct: offset_of!(FakeFrameHeader, caller_is_derived_construct) as u32,
        execution_context_returns_promise_to_caller: offset_of!(FakeFrameHeader, returns_promise_to_caller) as u32,
        execution_context_new_target: offset_of!(FakeFrameHeader, new_target) as u32,
        ecmascript_function_environment: offset_of!(FakeFunction, environment) as u32,
        ecmascript_function_private_environment: offset_of!(FakeFunction, private_environment) as u32,
        object_class_bits: offset_of!(FakeObject, class_bits) as u32,
        ecmascript_function_flag_has_rare_data: HAS_RARE_DATA as u32,
        vm_execution_generation: offset_of!(FakeVm, execution_generation) as u32,
    }
}

/// A fake VM. Pointers are addresses.
#[derive(Default)]
#[repr(C)]
struct FakeVm {
    running_frame: u64,
    native_stack_limit: u64,
    interpreter_stack_top: u64,
    interpreter_stack_limit: u64,
    execution_generation: u32,
    current_realm: u64,
    native_function_table: u64,
    /// The `TestState` of the machine.
    test_state: u64,
    /// How often the fake slow paths of jumps and comparisons ran.
    slow_jumps: u64,
    /// How often the fake slow paths of `PutByValue` and of checks ran.
    slow_puts: u64,
    /// The `this` value and the argument of the last native setter call.
    native_setter_call: [u64; 2],
    /// The strings of the last rope string the runtime created.
    rope_strings: [u64; 2],
}

impl FakeVm {
    fn use_interpreter_stack(&mut self, stack: &mut [u64]) {
        let range = stack.as_mut_ptr_range();
        self.interpreter_stack_top = range.start as u64;
        self.interpreter_stack_limit = range.end as u64;
    }
}

/// The fields of a fake `ExecutionContext`, which its slots follow. Pointers are addresses.
#[derive(Clone)]
#[repr(C)]
struct FakeFrameHeader {
    program_counter: u32,
    lexical_environment: u64,
    private_environment: u64,
    frame_initialized: u8,
    executable: u64,
    caller_frame: u64,
    function: u64,
    realm_without_function: u64,
    variable_environment: u64,
    frame_id: u64,
    yield_continuation: u32,
    caller_is_construct: u8,
    suspend_kind: u8,
    this_value: u64,
    passed_argument_count: u32,
    caller_return_pc: u32,
    caller_dst_raw: u32,
    slot_count: u32,
    argument_count: u32,
    returns_to_native_caller: u8,
    runs_jit_code: u8,
    caller_is_derived_construct: u8,
    returns_promise_to_caller: u8,
    new_target: u64,
}

const FRAME_HEADER_WORDS: usize = size_of::<FakeFrameHeader>() / 8;

/// The address of a slot of the fake frame at `frame`.
fn frame_slot(frame: *mut FakeFrameHeader, index: u32) -> *mut u64 {
    frame.wrapping_add(1).cast::<u64>().wrapping_add(index as usize)
}

/// The words of a fake frame: its header, then its slots.
#[derive(Clone)]
struct FakeFrame(Vec<u64>);

impl FakeFrame {
    fn new(slot_count: usize) -> Self {
        Self(vec![0; FRAME_HEADER_WORDS + slot_count])
    }

    /// A copy of the frame at `frame`.
    ///
    /// # Safety
    ///
    /// `frame` must be a fake frame with its slot count in the header.
    unsafe fn copy_of(frame: *const FakeFrameHeader) -> Self {
        // SAFETY: The caller keeps the contract.
        unsafe {
            let words = FRAME_HEADER_WORDS + (*frame).slot_count as usize;
            Self(ak::slice_from_raw_parts(frame.cast::<u64>(), words).to_vec())
        }
    }

    fn address(&self) -> u64 {
        self.0.as_ptr() as u64
    }

    fn slots(&self) -> &[u64] {
        &self.0[FRAME_HEADER_WORDS..]
    }

    fn slots_mut(&mut self) -> &mut [u64] {
        &mut self.0[FRAME_HEADER_WORDS..]
    }
}

impl Deref for FakeFrame {
    type Target = FakeFrameHeader;

    fn deref(&self) -> &FakeFrameHeader {
        // SAFETY: The words start with a header, whose fields take any bits.
        unsafe { &*self.0.as_ptr().cast() }
    }
}

impl DerefMut for FakeFrame {
    fn deref_mut(&mut self) -> &mut FakeFrameHeader {
        // SAFETY: The words start with a header, whose fields take any bits.
        unsafe { &mut *self.0.as_mut_ptr().cast() }
    }
}

/// A fake `Shape`, whose realm and prototype are compressed pointers.
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct FakeShape {
    realm: u32,
    prototype: u32,
    property_count: u32,
    dictionary_generation: u32,
}

/// A fake `Object`, with the flags of an `Array` and the fields of a platform object. Its class is in the object,
/// where code finds it once `cell_block_mask` makes every fake cell its own block.
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct FakeObject {
    class: u64,
    shape: u32,
    flags: u16,
    class_bits: u8,
    inline_named_capacity: u8,
    named_properties: u64,
    indexed_elements: u64,
    indexed_storage_kind: u8,
    array_flags: u8,
    indexed_array_like_size: u32,
    inline_storage: [u64; 3],
    host_class: u64,
    implementation: u64,
}

/// A fake `ECMAScriptFunctionObject`, whose environments and shared data are compressed pointers.
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct FakeFunction {
    object: FakeObject,
    environment: u32,
    private_environment: u32,
    shared_data: u32,
}

/// A fake `NativeFunction`, with the index of a `RawNativeFunction`.
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct FakeNativeFunction {
    object: FakeObject,
    realm: u32,
    native_function_index: u32,
}

/// A fake `TypedArrayBase`.
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct FakeTypedArray {
    object: FakeObject,
    cached_data_offset: u64,
    array_length: u64,
    kind: u8,
}

/// A fake `DeclarativeEnvironment`, whose outer environment is a compressed pointer.
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct FakeEnvironment {
    class: u64,
    serial: u64,
    binding_values: u64,
    outer: u32,
}

/// A fake `Accessor`, whose getter and setter are compressed pointers.
#[derive(Clone, Copy, Default)]
#[repr(C, align(8))]
struct FakeAccessor {
    getter: u32,
    setter: u32,
}

/// A fake `PrimitiveString`, with the halves of a `RopeString`, which are compressed pointers.
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct FakeString {
    deferred_kind_and_flags: u8,
    length: u32,
    storage: u64,
    lhs: u32,
    rhs: u32,
}

/// Where the fields of fake objects, shapes and strings are, and what their flags and kinds are.
fn fake_layout() -> RuntimeLayout {
    RuntimeLayout {
        object_indexed_elements: offset_of!(FakeObject, indexed_elements) as u32,
        object_indexed_storage_kind: offset_of!(FakeObject, indexed_storage_kind) as u32,
        object_indexed_array_like_size: offset_of!(FakeObject, indexed_array_like_size) as u32,
        indexed_elements_capacity: -8,
        indexed_storage_kind_none: 0,
        indexed_storage_kind_packed: PACKED,
        indexed_storage_kind_holey: HOLEY,
        object_flag_is_extensible: FLAG_IS_EXTENSIBLE,
        object_flag_has_magical_length: FLAG_HAS_MAGICAL_LENGTH,
        object_flag_may_interfere: FLAG_MAY_INTERFERE,
        array_flags: offset_of!(FakeObject, array_flags) as u32,
        array_flag_length_not_writable: 1,
        array_flag_is_proxy_target: 2,
        shape_prototype: offset_of!(FakeShape, prototype) as u32,
        object_flag_is_typed_array: FLAG_IS_TYPED_ARRAY,
        object_flag_is_htmldda: FLAG_IS_HTMLDDA,
        object_flag_is_platform_object: FLAG_IS_PLATFORM_OBJECT,
        host_object_host_class: offset_of!(FakeObject, host_class) as u32,
        object_flag_is_global_object: FLAG_IS_GLOBAL_OBJECT,
        object_flag_requires_slow_add_own_property: FLAG_REQUIRES_SLOW_ADD_OWN_PROPERTY,
        named_properties_capacity: -8,
        shape_property_count: offset_of!(FakeShape, property_count) as u32,
        typed_array_cached_data_offset: offset_of!(FakeTypedArray, cached_data_offset) as u32,
        typed_array_array_length: offset_of!(FakeTypedArray, array_length) as u32,
        typed_array_kind: offset_of!(FakeTypedArray, kind) as u32,
        function_object_builtin: offset_of!(FakeObject, class_bits) as u32,
        native_function_realm: offset_of!(FakeNativeFunction, realm) as u32,
        primitive_string_length: offset_of!(FakeString, length) as u32,
        primitive_string_storage: offset_of!(FakeString, storage) as u32,
        primitive_string_is_interned: offset_of!(FakeString, deferred_kind_and_flags) as u32,
        primitive_string_interned_mask: STRING_IS_INTERNED,
        primitive_string_deferred_kind_mask: 0b110,
        primitive_string_deferred_kind_inline: 0b110,
        // NB: No fake string has inline storage.
        primitive_string_inline_storage: size_of::<FakeString>() as u32,
        ..RuntimeLayout::default()
    }
}

/// A fake `Executable`.
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct FakeExecutable {
    // NB: At offset 0, where compiled code does not clear it at its entry.
    idle_collection_count: u8,
    global_variable_caches: u64,
    registers_and_locals_and_constants_count: u32,
    jit_entry_slot: u32,
}

/// The byte counts of a fake GC heap.
#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
struct FakeHeap {
    allocated_bytes: u64,
    threshold: u64,
    total_allocated_bytes: u64,
}

#[cfg(target_arch = "x86_64")]
impl FakeHeap {
    /// A heap that allocated 100 bytes since its last collection, and 1000 in all.
    fn new(threshold: u64) -> Self {
        Self {
            allocated_bytes: 100,
            threshold,
            total_allocated_bytes: 1000,
        }
    }

    /// The heap after it allocated `size` more bytes.
    fn after_allocating(self, size: u64) -> Self {
        Self {
            allocated_bytes: self.allocated_bytes + size,
            total_allocated_bytes: self.total_allocated_bytes + size,
            ..self
        }
    }
}

/// The local free cells of a fake cell allocator.
#[cfg(target_arch = "x86_64")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
struct FakeFreeList {
    cursor: u64,
    end: u64,
    stride: u64,
}

/// Makes code of `runtime` allocate cells from `heap`, out of `FakeFreeList`s.
#[cfg(target_arch = "x86_64")]
fn use_heap(runtime: &mut crate::snapshot::RuntimeInfo, heap: &mut FakeHeap) {
    let allocation = &mut runtime.object_allocation;
    allocation.heap = &raw mut *heap as u64;
    allocation.heap_allocated_bytes_offset = offset_of!(FakeHeap, allocated_bytes) as u32;
    allocation.heap_threshold_offset = offset_of!(FakeHeap, threshold) as u32;
    allocation.heap_total_allocated_bytes_offset = offset_of!(FakeHeap, total_allocated_bytes) as u32;
    allocation.local_cursor_offset = offset_of!(FakeFreeList, cursor) as u32;
    allocation.local_end_offset = offset_of!(FakeFreeList, end) as u32;
    allocation.local_stride_offset = offset_of!(FakeFreeList, stride) as u32;
}

/// Storage for a cell allocated by the generated code.
#[cfg(target_arch = "x86_64")]
struct FakeBlock(Vec<u64>);

#[cfg(target_arch = "x86_64")]
impl FakeBlock {
    fn new(words: usize, filler: u64) -> Self {
        Self(vec![filler; words])
    }

    fn cell(&self) -> &[u64] {
        &self.0
    }

    /// The `T` that code made at the start of the cell.
    fn read<T: Copy>(&self) -> T {
        assert!(size_of::<T>() <= 8 * self.0.len() && align_of::<T>() <= 8);
        // SAFETY: The words are long and aligned enough.
        unsafe { self.0.as_ptr().cast::<T>().read() }
    }
}

/// One frame of an exit: executable, pc, how to resume, and slot values.
type ExitFrame = (u32, u32, crate::code::ResumeMode, Vec<(u32, u64)>);

/// What the fake slow paths need to know about the code being run. The
/// fake VM points at it.
#[derive(Default)]
struct TestState {
    /// The bytecode, constants and layout of each snapshot executable.
    bytecodes: Vec<Vec<u8>>,
    constants: Vec<Vec<u64>>,
    layouts: Vec<FrameLayout>,
    /// The `Executable` cell of each snapshot executable.
    cells: Vec<u64>,
    /// The mask of the offsets of the heap region, which the values of cells hold.
    heap_region_offset_mask: u64,
    /// Every frame of every exit taken.
    exit_frames: Vec<Vec<ExitFrame>>,
    /// The tables of the code, which have `layout`.
    tables: Vec<u32>,
    layout: Layout,
    exits_taken: Vec<u32>,
    /// Make the slow path of the instruction at this pc return this control word.
    fail: Option<(u32, i64)>,
    /// A word `libjs_jit_call` writes, as a call may change the heap.
    call_writes: Option<(*mut u32, u32)>,
    /// A word `libjs_jit_call` flips between two values.
    call_toggles: Option<(*mut u32, u32, u32)>,
    /// How often `libjs_jit_call` ran.
    generic_calls: u32,
    /// How often `libjs_jit_create_arguments` ran.
    arguments_created: u32,
    /// The receiver, site cache and property name passed to `libjs_jit_remember_vm_cache_get`.
    vm_cache_lesson: Option<(u64, u64, u64)>,
    /// What direct calls did.
    direct: direct_calls::DirectCallState,
}

fn test_state<'a>(vm: *mut FakeVm) -> &'a RefCell<TestState> {
    // SAFETY: The fake VM of a running test points at its machine's state.
    unsafe { &*((*vm).test_state as *const RefCell<TestState>) }
}

/// The snapshot index of the running frame's executable: the one whose cell
/// it runs, or the compiled one.
fn running_executable(vm: *mut FakeVm) -> usize {
    // SAFETY: The fake VM's running frame is a live fake frame.
    let executable = unsafe { (*((*vm).running_frame as *const FakeFrameHeader)).executable };
    let state = test_state(vm).borrow();
    state.cells.iter().position(|cell| *cell == executable).unwrap_or(0)
}

fn continuation_after(vm: *mut FakeVm, pc: u32) -> i64 {
    let state = test_state(vm).borrow();
    if let Some((fail_pc, control)) = state.fail
        && fail_pc == pc
    {
        return control;
    }
    let next_pc = decode_instruction(&state.bytecodes[running_executable(vm)], pc, crate::test_zone())
        .unwrap()
        .next_pc();
    (CONTINUATION_BIT | u64::from(next_pc)) as i64
}

fn decoded(vm: *mut FakeVm, pc: u32) -> Instruction<'static> {
    decode_instruction(
        &test_state(vm).borrow().bytecodes[running_executable(vm)],
        pc,
        crate::test_zone(),
    )
    .unwrap()
    .instruction
}

fn int(value: u64) -> i32 {
    (value as u32).cast_signed()
}

#[cfg(target_arch = "x86_64")]
fn is_int32(bits: u64) -> bool {
    (bits >> 48) as u16 == value::INT32_TAG
}

#[cfg(target_arch = "x86_64")]
fn add(dst: Operand, lhs: Operand, rhs: Operand) -> Instruction<'static> {
    Instruction::Add {
        arith_feedback: 0,
        dst,
        lhs,
        rhs,
    }
}

#[cfg(target_arch = "x86_64")]
/// The number the interpreter's fast paths see in a value: int32 values and
/// doubles other than NaN.
fn fast_path_number(bits: u64) -> Option<f64> {
    if is_int32(bits) {
        Some(f64::from(int(bits)))
    } else if (bits >> 48) & 0x7FF8 != 0x7FF8 {
        Some(f64::from_bits(bits))
    } else {
        None
    }
}

#[cfg(target_arch = "x86_64")]
/// A number as `JS::Value(double)` boxes it.
fn box_number(number: f64) -> u64 {
    let integer = number as i32;
    if f64::from(integer) == number && !(integer == 0 && number.is_sign_negative()) {
        value::int32(integer)
    } else if number.is_nan() {
        0x7FF8_0000_0000_0000
    } else {
        number.to_bits()
    }
}

/// Two-register slow path result.
#[repr(C)]
struct SlowPathResult {
    control: i64,
    value: u64,
}

#[jit_abi]
extern "C" fn add_values(vm: *mut FakeVm, pc: u32, dst: *mut u64, lhs: u64, rhs: u64, length: u32) -> i64 {
    let next_pc = decode_instruction(
        &test_state(vm).borrow().bytecodes[running_executable(vm)],
        pc,
        crate::test_zone(),
    )
    .unwrap()
    .next_pc();
    assert_eq!(pc + length, next_pc);
    let control = continuation_after(vm, pc);
    if control >= 0 && control as u64 & CONTINUATION_BIT != 0 {
        // SAFETY: Compiled code passes the address of a frame slot.
        unsafe { *dst = value::int32(int(lhs).wrapping_add(int(rhs))) };
    }
    control
}

#[jit_abi]
extern "C" fn jump_less_than(vm: *mut FakeVm, pc: u32, lhs: u64, rhs: u64, if_true: u32, if_false: u32) -> i64 {
    if let Some((fail_pc, control)) = test_state(vm).borrow().fail
        && fail_pc == pc
    {
        return control;
    }
    i64::from(if int(lhs) < int(rhs) { if_true } else { if_false })
}

/// Whether the slow path of the instruction at `instruction` takes every operand in a record, which has a word per
/// field, as slow paths on Windows do, like its interpreter.
///
/// # Safety
///
/// `instruction` must point at an instruction.
unsafe fn slow_path_takes_record(instruction: *const u8) -> bool {
    // SAFETY: The caller keeps the contract.
    let opcode = OpCode::from_u8(unsafe { *instruction }).expect("compiled code passes an instruction");
    slow_path_layout(opcode).abi == SlowPathAbi::Record
}

/// An input of a slow path with scalar inputs and outputs in the record: the scalar `input` it got, or else, if the
/// slow path of the instruction at `instruction` takes every operand in the record, the word of the record with that
/// field.
///
/// # Safety
///
/// `instruction` must point at an instruction whose slow path's record has such a field at `index`, and `record` at
/// the record.
unsafe fn scalar_or_record_input(instruction: *const u8, record: *const u64, index: usize, input: u64) -> u64 {
    // SAFETY: The caller keeps the contract.
    unsafe {
        if slow_path_takes_record(instruction) {
            *record.add(index)
        } else {
            input
        }
    }
}

/// A fake `ToInt32` or `ToLength` slow path (scalar convention) that
/// doubles its input. With records, `value` is the record, which has the
/// destination and then the input.
#[jit_abi]
extern "C" fn to_int32(vm: *mut FakeVm, pc: u32, instruction: *const u8, value: u64) -> SlowPathResult {
    // SAFETY: Compiled code passes a pointer to the instruction in the snapshot's bytecode.
    let opcode = unsafe { *instruction };
    assert!(opcode == OpCode::ToInt32 as u8 || opcode == OpCode::ToLength as u8);
    let control = continuation_after(vm, pc);
    // SAFETY: As above.
    if unsafe { slow_path_takes_record(instruction) } {
        let record = value as *mut u64;
        // SAFETY: Compiled code passes the record in the JIT frame.
        unsafe { *record = value::int32(int(*record.add(1)).wrapping_mul(2)) };
        return SlowPathResult { control, value: 0 };
    }
    SlowPathResult {
        control,
        value: value::int32(int(value).wrapping_mul(2)),
    }
}

/// A fake `Increment` slow path (scalar inputs, outputs in the record).
#[jit_abi]
extern "C" fn increment(vm: *mut FakeVm, pc: u32, instruction: *const u8, outputs: *mut u64, dst: u64) -> i64 {
    // SAFETY: See `to_int32`; `outputs` is the record in the JIT frame.
    unsafe {
        assert_eq!(*instruction, OpCode::Increment as u8);
        let dst = scalar_or_record_input(instruction, outputs, 0, dst);
        *outputs = value::int32(int(dst).wrapping_add(1));
    }
    continuation_after(vm, pc)
}

/// A fake `ConcatString` slow path (scalar inputs, outputs in the record)
/// that adds its operands.
#[jit_abi]
extern "C" fn concat_string(
    vm: *mut FakeVm,
    pc: u32,
    instruction: *const u8,
    outputs: *mut u64,
    dst: u64,
    src: u64,
) -> i64 {
    // SAFETY: See `to_int32`; `outputs` is the record in the JIT frame.
    unsafe {
        assert_eq!(*instruction, OpCode::ConcatString as u8);
        let dst = scalar_or_record_input(instruction, outputs, 0, dst);
        let src = scalar_or_record_input(instruction, outputs, 1, src);
        *outputs = value::int32(int(dst).wrapping_add(int(src)));
    }
    continuation_after(vm, pc)
}

/// A fake `NewArray` slow path (record convention) that sums its elements.
#[jit_abi]
extern "C" fn new_array(vm: *mut FakeVm, pc: u32, instruction: *const u8, values: *mut u64) -> i64 {
    let Instruction::NewArray { elements, .. } = decoded(vm, pc) else {
        panic!("not a NewArray");
    };
    // SAFETY: See `to_int32`; `values` has the destination then the elements.
    unsafe {
        assert_eq!(*instruction, OpCode::NewArray as u8);
        let sum = (0..elements.len()).fold(0i32, |sum, index| sum.wrapping_add(int(*values.add(1 + index))));
        *values = value::int32(sum);
    }
    continuation_after(vm, pc)
}

/// A fake `libjs_jit_call` that "calls" an int32 callee by adding the arguments to it.
#[jit_abi]
extern "C" fn jit_call(vm: *mut FakeVm, frame: *mut FakeFrameHeader, pc: u32) -> i64 {
    let Instruction::Call {
        dst, callee, arguments, ..
    } = decoded(vm, pc)
    else {
        panic!("not a Call");
    };
    test_state(vm).borrow_mut().generic_calls += 1;
    let slot = |operand: Operand| frame_slot(frame, operand.raw());
    // SAFETY: The frame is the fake frame of the running test.
    unsafe {
        let mut result = int(*slot(callee));
        for &argument in arguments {
            result = result.wrapping_add(int(*slot(argument)));
        }
        *slot(dst) = value::int32(result);
        if let Some((address, value)) = test_state(vm).borrow().call_writes {
            *address = value;
        }
        if let Some((address, first, second)) = test_state(vm).borrow().call_toggles {
            *address = if *address == first { second } else { first };
        }
    }
    continuation_after(vm, pc)
}

/// The value fake runtimes give the arguments objects they create.
fn fake_arguments_object(mapped: bool) -> u64 {
    object_value(0xa000 | u64::from(mapped))
}

/// A fake `libjs_jit_create_arguments`.
#[jit_abi]
extern "C" fn create_arguments(vm: *mut FakeVm, _frame: *mut FakeFrameHeader, mapped: u32) -> u64 {
    test_state(vm).borrow_mut().arguments_created += 1;
    fake_arguments_object(mapped != 0)
}

/// A fake `libjs_jit_call_forwarding_arguments` that "calls" its function, an
/// int32, by adding the frame's passed arguments to it.
#[jit_abi]
extern "C" fn call_forwarding_arguments(vm: *mut FakeVm, frame: *mut FakeFrameHeader, pc: u32) -> i64 {
    let Instruction::Call { dst, this_value, .. } = decoded(vm, pc) else {
        panic!("not a Call");
    };
    let layout = test_state(vm).borrow().layouts[0];
    let slot = |index: u32| frame_slot(frame, index);
    // SAFETY: The frame is the fake frame of the running test.
    unsafe {
        let passed = (*frame).passed_argument_count;
        let mut result = int(*slot(this_value.raw()));
        for index in 0..passed {
            result = result.wrapping_add(int(*slot(layout.arguments_base() + index)));
        }
        *slot(dst.raw()) = value::int32(result);
    }
    continuation_after(vm, pc)
}

/// A fake `asm_helper_to_boolean`, for values that are no strings, symbols
/// or bigints: doubles by their value, and other values truthy unless they
/// are undefined or null.
#[jit_abi]
extern "C" fn to_boolean(value: u64) -> u64 {
    const NAN_BASE_TAG: u64 = 0x7FF8;
    if (value >> 48) & NAN_BASE_TAG != NAN_BASE_TAG {
        return u64::from(value << 1 != 0);
    }
    u64::from(value != value::UNDEFINED && value != value::NULL && value != NAN_BASE_TAG << 48)
}

/// A fake `asm_helper_strictly_equals`, for values that are equal only if their bits are.
#[jit_abi]
extern "C" fn strictly_equals(lhs: u64, rhs: u64) -> u64 {
    u64::from(lhs == rhs)
}

/// A fake `libjs_jit_exit` that writes the exit's values into the frame,
/// like the runtime does. Leaves neither count as exits nor move the pc.
#[jit_abi]
extern "C" fn jit_exit(vm: *mut FakeVm, frame: *mut FakeFrameHeader, exit_index: u32, dump: *const u64) {
    let kind = {
        let state = test_state(vm).borrow();
        Artifact::new(&state.tables, &state.layout).site(exit_index).kind()
    };
    if kind == SiteKind::Publish {
        publish_frames(vm, exit_index);
        return;
    }
    // NB: Unlike the runtime, the fake pushes no frames for slow paths of
    //     fast paths in inlined callees.
    if kind == SiteKind::Leave {
        write_frame_states(vm, frame, exit_index, dump, Leaving::Yes);
        return;
    }
    test_state(vm).borrow_mut().exits_taken.push(exit_index);
    write_frame_states(vm, frame, exit_index, dump, Leaving::No);
}

/// Like the runtime's Header translation, pushes the frames of the inlined
/// calls of a publish site on the fake interpreter stack, linked to their
/// callers, uninitialized, with their pc.
fn publish_frames(vm: *mut FakeVm, exit_index: u32) {
    let (tables, tables_layout, layouts, cells) = {
        let state = test_state(vm).borrow();
        (
            state.tables.clone(),
            state.layout,
            state.layouts.clone(),
            state.cells.clone(),
        )
    };
    let site = Artifact::new(&tables, &tables_layout).site(exit_index);
    // NB: The last frame is the compiled function's.
    for index in (0..site.frame_count() - 1).rev() {
        let frame_state = site.frame(index);
        let layout = layouts[frame_state.executable() as usize];
        // SAFETY: The fake VM and interpreter stack of the running test are alive.
        unsafe {
            let frame = (*vm).interpreter_stack_top as *mut FakeFrameHeader;
            (*frame).caller_frame = (*vm).running_frame;
            (*frame).program_counter = frame_state.pc();
            (*frame).frame_initialized = 0;
            (*frame).executable = cells[frame_state.executable() as usize];
            (*vm).running_frame = frame as u64;
            (*vm).interpreter_stack_top =
                frame_slot(frame, layout.arguments_base() + layout.number_of_arguments) as u64;
        }
    }
}

#[derive(PartialEq)]
enum Leaving {
    No,
    Yes,
}

fn write_frame_states(
    vm: *mut FakeVm,
    frame: *mut FakeFrameHeader,
    exit_index: u32,
    dump: *const u64,
    leaving: Leaving,
) {
    let (tables, tables_layout, heap_region_offset_mask) = {
        let state = test_state(vm).borrow();
        (state.tables.clone(), state.layout, state.heap_region_offset_mask)
    };
    let artifact = Artifact::new(&tables, &tables_layout);
    let embedded_cells: Vec<CellId> = artifact.embedded_cells().collect();
    let site = artifact.site(exit_index);
    assert_eq!(site.kind() == SiteKind::Leave, leaving == Leaving::Yes);
    let frame_pointer_index = <crate::asm::MacroAssembler as PortableMacroAssembler>::FRAME_POINTER.0 as usize;
    let gpr_dump_count = register_dump_counts::<crate::asm::MacroAssembler>().0 as usize;
    // SAFETY: The dump and the JIT frame it points into are alive during the call.
    let frames = unsafe {
        let frame_pointer = *dump.add(frame_pointer_index);
        site.frames()
            .map(|frame_state| {
                // NB: Like the runtime, create one arguments object per frame.
                if frame_state
                    .values()
                    .any(|(_, location)| matches!(location, ValueLocation::ArgumentsObject { .. }))
                {
                    test_state(vm).borrow_mut().arguments_created += 1;
                }
                let values = frame_state
                    .values()
                    .map(|(slot, location)| {
                        // NB: Like the runtime, box unboxed values.
                        let value = match location {
                            ValueLocation::Register(register, repr) => {
                                // NB: Like the runtime, read float64 values from the FPRs, which the dump
                                //     holds after the GPRs.
                                let index = if repr == crate::code::Repr::Float64 {
                                    gpr_dump_count + register as usize
                                } else {
                                    register as usize
                                };
                                value::boxed_constant(*dump.add(index), repr)
                            }
                            ValueLocation::Stack(offset, repr) => {
                                value::boxed_constant(*((frame_pointer as i64 + i64::from(offset)) as *const u64), repr)
                            }
                            ValueLocation::Constant(bits) => bits,
                            ValueLocation::Cell { cell, tag } => {
                                let address = embedded_cells[cell.0 as usize].test_address();
                                match tag {
                                    0 => address,
                                    tag => tag | (address & heap_region_offset_mask),
                                }
                            }
                            // NB: Exit stubs pass the compiled function's frame.
                            ValueLocation::Frame(slot) => *frame_slot(frame, slot),
                            ValueLocation::ArgumentsObject { mapped } => fake_arguments_object(mapped),
                            ValueLocation::VirtualObject(_) => unreachable!("tests make no virtual objects"),
                        };
                        (slot, value)
                    })
                    .collect::<Vec<_>>();
                (frame_state.executable(), frame_state.pc(), frame_state.mode(), values)
            })
            .collect::<Vec<_>>()
    };
    // Like the runtime, write the values of the compiled function's own frame.
    let (_, pc, _, values) = frames.last().expect("exits describe at least one frame").clone();
    // SAFETY: `frame` is the fake frame of the running test.
    unsafe {
        // NB: Like the runtime, initialize frames compiled code did not.
        if (*frame).frame_initialized == 0 {
            let state = test_state(vm).borrow();
            let layout = state.layouts[0];
            for index in crate::bytecode::RESERVED_REGISTER_COUNT..layout.registers_and_locals_count {
                *frame_slot(frame, index) = value::EMPTY;
            }
            for (index, constant) in state.constants[0].iter().enumerate() {
                *frame_slot(frame, layout.constants_base() + index as u32) = *constant;
            }
            (*frame).frame_initialized = 1;
        }
        for (slot, value) in values {
            *frame_slot(frame, slot) = value;
        }
        if leaving == Leaving::No {
            (*frame).program_counter = pc;
        }
    }
    if leaving == Leaving::No {
        test_state(vm).borrow_mut().exit_frames.push(frames);
        return;
    }
    if site.frame_count() < 2 {
        return;
    }
    // NB: Like the runtime, write the frames compiled code pushed, which are
    //     right above the compiled function's, as far as they are left.
    // SAFETY: The fake frames of the running test are alive.
    unsafe {
        let mut pushed_frames = Vec::new();
        let mut running = (*vm).running_frame as *mut FakeFrameHeader;
        while !running.is_null() && running != frame {
            pushed_frames.push(running);
            running = (*running).caller_frame as *mut FakeFrameHeader;
        }
        let pushed = pushed_frames.len().min(frames.len() - 1);
        for index in 0..pushed {
            let pushed_frame = pushed_frames[pushed_frames.len() - 1 - index];
            let (_, _, _, values) = &frames[frames.len() - 2 - index];
            for (slot, value) in values {
                *frame_slot(pushed_frame, *slot) = *value;
            }
        }
    }
}

/// The primitive storage cage base of the fake runtime: fake typed arrays hold
/// the offsets of their data from it.
const PRIMITIVE_STORAGE_CAGE_BASE: u64 = 0x1000;

/// The environment and the private environment of fake ECMAScript functions: addresses in code that has them as
/// constants, and compressed pointers in the functions.
const FUNCTION_ENVIRONMENT: u64 = 0xe000;
const FUNCTION_PRIVATE_ENVIRONMENT: u64 = 0xe100;
const FUNCTION_SCRIPT_OR_MODULE: u64 = 0x50;

/// A fake ECMAScript function with a private environment.
fn fake_ecmascript_function() -> FakeFunction {
    FakeFunction {
        object: FakeObject {
            class_bits: HAS_RARE_DATA,
            ..FakeObject::default()
        },
        environment: FUNCTION_ENVIRONMENT as u32,
        private_environment: FUNCTION_PRIVATE_ENVIRONMENT as u32,
        ..FakeFunction::default()
    }
}

fn fake_slow_path(address: u64) -> Option<crate::snapshot::SlowPath> {
    Some(crate::snapshot::SlowPath {
        symbol: "fake_slow_path",
        address,
    })
}

fn runtime() -> RuntimeInfo {
    let mut slow_paths = vec![None; NUM_OPCODES as usize];
    let mut set = |opcode: OpCode, address: u64| slow_paths[opcode as usize] = fake_slow_path(address);
    set(OpCode::Add, add_values as *const () as u64);
    set(OpCode::AddRhsInt32, add_values as *const () as u64);
    set(OpCode::Exp, add_values as *const () as u64);
    set(OpCode::ExpRhsInt32, add_values as *const () as u64);
    set(OpCode::JumpLessThan, jump_less_than as *const () as u64);
    set(OpCode::JumpLessThanRhsInt32, jump_less_than as *const () as u64);
    set(OpCode::JumpLessThanLoop, jump_less_than as *const () as u64);
    set(OpCode::ToInt32, to_int32 as *const () as u64);
    set(OpCode::ToLength, to_int32 as *const () as u64);
    set(OpCode::Increment, increment as *const () as u64);
    set(OpCode::ConcatString, concat_string as *const () as u64);
    set(OpCode::NewArray, new_array as *const () as u64);
    RuntimeInfo {
        slow_paths: slow_paths.leak(),
        jit_call: jit_call as *const () as u64,
        jit_exit: jit_exit as *const () as u64,
        to_boolean: to_boolean as *const () as u64,
        strictly_equals: strictly_equals as *const () as u64,
        create_arguments: create_arguments as *const () as u64,
        call_forwarding_arguments: call_forwarding_arguments as *const () as u64,
        finish_direct_call: direct_calls::finish_direct_call as *const () as u64,
        heap_region_offset_mask: (1 << 48) - 1,
        primitive_storage_cage_base: PRIMITIVE_STORAGE_CAGE_BASE,
        shifted_is_cell_pattern: 0xFFF8 << 48,
        object_flag_is_function: FLAG_IS_FUNCTION,
        offsets: offsets(),
        layout: fake_layout(),
        // NB: The functions of the tests run in the realm of the compiled code.
        realm: CellId::from_address(crate::builder::tests::inlining::REALM),
        ..RuntimeInfo::default()
    }
}

/// A stand-in for the GC heap region, for the fake cells of tests that hold
/// compressed cell pointers, which only name cells in the region: a
/// reservation as large as the runtime's, aligned to its size, whose start is
/// committed. Code that runs on such cells decodes with the region's base
/// (see `use_in()`), so cell values must point into the region as well.
pub(super) mod fake_heap {
    use crate::snapshot::COMPRESSED_POINTER_SHIFT;
    use crate::snapshot::RuntimeInfo;
    use std::sync::Mutex;
    use std::sync::OnceLock;

    const REGION_SIZE: usize = 1 << 35;
    const COMMITTED_SIZE: usize = 64 << 20;
    /// The bottom of the region is never a cell, so 0 is never a pointer.
    const FIRST_CELL_OFFSET: usize = 4096;

    struct Region {
        base: usize,
        next: Mutex<usize>,
    }

    fn region() -> &'static Region {
        static REGION: OnceLock<Region> = OnceLock::new();
        REGION.get_or_init(|| {
            #[cfg(windows)]
            // SAFETY: A fresh reservation that nothing else uses.
            unsafe {
                let reservation = ak::windows_code_memory::reserve(2 * REGION_SIZE);
                assert!(!reservation.is_null());
                let base = reservation.expose_provenance().next_multiple_of(REGION_SIZE);
                assert!(ak::windows_code_memory::make_writable(
                    core::ptr::with_exposed_provenance_mut(base),
                    COMMITTED_SIZE,
                ));
                Region {
                    base,
                    next: Mutex::new(base + FIRST_CELL_OFFSET),
                }
            }
            #[cfg(not(windows))]
            // SAFETY: A fresh reservation that nothing else uses.
            unsafe {
                let reservation = libc::mmap(
                    core::ptr::null_mut(),
                    2 * REGION_SIZE,
                    libc::PROT_NONE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                    -1,
                    0,
                );
                assert_ne!(reservation, libc::MAP_FAILED);
                let base = reservation.expose_provenance().next_multiple_of(REGION_SIZE);
                let committed = libc::mprotect(
                    core::ptr::with_exposed_provenance_mut(base),
                    COMMITTED_SIZE,
                    libc::PROT_READ | libc::PROT_WRITE,
                );
                assert_eq!(committed, 0);
                Region {
                    base,
                    next: Mutex::new(base + FIRST_CELL_OFFSET),
                }
            }
        })
    }

    /// The region's base, which is aligned to its size.
    pub fn base() -> u64 {
        region().base as u64
    }

    /// Makes code of `runtime` decode cell values and compressed cell
    /// pointers into the region.
    pub fn use_in(runtime: &mut RuntimeInfo) {
        runtime.heap_region_base = base();
        runtime.heap_region_offset_mask = REGION_SIZE as u64 - 1;
    }

    /// A fake cell in the region with `words`, 16-byte aligned like cells.
    /// It lives for the rest of the test process.
    pub fn cell(words: &[u64]) -> &'static mut [u64] {
        let region = region();
        let mut next = region.next.lock().unwrap();
        let address = *next;
        *next = (address + 8 * words.len().max(1)).next_multiple_of(16);
        assert!(*next <= region.base + COMMITTED_SIZE, "the fake heap is full");
        // SAFETY: The words are committed, and no other cell has them.
        let cell =
            unsafe { core::slice::from_raw_parts_mut(core::ptr::with_exposed_provenance_mut(address), words.len()) };
        cell.copy_from_slice(words);
        cell
    }

    /// A fake cell in the region that holds `value`.
    pub fn cell_of<T>(value: T) -> &'static mut T {
        const { assert!(align_of::<T>() <= 16) };
        let address = cell(&vec![0; size_of::<T>().div_ceil(8)]).as_mut_ptr().cast::<T>();
        // SAFETY: The cell is large and aligned enough, and nothing else uses it.
        unsafe {
            address.write(value);
            &mut *address
        }
    }

    /// The value of the object at `address`, which holds its offset into the region like the values of the runtime.
    pub fn object_value(address: u64) -> u64 {
        assert!(address >= base() && address - base() < REGION_SIZE as u64);
        super::object_value(address - base())
    }

    /// The compressed pointer to the cell at `address` in the region.
    pub fn compressed(address: u64) -> u32 {
        assert!(address >= base() && address - base() < REGION_SIZE as u64);
        (address >> COMPRESSED_POINTER_SHIFT) as u32
    }

    /// The address of the cell the compressed pointer `compressed` names.
    pub fn decompressed(compressed: u64) -> u64 {
        base() + (compressed << COMPRESSED_POINTER_SHIFT)
    }

    /// Committed memory below the size of the region, so that code with a
    /// heap region base of 0 (like that of `test_runtime()`) decodes the
    /// compressed pointers of the fake cells there to their addresses, like it
    /// decodes cell values to any address.
    fn low_region() -> &'static Region {
        static REGION: OnceLock<Region> = OnceLock::new();
        REGION.get_or_init(|| {
            // NB: Above the continuation words of slow path calls (see `CONTINUATION_BIT`), which code holds as
            //     plain bits that may not be the address of a cell it embeds.
            const LOWEST_ADDRESS: usize = 1 << 33;
            let mut hint = LOWEST_ADDRESS;
            loop {
                assert!(hint + COMMITTED_SIZE <= REGION_SIZE, "no room for the low fake heap");
                #[cfg(windows)]
                {
                    const MEM_COMMIT_AND_RESERVE: u32 = 0x3000;
                    const PAGE_READWRITE: u32 = 0x04;
                    unsafe extern "system" {
                        fn VirtualAlloc(
                            address: *mut core::ffi::c_void,
                            size: usize,
                            allocation_type: u32,
                            protect: u32,
                        ) -> *mut core::ffi::c_void;
                    }
                    // NB: This fails if the address is taken.
                    // SAFETY: Allocating memory at a given address replaces nothing.
                    let mapping = unsafe {
                        VirtualAlloc(
                            core::ptr::with_exposed_provenance_mut(hint),
                            COMMITTED_SIZE,
                            MEM_COMMIT_AND_RESERVE,
                            PAGE_READWRITE,
                        )
                    };
                    if !mapping.is_null() {
                        let address = mapping.expose_provenance();
                        return Region {
                            base: address,
                            next: Mutex::new(address),
                        };
                    }
                }
                #[cfg(not(windows))]
                {
                    // NB: The address is only a hint, so this never replaces an
                    //     existing mapping, which MAP_FIXED_NOREPLACE would need
                    //     and only Linux has. The kernel places the mapping at the
                    //     hint if that is free, and anywhere else otherwise.
                    // SAFETY: A fresh private anonymous mapping.
                    let mapping = unsafe {
                        libc::mmap(
                            core::ptr::with_exposed_provenance_mut(hint),
                            COMMITTED_SIZE,
                            libc::PROT_READ | libc::PROT_WRITE,
                            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE,
                            -1,
                            0,
                        )
                    };
                    assert_ne!(mapping, libc::MAP_FAILED);
                    let address = mapping.expose_provenance();
                    if address >= LOWEST_ADDRESS && address + COMMITTED_SIZE <= REGION_SIZE {
                        return Region {
                            base: address,
                            next: Mutex::new(address),
                        };
                    }
                    // SAFETY: The mapping was just made, and nothing uses it.
                    assert_eq!(unsafe { libc::munmap(mapping, COMMITTED_SIZE) }, 0);
                }
                hint += 1 << 30;
            }
        })
    }

    /// A fake cell with `words` whose compressed pointer `low_compressed()`
    /// gives, for code with a heap region base of 0. It lives for the rest of
    /// the test process.
    pub fn low_cell(words: &[u64]) -> &'static mut [u64] {
        let region = low_region();
        let mut next = region.next.lock().unwrap();
        let address = *next;
        *next = (address + 8 * words.len().max(1)).next_multiple_of(16);
        assert!(*next <= region.base + COMMITTED_SIZE, "the low fake heap is full");
        // SAFETY: The words are committed, and no other cell has them.
        let cell =
            unsafe { core::slice::from_raw_parts_mut(core::ptr::with_exposed_provenance_mut(address), words.len()) };
        cell.copy_from_slice(words);
        cell
    }

    /// A low fake cell that holds `value`.
    pub fn low_cell_of<T>(value: T) -> &'static mut T {
        const { assert!(align_of::<T>() <= 16) };
        let address = low_cell(&vec![0; size_of::<T>().div_ceil(8)]).as_mut_ptr().cast::<T>();
        // SAFETY: The cell is large and aligned enough, and nothing else uses it.
        unsafe {
            address.write(value);
            &mut *address
        }
    }

    /// The compressed pointer to the low fake cell at `address`.
    pub fn low_compressed(address: u64) -> u32 {
        assert!(address < REGION_SIZE as u64 && address.is_multiple_of(8));
        (address >> COMPRESSED_POINTER_SHIFT) as u32
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct JitResult {
    value: u64,
    status: u64,
}

const RETURNED: u64 = JitStatus::Returned as u64;
#[cfg(target_arch = "x86_64")]
const RESUME: u64 = JitStatus::Resume as u64;
#[cfg(target_arch = "x86_64")]
const EXIT_INTERPRETER: u64 = JitStatus::ExitInterpreter as u64;

/// A fake VM, frame and executable for running compiled code.
struct Machine {
    state: Box<RefCell<TestState>>,
    vm: FakeVm,
    frame: FakeFrame,
    executable: Box<FakeExecutable>,
    /// The fake interpreter stack, for the frames compiled code pushes.
    interpreter_stack: Vec<u64>,
    layout: FrameLayout,
}

impl Machine {
    fn new(layout: FrameLayout, arguments: &[u64]) -> Self {
        let slot_count = (layout.arguments_base() + layout.number_of_arguments) as usize;
        let mut machine = Self {
            state: Box::default(),
            vm: FakeVm::default(),
            frame: FakeFrame::new(slot_count),
            executable: Box::default(),
            interpreter_stack: vec![0xdead_beef_dead_beef; 1024],
            layout,
        };
        machine.frame.executable = address(&*machine.executable);
        for (index, argument) in arguments.iter().enumerate() {
            let slot = layout.arguments_base() as usize + index;
            machine.frame.slots_mut()[slot] = *argument;
        }
        machine.vm.running_frame = machine.frame.address();
        machine.vm.use_interpreter_stack(&mut machine.interpreter_stack);
        machine.vm.test_state = std::ptr::from_ref::<RefCell<TestState>>(&machine.state) as u64;
        machine
    }

    fn slot(&self, operand: Operand) -> u64 {
        self.frame.slots()[operand.raw() as usize]
    }

    #[cfg(target_arch = "x86_64")]
    fn program_counter(&self) -> u32 {
        self.frame.program_counter
    }

    #[cfg(target_arch = "x86_64")]
    fn run(&mut self, snapshot: &Snapshot, compiled: &CompiledCode) -> JitResult {
        self.run_at(snapshot, compiled, 0)
    }

    /// Runs the code from `offset` on, like the entry point.
    #[cfg(target_arch = "x86_64")]
    fn run_at(&mut self, snapshot: &Snapshot, compiled: &CompiledCode, offset: u32) -> JitResult {
        assert_eq!(snapshot.executables[0].layout, self.layout);
        {
            let mut state = self.state.borrow_mut();
            state.bytecodes = snapshot
                .executables
                .iter()
                .map(|executable| snapshot[executable.bytecode].to_vec())
                .collect();
            state.constants = snapshot
                .executables
                .iter()
                .map(|executable| snapshot[executable.constants].to_vec())
                .collect();
            state.layouts = snapshot
                .executables
                .iter()
                .map(|executable| executable.layout)
                .collect();
            state.cells = snapshot
                .executables
                .iter()
                .map(|executable| executable.cell.test_address())
                .collect();
            state.heap_region_offset_mask = snapshot.runtime.heap_region_offset_mask;
            state.tables = compiled.words.to_vec();
            state.layout = compiled.layout;
            state.exits_taken.clear();
        }
        let code = crate::asm::executable_code::ExecutableCode::new(&compiled.code);
        // NB: Native code enters JIT code through the entry trampoline.
        let trampoline = crate::asm::executable_code::ExecutableCode::new(
            &generate_entry_trampoline::<crate::asm::MacroAssembler>().expect("the trampoline assembles"),
        );
        type Trampoline = extern "sysv64" fn(*mut FakeVm, *mut FakeFrameHeader, u64) -> JitResult;
        // SAFETY: The trampoline implements `Trampoline`, and compiled code
        // implements the JIT entry ABI.
        let enter: Trampoline = unsafe { trampoline.function() };
        enter(
            &raw mut self.vm,
            &raw mut *self.frame,
            code.address() + u64::from(offset),
        )
    }
}

/// The `ArithFeedback` of arithmetic and comparisons that saw every kind of
/// number and strings, and int32 results that did not fit: they take their
/// paths for those, and never exit.
const NUMBERS_AND_STRINGS_FEEDBACK: u8 = 0b1111;

fn compile_program(program: &Program, layout: FrameLayout, never_ran: &[usize]) -> (Snapshot, CompiledCode) {
    compile_program_with(program, layout, never_ran, |_| {})
}

fn compile_program_with(
    program: &Program,
    layout: FrameLayout,
    never_ran: &[usize],
    configure: impl FnOnce(&mut Snapshot),
) -> (Snapshot, CompiledCode) {
    let mut snapshot = crate::builder::tests::snapshot_for(program, layout);
    snapshot.runtime = runtime();
    snapshot.executables[0].feedback.arith = snapshot.add(&[NUMBERS_AND_STRINGS_FEEDBACK]);
    configure(&mut snapshot);
    let never_ran_pcs = never_ran
        .iter()
        .map(|index| program.offsets[*index])
        .collect::<Vec<_>>();
    let compiled = compile_for::<crate::asm::MacroAssembler>(
        &snapshot,
        &|pc| !never_ran_pcs.contains(&pc),
        &mut crate::scratch::Scratch::new(),
    )
    .unwrap_or_else(|failure| panic!("compilation failed: {failure:?}"));
    (snapshot, compiled)
}

#[test]
fn a_compile_makes_no_block_in_the_heap() {
    let program = assemble(|label| {
        vec![
            Instruction::Enter,
            Instruction::Mov { dst: l(0), src: c(0) },
            Instruction::Mov { dst: l(1), src: c(0) },
            Instruction::JumpLessThan {
                arith_feedback: 0,
                lhs: l(0),
                rhs: a(0),
                true_target: label(4),
                false_target: label(7),
            },
            Instruction::AddRhsInt32 {
                arith_feedback: 1,
                dst: l(0),
                lhs: l(0),
                rhs: 1,
            },
            Instruction::Add {
                arith_feedback: 2,
                dst: l(1),
                lhs: l(1),
                rhs: l(0),
            },
            Instruction::Jump { target: label(3) },
            Instruction::Return { value: l(1) },
        ]
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&program, test_layout());
    snapshot.runtime = runtime();
    snapshot.executables[0].feedback.arith = snapshot.add(&[NUMBERS_AND_STRINGS_FEEDBACK; 3]);
    snapshot.options = crate::snapshot::CompileOptions::default();
    let mut scratch = crate::scratch::Scratch::new();
    let mut compiled = CompiledCode::new();
    crate::compile(&snapshot, &mut scratch, &mut compiled).unwrap();
    let mut result = Ok(());
    let blocks = crate::count_heap_blocks(|| result = crate::compile(&snapshot, &mut scratch, &mut compiled));
    assert_eq!(result, Ok(()));
    assert!(!compiled.code.is_empty());
    assert_eq!(blocks, 0);
}

#[cfg(target_arch = "x86_64")]
/// The pc of the (only) loop back edge of `program`, which on-stack
/// replacement entries start at.
fn back_edge_pc(program: &Program) -> u32 {
    crate::bytecode::decode_all(&program.bytes, crate::test_zone())
        .unwrap()
        .iter()
        .find(|decoded| decoded.instruction.opcode().is_loop_back_edge())
        .expect("the program has a loop")
        .pc
}

/// Compiles and runs `program` with `test_layout()` and the given arguments.
#[cfg(target_arch = "x86_64")]
fn run(program: &Program, arguments: &[u64]) -> (JitResult, Machine) {
    run_with(program, test_layout(), arguments, &[], |_| {})
}

#[cfg(target_arch = "x86_64")]
fn run_with(
    program: &Program,
    layout: FrameLayout,
    arguments: &[u64],
    never_ran: &[usize],
    prepare: impl FnOnce(&mut Machine),
) -> (JitResult, Machine) {
    let (snapshot, compiled) = compile_program(program, layout, never_ran);
    let mut machine = Machine::new(layout, arguments);
    prepare(&mut machine);
    let result = machine.run(&snapshot, &compiled);
    (result, machine)
}

#[cfg(target_arch = "x86_64")]
fn returned(value: u64) -> JitResult {
    JitResult {
        value,
        status: RETURNED,
    }
}

#[cfg(target_arch = "x86_64")]
mod execution {
    use super::*;

    /// A generic instruction whose fake slow path adds.
    fn add(dst: Operand, lhs: Operand, rhs: Operand) -> Instruction<'static> {
        Instruction::Exp {
            arith_feedback: 0,
            dst,
            lhs,
            rhs,
        }
    }

    #[test]
    fn enter_initializes_the_frame_and_slow_paths_get_values() {
        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: r(5), src: c(1) },
                add(r(6), r(5), a(0)),
                Instruction::Return { value: r(6) },
            ]
        });
        let (result, machine) = run(&program, &[value::int32(5)]);
        assert_eq!(result, returned(value::int32(15)));
        // The slow path got the Mov's value as its operand, so the frame
        // holds nothing but empty values.
        assert_eq!(machine.slot(r(5)), value::EMPTY);
        assert_eq!(machine.slot(r(7)), value::EMPTY);
        assert_eq!(machine.slot(l(1)), value::EMPTY);
        assert_eq!(machine.slot(c(0)), value::int32(0));
        assert_eq!(machine.slot(c(1)), value::int32(10));
        assert_eq!(machine.frame.frame_initialized, 1, "frame_initialized");
        assert_eq!(machine.program_counter(), program.offsets[2]);
    }

    #[test]
    fn loops_with_generic_comparisons_and_arithmetic() {
        // sum = 0; for (i = 0; i < a0; i++) sum += i; return sum;
        let program = assemble(|label| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: l(0), src: c(0) },
                Instruction::Mov { dst: r(5), src: c(0) },
                Instruction::JumpLessThan {
                    arith_feedback: 0,
                    lhs: r(5),
                    rhs: a(0),
                    true_target: label(4),
                    false_target: label(7),
                },
                add(l(0), l(0), r(5)),
                Instruction::ExpRhsInt32 {
                    arith_feedback: 0,
                    dst: r(5),
                    lhs: r(5),
                    rhs: 1,
                },
                Instruction::Jump { target: label(3) },
                Instruction::Return { value: l(0) },
            ]
        });
        for (count, sum) in [(0, 0), (1, 0), (10, 45), (100, 4950)] {
            let (result, _) = run(&program, &[value::int32(count)]);
            assert_eq!(result, returned(value::int32(sum)));
        }
    }

    #[test]
    fn osr_entries_continue_loops_with_the_values_in_the_frame() {
        // sum = 0; i = 0; while (i < a0) { sum += i; i++; } return sum;
        let while_loop = assemble(|label| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: l(0), src: c(0) },
                Instruction::Mov { dst: r(5), src: c(0) },
                Instruction::JumpLessThan {
                    arith_feedback: 0,
                    lhs: r(5),
                    rhs: a(0),
                    true_target: label(4),
                    false_target: label(7),
                },
                add(l(0), l(0), r(5)),
                Instruction::ExpRhsInt32 {
                    arith_feedback: 0,
                    dst: r(5),
                    lhs: r(5),
                    rhs: 1,
                },
                Instruction::JumpLoop { target: label(3) },
                Instruction::Return { value: l(0) },
            ]
        });
        // The same as a do-while loop, whose back edge is a comparison.
        let do_while_loop = assemble(|label| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: l(0), src: c(0) },
                Instruction::Mov { dst: r(5), src: c(0) },
                add(l(0), l(0), r(5)),
                Instruction::ExpRhsInt32 {
                    arith_feedback: 0,
                    dst: r(5),
                    lhs: r(5),
                    rhs: 1,
                },
                Instruction::JumpLessThanLoop {
                    arith_feedback: 0,
                    lhs: r(5),
                    rhs: a(0),
                    true_target: label(3),
                    false_target: label(6),
                },
                Instruction::Return { value: l(0) },
            ]
        });
        // A loop whose condition comes first, and whose forward entry never
        // ran, so that compiled code only reaches it from the OSR entry.
        let entered_loop = assemble(|label| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: l(0), src: c(0) },
                Instruction::Mov { dst: r(5), src: c(0) },
                Instruction::Jump { target: label(6) },
                add(l(0), l(0), r(5)),
                Instruction::ExpRhsInt32 {
                    arith_feedback: 0,
                    dst: r(5),
                    lhs: r(5),
                    rhs: 1,
                },
                Instruction::JumpLessThanLoop {
                    arith_feedback: 0,
                    lhs: r(5),
                    rhs: a(0),
                    true_target: label(4),
                    false_target: label(7),
                },
                Instruction::Return { value: l(0) },
            ]
        });
        for (program, back_edge, never_ran) in [
            (&while_loop, 6, &[][..]),
            (&do_while_loop, 5, &[]),
            (&entered_loop, 6, &[1]),
        ] {
            let (snapshot, compiled) = compile_program_with(program, test_layout(), never_ran, |snapshot| {
                snapshot.options.osr_pc = Some(back_edge_pc(program));
            });
            let osr_entries = compiled.artifact().osr_entries().collect::<Vec<_>>();
            assert_eq!(osr_entries.len(), 1);
            let (pc, offset) = osr_entries[0];
            assert_eq!(pc, program.offsets[back_edge]);
            // The interpreter ran Enter and five iterations of the loop.
            let mut machine = Machine::new(test_layout(), &[value::int32(10)]);
            for (index, constant) in snapshot[snapshot.executables[0].constants].iter().enumerate() {
                machine.frame.slots_mut()[c(index as u32).raw() as usize] = *constant;
            }
            for index in crate::bytecode::RESERVED_REGISTER_COUNT..test_layout().registers_and_locals_count {
                machine.frame.slots_mut()[index as usize] = value::EMPTY;
            }
            machine.frame.frame_initialized = 1;
            machine.frame.slots_mut()[l(0).raw() as usize] = value::int32(10);
            machine.frame.slots_mut()[r(5).raw() as usize] = value::int32(5);
            let result = machine.run_at(&snapshot, &compiled, offset);
            assert_eq!(result, returned(value::int32(45)));
        }
    }

    #[test]
    fn osr_entries_whose_targets_reach_the_loop_header_over_back_edges() {
        // n = a0; sum = 0; i = 0; while (i < n) { sum += i; i++; } return sum;
        // with the condition at the end, so that the OSR entry at the
        // condition leads into the body and back to the loop header, which
        // the frame values meet in phis even for n, which the loop does not
        // assign.
        let program = assemble(|label| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: l(1), src: a(0) },
                Instruction::Mov { dst: l(0), src: c(0) },
                Instruction::Mov { dst: r(5), src: c(0) },
                Instruction::Jump { target: label(7) },
                add(l(0), l(0), r(5)),
                Instruction::ExpRhsInt32 {
                    arith_feedback: 0,
                    dst: r(5),
                    lhs: r(5),
                    rhs: 1,
                },
                Instruction::JumpLessThanLoop {
                    arith_feedback: 0,
                    lhs: r(5),
                    rhs: l(1),
                    true_target: label(5),
                    false_target: label(8),
                },
                Instruction::Return { value: l(0) },
            ]
        });
        let (snapshot, compiled) = compile_program_with(&program, test_layout(), &[], |snapshot| {
            snapshot.options.osr_pc = Some(back_edge_pc(&program));
        });
        let osr_entries = compiled.artifact().osr_entries().collect::<Vec<_>>();
        assert_eq!(osr_entries.len(), 1);
        let (pc, offset) = osr_entries[0];
        assert_eq!(pc, program.offsets[7]);
        // The interpreter ran five iterations.
        let mut machine = Machine::new(test_layout(), &[value::int32(10)]);
        for (index, constant) in snapshot[snapshot.executables[0].constants].iter().enumerate() {
            machine.frame.slots_mut()[c(index as u32).raw() as usize] = *constant;
        }
        for index in crate::bytecode::RESERVED_REGISTER_COUNT..test_layout().registers_and_locals_count {
            machine.frame.slots_mut()[index as usize] = value::EMPTY;
        }
        machine.frame.frame_initialized = 1;
        machine.frame.slots_mut()[l(0).raw() as usize] = value::int32(10);
        machine.frame.slots_mut()[l(1).raw() as usize] = value::int32(10);
        machine.frame.slots_mut()[r(5).raw() as usize] = value::int32(5);
        let result = machine.run_at(&snapshot, &compiled, offset);
        assert_eq!(result, returned(value::int32(45)));
    }

    #[test]
    fn osr_entries_into_loops_bring_no_frame_fields() {
        // The function reads its lexical environment before the loop and in
        // it, which the OSR entry at the back edge does not know.
        let program = assemble(|label| {
            vec![
                Instruction::Enter,
                Instruction::GetLexicalEnvironment { dst: r(6) },
                Instruction::Mov { dst: r(5), src: c(0) },
                Instruction::Jump { target: label(6) },
                Instruction::GetLexicalEnvironment { dst: r(6) },
                Instruction::ExpRhsInt32 {
                    arith_feedback: 0,
                    dst: r(5),
                    lhs: r(5),
                    rhs: 1,
                },
                Instruction::JumpLessThanLoop {
                    arith_feedback: 0,
                    lhs: r(5),
                    rhs: a(0),
                    true_target: label(4),
                    false_target: label(7),
                },
                Instruction::Return { value: r(6) },
            ]
        });
        let (_, compiled) = compile_program_with(&program, test_layout(), &[], |snapshot| {
            snapshot.options.osr_pc = Some(back_edge_pc(&program));
        });
        assert_eq!(compiled.artifact().osr_entries().len(), 1);
    }

    #[test]
    fn osr_entries_in_loops_that_only_end_in_exits() {
        // sum = 0; i = 0; while (i < n) { if (n) { j = 0; do { sum += j; j++; } while (j < n); x = 0; } i++; }
        // return sum; compiled at the inner loop's back edge before the
        // function's entry and the inner loop's end ran. The outer loop is
        // built for the OSR entry inside it, but no entry reaches it, since
        // every path out of the inner loop exits.
        let program = assemble(|label| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: l(0), src: c(0) },
                Instruction::Mov { dst: r(6), src: c(0) },
                Instruction::Jump { target: label(11) },
                Instruction::JumpFalse {
                    condition: a(0),
                    target: label(10),
                },
                Instruction::Mov { dst: r(5), src: c(0) },
                add(l(0), l(0), r(5)),
                Instruction::ExpRhsInt32 {
                    arith_feedback: 0,
                    dst: r(5),
                    lhs: r(5),
                    rhs: 1,
                },
                Instruction::JumpLessThanLoop {
                    arith_feedback: 0,
                    lhs: r(5),
                    rhs: a(0),
                    true_target: label(6),
                    false_target: label(9),
                },
                Instruction::Mov { dst: l(1), src: c(0) },
                Instruction::ExpRhsInt32 {
                    arith_feedback: 0,
                    dst: r(6),
                    lhs: r(6),
                    rhs: 1,
                },
                Instruction::JumpLessThanLoop {
                    arith_feedback: 0,
                    lhs: r(6),
                    rhs: a(0),
                    true_target: label(4),
                    false_target: label(12),
                },
                Instruction::Return { value: l(0) },
            ]
        });
        let (snapshot, compiled) = compile_program_with(&program, test_layout(), &[1, 9], |snapshot| {
            snapshot.options.osr_pc = Some(back_edge_pc(&program));
            snapshot.options.verify_ir = true;
        });
        let osr_entries = compiled.artifact().osr_entries().collect::<Vec<_>>();
        assert_eq!(osr_entries.len(), 1);
        let (pc, offset) = osr_entries[0];
        assert_eq!(pc, program.offsets[8]);
        // The interpreter ran five iterations of the inner loop.
        let mut machine = Machine::new(test_layout(), &[value::int32(10)]);
        for (index, constant) in snapshot[snapshot.executables[0].constants].iter().enumerate() {
            machine.frame.slots_mut()[c(index as u32).raw() as usize] = *constant;
        }
        for index in crate::bytecode::RESERVED_REGISTER_COUNT..test_layout().registers_and_locals_count {
            machine.frame.slots_mut()[index as usize] = value::EMPTY;
        }
        machine.frame.frame_initialized = 1;
        machine.frame.slots_mut()[l(0).raw() as usize] = value::int32(10);
        machine.frame.slots_mut()[r(5).raw() as usize] = value::int32(5);
        machine.frame.slots_mut()[r(6).raw() as usize] = value::int32(0);
        // The inner loop finishes, and exits where it ends.
        let result = machine.run_at(&snapshot, &compiled, offset);
        assert_eq!(result.status, RESUME);
        assert_eq!(machine.program_counter(), program.offsets[9]);
        assert_eq!(machine.slot(l(0)), value::int32(45));
    }

    #[test]
    fn truthiness_branches_use_the_fast_paths_and_the_helper() {
        let program = assemble(|label| {
            vec![
                Instruction::JumpFalse {
                    condition: a(0),
                    target: label(2),
                },
                Instruction::Return { value: c(1) },
                Instruction::Return { value: c(0) },
            ]
        });
        // Objects are truthy unless they are [[IsHTMLDDA]].
        let object = FakeObject::default();
        let htmldda_object = FakeObject {
            flags: FLAG_IS_HTMLDDA,
            ..FakeObject::default()
        };
        // Strings are truthy unless they are empty, by their length.
        let empty_string = FakeString::default();
        let string = FakeString {
            length: 3,
            ..FakeString::default()
        };
        for (argument, expected) in [
            (value::TRUE, 10),
            (value::FALSE, 0),
            (value::int32(0), 0),
            (value::int32(-3), 10),
            (value::UNDEFINED, 0),
            (value::NULL, 0),
            (0x4000_0000_0000_0000, 10),
            (0.5f64.to_bits(), 10),
            ((-1.5f64).to_bits(), 10),
            (0.0f64.to_bits(), 0),
            ((-0.0f64).to_bits(), 0),
            (0x7FF8_0000_0000_0000, 0),
            (object_value(address(&object)), 10),
            (object_value(address(&htmldda_object)), 0),
            (string_value(address(&string)), 10),
            (string_value(address(&empty_string)), 0),
        ] {
            let (result, _) = run(&program, &[argument]);
            assert_eq!(result, returned(value::int32(expected)), "{argument:#x}");
        }
    }

    #[test]
    fn not_and_tag_branches() {
        let program = assemble(|label| {
            vec![
                Instruction::JumpNullish {
                    condition: a(0),
                    true_target: label(1),
                    false_target: label(2),
                },
                Instruction::Return { value: c(1) },
                Instruction::JumpUndefined {
                    condition: a(0),
                    true_target: label(1),
                    false_target: label(3),
                },
                Instruction::Not { dst: r(5), src: a(0) },
                Instruction::ToBoolean { dst: r(6), value: r(5) },
                Instruction::Return { value: r(6) },
            ]
        });
        for (argument, expected) in [
            (value::UNDEFINED, value::int32(10)),
            (value::NULL, value::int32(10)),
            (value::TRUE, value::FALSE),
            (value::int32(0), value::TRUE),
            (0x4000_0000_0000_0000, value::FALSE),
        ] {
            let (result, _) = run(&program, &[argument]);
            assert_eq!(result, returned(expected), "{argument:#x}");
        }
    }

    #[test]
    fn return_turns_empty_into_undefined_but_end_does_not() {
        let program = assemble(|_| vec![Instruction::Enter, Instruction::Return { value: r(5) }]);
        assert_eq!(run(&program, &[0]).0, returned(value::UNDEFINED));
        let program = assemble(|_| vec![Instruction::End { value: a(0) }]);
        assert_eq!(run(&program, &[value::EMPTY]).0, returned(value::EMPTY));
    }

    #[test]
    fn calls_and_values_live_across_them() {
        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: r(6), src: a(0) },
                Instruction::Call {
                    call_feedback: 0,
                    dst: r(7),
                    callee: c(1),
                    this_value: c(0),
                    argument_count: 2,
                    arguments: crate::test_zone().alloc_slice_copy(&[r(6), c(1)]),
                },
                // r6 still holds the argument, which lived across the call.
                Instruction::IsCallable { dst: l(1), value: r(6) },
                add(l(0), r(7), r(6)),
                Instruction::Return { value: l(0) },
            ]
        });
        let (result, _) = run(&program, &[value::int32(7)]);
        // callee 10 + arguments 7 + 10, plus 7.
        assert_eq!(result, returned(value::int32(34)));
    }

    #[test]
    fn record_conventions() {
        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::ToLength { dst: r(5), value: a(0) },
                Instruction::ConcatString { dst: r(5), src: c(1) },
                Instruction::NewArray {
                    dst: r(6),
                    element_count: 3,
                    elements: crate::test_zone().alloc_slice_copy(&[r(5), c(1), a(0)]),
                },
                Instruction::Return { value: r(6) },
            ]
        });
        // NB: ToLength's fast path passes int32 values that are not negative
        //     through, so a negative one takes the slow path.
        let (result, machine) = run(&program, &[value::int32(-4)]);
        // ToLength doubles (-8), ConcatString adds 10 (2), NewArray sums 2 + 10 + -4.
        assert_eq!(result, returned(value::int32(8)));
        // NB: The outputs are values, which the frame never gets.
        assert_eq!(machine.slot(r(5)), value::EMPTY);
    }

    #[test]
    fn slow_paths_that_do_not_continue_return_to_the_interpreter() {
        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                add(r(5), a(0), a(0)),
                add(r(6), r(5), r(5)),
                Instruction::Return { value: r(6) },
            ]
        });
        let add_pc = program.offsets[2];
        let run_failing = |control: i64| {
            run_with(&program, test_layout(), &[value::int32(1)], &[], |machine| {
                machine.state.borrow_mut().fail = Some((add_pc, control));
            })
        };
        // An exception propagating out of the executable.
        let (result, machine) = run_failing(-1);
        assert_eq!(result.status, EXIT_INTERPRETER);
        assert_eq!(machine.program_counter(), add_pc);
        // An exception caught by a handler at pc 4: the frame's pc stays as the slow path left it.
        let (result, machine) = run_failing(4);
        assert_eq!(result.status, RESUME);
        assert_eq!(machine.program_counter(), add_pc);
        // A continuation somewhere else in the frame.
        let (result, machine) = run_failing((CONTINUATION_BIT | 8) as i64);
        assert_eq!(result.status, RESUME);
        assert_eq!(machine.program_counter(), 8);
    }

    #[test]
    fn slow_paths_that_do_not_continue_write_their_frame_state() {
        // l0 is no operand of the first Exp, so compiled code keeps it out
        // of the frame unless the slow path leaves.
        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: l(0), src: a(0) },
                add(r(5), a(0), a(0)),
                add(r(6), r(5), l(0)),
                Instruction::Return { value: r(6) },
            ]
        });
        let add_pc = program.offsets[2];
        let run_failing = |control: Option<i64>| {
            run_with(&program, test_layout(), &[value::int32(7)], &[], |machine| {
                machine.state.borrow_mut().fail = control.map(|control| (add_pc, control));
            })
        };
        let (result, _) = run_failing(None);
        assert_eq!(result, returned(value::int32(21)));
        // A continuation somewhere else in the frame, and an exception
        // caught by a handler.
        for control in [(CONTINUATION_BIT | 8) as i64, 4] {
            let (result, machine) = run_failing(Some(control));
            assert_eq!(result.status, RESUME);
            assert_eq!(machine.slot(l(0)), value::int32(7));
            assert!(machine.state.borrow().exits_taken.is_empty(), "leaves are no exits");
        }
        // An exception propagating out of the executable needs no frame state.
        let (result, machine) = run_failing(Some(-1));
        assert_eq!(result.status, EXIT_INTERPRETER);
        assert_ne!(machine.slot(l(0)), value::int32(7));
    }

    #[test]
    fn instructions_that_never_ran_exit_with_their_frame_state() {
        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: r(5), src: c(1) },
                Instruction::Mov { dst: r(6), src: a(0) },
                Instruction::Mov { dst: l(0), src: r(6) },
                add(r(7), r(5), r(6)),
                Instruction::Return { value: l(0) },
            ]
        });
        let (result, machine) = run_with(&program, test_layout(), &[value::int32(42)], &[4], |_| {});
        assert_eq!(result.status, RESUME);
        assert_eq!(machine.state.borrow().exits_taken, [0]);
        assert_eq!(machine.program_counter(), program.offsets[4]);
        assert_eq!(machine.slot(r(5)), value::int32(10));
        assert_eq!(machine.slot(r(6)), value::int32(42));
        assert_eq!(machine.slot(l(0)), value::int32(42));
    }

    #[test]
    fn exit_values_survive_in_spill_slots_across_calls() {
        // r6 lives across a call in a spill slot, then the next instruction exits.
        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                add(r(6), a(0), c(1)),
                Instruction::ConcatString { dst: r(5), src: c(1) },
                Instruction::Mov { dst: l(0), src: r(6) },
                Instruction::Mov { dst: l(1), src: r(5) },
                add(r(7), l(0), l(1)),
                Instruction::Return { value: r(7) },
            ]
        });
        let (result, machine) = run_with(&program, test_layout(), &[value::int32(5)], &[5], |_| {});
        assert_eq!(result.status, RESUME);
        assert_eq!(machine.slot(l(0)), value::int32(15));
        // Enter emptied r5, which the fake ConcatString treats as 0.
        assert_eq!(machine.slot(l(1)), value::int32(10));
    }

    #[test]
    fn exit_values_survive_in_frame_slots_that_nothing_writes_across_calls() {
        // r6 holds the argument across a call, and its frame slot holds it for the exit after the call.
        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: r(6), src: a(0) },
                Instruction::ConcatString { dst: r(5), src: c(1) },
                Instruction::Mov { dst: l(0), src: r(6) },
                Instruction::Mov { dst: l(1), src: r(5) },
                add(r(7), l(0), l(1)),
                Instruction::Return { value: r(7) },
            ]
        });
        let (_, compiled) = compile_program(&program, test_layout(), &[5]);
        assert!(compiled.artifact().sites().any(|site| {
            site.frame(0)
                .values()
                .any(|(slot, location)| slot == l(0).raw() && location == ValueLocation::Frame(a(0).raw()))
        }));
        let (result, machine) = run_with(&program, test_layout(), &[value::int32(5)], &[5], |_| {});
        assert_eq!(result.status, RESUME);
        assert_eq!(machine.slot(l(0)), value::int32(5));
        assert_eq!(machine.slot(l(1)), value::int32(10));
    }

    #[test]
    fn frame_fields() {
        // Environments and objects are cells in the fake heap region, and a
        // private environment has its outer environment compressed.
        let outer_private_environment = fake_heap::cell(&[0; 2]);
        let private_environment = fake_heap::cell(&[
            u64::from(fake_heap::compressed(outer_private_environment.as_ptr() as u64)),
            0,
        ]);
        let lexical_environment = fake_heap::cell(&[0; 2]);
        let function_object = fake_heap::cell_of(FakeObject {
            flags: FLAG_IS_FUNCTION,
            ..FakeObject::default()
        });
        let plain_object = fake_heap::cell_of(FakeObject::default());
        let program = assemble(|_| {
            vec![
                Instruction::GetLexicalEnvironment { dst: r(5) },
                Instruction::LeavePrivateEnvironment,
                Instruction::IsCallable { dst: r(6), value: a(0) },
                Instruction::SetLexicalEnvironment { environment: c(0) },
                Instruction::IsCallable { dst: r(7), value: r(5) },
                Instruction::SetLexicalEnvironment { environment: r(5) },
                Instruction::Return { value: r(6) },
            ]
        });
        for (argument, expected) in [
            (object_value(address(function_object)), value::TRUE),
            (object_value(address(plain_object)), value::FALSE),
            (value::int32(1), value::FALSE),
        ] {
            let (snapshot, compiled) = compile_program_with(&program, test_layout(), &[], |snapshot| {
                fake_heap::use_in(&mut snapshot.runtime);
            });
            let mut machine = Machine::new(test_layout(), &[argument]);
            machine.frame.lexical_environment = lexical_environment.as_ptr() as u64;
            machine.frame.private_environment = private_environment.as_ptr() as u64;
            let result = machine.run(&snapshot, &compiled);
            assert_eq!(result, returned(expected));
            assert_eq!(
                machine.frame.private_environment,
                outer_private_environment.as_ptr() as u64
            );
            assert_eq!(machine.frame.lexical_environment, lexical_environment.as_ptr() as u64);
        }
    }

    #[test]
    fn many_simultaneously_live_values() {
        // Ten arguments are loaded in reverse order for a slow path call that
        // reads all of them, so all ten are live at once.
        let layout = FrameLayout {
            number_of_registers: 16,
            registers_and_locals_count: 16,
            number_of_constants: 2,
            number_of_arguments: 10,
        };
        let register = |index: u32| Operand::from_raw(index);
        let argument = |index: u32| Operand::from_raw(layout.arguments_base() + index);
        let program = assemble(|_| {
            let mut instructions = vec![Instruction::Enter];
            for index in 0..10 {
                instructions.push(Instruction::Mov {
                    dst: register(5 + index),
                    src: argument(9 - index),
                });
            }
            instructions.push(Instruction::NewArray {
                dst: register(15),
                element_count: 10,
                elements: crate::test_zone().alloc_slice_from_iter((5..15).map(register)),
            });
            instructions.push(Instruction::Return { value: register(15) });
            instructions
        });
        let arguments = (0..10).map(|index| value::int32(100 + index)).collect::<Vec<_>>();
        let (result, machine) = run_with(&program, layout, &arguments, &[], |_| {});
        assert_eq!(result, returned(value::int32((100..110).sum())));
        // NB: The slow path got them as values, not from the frame.
        for index in 0..10 {
            assert_eq!(machine.slot(register(5 + index)), value::EMPTY);
        }
    }

    /// How a reference run of a program ended.
    #[derive(Debug, PartialEq, Eq)]
    enum ReferenceEnd {
        Returned(u64),
        /// Reached an instruction that never ran, with the frame slots then.
        Exited {
            pc: u32,
            slots: Vec<u64>,
        },
        /// Took too many steps.
        OutOfFuel,
    }

    fn truthy(bits: u64) -> bool {
        match (bits >> 48) as u16 {
            value::BOOLEAN_TAG => bits & 1 != 0,
            value::INT32_TAG => bits as u32 != 0,
            _ => to_boolean(bits) != 0,
        }
    }

    /// Objects for the reference interpreter's property accesses, which end
    /// in an exit wherever compiled code would exit.
    #[derive(Debug, Clone, Default, PartialEq, Eq)]
    struct ReferenceHeap {
        /// Address, shape and named property values of each object.
        objects: Vec<(u64, u64, Vec<u64>)>,
        /// The (shape, offset) entries of each property cache.
        caches: Vec<Vec<(u64, u32)>>,
        /// Every call flips the shape of the first object between these.
        call_toggles: Option<(u64, u64)>,
    }

    impl ReferenceHeap {
        /// The object and property offset `value` accesses through `cache`,
        /// or `None` where compiled code exits.
        fn access(&self, value: u64, cache: u32) -> Option<(usize, usize)> {
            if (value >> 48) as u16 != value::OBJECT_TAG {
                return None;
            }
            let address = cell_address(value);
            let object = self.objects.iter().position(|(object, _, _)| *object == address)?;
            let shape = self.objects[object].1;
            let (_, offset) = self.caches[cache as usize]
                .iter()
                .find(|(cached, _)| *cached == shape)?;
            Some((object, *offset as usize))
        }
    }

    /// `Add` like its fast path for numbers, and like the fake slow path
    /// otherwise.
    fn reference_add(lhs: u64, rhs: u64) -> u64 {
        if is_int32(lhs) && is_int32(rhs) {
            return match int(lhs).checked_add(int(rhs)) {
                Some(sum) => value::int32(sum),
                None => (f64::from(int(lhs)) + f64::from(int(rhs))).to_bits(),
            };
        }
        match (fast_path_number(lhs), fast_path_number(rhs)) {
            (Some(lhs), Some(rhs)) => box_number(lhs + rhs),
            _ => value::int32(int(lhs).wrapping_add(int(rhs))),
        }
    }

    /// `Increment` like its fast path for int32 values, and like the fake
    /// slow path otherwise.
    fn reference_increment(value: u64) -> u64 {
        if !is_int32(value) {
            return value::int32(int(value).wrapping_add(1));
        }
        match int(value).checked_add(1) {
            Some(result) => value::int32(result),
            None => (f64::from(int(value)) + 1.0).to_bits(),
        }
    }

    /// Runs `program` the way the interpreter would with the fake slow paths
    /// of these tests, starting from `machine`'s frame.
    fn run_reference(program: &Program, machine: &Machine, constants: &[u64], never_ran: &[u32]) -> ReferenceEnd {
        run_reference_with_heap(program, machine, constants, never_ran, &mut ReferenceHeap::default())
    }

    fn run_reference_with_heap(
        program: &Program,
        machine: &Machine,
        constants: &[u64],
        never_ran: &[u32],
        heap: &mut ReferenceHeap,
    ) -> ReferenceEnd {
        run_reference_from(program, machine, 0, constants, never_ran, heap)
    }

    /// Runs `program` in the reference interpreter from `pc` on, with the
    /// slots and environment of `machine`'s frame.
    fn run_reference_from(
        program: &Program,
        machine: &Machine,
        mut pc: u32,
        constants: &[u64],
        never_ran: &[u32],
        heap: &mut ReferenceHeap,
    ) -> ReferenceEnd {
        let layout = machine.layout;
        let mut slots = machine.frame.slots().to_vec();
        let mut environment = machine.frame.lexical_environment;
        let mask = (1u64 << 48) - 1;
        for _ in 0..5000 {
            if never_ran.contains(&pc) {
                return ReferenceEnd::Exited { pc, slots };
            }
            let decoded = decode_instruction(&program.bytes, pc, crate::test_zone()).unwrap();
            let read = |slots: &[u64], operand: Operand| slots[operand.raw() as usize];
            let mut next_pc = decoded.next_pc();
            match decoded.instruction {
                Instruction::Enter => {
                    slots[5..layout.registers_and_locals_count as usize].fill(value::EMPTY);
                    for (index, constant) in constants.iter().enumerate() {
                        slots[layout.constants_base() as usize + index] = *constant;
                    }
                }
                Instruction::Mov { dst, src } => slots[dst.raw() as usize] = read(&slots, src),
                Instruction::Add { dst, lhs, rhs, .. } => {
                    slots[dst.raw() as usize] = reference_add(read(&slots, lhs), read(&slots, rhs));
                }
                Instruction::Increment { dst, .. } => {
                    slots[dst.raw() as usize] = reference_increment(read(&slots, dst));
                }
                Instruction::Not { dst, src } => {
                    let result = if truthy(read(&slots, src)) {
                        value::FALSE
                    } else {
                        value::TRUE
                    };
                    slots[dst.raw() as usize] = result;
                }
                Instruction::ToBoolean { dst, value } => {
                    let result = if truthy(read(&slots, value)) {
                        value::TRUE
                    } else {
                        value::FALSE
                    };
                    slots[dst.raw() as usize] = result;
                }
                Instruction::GetLexicalEnvironment { dst } => {
                    slots[dst.raw() as usize] = (environment & mask) | (0xFFF8 << 48);
                }
                Instruction::SetLexicalEnvironment { environment: source } => {
                    environment = read(&slots, source) & mask;
                }
                Instruction::IsCallable { dst, .. } => {
                    // The only objects are the fake ones, which are not functions.
                    slots[dst.raw() as usize] = value::FALSE;
                }
                Instruction::Call {
                    dst, callee, arguments, ..
                } => {
                    let mut result = int(read(&slots, callee));
                    for &argument in arguments {
                        result = result.wrapping_add(int(read(&slots, argument)));
                    }
                    slots[dst.raw() as usize] = value::int32(result);
                    if let Some((first, second)) = heap.call_toggles {
                        let shape = &mut heap.objects[0].1;
                        *shape = if *shape == first { second } else { first };
                    }
                }
                Instruction::GetById { dst, base, cache, .. } => {
                    let Some((object, offset)) = heap.access(read(&slots, base), cache) else {
                        return ReferenceEnd::Exited { pc, slots };
                    };
                    slots[dst.raw() as usize] = heap.objects[object].2[offset];
                }
                Instruction::PutById { base, src, cache, .. } => {
                    let Some((object, offset)) = heap.access(read(&slots, base), cache) else {
                        return ReferenceEnd::Exited { pc, slots };
                    };
                    heap.objects[object].2[offset] = read(&slots, src);
                }
                Instruction::Return { value } => {
                    let value = read(&slots, value);
                    return ReferenceEnd::Returned(if value == value::EMPTY { value::UNDEFINED } else { value });
                }
                Instruction::Jump { target } => next_pc = target.0,
                Instruction::JumpTrue { condition, target } => {
                    if truthy(read(&slots, condition)) {
                        next_pc = target.0;
                    }
                }
                Instruction::JumpFalse { condition, target } => {
                    if !truthy(read(&slots, condition)) {
                        next_pc = target.0;
                    }
                }
                Instruction::JumpNullish {
                    condition,
                    true_target,
                    false_target,
                } => {
                    let tag = (read(&slots, condition) >> 48) as u16;
                    let nullish = tag == value::UNDEFINED_TAG || tag == value::NULL_TAG;
                    next_pc = if nullish { true_target.0 } else { false_target.0 };
                }
                Instruction::JumpLessThan {
                    lhs,
                    rhs,
                    true_target,
                    false_target,
                    ..
                } => {
                    let (lhs, rhs) = (read(&slots, lhs), read(&slots, rhs));
                    // The fast path compares numbers; the fake slow path int32 payloads.
                    let less = match (fast_path_number(lhs), fast_path_number(rhs)) {
                        (Some(lhs), Some(rhs)) => lhs < rhs,
                        _ => int(lhs) < int(rhs),
                    };
                    next_pc = if less { true_target.0 } else { false_target.0 };
                }
                other => panic!("the reference interpreter does not know {other:?}"),
            }
            pc = next_pc;
        }
        ReferenceEnd::OutOfFuel
    }

    #[test]
    fn random_structured_programs_match_a_reference_interpreter() {
        use crate::regalloc::tests::ProgramGenerator;
        use crate::regalloc::tests::Random;

        let layout = FrameLayout {
            number_of_registers: 12,
            registers_and_locals_count: 16,
            number_of_constants: 2,
            number_of_arguments: 2,
        };
        let mut checked = 0;
        let mut exits = 0;
        for seed in 1..=1500u64 {
            let program = ProgramGenerator::generate(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15), layout);
            let mut random = Random(seed);
            let never_ran = (0..program.offsets.len())
                .filter(|index| *index != 0 && random.chance(3))
                .collect::<Vec<_>>();
            let never_ran_pcs = never_ran
                .iter()
                .map(|index| program.offsets[*index])
                .collect::<Vec<_>>();
            let arguments = [value::int32(random.below(5) as i32), value::int32(3)];
            let (snapshot, compiled) = compile_program(&program, layout, &never_ran);

            let mut machine = Machine::new(layout, &arguments);
            let environment = [0u64; 2];
            machine.frame.lexical_environment = environment.as_ptr() as u64;
            let expected = run_reference(
                &program,
                &machine,
                &snapshot[snapshot.executables[0].constants],
                &never_ran_pcs,
            );
            if expected == ReferenceEnd::OutOfFuel {
                continue;
            }
            let result = machine.run(&snapshot, &compiled);
            match expected {
                ReferenceEnd::Returned(value) => {
                    assert_eq!(result, returned(value), "seed {seed}");
                }
                ReferenceEnd::Exited { pc, slots } => {
                    exits += 1;
                    assert_eq!(result.status, RESUME, "seed {seed}");
                    assert_eq!(machine.program_counter(), pc, "seed {seed}");
                    // Every slot the interpreter can still read must be right.
                    let instructions = crate::bytecode::decode_all(&program.bytes, crate::test_zone()).unwrap();
                    let work = crate::test_work();
                    let cfg = crate::bytecode::cfg::Cfg::new(&instructions, &[], &layout, &work).unwrap();
                    let liveness =
                        crate::bytecode::liveness::Liveness::compute(&instructions, &cfg, &layout, false, &work);
                    let index = instructions
                        .iter()
                        .position(|instruction| instruction.pc == pc)
                        .unwrap();
                    let mut live = ak::ZoneBitSet::new_in(0, &work);
                    liveness.live_in(index, &mut live);
                    for slot in live.iter() {
                        let operand = layout.operand_for_tracked_index(slot);
                        assert_eq!(
                            machine.slot(operand),
                            slots[operand.raw() as usize],
                            "seed {seed}: slot {} at pc {pc}",
                            operand.raw()
                        );
                    }
                }
                ReferenceEnd::OutOfFuel => unreachable!(),
            }
            checked += 1;
        }
        assert!(checked > 1000, "only {checked} programs terminated");
        assert!(exits > 100, "only {exits} programs exited");
    }

    #[test]
    fn random_programs_with_property_access_match_a_reference_interpreter() {
        use crate::builder::tests::property_access::add_caches;
        use crate::builder::tests::property_access::cache;
        use crate::builder::tests::property_access::own;
        use crate::regalloc::tests::ProgramGenerator;
        use crate::regalloc::tests::Random;
        use crate::snapshot::PropertyCacheEntryType::ChangeOwnProperty;
        use crate::snapshot::PropertyCacheEntryType::GetOwnProperty;

        let layout = FrameLayout {
            number_of_registers: 12,
            registers_and_locals_count: 16,
            number_of_constants: 2,
            number_of_arguments: 2,
        };
        // Three shapes; the caches know the first two.
        let shapes = [0; 3].map(|_| address(fake_heap::low_cell_of(FakeShape::default())));
        let shape = |index: usize| shapes[index];
        let compressed_shape = |index: usize| fake_heap::low_compressed(shape(index));
        let cache_entries = [
            vec![(shape(0), 0), (shape(1), 0)],
            vec![(shape(0), 1), (shape(1), 2)],
            vec![(shape(0), 1), (shape(1), 2)],
            vec![(shape(0), 0), (shape(1), 0)],
        ];
        let caches = cache_entries
            .iter()
            .enumerate()
            .map(|(index, entries)| {
                let kind = if index < 2 { GetOwnProperty } else { ChangeOwnProperty };
                cache(
                    entries
                        .iter()
                        .map(|(shape, offset)| own(kind, *shape, *offset))
                        .collect(),
                )
            })
            .collect::<Vec<_>>();

        let mut checked = 0;
        let mut exits = 0;
        for seed in 1..=1500u64 {
            let program = ProgramGenerator::generate_with(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15), layout, true);
            let mut random = Random(seed);
            let toggles = random.chance(50);
            // Objects and their storage.
            let mut storages = (0..3)
                .map(|index| {
                    (0..3)
                        .map(|offset| value::int32(10 * index + offset))
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>();
            let mut objects = (0..3)
                .map(|index| FakeObject {
                    shape: compressed_shape(index),
                    named_properties: storages[index].as_mut_ptr() as u64,
                    ..FakeObject::default()
                })
                .collect::<Vec<_>>();
            let object_value = |objects: &[FakeObject], index: usize| object_value(address(&objects[index]));
            let mut argument = || match random.below(4) {
                3 => value::int32(1),
                index => object_value(&objects, index),
            };
            let arguments = [argument(), argument()];

            let (snapshot, compiled) = compile_program_with(&program, layout, &[], |snapshot| {
                snapshot.executables[0].property_caches = add_caches(snapshot, &caches);
            });
            let mut machine = Machine::new(layout, &arguments);
            let environment = [0u64; 2];
            machine.frame.lexical_environment = environment.as_ptr() as u64;
            let mut heap = ReferenceHeap {
                objects: (0..3)
                    .map(|index| (address(&objects[index]), shape(index), storages[index].clone()))
                    .collect(),
                caches: cache_entries.to_vec(),
                // Calls change the first object to a shape the caches do not
                // know, so code relying on stale shape facts would misbehave.
                call_toggles: toggles.then(|| (shape(0), shape(2))),
            };
            let expected = run_reference_with_heap(
                &program,
                &machine,
                &snapshot[snapshot.executables[0].constants],
                &[],
                &mut heap,
            );
            if expected == ReferenceEnd::OutOfFuel {
                continue;
            }
            if toggles {
                machine.state.borrow_mut().call_toggles =
                    Some((&raw mut objects[0].shape, compressed_shape(0), compressed_shape(2)));
            }
            let result = machine.run(&snapshot, &compiled);
            // NB: Compiled code may exit before the reference interpreter
            //     does, where checks moved up (to loop preheaders, or to
            //     where values enter merges). The interpreter then continues
            //     from there, and so does the reference interpreter here,
            //     with the heap the compiled code left.
            let exited_early = match &expected {
                ReferenceEnd::Exited { pc, .. } => result.status == RESUME && machine.program_counter() != *pc,
                ReferenceEnd::Returned(_) => result.status == RESUME,
                ReferenceEnd::OutOfFuel => false,
            };
            if exited_early {
                let mut resumed_heap = ReferenceHeap {
                    objects: (0..3)
                        .map(|index| {
                            (
                                address(&objects[index]),
                                (0..3)
                                    .map(shape)
                                    .find(|shape| fake_heap::low_compressed(*shape) == objects[index].shape)
                                    .expect("objects have one of the shapes"),
                                storages[index].clone(),
                            )
                        })
                        .collect(),
                    caches: heap.caches.clone(),
                    call_toggles: heap.call_toggles,
                };
                let resumed = run_reference_from(
                    &program,
                    &machine,
                    machine.program_counter(),
                    &snapshot[snapshot.executables[0].constants],
                    &[],
                    &mut resumed_heap,
                );
                match (&expected, resumed) {
                    (ReferenceEnd::Returned(value), ReferenceEnd::Returned(resumed)) => {
                        assert_eq!(resumed, *value, "seed {seed}: resumed result");
                    }
                    (
                        ReferenceEnd::Exited { pc, slots },
                        ReferenceEnd::Exited {
                            pc: resumed_pc,
                            slots: resumed_slots,
                        },
                    ) => {
                        assert_eq!(resumed_pc, *pc, "seed {seed}: resumed exit");
                        let instructions = crate::bytecode::decode_all(&program.bytes, crate::test_zone()).unwrap();
                        let work = crate::test_work();
                        let cfg = crate::bytecode::cfg::Cfg::new(&instructions, &[], &layout, &work).unwrap();
                        let liveness =
                            crate::bytecode::liveness::Liveness::compute(&instructions, &cfg, &layout, false, &work);
                        let index = instructions
                            .iter()
                            .position(|instruction| instruction.pc == *pc)
                            .unwrap();
                        let mut live = ak::ZoneBitSet::new_in(0, &work);
                        liveness.live_in(index, &mut live);
                        for slot in live.iter() {
                            let slot = layout.operand_for_tracked_index(slot).raw() as usize;
                            assert_eq!(resumed_slots[slot], slots[slot], "seed {seed}: slot {slot} at pc {pc}");
                        }
                    }
                    (expected, resumed) => panic!(
                        "seed {seed}: resumed at {} and ended as {resumed:?}, not as {expected:?}",
                        machine.program_counter()
                    ),
                }
                assert_eq!(resumed_heap.objects, heap.objects, "seed {seed}: heap");
                exits += 1;
                checked += 1;
                continue;
            }
            match expected {
                ReferenceEnd::Returned(value) => assert_eq!(result, returned(value), "seed {seed}"),
                ReferenceEnd::Exited { pc, slots } => {
                    exits += 1;
                    assert_eq!(result.status, RESUME, "seed {seed}");
                    assert_eq!(machine.program_counter(), pc, "seed {seed}");
                    let instructions = crate::bytecode::decode_all(&program.bytes, crate::test_zone()).unwrap();
                    let work = crate::test_work();
                    let cfg = crate::bytecode::cfg::Cfg::new(&instructions, &[], &layout, &work).unwrap();
                    let liveness =
                        crate::bytecode::liveness::Liveness::compute(&instructions, &cfg, &layout, false, &work);
                    let index = instructions
                        .iter()
                        .position(|instruction| instruction.pc == pc)
                        .unwrap();
                    let mut live = ak::ZoneBitSet::new_in(0, &work);
                    liveness.live_in(index, &mut live);
                    for slot in live.iter() {
                        let operand = layout.operand_for_tracked_index(slot);
                        assert_eq!(
                            machine.slot(operand),
                            slots[operand.raw() as usize],
                            "seed {seed}: slot {} at pc {pc}",
                            operand.raw()
                        );
                    }
                }
                ReferenceEnd::OutOfFuel => unreachable!(),
            }
            for (index, (_, shape, values)) in heap.objects.iter().enumerate() {
                assert_eq!(&storages[index], values, "seed {seed}: object {index}");
                assert_eq!(
                    objects[index].shape,
                    fake_heap::low_compressed(*shape),
                    "seed {seed}: object {index}"
                );
            }
            checked += 1;
        }
        assert!(checked > 1000, "only {checked} programs terminated");
        assert!(exits > 300, "only {exits} programs exited");
    }

    #[test]
    fn stack_overflow_at_entry_resumes_in_the_interpreter() {
        let program = assemble(|_| vec![Instruction::Enter, Instruction::Return { value: a(0) }]);
        let (result, machine) = run_with(&program, test_layout(), &[value::int32(1)], &[], |machine| {
            machine.vm.native_stack_limit = u64::MAX - 1;
            // NB: The code has to make the frame the running one before it resumes in the interpreter.
            machine.vm.running_frame = 0;
        });
        assert_eq!(result.status, RESUME);
        assert_eq!(machine.frame.frame_initialized, 0, "the frame was not initialized");
        assert_eq!(
            machine.vm.running_frame,
            machine.frame.address(),
            "the frame is the running one"
        );
    }
}

#[test]
fn jumps_skip_blocks_that_only_jump_on() {
    // The builder splits the edges of a truthiness branch into blocks of their own, which only jump on.
    let program = assemble(|label| {
        vec![
            Instruction::JumpFalse {
                condition: a(0),
                target: label(2),
            },
            Instruction::Return { value: c(1) },
            Instruction::Return { value: c(0) },
        ]
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&program, test_layout());
    snapshot.runtime = runtime();
    let compiled =
        compile_for::<crate::asm::x86_64::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new())
            .unwrap();
    let listing = crate::asm::disassembler::listing_with_data(
        crate::asm::Architecture::X86_64,
        &compiled.code,
        compiled.data_offset as usize,
    );
    let target_of = |text: &str| {
        let (mnemonic, operand) = text.split_once(' ')?;
        mnemonic.starts_with('j').then(|| {
            let digits = operand.strip_prefix("0x")?;
            if !digits.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return None;
            }
            usize::from_str_radix(digits, 16).ok()
        })?
    };
    for instruction in &listing {
        let Some(target) = target_of(&instruction.text) else {
            continue;
        };
        let landing = listing
            .iter()
            .find(|candidate| candidate.offset == target)
            .unwrap_or_else(|| panic!("no instruction at {target:#x}"));
        assert!(
            !landing.text.starts_with("jmp "),
            "{} at {:#x} jumps to a jump: {}",
            instruction.text,
            instruction.offset,
            landing.text
        );
    }
}

#[test]
fn prologues_check_the_stack_limit_before_they_move_the_stack_pointer() {
    // NB: A frame larger than the headroom below the native stack limit could otherwise skip past the guard page at
    //     the end of the stack, and the prologue would write past it.
    let program = assemble(|_| vec![Instruction::Enter, Instruction::Return { value: a(0) }]);
    let mut snapshot = crate::builder::tests::snapshot_for(&program, test_layout());
    snapshot.runtime = runtime();
    let x86_64 =
        compile_for::<crate::asm::x86_64::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new())
            .unwrap();
    let aarch64 =
        compile_for::<crate::asm::aarch64::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new())
            .unwrap();
    for (architecture, compiled, is_branch, writes_stack) in [
        (
            crate::asm::Architecture::X86_64,
            &x86_64,
            (|text: &str| text.starts_with('j') && !text.starts_with("jmp ")) as fn(&str) -> bool,
            (|text: &str| {
                let (mnemonic, operands) = text.split_once(' ').unwrap_or((text, ""));
                let destination = operands.split(',').next().unwrap_or("");
                matches!(mnemonic, "push" | "call")
                    || destination == "rsp"
                    || (mnemonic.starts_with("mov") && destination.contains('['))
            }) as fn(&str) -> bool,
        ),
        (
            crate::asm::Architecture::AArch64,
            &aarch64,
            |text: &str| text.starts_with("b.") || text.starts_with("cb") || text.starts_with("tb"),
            |text: &str| {
                let (mnemonic, operands) = text.split_once(' ').unwrap_or((text, ""));
                mnemonic.starts_with("st") || mnemonic == "bl" || operands.starts_with("sp,")
            },
        ),
    ] {
        let listing =
            crate::asm::disassembler::listing_with_data(architecture, &compiled.code, compiled.data_offset as usize);
        let check = listing
            .iter()
            .position(|instruction| is_branch(&instruction.text))
            .unwrap_or_else(|| panic!("{architecture:?}: the prologue does not branch"));
        assert!(check > 0);
        for instruction in &listing[..check] {
            assert!(
                !writes_stack(&instruction.text),
                "{architecture:?}: {} at {:#x} comes before the stack limit check",
                instruction.text,
                instruction.offset
            );
        }
        assert!(
            listing[check..]
                .iter()
                .any(|instruction| writes_stack(&instruction.text)),
            "{architecture:?}: the test does not recognize the prologue"
        );
    }
}

#[test]
fn aarch64_code_disassembles() {
    let program = assemble(|label| {
        vec![
            Instruction::Enter,
            Instruction::Mov { dst: l(0), src: c(0) },
            Instruction::JumpLessThan {
                arith_feedback: 0,
                lhs: l(0),
                rhs: a(0),
                true_target: label(3),
                false_target: label(6),
            },
            Instruction::NewArray {
                dst: r(6),
                element_count: 2,
                elements: crate::test_zone().alloc_slice_copy(&[l(0), a(0)]),
            },
            Instruction::JumpFalse {
                condition: r(6),
                target: label(6),
            },
            Instruction::Jump { target: label(2) },
            Instruction::Return { value: l(0) },
        ]
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&program, test_layout());
    snapshot.runtime = runtime();
    let never_ran = program.offsets[5];
    let compiled = compile_for::<crate::asm::aarch64::MacroAssembler>(
        &snapshot,
        &|pc| pc != never_ran,
        &mut crate::scratch::Scratch::new(),
    )
    .unwrap();
    let lines = crate::asm::disassembler::aarch64(&compiled.code[..compiled.data_offset as usize]);
    let text = lines.join("\n");
    // The prologue links the frame right after the stack limit check, slow paths and helpers are called through
    // registers.
    let check = lines
        .iter()
        .position(|line| line.starts_with("b."))
        .expect("a stack limit check");
    assert!(lines[check + 1].starts_with("stp x29, x30, [sp"), "{text}");
    assert!(text.contains("blr"), "{text}");
    assert!(text.contains("ret"), "{text}");
    // NB: The slow paths of JumpLessThan and NewArray leave through sites.
    let kinds = compiled.artifact().sites().map(|site| site.kind()).collect::<Vec<_>>();
    assert_eq!(
        kinds,
        [SiteKind::Exit(ExitKind::NoFeedback), SiteKind::Leave, SiteKind::Leave]
    );

    let compiled = compile_for::<crate::asm::x86_64::MacroAssembler>(
        &snapshot,
        &|pc| pc != never_ran,
        &mut crate::scratch::Scratch::new(),
    )
    .unwrap();
    let lines = crate::asm::disassembler::x86_64(&compiled.code[..compiled.data_offset as usize]);
    let check = lines
        .iter()
        .position(|line| line.starts_with('j'))
        .expect("a stack limit check");
    assert_eq!(lines[check + 1], "push rbp");

    // The dump names exits, slow paths and the shared tails on both architectures.
    snapshot.options.dump_asm = true;
    let x86_64 = compile_for::<crate::asm::x86_64::MacroAssembler>(
        &snapshot,
        &|pc| pc != never_ran,
        &mut crate::scratch::Scratch::new(),
    )
    .unwrap();
    let aarch64 = compile_for::<crate::asm::aarch64::MacroAssembler>(
        &snapshot,
        &|pc| pc != never_ran,
        &mut crate::scratch::Scratch::new(),
    )
    .unwrap();
    for dump in [x86_64.dump().unwrap(), aarch64.dump().unwrap()] {
        assert!(dump.contains("Exit NoFeedback [fs"), "{dump}");
        assert!(dump.contains("exit #0 (NoFeedback) of v"), "{dump}");
        assert!(dump.contains("exit stub (shared by all exits):\n"), "{dump}");
        assert!(dump.contains("; fake_slow_path\n"), "{dump}");
        assert!(dump.contains("; libjs_jit_exit\n"), "{dump}");
        assert!(dump.contains("leave stub (shared by all leaves):\n"), "{dump}");
        assert!(
            dump.contains(", 1 exits, 2 leaves, 0 publish sites, 0 call sites\n"),
            "{dump}"
        );
    }
}

#[test]
fn slow_paths_share_initialization_of_large_frames() {
    let layout = FrameLayout {
        number_of_registers: 8,
        registers_and_locals_count: 4096,
        number_of_constants: 1024,
        number_of_arguments: 1,
    };
    let argument = Operand::from_raw(layout.arguments_base());
    let program = assemble(|_| {
        let mut instructions = vec![
            Instruction::Enter,
            Instruction::Mov {
                dst: r(5),
                src: argument,
            },
        ];
        for index in 0..64 {
            instructions.push(Instruction::Add {
                arith_feedback: 0,
                dst: r(5),
                lhs: r(5),
                rhs: Operand::from_raw(layout.constants_base() + index),
            });
        }
        instructions.push(Instruction::Return { value: r(5) });
        instructions
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&program, layout);
    snapshot.runtime = runtime();
    let constants = (0..layout.number_of_constants)
        .map(|index| 0x1234_5678_9abc_0000 | u64::from(index))
        .collect::<Vec<_>>();
    snapshot.executables[0].constants = snapshot.add(&constants);
    snapshot.executables[0].feedback.arith = snapshot.add(&[1 | 1 << 1 | 1 << 2 | 1 << 3]);
    snapshot.options.dump_asm = true;
    let aarch64 =
        compile_for::<crate::asm::aarch64::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new())
            .unwrap();
    let x86_64 =
        compile_for::<crate::asm::x86_64::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new())
            .unwrap();
    for compiled in [aarch64, x86_64] {
        assert!(
            compiled.code.len() < 64 * 1024,
            "frame initialization is emitted only once"
        );
        assert_eq!(
            compiled
                .dump()
                .unwrap()
                .matches("frame initialization (shared by slow paths):\n")
                .count(),
            1
        );
    }
}

#[test]
fn slow_paths_save_live_registers_inputs_and_exit_values() {
    fn check<M: PortableMacroAssembler>() {
        let clobbered: Vec<_> = slow_path_calls::slow_path_saved_registers::<M>().iter().collect();
        let allocation = crate::regalloc::NodeAllocation {
            live_gprs: crate::asm::GprSet::of(&[clobbered[0]]),
            moves_before: &[],
            inputs: &[Location::Register(clobbered[1].0), Location::Register(clobbered[1].0)],
            temps: &[],
            output: Some(Location::Register(clobbered[1].0)),
            spill_slot: None,
            exit_values: &[(0, Location::Register(clobbered[2].0))],
        };
        assert_eq!(
            &*slow_path_calls::slow_path_saved_registers_of::<M>(allocation),
            &clobbered[..3]
        );
    }
    check::<crate::asm::x86_64::MacroAssembler>();
    check::<crate::asm::aarch64::MacroAssembler>();
}

#[test]
fn slow_paths_save_no_more_registers_than_the_saves_area_holds() {
    fn check<M: PortableMacroAssembler>() {
        let words = slow_path_calls::slow_path_saved_registers::<M>().len();
        for register in target_registers::<M>().0.allocatable_gprs.iter() {
            let allocation = crate::regalloc::NodeAllocation {
                live_gprs: crate::asm::GprSet::EMPTY,
                moves_before: &[],
                inputs: &[Location::Register(register)],
                temps: &[],
                output: Some(Location::Register(register)),
                spill_slot: None,
                exit_values: &[],
            };
            assert!(
                slow_path_calls::slow_path_saved_registers_of::<M>(allocation).len() <= words,
                "an output in register {register} that an input is in too"
            );
        }
    }
    check::<crate::asm::x86_64::MacroAssembler>();
    check::<crate::asm::aarch64::MacroAssembler>();
}

#[test]
fn x86_64_shifts_find_their_amount_in_cl() {
    let program = assemble(|_| {
        vec![
            Instruction::Enter,
            Instruction::BitwiseXorRhsInt32 {
                arith_feedback: 1,
                dst: r(4),
                lhs: a(0),
                rhs: 5,
            },
            Instruction::LeftShift {
                arith_feedback: 0,
                dst: r(5),
                lhs: a(0),
                rhs: r(4),
            },
            Instruction::Return { value: r(5) },
        ]
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&program, test_layout());
    snapshot.runtime = runtime();
    snapshot.executables[0].feedback.arith = snapshot.add(&[crate::snapshot::arith_feedback::INT32; 2]);
    let compiled =
        compile_for::<crate::asm::x86_64::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new())
            .unwrap();
    let text = crate::asm::disassembler::x86_64(&compiled.code[..compiled.data_offset as usize]).join("\n");
    // NB: The macro assembler shifts amounts in other registers in a scratch register, saving RCX in another.
    assert!(text.contains(", cl"), "{text}");
    assert!(!text.contains("r11d, cl") && !text.contains("mov r10, rcx"), "{text}");
}

#[test]
fn dumps_ir_and_code_on_request() {
    let program = assemble(|_| vec![Instruction::Enter, Instruction::Return { value: a(0) }]);
    let mut snapshot = crate::builder::tests::snapshot_for(&program, test_layout());
    snapshot.runtime = runtime();
    snapshot.options.dump_ir = true;
    snapshot.options.dump_asm = true;
    let compiled =
        compile_for::<crate::asm::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new()).unwrap();
    let dump = compiled.dump().unwrap();
    assert!(dump.contains("LoadSlot a0"), "{dump}");
    assert!(dump.contains("prologue:"), "{dump}");
    assert!(dump.contains("Return (v"), "{dump}");
    assert!(dump.contains(" ret\n"), "{dump}");
}

#[test]
fn missing_slow_paths_fail_compilation_cleanly() {
    let program = assemble(|_| {
        vec![
            Instruction::Mod {
                arith_feedback: 0,
                dst: r(5),
                lhs: a(0),
                rhs: a(0),
            },
            Instruction::Return { value: r(5) },
        ]
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&program, test_layout());
    snapshot.runtime = runtime();
    let failure = compile_for::<crate::asm::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new())
        .unwrap_err();
    assert_eq!(
        failure,
        CompileFailure::MissingRuntimeHelper {
            opcode: Some(OpCode::Mod)
        }
    );
}

/// Property access against fake objects, fake shapes and validity cells
/// `[valid]`, all in a heap region starting at address 0.
#[cfg(target_arch = "x86_64")]
mod property_access {
    use super::*;
    use crate::builder::tests::property_access::PropertyCache;
    use crate::builder::tests::property_access::add_caches;
    use crate::builder::tests::property_access::cache;
    use crate::builder::tests::property_access::get_by_id;
    use crate::builder::tests::property_access::own;
    use crate::builder::tests::property_access::put_by_id;
    use crate::code::ExitKind;
    use crate::snapshot::CellId;
    use crate::snapshot::PropertyCacheEntryType::ChangeOwnProperty;
    use crate::snapshot::PropertyCacheEntryType::GetOwnProperty;
    use crate::snapshot::PropertyCacheEntryType::GetPropertyInPrototypeChain;

    /// A shape with `dictionary_generation`, in the low fake heap so that
    /// objects can have it as their compressed shape.
    fn new_shape(dictionary_generation: u32) -> &'static FakeShape {
        fake_heap::low_cell_of(FakeShape {
            dictionary_generation,
            ..FakeShape::default()
        })
    }

    /// A fake cell in the low fake heap.
    struct Cell(&'static mut [u64]);

    impl Cell {
        fn new(words: [u64; 3]) -> Self {
            Self(fake_heap::low_cell(&words))
        }

        fn address(&self) -> u64 {
            self.0.as_ptr() as u64
        }

        fn id(&self) -> CellId {
            CellId::from_address(self.address())
        }
    }

    struct Object {
        object: &'static mut FakeObject,
        storage: Box<[u64]>,
    }

    impl Object {
        fn new(shape: &FakeShape, values: &[u64]) -> Self {
            let storage = values.to_vec().into_boxed_slice();
            let object = fake_heap::low_cell_of(FakeObject {
                shape: fake_heap::low_compressed(address(shape)),
                named_properties: storage.as_ptr() as u64,
                ..FakeObject::default()
            });
            Self { object, storage }
        }

        fn value(&self) -> u64 {
            object_value(address(self.object))
        }
    }

    fn accessor() -> u64 {
        value::tagged(value::ACCESSOR_TAG)
    }

    fn run_with_caches(
        program: &Program,
        caches: Vec<PropertyCache>,
        argument: u64,
        call_writes: Option<(*mut u32, u32)>,
    ) -> (JitResult, Machine, CompiledCode) {
        let layout = test_layout();
        let (snapshot, compiled) = compile_program_with(program, layout, &[], |snapshot| {
            snapshot.executables[0].property_caches = add_caches(snapshot, &caches);
        });
        let mut machine = Machine::new(layout, &[argument]);
        machine.state.borrow_mut().call_writes = call_writes;
        let result = machine.run(&snapshot, &compiled);
        (result, machine, compiled)
    }

    fn exit_kinds_taken(machine: &Machine, compiled: &CompiledCode) -> Vec<ExitKind> {
        let taken = machine.state.borrow().exits_taken.clone();
        taken
            .iter()
            .map(|index| match compiled.artifact().site(*index).kind() {
                SiteKind::Exit(kind) => kind,
                kind => panic!("{kind:?} is no exit"),
            })
            .collect()
    }

    #[test]
    fn monomorphic_gets_hit_and_exit_on_misses() {
        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: r(6), src: c(1) },
                get_by_id(r(5), a(0), 0),
                add(r(7), r(5), r(6)),
                Instruction::Return { value: r(7) },
            ]
        });
        // The entry records generation 0, but the shape is not a dictionary,
        // so its generation word is never checked.
        let shape = new_shape(5);
        let other_shape = new_shape(0);
        let caches = || vec![cache(vec![own(GetOwnProperty, address(shape), 1)])];
        let get_pc = program.offsets[2];

        let hit = Object::new(&shape, &[0, value::int32(5)]);
        let (result, _, compiled) = run_with_caches(&program, caches(), hit.value(), None);
        assert_eq!(result, returned(value::int32(15)));
        assert!(compiled.artifact().embedded_cells().eq([cell_id(shape)]));

        let miss = Object::new(&other_shape, &[0, value::int32(5)]);
        let (result, machine, compiled) = run_with_caches(&program, caches(), miss.value(), None);
        assert_eq!(result.status, RESUME);
        assert_eq!(exit_kinds_taken(&machine, &compiled), [ExitKind::BadShape]);
        assert_eq!(machine.program_counter(), get_pc);
        assert_eq!(machine.slot(r(6)), value::int32(10), "the exit wrote back the live Mov");

        let (result, machine, compiled) = run_with_caches(&program, caches(), value::int32(3), None);
        assert_eq!(result.status, RESUME);
        assert_eq!(exit_kinds_taken(&machine, &compiled), [ExitKind::NotObject]);

        let holds_accessor = Object::new(&shape, &[0, accessor()]);
        let (result, machine, compiled) = run_with_caches(&program, caches(), holds_accessor.value(), None);
        assert_eq!(result.status, RESUME);
        assert_eq!(exit_kinds_taken(&machine, &compiled), [ExitKind::BadShape]);
        assert_eq!(machine.program_counter(), get_pc);
    }

    #[test]
    fn polymorphic_gets_dispatch_on_the_shape() {
        let program = assemble(|_| vec![get_by_id(r(5), a(0), 0), Instruction::Return { value: r(5) }]);
        let shapes = [new_shape(0), new_shape(0), new_shape(0)];
        let caches = || {
            vec![cache(vec![
                own(GetOwnProperty, address(shapes[0]), 0),
                own(GetOwnProperty, address(shapes[1]), 2),
            ])]
        };
        let first = Object::new(&shapes[0], &[value::int32(1), 0, 0]);
        let second = Object::new(&shapes[1], &[0, 0, value::int32(2)]);
        let third = Object::new(&shapes[2], &[0, 0, 0]);
        assert_eq!(
            run_with_caches(&program, caches(), first.value(), None).0,
            returned(value::int32(1))
        );
        assert_eq!(
            run_with_caches(&program, caches(), second.value(), None).0,
            returned(value::int32(2))
        );
        let (result, machine, compiled) = run_with_caches(&program, caches(), third.value(), None);
        assert_eq!(result.status, RESUME);
        assert_eq!(exit_kinds_taken(&machine, &compiled), [ExitKind::BadShape]);
    }

    #[test]
    fn prototype_chain_gets_and_dictionary_shapes() {
        let program = assemble(|_| vec![get_by_id(r(5), a(0), 0), Instruction::Return { value: r(5) }]);
        let receiver_shape = new_shape(7);
        let holder_shape = new_shape(0);
        let holder = Object::new(&holder_shape, &[0, value::int32(42)]);
        let validity = Cell::new([1, 0, 0]);
        let mut entry = own(GetPropertyInPrototypeChain, address(receiver_shape), 1);
        entry.prototype = Some(cell_id(holder.object));
        entry.prototype_chain_validity = Some(validity.id());
        entry.shape_dictionary_generation = 7;
        entry.shape_is_dictionary = true;
        let receiver = Object::new(&receiver_shape, &[]);

        let (result, _, compiled) = run_with_caches(&program, vec![cache(vec![entry])], receiver.value(), None);
        assert_eq!(result, returned(value::int32(42)));
        assert_eq!(compiled.artifact().embedded_cells().len(), 3);

        // A changed dictionary generation means the shape changed in place.
        let changed_receiver_shape = new_shape(8);
        let mut changed_entry = entry;
        changed_entry.shape = Some(cell_id(changed_receiver_shape));
        let changed = Object::new(&changed_receiver_shape, &[]);
        let (result, machine, compiled) =
            run_with_caches(&program, vec![cache(vec![changed_entry])], changed.value(), None);
        assert_eq!(result.status, RESUME);
        assert_eq!(exit_kinds_taken(&machine, &compiled), [ExitKind::BadShape]);

        validity.0[0] = 0;
        let (result, machine, compiled) = run_with_caches(&program, vec![cache(vec![entry])], receiver.value(), None);
        assert_eq!(result.status, RESUME);
        assert_eq!(exit_kinds_taken(&machine, &compiled), [ExitKind::BadShape]);
    }

    /// `Array.prototype.push` against fake arrays.
    mod array_push {
        use super::*;
        use crate::snapshot::Intrinsic;

        /// The fake growing helper, which leaves the value in the array's
        /// unused named properties pointer.
        extern "sysv64" fn grow(array: *mut FakeObject, value: u64) -> u64 {
            // SAFETY: Compiled code passes a fake array.
            unsafe { (*array).named_properties = value };
            value::int32(99)
        }

        /// A packed fake array of `size` `elements`, in the low fake heap.
        fn new_object(shape: &FakeShape, flags: u16, elements: &[u64], size: u32) -> &'static mut FakeObject {
            fake_heap::low_cell_of(FakeObject {
                shape: fake_heap::low_compressed(address(shape)),
                flags,
                indexed_elements: elements.as_ptr() as u64,
                indexed_storage_kind: PACKED,
                indexed_array_like_size: size,
                ..FakeObject::default()
            })
        }

        struct World {
            array_shape: &'static FakeShape,
            array_prototype: &'static mut FakeObject,
            object_prototype: &'static mut FakeObject,
            validity: Cell,
            push: Cell,
            /// `%Array.prototype%`'s named properties: `push`.
            _methods: Box<[u64]>,
        }

        /// A shape of objects with `prototype`.
        fn shape_with_prototype(prototype: &FakeObject) -> &'static FakeShape {
            fake_heap::low_cell_of(FakeShape {
                prototype: fake_heap::low_compressed(address(prototype)),
                ..FakeShape::default()
            })
        }

        impl World {
            fn new() -> Self {
                let object_prototype = new_object(new_shape(0), FLAG_IS_EXTENSIBLE, &[], 0);
                let array_prototype = new_object(shape_with_prototype(object_prototype), FLAG_IS_EXTENSIBLE, &[], 0);
                let array_shape = shape_with_prototype(array_prototype);
                let push = Cell::new([0; 3]);
                let methods = vec![object_value(push.address())].into_boxed_slice();
                array_prototype.named_properties = methods.as_ptr() as u64;
                Self {
                    array_shape,
                    array_prototype,
                    object_prototype,
                    validity: Cell::new([1, 0, 0]),
                    push,
                    _methods: methods,
                }
            }

            /// Runs `a0.push(10)`, and returns its result and the exits taken.
            fn push(&self, array: &FakeObject) -> (JitResult, Vec<ExitKind>) {
                let program = assemble(|_| {
                    vec![
                        Instruction::Enter,
                        get_by_id(r(6), a(0), 0),
                        Instruction::Call {
                            call_feedback: 0,
                            dst: r(5),
                            callee: r(6),
                            this_value: a(0),
                            argument_count: 1,
                            arguments: crate::test_zone().alloc_slice_copy(&[c(1)]),
                        },
                        Instruction::Return { value: r(5) },
                    ]
                });
                let mut entry = own(GetPropertyInPrototypeChain, address(self.array_shape), 0);
                entry.prototype = Some(cell_id(self.array_prototype));
                entry.prototype_chain_validity = Some(self.validity.id());
                entry.prototype_property = Some(self.push.id());
                entry.prototype_property_intrinsic = Some(Intrinsic::ArrayPrototypePush);
                let layout = test_layout();
                let (snapshot, compiled) = compile_program_with(&program, layout, &[], |snapshot| {
                    snapshot.executables[0].property_caches = add_caches(snapshot, &[cache(vec![entry])]);
                    let runtime = &mut snapshot.runtime;
                    runtime.array_push = grow as *const () as u64;
                    runtime.array_prototype = cell_id(self.array_prototype);
                    runtime.object_prototype = cell_id(self.object_prototype);
                });
                let mut machine = Machine::new(layout, &[object_value(address(array))]);
                let result = machine.run(&snapshot, &compiled);
                (result, exit_kinds_taken(&machine, &compiled))
            }
        }

        /// A packed array of `size` elements with room for `capacity`.
        fn buffer(size: usize, capacity: usize) -> Vec<u64> {
            let mut buffer = vec![capacity as u64];
            buffer.extend((0..size).map(|index| value::int32(index as i32)));
            buffer.resize(capacity + 1, value::EMPTY);
            buffer
        }

        fn array(world: &World, buffer: &[u64], size: u32) -> &'static mut FakeObject {
            let flags = FLAG_IS_EXTENSIBLE | FLAG_HAS_MAGICAL_LENGTH;
            new_object(world.array_shape, flags, &buffer[1..], size)
        }

        #[test]
        fn pushes_append_inline_or_grow_out_of_line() {
            let world = World::new();
            let elements = buffer(2, 4);
            let pushed = array(&world, &elements, 2);
            assert_eq!(world.push(pushed), (returned(value::int32(3)), vec![]));
            assert_eq!(elements[3], value::int32(10));
            assert_eq!(pushed.indexed_array_like_size, 3);

            let full = buffer(2, 2);
            let grown = array(&world, &full, 2);
            assert_eq!(world.push(grown), (returned(value::int32(99)), vec![]));
            assert_eq!(grown.named_properties, value::int32(10));
            assert_eq!(grown.indexed_array_like_size, 2);

            // Arrays without indexed properties yet.
            let empty = array(&world, &buffer(0, 0), 0);
            empty.indexed_elements = 0;
            empty.indexed_storage_kind = 0;
            assert_eq!(world.push(empty), (returned(value::int32(99)), vec![]));
            assert_eq!(empty.named_properties, value::int32(10));
        }

        #[test]
        fn pushes_exit_for_arrays_they_cannot_append_to_unobservably() {
            let world = World::new();
            let elements = buffer(1, 4);
            let exits = |world: &World, change: &dyn Fn(&mut FakeObject)| {
                let pushed = array(world, &elements, 1);
                change(pushed);
                let (result, exits) = world.push(pushed);
                assert_eq!(result.status, RESUME);
                assert_eq!(pushed.indexed_array_like_size, 1);
                exits
            };
            for change in [
                &(|array: &mut FakeObject| array.flags = FLAG_HAS_MAGICAL_LENGTH) as &dyn Fn(&mut FakeObject),
                &|array| array.flags = FLAG_IS_EXTENSIBLE,
                &|array| array.flags |= FLAG_MAY_INTERFERE,
                &|array| array.indexed_storage_kind = HOLEY,
                &|array| array.array_flags = 1,
                &|array| array.array_flags = 2,
            ] {
                assert_eq!(exits(&world, change), [ExitKind::SlowPath]);
            }
            // Indexed properties on the prototype chain.
            world.array_prototype.indexed_array_like_size = 1;
            assert_eq!(exits(&world, &|_| {}), [ExitKind::SlowPath]);
            world.array_prototype.indexed_array_like_size = 0;
            world.object_prototype.flags |= FLAG_MAY_INTERFERE;
            assert_eq!(exits(&world, &|_| {}), [ExitKind::SlowPath]);
        }
    }

    #[test]
    fn stores_forward_to_loads_and_calls_force_shape_checks_again() {
        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                put_by_id(a(0), c(1), 0),
                get_by_id(r(5), a(0), 1),
                get_by_id(r(6), a(0), 1),
                Instruction::Call {
                    call_feedback: 0,
                    dst: l(1),
                    callee: c(0),
                    this_value: c(0),
                    argument_count: 0,
                    arguments: &[],
                },
                get_by_id(r(7), a(0), 1),
                add(l(0), r(5), r(7)),
                add(l(0), l(0), r(6)),
                Instruction::Return { value: l(0) },
            ]
        });
        let shape = new_shape(0);
        let other_shape = new_shape(0);
        let caches = || {
            vec![
                cache(vec![own(ChangeOwnProperty, address(shape), 1)]),
                cache(vec![own(GetOwnProperty, address(shape), 1)]),
            ]
        };

        let object = Object::new(&shape, &[0, value::int32(1)]);
        let (result, _, _) = run_with_caches(&program, caches(), object.value(), None);
        assert_eq!(result, returned(value::int32(30)));
        assert_eq!(object.storage[1], value::int32(10));

        // The call changes the object's shape; the next get notices.
        let object = Object::new(&shape, &[0, value::int32(1)]);
        let shape_word = &raw mut object.object.shape;
        let (result, machine, compiled) = run_with_caches(
            &program,
            caches(),
            object.value(),
            Some((shape_word, fake_heap::low_compressed(address(other_shape)))),
        );
        assert_eq!(result.status, RESUME);
        assert_eq!(exit_kinds_taken(&machine, &compiled), [ExitKind::BadShape]);
        assert_eq!(machine.program_counter(), program.offsets[5]);
        assert_eq!(machine.slot(r(5)), value::int32(10));
        assert_eq!(machine.slot(r(6)), value::int32(10));
    }

    #[test]
    fn stores_exit_on_accessors_and_unknown_shapes() {
        let program = assemble(|_| vec![put_by_id(a(0), c(1), 0), Instruction::End { value: a(0) }]);
        let shape = new_shape(0);
        let caches = || vec![cache(vec![own(ChangeOwnProperty, address(shape), 0)])];
        let object = Object::new(&shape, &[accessor()]);
        let (result, machine, compiled) = run_with_caches(&program, caches(), object.value(), None);
        assert_eq!(result.status, RESUME);
        assert_eq!(exit_kinds_taken(&machine, &compiled), [ExitKind::BadShape]);
        assert_eq!(object.storage[0], accessor(), "nothing was stored");
    }
}

#[test]
fn aarch64_property_access_disassembles() {
    use crate::builder::tests::property_access::add_caches;
    use crate::builder::tests::property_access::cache;
    use crate::builder::tests::property_access::get_by_id;
    use crate::builder::tests::property_access::own;
    use crate::builder::tests::property_access::put_by_id;
    use crate::snapshot::CellId;
    use crate::snapshot::PropertyCacheEntryType::ChangeOwnProperty;
    use crate::snapshot::PropertyCacheEntryType::GetOwnProperty;
    use crate::snapshot::PropertyCacheEntryType::GetPropertyInPrototypeChain;

    let program = assemble(|_| {
        vec![
            get_by_id(r(5), a(0), 0),
            get_by_id(r(6), r(5), 1),
            put_by_id(r(6), r(5), 2),
            Instruction::Return { value: r(6) },
        ]
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&program, test_layout());
    snapshot.runtime = runtime();
    const BASE: u64 = 1 << 39;
    snapshot.runtime.heap_region_base = BASE;
    snapshot.runtime.heap_region_offset_mask = (1 << 35) - 1;
    let mut prototype_entry = own(GetPropertyInPrototypeChain, BASE + 0x1_2345_6780, 3);
    prototype_entry.prototype = Some(CellId::from_address(BASE + 0x2_0000_1000));
    prototype_entry.prototype_chain_validity = Some(CellId::from_address(BASE + 0x2_0000_2000));
    prototype_entry.shape_dictionary_generation = 9;
    prototype_entry.shape_is_dictionary = true;
    snapshot.executables[0].property_caches = add_caches(
        &mut snapshot,
        &[
            cache(vec![
                own(GetOwnProperty, BASE + 0x1000, 1),
                own(GetOwnProperty, BASE + 0x2000, 4),
            ]),
            cache(vec![prototype_entry]),
            cache(vec![own(ChangeOwnProperty, BASE + 0x3000, 2)]),
        ],
    );
    let compiled =
        compile_for::<crate::asm::aarch64::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new())
            .unwrap();
    let text = crate::asm::disassembler::aarch64(&compiled.code[..compiled.data_offset as usize]).join("\n");
    assert!(text.contains("ldrb"), "{text}");
    assert!(
        text.lines()
            .any(|line| line.contains("orr ") && line.contains("#0x8000000000")),
        "{text}"
    );
    // Object check, shape switch and two loads; object, shape, chain and
    // holder load checks; object, shape and store checks.
    assert_eq!(compiled.artifact().site_count(), 11, "{text}");
    let compiled =
        compile_for::<crate::asm::x86_64::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new())
            .unwrap();
    assert!(!crate::asm::disassembler::x86_64(&compiled.code[..compiled.data_offset as usize]).is_empty());
}

/// Inlined calls, whose frames compiled code pushes on the fake interpreter
/// stack.
#[cfg(target_arch = "x86_64")]
mod inlining {
    use super::*;
    use crate::builder::tests::inlining::call;
    use crate::builder::tests::inlining::function;
    use crate::builder::tests::inlining::snapshot_with_callee;
    use crate::code::ExitKind;
    use crate::code::ResumeMode;
    use crate::snapshot::CellId;

    fn boxed(function: &FakeFunction) -> u64 {
        object_value(address(function))
    }

    /// `return callee(10) + r6` with the callee in a0.
    fn caller() -> Program {
        assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: r(6), src: c(1) },
                call(r(5), a(0), c(0), vec![c(1)]),
                Instruction::Add {
                    arith_feedback: 0,
                    dst: r(7),
                    lhs: r(5),
                    rhs: r(6),
                },
                Instruction::Return { value: r(7) },
            ]
        })
    }

    /// `function twice(v) { let x = v + v; return x; }`
    fn twice() -> Program {
        assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: l(0), src: a(0) },
                Instruction::Exp {
                    arith_feedback: 0,
                    dst: r(5),
                    lhs: l(0),
                    rhs: l(0),
                },
                Instruction::Return { value: r(5) },
            ]
        })
    }

    /// Runs `caller` with `callee` inlined, passing `callee_value(function)`
    /// as the callee, where `function` is the inlined function's value.
    fn run_inlined(
        caller: &Program,
        callee: &Program,
        callee_value: impl FnOnce(u64) -> u64,
        configure: impl FnOnce(&mut Snapshot),
        prepare: impl FnOnce(&mut Machine),
    ) -> (JitResult, Machine, CompiledCode) {
        let function_object = fake_ecmascript_function();
        let mut function = function(true, false);
        function.function = cell_id(&function_object);
        let mut snapshot = snapshot_with_callee(caller, callee, function);
        snapshot.runtime = runtime();
        let arith = snapshot.add(&[NUMBERS_AND_STRINGS_FEEDBACK]);
        for executable in snapshot.executables.iter_mut() {
            executable.feedback.arith = arith;
            // NB: The words of a function its frames start with are constants in code.
            executable.function_fields = Some(FunctionFrameFields {
                script_or_module: FUNCTION_SCRIPT_OR_MODULE,
                environment: CellId::from_address(FUNCTION_ENVIRONMENT),
            });
        }
        configure(&mut snapshot);
        let compiled =
            compile_for::<crate::asm::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new())
                .unwrap();
        let mut machine = Machine::new(test_layout(), &[callee_value(boxed(&function_object))]);
        prepare(&mut machine);
        let result = machine.run(&snapshot, &compiled);
        (result, machine, compiled)
    }

    #[test]
    fn slow_paths_in_inlined_callees_run_in_published_frames() {
        let (result, machine, compiled) = run_inlined(&caller(), &twice(), |function| function, |_| {}, |_| {});
        assert_eq!(result, returned(value::int32(30)));
        // Compiled code published the callee's frame for its Exp, linked to
        // the caller like an interpreter inline call and uninitialized, and
        // popped it again.
        assert!(!compiled.artifact().sites().any(|site| site.kind() == SiteKind::Publish));
        assert_eq!(machine.vm.running_frame, machine.frame.address());
        assert_eq!(
            machine.vm.interpreter_stack_top,
            machine.interpreter_stack.as_ptr() as u64
        );
        let pushed = FakeFrame(machine.interpreter_stack);
        assert_eq!(pushed.caller_frame, machine.frame.address());
        assert_eq!(pushed.frame_initialized, 0, "uninitialized");
        // Its operands were values: compiled code wrote only the reserved
        // registers and the live arguments, which the garbage collector
        // visits.
        let slots = pushed.slots();
        assert_eq!(slots[..5], [value::EMPTY; 5]);
        assert_eq!(slots[l(0).raw() as usize], 0xdead_beef_dead_beef);
    }

    #[test]
    fn slow_paths_in_inlined_callees_write_their_frames_only_if_they_leave() {
        // l1 is no operand of the Exp, which reads a0.
        let callee = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::Mov { dst: l(1), src: a(0) },
                Instruction::Exp {
                    arith_feedback: 0,
                    dst: r(5),
                    lhs: a(0),
                    rhs: a(0),
                },
                Instruction::Add {
                    arith_feedback: 0,
                    dst: r(6),
                    lhs: r(5),
                    rhs: l(1),
                },
                Instruction::Return { value: r(6) },
            ]
        });
        let exp_pc = callee.offsets[2];
        let slot = |machine: &Machine, operand: Operand| {
            machine.interpreter_stack[FRAME_HEADER_WORDS + operand.raw() as usize]
        };
        // Continuing, the slow path needs nothing in the frames.
        let (result, machine, _) = run_inlined(&caller(), &callee, |function| function, |_| {}, |_| {});
        assert_eq!(result.status, RETURNED);
        assert_eq!(slot(&machine, l(1)), 0xdead_beef_dead_beef);
        assert_eq!(
            machine.frame.frame_initialized, 0,
            "the compiled function's frame stays uninitialized"
        );
        // Not continuing, the interpreter finds every frame complete.
        let (result, machine, compiled) = run_inlined(
            &caller(),
            &callee,
            |function| function,
            |_| {},
            |machine| machine.state.borrow_mut().fail = Some((exp_pc, (CONTINUATION_BIT | 0x40) as i64)),
        );
        assert_eq!(result.status, RESUME);
        assert!(machine.state.borrow().exits_taken.is_empty(), "leaves are no exits");
        assert!(
            compiled
                .artifact()
                .sites()
                .any(|site| site.kind() == SiteKind::Leave && site.frame_count() > 1)
        );
        assert_eq!(slot(&machine, l(1)), value::int32(10));
        assert_eq!(machine.slot(r(6)), machine.slot(c(1)));
    }

    #[test]
    fn slow_paths_of_arithmetic_in_inlined_callees_run_in_published_frames() {
        let callee = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::Add {
                    arith_feedback: 0,
                    dst: r(5),
                    lhs: a(0),
                    rhs: c(0),
                },
                Instruction::Return { value: r(5) },
            ]
        });
        // 10 + 5 in the callee, then 10 more in the caller, without pushing a frame.
        let (result, machine, compiled) = run_inlined(
            &caller(),
            &callee,
            |function| function,
            |snapshot| {
                let constants = snapshot.executables[1].constants;
                snapshot[constants][0] = value::int32(5);
            },
            |_| {},
        );
        assert_eq!(result, returned(value::int32(25)));
        assert_eq!(
            machine.vm.interpreter_stack_top,
            machine.interpreter_stack.as_ptr() as u64
        );
        assert!(!compiled.artifact().sites().any(|site| site.kind() == SiteKind::Publish));

        // The slow path of an Add of undefined runs in the callee's frame,
        // which compiled code publishes, and continues after popping it: 10
        // + undefined (as an int32, 0) in the callee, then 10 more in the
        // caller.
        let set_undefined = |snapshot: &mut Snapshot| {
            let constants = snapshot.executables[1].constants;
            snapshot[constants][0] = value::UNDEFINED;
        };
        let (result, machine, compiled) = run_inlined(&caller(), &callee, |function| function, set_undefined, |_| {});
        assert_eq!(result, returned(value::int32(int(value::UNDEFINED).wrapping_add(20))));
        assert!(machine.state.borrow().exits_taken.is_empty());
        assert_eq!(machine.vm.running_frame, machine.frame.address());
        assert_eq!(
            machine.vm.interpreter_stack_top,
            machine.interpreter_stack.as_ptr() as u64
        );
        // NB: Compiled code publishes the frames, not the runtime.
        assert!(!compiled.artifact().sites().any(|site| site.kind() == SiteKind::Publish));

        // A slow path that does not continue leaves the interpreter in the
        // callee's frame.
        let add_pc = callee.offsets[1];
        let (result, machine, _) = run_inlined(
            &caller(),
            &callee,
            |function| function,
            set_undefined,
            |machine| machine.state.borrow_mut().fail = Some((add_pc, (CONTINUATION_BIT | 0x40) as i64)),
        );
        assert_eq!(result.status, RESUME);
        assert!(machine.state.borrow().exits_taken.is_empty());
        let pushed = FakeFrame(machine.interpreter_stack);
        assert_eq!(machine.vm.running_frame, pushed.address());
        assert_eq!(pushed.program_counter, 0x40, "the callee's pc");
        assert_eq!(pushed.caller_frame, machine.frame.address());
    }

    #[test]
    fn calls_of_other_functions_exit() {
        let other = object_value(0x7777);
        let (result, machine, compiled) = run_inlined(&caller(), &twice(), |_| other, |_| {}, |_| {});
        assert_eq!(result.status, RESUME);
        let state = machine.state.borrow();
        assert_eq!(
            compiled.artifact().site(state.exits_taken[0]).kind(),
            SiteKind::Exit(ExitKind::BadCallTarget)
        );
        assert_eq!(state.exit_frames[0].len(), 1);
        assert_eq!(machine.program_counter(), caller().offsets[2]);
        assert_eq!(machine.slot(r(6)), value::int32(10));
    }

    #[test]
    fn exits_in_inlined_callees_describe_both_frames() {
        let (result, machine, _) = run_inlined(
            &caller(),
            &twice(),
            |function| function,
            |snapshot| snapshot.executables[1].feedback.arith = snapshot.add(&[0]),
            |_| {},
        );
        assert_eq!(result.status, RESUME);
        let state = machine.state.borrow();
        let frames = &state.exit_frames[0];
        assert_eq!(frames.len(), 2);
        let (executable, pc, mode, values) = &frames[0];
        assert_eq!((*executable, *pc, *mode), (1, twice().offsets[2], ResumeMode::ResumeAt));
        assert!(values.contains(&(l(0).raw(), value::int32(10))));
        let (executable, pc, mode, values) = &frames[1];
        assert_eq!(
            (*executable, *pc, *mode),
            (0, caller().offsets[2], ResumeMode::ResumeAfter { dst: r(5).raw() })
        );
        assert!(values.contains(&(r(6).raw(), value::int32(10))));
        assert_eq!(
            machine.vm.interpreter_stack_top,
            machine.interpreter_stack.as_ptr() as u64,
            "exits leave materializing to the runtime"
        );
    }

    #[test]
    fn code_that_may_not_fit_on_the_interpreter_stack_exits_at_entry() {
        let (result, machine, _) = run_inlined(
            &caller(),
            &twice(),
            |function| function,
            |_| {},
            |machine| {
                machine.vm.interpreter_stack_top = 1000;
                machine.vm.interpreter_stack_limit = 1010;
            },
        );
        assert_eq!(result.status, RESUME);
        assert_eq!(machine.frame.frame_initialized, 0, "nothing ran");
    }
}

/// Arguments objects the code never creates.
#[cfg(target_arch = "x86_64")]
mod virtual_arguments {
    use super::*;
    use crate::code::ExitKind;

    fn layout() -> FrameLayout {
        FrameLayout {
            number_of_arguments: 3,
            ..test_layout()
        }
    }

    fn argument(index: u32) -> Operand {
        Operand::from_raw(layout().arguments_base() + index)
    }

    /// `arguments.length + arguments[a2] + arguments.length`, with an
    /// unmapped arguments object.
    fn program() -> Program {
        assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::CreateArguments {
                    dst: Some(l(0)),
                    kind: libjs_abi::ArgumentsKind::Unmapped as u8,
                },
                Instruction::GetLength {
                    keyed_feedback: 0,
                    dst: r(5),
                    base: l(0),
                    cache: 0,
                },
                Instruction::GetByValue {
                    keyed_feedback: 0,
                    dst: r(6),
                    base: l(0),
                    property: argument(2),
                    cache: 0,
                },
                add(r(7), r(5), r(6)),
                Instruction::GetLength {
                    keyed_feedback: 0,
                    dst: r(6),
                    base: l(0),
                    cache: 0,
                },
                add(r(7), r(7), r(6)),
                Instruction::Return { value: r(7) },
            ]
        })
    }

    /// Runs `program()` with two passed arguments and `index` as the third.
    fn run_arguments(index: u64, fail: Option<i64>) -> (JitResult, Machine, CompiledCode) {
        run_arguments_with(value::int32(20), index, fail)
    }

    /// Like `run_arguments()`, with `second` as the second argument.
    fn run_arguments_with(second: u64, index: u64, fail: Option<i64>) -> (JitResult, Machine, CompiledCode) {
        let program = program();
        let (snapshot, compiled) = compile_program(&program, layout(), &[]);
        let mut machine = Machine::new(layout(), &[value::int32(10), second, index]);
        machine.frame.passed_argument_count = 2;
        if let Some(control) = fail {
            machine.state.borrow_mut().fail = Some((program.offsets[4], control));
        }
        let result = machine.run(&snapshot, &compiled);
        (result, machine, compiled)
    }

    #[test]
    fn length_and_indices_read_the_frame() {
        let (result, machine, compiled) = run_arguments(value::int32(1), None);
        assert_eq!(result, returned(value::int32(2 + 20 + 2)));
        assert_eq!(machine.state.borrow().arguments_created, 0);
        // NB: Nothing here needed the frame initialized, let alone the object.
        assert_eq!(machine.frame.frame_initialized, 0, "frame_initialized");
        assert_ne!(
            machine.slot(l(0)),
            fake_arguments_object(false),
            "the object was never created"
        );
        let text = crate::asm::disassembler::x86_64(&compiled.code[..compiled.data_offset as usize]).join("\n");
        assert!(!text.is_empty());
    }

    #[test]
    fn indices_past_the_passed_arguments_exit_with_the_object() {
        // NB: Indices that are no int32 exit at the check of the index.
        for (index, kind) in [
            (value::int32(2), ExitKind::ArgumentsIndex),
            (value::int32(-1), ExitKind::ArgumentsIndex),
            (value::UNDEFINED, ExitKind::NotInt32),
        ] {
            let (result, machine, compiled) = run_arguments(index, None);
            assert_eq!(result.status, RESUME);
            let state = machine.state.borrow();
            assert_eq!(
                compiled.artifact().site(state.exits_taken[0]).kind(),
                SiteKind::Exit(kind)
            );
            let (_, _, _, values) = &state.exit_frames[0][0];
            assert!(
                values.contains(&(l(0).raw(), fake_arguments_object(false))),
                "{values:?}"
            );
        }
    }

    #[test]
    fn slow_paths_that_leave_create_the_object() {
        // NB: Adding a boolean takes the slow path of Add.
        let (result, machine, _) = run_arguments_with(value::TRUE, value::int32(1), Some(4));
        assert_eq!(result.status, RESUME);
        assert_eq!(machine.state.borrow().arguments_created, 1);
        assert_eq!(machine.slot(l(0)), fake_arguments_object(false));
        // Exceptions leaving the function need no object.
        let (result, machine, _) = run_arguments_with(value::TRUE, value::int32(1), Some(-1));
        assert_eq!(result.status, EXIT_INTERPRETER);
        assert_eq!(machine.state.borrow().arguments_created, 0);
    }
}

/// Direct calls against fake callees, function objects and executables.
mod direct_calls {
    use super::*;
    use crate::builder::tests::inlining::call;
    use crate::snapshot::CallFeedbackSnapshot;
    use crate::snapshot::CellId;
    use crate::snapshot::DirectCallTarget;
    use crate::snapshot::InlinedFunctionSnapshot;

    const REALM: u64 = crate::builder::tests::inlining::REALM;
    const GLOBAL_THIS: u64 = 0x6000;
    const ENTRY_TABLE_SLOTS: usize = 4;
    /// The callee's slot in the fake JIT entry table.
    const CALLEE_SLOT: usize = 1;

    /// A fake JIT entry table: what the frames of each slot's executable are
    /// entered with, and that executable.
    #[derive(Clone, Copy, Default)]
    #[repr(C)]
    struct FakeEntryTable {
        entries: [u64; ENTRY_TABLE_SLOTS],
        owners: [u64; ENTRY_TABLE_SLOTS],
    }

    #[derive(Default)]
    pub(super) struct DirectCallState {
        /// Every callee frame a fake callee entry saw, header and slots.
        callee_frames: Vec<FakeFrame>,
        /// What fake callee entries return.
        callee_result: Option<(u64, u64)>,
        /// The status of every `finish_direct_call`.
        finishes: Vec<u64>,
        /// What `finish_direct_call` writes as the call's result.
        finish_result: u64,
        /// The function and `this` argument of every fake
        /// `prepare_call_environment`, and what it returns.
        prepared: Vec<(u64, u64)>,
        prepared_environment: (u64, u64),
    }

    /// The JIT entry of a fake callee: records its frame and returns. Like
    /// compiled code, it publishes the frame (which direct calls do not)
    /// unless it returns.
    #[jit_abi]
    extern "C" fn callee_entry(vm: *mut FakeVm, frame: *mut FakeFrameHeader) -> JitResult {
        // SAFETY: The callee frame is on the fake interpreter stack, with its
        // slot count in the header.
        unsafe {
            let mut state = test_state(vm).borrow_mut();
            state.direct.callee_frames.push(FakeFrame::copy_of(frame));
            let (value, status) = state.direct.callee_result.expect("a callee result");
            if status != RETURNED {
                (*vm).running_frame = frame as u64;
            }
            JitResult { value, status }
        }
    }

    /// A fake `libjs_jit_finish_direct_call` that "runs" the callee to
    /// completion like the interpreter: it returns into the caller's
    /// destination and pops its frame.
    #[jit_abi]
    pub(super) extern "C" fn finish_direct_call(
        vm: *mut FakeVm,
        frame: *mut FakeFrameHeader,
        pc: u32,
        status: u64,
    ) -> i64 {
        // SAFETY: The fake VM and frames are live.
        unsafe {
            (*vm).interpreter_stack_top = (*vm).running_frame;
            (*vm).running_frame = frame as u64;
            let Instruction::Call { dst, .. } = decoded(vm, pc) else {
                panic!("not a Call");
            };
            let result = {
                let mut state = test_state(vm).borrow_mut();
                state.direct.finishes.push(status);
                state.direct.finish_result
            };
            *frame_slot(frame, dst.raw()) = result;
        }
        continuation_after(vm, pc)
    }

    /// The fake heap of one direct call test.
    struct Callee {
        function: Box<FakeFunction>,
        /// In the fake heap region, for shared data that has it compressed.
        executable: &'static mut FakeExecutable,
        entry_table: Box<FakeEntryTable>,
        interpreter_stack: Vec<u64>,
    }

    impl Callee {
        fn new() -> Self {
            let mut callee = Self {
                function: Box::new(fake_ecmascript_function()),
                executable: fake_heap::cell_of(FakeExecutable::default()),
                entry_table: Box::default(),
                interpreter_stack: vec![0xdead_beef_dead_beef; 512],
            };
            callee.executable.jit_entry_slot = CALLEE_SLOT as u32;
            callee.entry_table.owners[CALLEE_SLOT] = address(callee.executable);
            callee.set_entry(callee_entry as *const () as u64);
            callee
        }

        /// Makes calls of the callee enter `entry`.
        fn set_entry(&mut self, entry: u64) {
            self.entry_table.entries[CALLEE_SLOT] = entry;
        }

        /// Makes JIT code find its dynamic callees' entries in the callee's
        /// fake JIT entry table.
        #[cfg(target_arch = "x86_64")]
        fn use_entry_table(&self, runtime: &mut crate::snapshot::RuntimeInfo) {
            let layout = &mut runtime.dynamic_calls;
            layout.executable_jit_entry_slot = offset_of!(FakeExecutable, jit_entry_slot) as u32;
            layout.jit_entry_table = self.entry_table.entries.as_ptr() as u64;
            layout.jit_entry_slot_mask = (ENTRY_TABLE_SLOTS - 1) as u32;
            // NB: The layout has these as offsets from the entries, which come first.
            layout.jit_entry_table_owners = offset_of!(FakeEntryTable, owners) as u32;
        }

        #[cfg(target_arch = "x86_64")]
        fn function_value(&self) -> u64 {
            object_value(address(&*self.function))
        }

        fn target(&self, strict: bool, uses_this: bool) -> DirectCallTarget {
            DirectCallTarget {
                function: InlinedFunctionSnapshot {
                    super_base: None,
                    has_own_new_target: true,
                    function: cell_id(&*self.function),
                    formal_parameter_count: 3,
                    strict,
                    uses_this,
                    global_this: CellId::from_address(GLOBAL_THIS),
                    realm: CellId::from_address(REALM),
                    shared_data: crate::snapshot::CellId::from_address(0x5d00),
                },
                executable: CellId::from_address(address(self.executable)),
                entry: self.entry_table.entries[CALLEE_SLOT..].as_ptr() as u64,
                registers_and_locals_count: 7,
                registers_and_locals_and_constants_count: 9,
                function_fields: FunctionFrameFields {
                    script_or_module: FUNCTION_SCRIPT_OR_MODULE,
                    environment: CellId::from_address(FUNCTION_ENVIRONMENT),
                },
                environment: None,
                closures: false,
            }
        }
    }

    /// The caller's layout, with three arguments.
    fn caller_layout() -> FrameLayout {
        FrameLayout {
            number_of_arguments: 3,
            ..test_layout()
        }
    }

    fn argument(index: u32) -> Operand {
        Operand::from_raw(caller_layout().arguments_base() + index)
    }

    /// `return callee.call(a2, a1, 10)` with the callee in a0.
    fn caller() -> Program {
        assemble(|_| {
            vec![
                Instruction::Enter,
                call(r(5), argument(0), argument(2), vec![argument(1), c(1)]),
                Instruction::Return { value: r(5) },
            ]
        })
    }

    fn compile_caller(target: DirectCallTarget) -> (Snapshot, CompiledCode) {
        compile_direct_call(&caller(), target)
    }

    fn compile_direct_call(program: &Program, target: DirectCallTarget) -> (Snapshot, CompiledCode) {
        compile_program_with(program, caller_layout(), &[], |snapshot| {
            snapshot.executables[0].feedback.call = snapshot.add(&[CallFeedbackSnapshot {
                target: Some(target.function.function),
                direct_call: Some(target),
                ..CallFeedbackSnapshot::default()
            }]);
        })
    }

    #[test]
    fn direct_call_fallbacks_keep_the_callers_live_values() {
        let callee = Callee::new();
        let program = assemble(|_| {
            vec![
                Instruction::Enter,
                Instruction::Mov {
                    dst: l(0),
                    src: argument(1),
                },
                call(r(5), argument(0), argument(2), vec![argument(1), c(1)]),
                Instruction::Return { value: l(0) },
            ]
        });
        let (_, compiled) = compile_direct_call(&program, callee.target(true, false));
        assert!(compiled.artifact().sites().any(|site| {
            site.kind() == SiteKind::Leave && site.frame(0).values().any(|(slot, _)| slot == l(0).raw())
        }));
    }

    #[cfg(target_arch = "x86_64")]
    fn run_direct(
        callee: &mut Callee,
        target: DirectCallTarget,
        arguments: &[u64],
        prepare: impl FnOnce(&mut Machine),
    ) -> (JitResult, Machine, CompiledCode) {
        let (snapshot, compiled) = compile_caller(target);
        let mut machine = Machine::new(caller_layout(), arguments);
        machine.vm.use_interpreter_stack(&mut callee.interpreter_stack);
        prepare(&mut machine);
        let result = machine.run(&snapshot, &compiled);
        (result, machine, compiled)
    }

    #[test]
    fn direct_calls_store_constant_frame_fields_16_bytes_at_a_time() {
        let callee = Callee::new();
        let (snapshot, _) = compile_caller(callee.target(true, true));
        let compiled = compile_for::<crate::asm::aarch64::MacroAssembler>(
            &snapshot,
            &|_| true,
            &mut crate::scratch::Scratch::new(),
        )
        .unwrap();
        let text = crate::asm::disassembler::aarch64(&compiled.code[..compiled.data_offset as usize]).join("\n");
        assert!(text.contains("str q0, [x"), "{text}");
        let compiled = compile_for::<crate::asm::x86_64::MacroAssembler>(
            &snapshot,
            &|_| true,
            &mut crate::scratch::Scratch::new(),
        )
        .unwrap();
        let text = crate::asm::disassembler::x86_64(&compiled.code[..compiled.data_offset as usize]).join("\n");
        assert!(text.contains("movups xmmword ptr ["), "{text}");
    }

    #[test]
    fn the_target_is_embedded() {
        let callee = Callee::new();
        let (_, compiled) = compile_caller(callee.target(false, true));
        for cell in [
            address(&*callee.function),
            address(callee.executable),
            REALM,
            GLOBAL_THIS,
        ] {
            assert!(
                compiled
                    .artifact()
                    .embedded_cells()
                    .any(|embedded| embedded == CellId::from_address(cell)),
                "{cell:#x}"
            );
        }
    }

    #[cfg(target_arch = "x86_64")]
    mod execution {
        use super::*;

        #[test]
        fn direct_calls_build_the_callee_frame_and_pop_it() {
            let mut callee = Callee::new();
            let target = callee.target(true, false);
            let arguments = [callee.function_value(), value::int32(7), value::NULL];
            let (result, machine, _) = run_direct(&mut callee, target, &arguments, |machine| {
                machine.state.borrow_mut().direct.callee_result = Some((value::int32(99), RETURNED));
            });
            assert_eq!(result, returned(value::int32(99)));
            let program = caller();

            let state = machine.state.borrow();
            let frame = &state.direct.callee_frames[0];
            assert_eq!(frame.function, address(&*callee.function), "function");
            assert_eq!(frame.lexical_environment, FUNCTION_ENVIRONMENT, "lexical environment");
            assert_eq!(frame.frame_id, 0, "no frame id yet");
            assert_eq!(frame.program_counter, 0, "program counter");
            assert_eq!(
                (frame.caller_is_construct, frame.frame_initialized),
                (0, 0),
                "not a construct call, not initialized"
            );
            assert_eq!(frame.this_value, value::EMPTY, "no this value");
            assert_eq!(frame.executable, address(callee.executable));
            assert_eq!(frame.caller_frame, machine.frame.address());
            assert_eq!(frame.passed_argument_count, 2, "passed argument count");
            assert_eq!(frame.caller_return_pc, program.offsets[2], "return pc");
            assert_eq!(frame.caller_dst_raw, r(5).raw());
            assert_eq!(frame.slot_count, 9 + 3, "slot count");
            assert_eq!(frame.argument_count, 3, "argument count");
            assert_eq!(frame.returns_to_native_caller, 1, "returns to a native caller");
            let slots = frame.slots();
            assert_eq!(slots[..5], [value::EMPTY; 5]);
            assert_eq!(slots[9..12], [value::int32(7), value::int32(10), value::UNDEFINED]);

            // The callee's frame is popped like the interpreter's Return does.
            // The result is the call's value, which only the return register
            // holds, and the caller is still at its call.
            assert_ne!(machine.slot(r(5)), value::int32(99));
            assert_eq!(machine.vm.running_frame, machine.frame.address());
            assert_eq!(
                machine.vm.interpreter_stack_top,
                callee.interpreter_stack.as_ptr() as u64
            );
            assert_eq!(machine.vm.execution_generation, 1);
            assert_eq!(machine.program_counter(), program.offsets[1]);
            assert!(state.direct.finishes.is_empty());
            assert_eq!(state.generic_calls, 0);
        }

        #[test]
        fn callees_that_do_not_return_are_finished_by_the_runtime() {
            for status in [RESUME, EXIT_INTERPRETER] {
                let mut callee = Callee::new();
                let target = callee.target(true, false);
                let arguments = [callee.function_value(), value::int32(7), value::NULL];
                let (result, machine, _) = run_direct(&mut callee, target, &arguments, |machine| {
                    let mut state = machine.state.borrow_mut();
                    state.direct.callee_result = Some((0, status));
                    state.direct.finish_result = value::int32(5);
                });
                assert_eq!(result, returned(value::int32(5)));
                let state = machine.state.borrow();
                assert_eq!(state.direct.finishes, [status]);
                assert_eq!(state.direct.callee_frames.len(), 1);
                assert_eq!(machine.vm.running_frame, machine.frame.address());
            }
        }

        /// The call entry of executables without JIT code, like the
        /// runtime's: publishes the frame and has the interpreter run it.
        extern "sysv64" fn not_compiled_call_entry(vm: *mut FakeVm, frame: *mut FakeFrameHeader) -> JitResult {
            // SAFETY: The fake VM is live.
            unsafe { (*vm).running_frame = frame as u64 };
            JitResult {
                value: 0,
                status: RESUME,
            }
        }

        #[test]
        fn callees_without_jit_code_run_in_the_interpreter() {
            let mut callee = Callee::new();
            callee.set_entry(not_compiled_call_entry as *const () as u64);
            let target = callee.target(true, false);
            let arguments = [callee.function_value(), value::int32(7), value::NULL];
            let (result, machine, _) = run_direct(&mut callee, target, &arguments, |machine| {
                machine.state.borrow_mut().direct.finish_result = value::int32(6);
            });
            assert_eq!(result, returned(value::int32(6)));
            let state = machine.state.borrow();
            assert_eq!(state.direct.finishes, [RESUME]);
            assert!(state.direct.callee_frames.is_empty());
        }

        #[test]
        fn callees_other_than_the_target_take_the_generic_path() {
            let mut callee = Callee::new();
            let target = callee.target(true, false);
            let arguments = [value::int32(1), value::int32(7), value::NULL];
            let (result, machine, _) = run_direct(&mut callee, target, &arguments, |_| {});
            assert_eq!(result, returned(value::int32(18)));
            assert_eq!(machine.state.borrow().generic_calls, 1);
        }

        #[test]
        fn code_with_direct_calls_checks_the_interpreter_stack_at_entry() {
            // NB: Without room for the callee's frame, the code resumes in
            //     the interpreter before it does anything.
            let mut callee = Callee::new();
            let target = callee.target(true, false);
            let arguments = [callee.function_value(), value::int32(7), value::NULL];
            let (result, machine, _) = run_direct(&mut callee, target, &arguments, |machine| {
                machine.vm.interpreter_stack_limit = machine.vm.interpreter_stack_top + 64;
            });
            assert_eq!(result.status, RESUME);
            let state = machine.state.borrow();
            assert_eq!((state.generic_calls, state.direct.callee_frames.len()), (0, 0));
            assert_eq!(
                machine.vm.interpreter_stack_top,
                callee.interpreter_stack.as_ptr() as u64
            );
        }

        /// Where a test's local free cell is, if it has one.
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum FreeCell {
            InList,
            InRun,
            None,
        }

        #[test]
        fn direct_calls_allocate_the_function_environments_of_their_callees() {
            // A fake heap, and the local free cells with room for 12 words and
            // two binding values.
            let run = |threshold: u64, free_cell: FreeCell| {
                let mut callee = Callee::new();
                let mut heap = FakeHeap::new(threshold);
                let block = FakeBlock::new(14, 0x5a5a_5a5a_5a5a_5a5a);
                let address = block.cell().as_ptr() as u64;
                let addresses = [address];
                let start = addresses.as_ptr() as u64;
                let (cursor, end, stride) = match free_cell {
                    FreeCell::InList => (start, start + 8, 8),
                    FreeCell::InRun => (address, address + 14 * 8, 14 * 8),
                    FreeCell::None => (0, 0, 14 * 8),
                };
                let mut free_list = FakeFreeList { cursor, end, stride };
                let allocator = &raw mut free_list as u64;
                let template = |snapshot: &mut Snapshot| crate::snapshot::EnvironmentTemplateSnapshot {
                    allocator,
                    cell_size: 14 * 8,
                    words: snapshot.add(
                        &(0..12)
                            .map(|index| 0x1000 + index)
                            .chain([value::EMPTY, value::UNDEFINED])
                            .collect::<Vec<_>>(),
                    ),
                    slots: crate::snapshot::List::default(),
                    inline_values_offset: 96,
                    binding_values_offset: 48,
                    binds_this: true,
                    this_value_offset: 72,
                    cells: snapshot.add(&[CellId::from_address(0xcafe)]),
                };
                let target = DirectCallTarget {
                    environment: Some(0),
                    ..callee.target(true, true)
                };
                let (snapshot, compiled) = compile_program_with(&caller(), caller_layout(), &[], |snapshot| {
                    snapshot.executables[0].feedback.call = snapshot.add(&[CallFeedbackSnapshot {
                        target: Some(target.function.function),
                        direct_call: Some(target),
                        ..CallFeedbackSnapshot::default()
                    }]);
                    let template = template(snapshot);
                    snapshot.executables[0].environment_templates = snapshot.add(&[template]);
                    use_heap(&mut snapshot.runtime, &mut heap);
                });
                assert!(
                    compiled
                        .artifact()
                        .embedded_cells()
                        .any(|embedded| embedded == CellId::from_address(0xcafe))
                );
                let mut machine = Machine::new(
                    caller_layout(),
                    &[callee.function_value(), value::int32(7), value::TRUE],
                );
                machine.vm.use_interpreter_stack(&mut callee.interpreter_stack);
                machine.state.borrow_mut().direct.callee_result = Some((value::int32(99), RETURNED));
                let result = machine.run(&snapshot, &compiled);
                let frames = machine.state.borrow().direct.callee_frames.clone();
                let generic_calls = machine.state.borrow().generic_calls;
                (
                    result,
                    frames,
                    generic_calls,
                    heap,
                    block,
                    free_list,
                    machine.vm.interpreter_stack_top == callee.interpreter_stack.as_ptr() as u64,
                )
            };

            for free_cell in [FreeCell::InList, FreeCell::InRun] {
                let (result, frames, generic_calls, heap, block, free_list, popped) = run(10_000, free_cell);
                assert_eq!((result, generic_calls), (returned(value::int32(99)), 0));
                let cell = block.cell();
                let address = cell.as_ptr() as u64;
                let mut expected = (0..12).map(|index| 0x1000 + index).collect::<Vec<u64>>();
                expected[6] = address + 96;
                expected[9] = value::TRUE;
                assert_eq!(cell[..12], expected[..]);
                assert_eq!(&cell[12..14], &[value::EMPTY, value::UNDEFINED]);
                assert_eq!(heap, FakeHeap::new(10_000).after_allocating(112));
                if free_cell == FreeCell::InList {
                    assert_eq!(free_list.cursor, free_list.end, "the end of the batch");
                    assert_eq!(free_list.stride, 8);
                } else {
                    let advanced = FakeFreeList {
                        cursor: address + 112,
                        end: address + 112,
                        stride: 112,
                    };
                    assert_eq!(free_list, advanced, "the advanced cursor");
                }
                // The callee's lexical and variable environments, and its `this`.
                let frame = &frames[0];
                assert_eq!(
                    (frame.lexical_environment, frame.variable_environment, frame.this_value),
                    (address, address, value::TRUE)
                );
                assert!(popped);
            }

            // Without room before the next collection, or without free
            // cells, the call takes the generic path and frees its frame.
            for (threshold, free_cell) in [
                (150, FreeCell::InList),
                (150, FreeCell::InRun),
                (10_000, FreeCell::None),
            ] {
                let (result, frames, generic_calls, heap, _, _, popped) = run(threshold, free_cell);
                assert_eq!(result.status, RETURNED);
                assert_eq!((frames.len(), generic_calls, heap.allocated_bytes), (0, 1, 100));
                assert!(popped);
            }
        }

        #[test]
        fn sloppy_callees_get_the_global_this_or_an_object() {
            let global_this = object_value(GLOBAL_THIS);
            let object = object_value(0x7000);
            for (this_value, expected) in [
                (value::UNDEFINED, Some(global_this)),
                (value::NULL, Some(global_this)),
                (object, Some(object)),
                (value::int32(3), None),
            ] {
                let mut callee = Callee::new();
                let target = callee.target(false, true);
                let arguments = [callee.function_value(), value::int32(7), this_value];
                let (_, machine, _) = run_direct(&mut callee, target, &arguments, |machine| {
                    machine.state.borrow_mut().direct.callee_result = Some((value::int32(1), RETURNED));
                });
                let state = machine.state.borrow();
                match expected {
                    Some(expected) => {
                        let frame = &state.direct.callee_frames[0];
                        assert_eq!(frame.this_value, expected);
                        assert_eq!(frame.slots()[crate::bytecode::THIS_VALUE_REGISTER as usize], expected);
                    }
                    None => assert_eq!(state.generic_calls, 1, "primitives are boxed by the generic call"),
                }
            }
        }

        /// A fake `SharedFunctionInstanceData`, whose executable and call
        /// environment template are compressed pointers.
        #[derive(Clone, Copy, Default)]
        #[repr(C)]
        struct FakeSharedData {
            executable: u32,
            asm_call_metadata: u64,
            call_environment_template: u32,
            after_call_environment_template: u32,
        }

        /// A fake ECMAScript function for dynamic calls. The function, its
        /// shared data and its executable are in the fake heap region.
        struct DynamicCallee {
            callee: Callee,
            function: &'static mut FakeFunction,
            shape: &'static mut FakeShape,
            /// The realm of the shape, a cell in the region.
            realm: u64,
            shared_data: &'static mut FakeSharedData,
        }

        const CAN_INLINE_CALL: u64 = 1 << 32;
        const NEEDS_ENVIRONMENT: u64 = 1 << 33;
        const USES_THIS: u64 = 1 << 34;
        const STRICT: u64 = 1 << 35;
        /// A fake `Function.prototype.call`, in the region so that a value can be the cell.
        fn call_function_cell() -> u64 {
            static CALL_FUNCTION: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
            *CALL_FUNCTION.get_or_init(|| fake_heap::cell(&[0]).as_ptr() as u64)
        }

        impl DynamicCallee {
            fn new(formal_parameter_count: u64, flags: u64) -> Self {
                let callee = Callee::new();
                callee.executable.registers_and_locals_and_constants_count = 9;
                let realm = fake_heap::cell(&[0]).as_ptr() as u64;
                let shape = fake_heap::cell_of(FakeShape {
                    realm: fake_heap::compressed(realm),
                    ..FakeShape::default()
                });
                let shared_data = fake_heap::cell_of(FakeSharedData {
                    executable: fake_heap::compressed(address(callee.executable)),
                    asm_call_metadata: formal_parameter_count | flags,
                    ..FakeSharedData::default()
                });
                let function = fake_heap::cell_of(fake_ecmascript_function());
                function.object.shape = fake_heap::compressed(address(shape));
                function.object.flags = FLAG_IS_ECMASCRIPT_FUNCTION;
                function.shared_data = fake_heap::compressed(address(shared_data));
                Self {
                    callee,
                    function,
                    shape,
                    realm,
                    shared_data,
                }
            }

            fn value(&self) -> u64 {
                object_value(address(self.function))
            }
        }

        fn dynamic_runtime(runtime: &mut crate::snapshot::RuntimeInfo, callee: &DynamicCallee) {
            fake_heap::use_in(runtime);
            runtime.dynamic_calls = crate::snapshot::DynamicCallLayout {
                object_flag_is_ecmascript_function: FLAG_IS_ECMASCRIPT_FUNCTION,
                ecmascript_function_shared_data: offset_of!(FakeFunction, shared_data) as u32,
                shared_data_executable: offset_of!(FakeSharedData, executable) as u32,
                shared_data_asm_call_metadata: offset_of!(FakeSharedData, asm_call_metadata) as u32,
                metadata_can_inline_call: CAN_INLINE_CALL,
                metadata_function_environment_needed: NEEDS_ENVIRONMENT,
                metadata_uses_this: USES_THIS,
                metadata_strict: STRICT,
                executable_registers_and_locals_and_constants_count: offset_of!(
                    FakeExecutable,
                    registers_and_locals_and_constants_count
                ) as u32,
                shape_realm: offset_of!(FakeShape, realm) as u32,
                ..crate::snapshot::DynamicCallLayout::default()
            };
            callee.callee.use_entry_table(runtime);
            install_call_stub(runtime);
        }

        /// Generates the call stub for the runtime and makes JIT code use it.
        /// The stub's code lives for the rest of the test process.
        fn install_call_stub(runtime: &mut crate::snapshot::RuntimeInfo) {
            let code = crate::codegen::generate_call_stub::<crate::asm::MacroAssembler>(runtime)
                .expect("the call stub can be generated")
                .expect("the runtime has a call stub");
            let code = Box::leak(Box::new(crate::asm::executable_code::ExecutableCode::new(&code)));
            runtime.dynamic_calls.call_stub = code.address();
        }

        /// Runs `caller()` with dynamic calls, for a site whose single callee
        /// was `Function.prototype.call` if `through_call`.
        fn run_dynamic(callee: &mut DynamicCallee, arguments: &[u64], through_call: bool) -> (JitResult, Machine) {
            let (snapshot, compiled) = compile_program_with(&caller(), caller_layout(), &[], |snapshot| {
                dynamic_runtime(&mut snapshot.runtime, &callee);
                snapshot.executables[0].feedback.call = snapshot.add(&[CallFeedbackSnapshot {
                    target: Some(CellId::from_address(call_function_cell())),
                    flags: if through_call { 0 } else { 1 },
                    target_intrinsic: through_call.then_some(crate::snapshot::Intrinsic::FunctionPrototypeCall),
                    ..CallFeedbackSnapshot::default()
                }]);
            });
            run_dynamic_code(callee, arguments, &snapshot, &compiled)
        }

        fn run_dynamic_code(
            callee: &mut DynamicCallee,
            arguments: &[u64],
            snapshot: &Snapshot,
            compiled: &CompiledCode,
        ) -> (JitResult, Machine) {
            let mut machine = Machine::new(caller_layout(), arguments);
            machine.vm.use_interpreter_stack(&mut callee.callee.interpreter_stack);
            machine.vm.current_realm = callee.realm;
            machine.state.borrow_mut().direct.callee_result = Some((value::int32(99), RETURNED));
            machine.state.borrow_mut().direct.finish_result = value::int32(6);
            let result = machine.run(snapshot, compiled);
            (result, machine)
        }

        #[test]
        fn dynamic_calls_build_the_callee_frame_from_the_function() {
            let mut callee = DynamicCallee::new(4, CAN_INLINE_CALL | STRICT);
            let arguments = [callee.value(), value::int32(7), value::NULL];
            let (result, machine) = run_dynamic(&mut callee, &arguments, false);
            assert_eq!(result, returned(value::int32(99)));
            let program = caller();
            let state = machine.state.borrow();
            assert_eq!(state.generic_calls, 0);
            let frame = &state.direct.callee_frames[0];
            assert_eq!(frame.function, address(&*callee.function), "function");
            assert_eq!(
                frame.lexical_environment,
                fake_heap::decompressed(FUNCTION_ENVIRONMENT),
                "lexical environment"
            );
            assert_eq!(frame.frame_id, 0, "no frame id yet");
            assert_eq!(frame.this_value, value::EMPTY, "no this value");
            assert_eq!(frame.executable, address(callee.callee.executable));
            assert_eq!(frame.caller_frame, machine.frame.address());
            assert_eq!(frame.passed_argument_count, 2, "passed argument count");
            assert_eq!(frame.caller_return_pc, program.offsets[2], "return pc");
            assert_eq!(frame.caller_dst_raw, r(5).raw());
            assert_eq!(frame.slot_count, 9 + 4, "slot count");
            assert_eq!(frame.argument_count, 4, "argument count");
            assert_eq!(
                (frame.frame_initialized, frame.returns_to_native_caller),
                (0, 1),
                "not initialized, returns to a native caller"
            );
            let slots = frame.slots();
            assert_eq!(slots[..5], [value::EMPTY; 5]);
            assert_eq!(
                slots[9..13],
                [value::int32(7), value::int32(10), value::UNDEFINED, value::UNDEFINED]
            );
            assert_eq!(machine.slot(r(5)), value::int32(99));
            assert_eq!(machine.vm.running_frame, machine.frame.address());
            assert_eq!(
                machine.vm.interpreter_stack_top,
                callee.callee.interpreter_stack.as_ptr() as u64
            );
            let _ = (&callee.shape, &callee.shared_data);
        }

        #[test]
        fn dynamic_calls_bind_this_like_the_interpreter() {
            let object = object_value(0x7000);
            for (flags, this_value, expected) in [
                (STRICT | USES_THIS, value::int32(3), Some(value::int32(3))),
                (STRICT | USES_THIS, value::UNDEFINED, Some(value::UNDEFINED)),
                (USES_THIS, object, Some(object)),
                (USES_THIS, value::UNDEFINED, None),
                (USES_THIS, value::int32(3), None),
                (0, value::int32(3), Some(value::EMPTY)),
            ] {
                let mut callee = DynamicCallee::new(1, CAN_INLINE_CALL | flags);
                let arguments = [callee.value(), value::int32(7), this_value];
                let (_, machine) = run_dynamic(&mut callee, &arguments, false);
                let state = machine.state.borrow();
                match expected {
                    Some(expected) => {
                        let frame = &state.direct.callee_frames[0];
                        assert_eq!(frame.this_value, expected);
                        assert_eq!(frame.slots()[crate::bytecode::THIS_VALUE_REGISTER as usize], expected);
                    }
                    None => assert_eq!(state.generic_calls, 1),
                }
            }
        }

        #[test]
        fn other_callees_take_the_generic_path() {
            for (flags, function_flags) in [
                (CAN_INLINE_CALL | STRICT, 0),
                (STRICT, FLAG_IS_ECMASCRIPT_FUNCTION),
                (CAN_INLINE_CALL | NEEDS_ENVIRONMENT, FLAG_IS_ECMASCRIPT_FUNCTION),
            ] {
                let mut callee = DynamicCallee::new(1, flags);
                callee.function.object.flags = function_flags;
                let arguments = [callee.value(), value::int32(7), value::NULL];
                let (result, machine) = run_dynamic(&mut callee, &arguments, false);
                let state = machine.state.borrow();
                assert_eq!((state.generic_calls, state.direct.callee_frames.len()), (1, 0));
                assert_ne!(result, returned(value::int32(99)));
            }
            let mut callee = DynamicCallee::new(1, CAN_INLINE_CALL);
            let (_, machine) = run_dynamic(&mut callee, &[value::int32(1), value::int32(7), value::NULL], false);
            assert_eq!(machine.state.borrow().generic_calls, 1);
        }

        #[test]
        fn dynamic_callees_without_jit_code_are_finished_by_the_runtime() {
            let mut callee = DynamicCallee::new(1, CAN_INLINE_CALL);
            callee.callee.set_entry(not_compiled_call_entry as *const () as u64);
            let arguments = [callee.value(), value::int32(7), value::NULL];
            let (result, machine) = run_dynamic(&mut callee, &arguments, false);
            assert_eq!(result, returned(value::int32(6)));
            assert_eq!(machine.state.borrow().direct.finishes, [RESUME]);
        }

        #[test]
        fn dynamic_callees_enter_slot_zero_through_slots_they_do_not_own() {
            // Slot 2 has compiled code, but it belongs to another executable:
            // the call enters slot 0, which has the interpreter run the frame.
            let mut callee = DynamicCallee::new(1, CAN_INLINE_CALL);
            let table = &mut callee.callee.entry_table;
            table.entries[0] = not_compiled_call_entry as *const () as u64;
            table.entries[2] = callee_entry as *const () as u64;
            table.owners[2] = 0xbad0;
            callee.callee.executable.jit_entry_slot = 2;
            let arguments = [callee.value(), value::int32(7), value::NULL];
            let (result, machine) = run_dynamic(&mut callee, &arguments, false);
            assert_eq!(result, returned(value::int32(6)));
            let state = machine.state.borrow();
            assert_eq!(state.direct.finishes, [RESUME]);
            assert!(state.direct.callee_frames.is_empty());
        }

        /// A fake `libjs_jit_prepare_call_environment`.
        extern "sysv64" fn prepare_call_environment(vm: *mut FakeVm, function: u64, this_argument: u64) -> JitResult {
            let mut state = test_state(vm).borrow_mut();
            state.direct.prepared.push((function, this_argument));
            let (value, status) = state.direct.prepared_environment;
            JitResult { value, status }
        }

        #[test]
        fn callees_that_need_an_environment_get_it_from_the_runtime() {
            const ENVIRONMENT: u64 = 0xe9e9_0000;
            for (prepared, expected) in [((ENVIRONMENT, value::int32(5)), true), ((0, 0), false)] {
                let mut callee = DynamicCallee::new(1, CAN_INLINE_CALL | NEEDS_ENVIRONMENT | USES_THIS);
                let arguments = [callee.value(), value::int32(7), value::NULL];
                let (snapshot, compiled) = compile_program_with(&caller(), caller_layout(), &[], |snapshot| {
                    dynamic_runtime(&mut snapshot.runtime, &callee);
                    snapshot.runtime.dynamic_calls.prepare_call_environment =
                        prepare_call_environment as *const () as u64;
                    install_call_stub(&mut snapshot.runtime);
                    snapshot.executables[0].feedback.call = snapshot.add(&[CallFeedbackSnapshot {
                        target: Some(CellId::from_address(call_function_cell())),
                        flags: 1,
                        ..CallFeedbackSnapshot::default()
                    }]);
                });
                let mut machine = Machine::new(caller_layout(), &arguments);
                machine.vm.use_interpreter_stack(&mut callee.callee.interpreter_stack);
                machine.vm.current_realm = callee.realm;
                {
                    let mut state = machine.state.borrow_mut();
                    state.direct.callee_result = Some((value::int32(99), RETURNED));
                    state.direct.prepared_environment = prepared;
                }
                let result = machine.run(&snapshot, &compiled);
                let state = machine.state.borrow();
                assert_eq!(state.direct.prepared, [(address(&*callee.function), value::NULL)]);
                if expected {
                    assert_eq!(result, returned(value::int32(99)));
                    let frame = &state.direct.callee_frames[0];
                    assert_eq!(
                        (frame.lexical_environment, frame.variable_environment),
                        (ENVIRONMENT, ENVIRONMENT),
                        "environments"
                    );
                    assert_eq!(frame.this_value, value::int32(5), "this");
                    assert_eq!(
                        frame.slots()[crate::bytecode::THIS_VALUE_REGISTER as usize],
                        value::int32(5)
                    );
                    assert_eq!(state.generic_calls, 0);
                } else {
                    assert_eq!((state.generic_calls, state.direct.callee_frames.len()), (1, 0));
                }
                assert_eq!(
                    machine.vm.interpreter_stack_top,
                    callee.callee.interpreter_stack.as_ptr() as u64
                );
            }
        }

        #[test]
        fn callees_with_a_call_environment_template_get_it_inline() {
            /// A fake `FunctionEnvironment`, whose function object is a compressed pointer.
            #[derive(Clone, Copy, Default)]
            #[repr(C)]
            struct FakeFunctionEnvironment {
                declarative: FakeEnvironment,
                function_object: u32,
                this_value: u64,
            }
            /// A fake call environment template: how calls make their
            /// environment, and the words it starts as.
            #[derive(Clone, Copy)]
            #[repr(C)]
            struct FakeEnvironmentTemplate {
                size_class: u64,
                cell_size: u64,
                binding_values_offset: u32,
                initial_values: u32,
                binds_this: u64,
                has_function_fields: u64,
                words: FakeFunctionEnvironment,
            }
            const ENVIRONMENT_SIZE: usize = size_of::<FakeFunctionEnvironment>();
            struct Case {
                strict: bool,
                binds_this: bool,
                this_value: u64,
                template: bool,
                free_cell: bool,
                inline: bool,
                function_fields: bool,
            }
            let run = |case: Case| {
                let flags = CAN_INLINE_CALL | NEEDS_ENVIRONMENT | USES_THIS | if case.strict { STRICT } else { 0 };
                let mut callee = DynamicCallee::new(1, flags);
                let mut heap = FakeHeap::new(10_000);
                let block = FakeBlock::new(8, 0x5a5a);
                let start = block.cell().as_ptr() as u64;
                let mut free_list = FakeFreeList {
                    cursor: start,
                    end: if case.free_cell { start + 64 } else { start },
                    stride: 64,
                };
                // The free lists of size classes 0 to 3: the template's size
                // class 6 masks to 2.
                let free_lists = vec![0, 0, &raw mut free_list as u64, 0];
                let template = fake_heap::cell_of(FakeEnvironmentTemplate {
                    size_class: 6,
                    cell_size: 64,
                    binding_values_offset: if case.inline { ENVIRONMENT_SIZE as u32 } else { 0 },
                    // Empty, undefined, end.
                    initial_values: if case.inline { 0b110 } else { 0 },
                    binds_this: u64::from(case.binds_this),
                    has_function_fields: u64::from(case.function_fields),
                    words: FakeFunctionEnvironment {
                        declarative: FakeEnvironment {
                            class: 0x1000,
                            serial: 0x1001,
                            ..FakeEnvironment::default()
                        },
                        ..FakeFunctionEnvironment::default()
                    },
                });
                if case.template {
                    callee.shared_data.call_environment_template = fake_heap::compressed(address(template));
                }
                // NB: Bits in the other half of the word, which the stub ignores.
                callee.shared_data.after_call_environment_template = 0xbad;
                let arguments = [callee.value(), value::int32(7), case.this_value];
                let (snapshot, compiled) = compile_program_with(&caller(), caller_layout(), &[], |snapshot| {
                    dynamic_runtime(&mut snapshot.runtime, &callee);
                    let layout = &mut snapshot.runtime.dynamic_calls;
                    layout.prepare_call_environment = prepare_call_environment as *const () as u64;
                    layout.shared_data_call_environment_template =
                        offset_of!(FakeSharedData, call_environment_template) as u32;
                    layout.function_environment_free_lists = free_lists.as_ptr() as u64;
                    layout.function_environment_size_class_mask = 3;
                    layout.call_environment_template_size_class =
                        offset_of!(FakeEnvironmentTemplate, size_class) as u32;
                    layout.call_environment_template_cell_size = offset_of!(FakeEnvironmentTemplate, cell_size) as u32;
                    layout.call_environment_template_binding_values_offset =
                        offset_of!(FakeEnvironmentTemplate, binding_values_offset) as u32;
                    layout.call_environment_template_initial_values =
                        offset_of!(FakeEnvironmentTemplate, initial_values) as u32;
                    layout.call_environment_template_binds_this =
                        offset_of!(FakeEnvironmentTemplate, binds_this) as u32;
                    layout.call_environment_template_has_function_fields =
                        offset_of!(FakeEnvironmentTemplate, has_function_fields) as u32;
                    layout.call_environment_template_words = offset_of!(FakeEnvironmentTemplate, words) as u32;
                    layout.declarative_environment_words = (size_of::<FakeEnvironment>() / 8) as u32;
                    layout.function_environment_words = (ENVIRONMENT_SIZE / 8) as u32;
                    layout.function_environment_binding_values = offset_of!(FakeEnvironment, binding_values) as u32;
                    layout.function_environment_outer = offset_of!(FakeEnvironment, outer) as u32;
                    layout.function_environment_function_object =
                        offset_of!(FakeFunctionEnvironment, function_object) as u32;
                    layout.function_environment_this_value = offset_of!(FakeFunctionEnvironment, this_value) as u32;
                    use_heap(&mut snapshot.runtime, &mut heap);
                    install_call_stub(&mut snapshot.runtime);
                    snapshot.executables[0].feedback.call = snapshot.add(&[CallFeedbackSnapshot {
                        target: Some(CellId::from_address(call_function_cell())),
                        flags: 1,
                        ..CallFeedbackSnapshot::default()
                    }]);
                });
                let mut machine = Machine::new(caller_layout(), &arguments);
                machine.vm.use_interpreter_stack(&mut callee.callee.interpreter_stack);
                machine.vm.current_realm = callee.realm;
                {
                    let mut state = machine.state.borrow_mut();
                    state.direct.callee_result = Some((value::int32(99), RETURNED));
                    state.direct.prepared_environment = (0xe9e9_0000, value::int32(5));
                }
                let result = machine.run(&snapshot, &compiled);
                assert_eq!(result, returned(value::int32(99)));
                let state = machine.state.borrow();
                let frame = state.direct.callee_frames[0].clone();
                let from_runtime = !state.direct.prepared.is_empty();
                (callee, frame, from_runtime, heap, block)
            };

            let inline = |strict, binds_this, this_value, inline| Case {
                strict,
                binds_this,
                this_value,
                template: true,
                free_cell: true,
                inline,
                function_fields: true,
            };
            for (case, this) in [
                (inline(true, true, value::int32(3), true), value::int32(3)),
                (inline(true, false, value::int32(3), false), value::EMPTY),
            ] {
                let binds_this = case.binds_this;
                let in_cell = case.inline;
                let (callee, frame, from_runtime, heap, block) = run(case);
                assert!(!from_runtime);
                let function = fake_heap::compressed(address(callee.function));
                let cell = block.cell();
                let address = cell.as_ptr() as u64;
                assert_eq!(
                    (frame.lexical_environment, frame.variable_environment),
                    (address, address),
                    "environments"
                );
                assert_eq!(frame.this_value, this, "this");
                let environment: FakeFunctionEnvironment = block.read();
                let declarative = environment.declarative;
                assert_eq!((declarative.class, declarative.serial), (0x1000, 0x1001));
                let values = if in_cell { address + ENVIRONMENT_SIZE as u64 } else { 0 };
                assert_eq!(declarative.binding_values, values);
                if in_cell {
                    assert_eq!(&cell[ENVIRONMENT_SIZE / 8..], &[value::EMPTY, value::UNDEFINED]);
                }
                assert_eq!(
                    declarative.outer, FUNCTION_ENVIRONMENT as u32,
                    "compressed outer environment"
                );
                assert_eq!(environment.function_object, function, "compressed function object");
                assert_eq!(environment.this_value, if binds_this { value::int32(3) } else { 0 });
                assert_eq!(heap, FakeHeap::new(10_000).after_allocating(64));
            }

            // Without the fields of a function environment, `this` only goes in
            // the frame, and the cell's words after the declarative ones stay.
            let (_, frame, from_runtime, _, block) = run(Case {
                function_fields: false,
                ..inline(true, true, value::int32(3), true)
            });
            assert!(!from_runtime);
            let cell = block.cell();
            let address = cell.as_ptr() as u64;
            assert_eq!(
                (frame.lexical_environment, frame.variable_environment),
                (address, address),
                "environments"
            );
            assert_eq!(frame.this_value, value::int32(3), "this");
            let declarative: FakeEnvironment = block.read();
            assert_eq!((declarative.class, declarative.serial), (0x1000, 0x1001));
            assert_eq!(
                declarative.outer, FUNCTION_ENVIRONMENT as u32,
                "compressed outer environment"
            );
            let function_fields = size_of::<FakeEnvironment>() / 8..ENVIRONMENT_SIZE / 8;
            assert_eq!(&cell[function_fields], &[0x5a5a, 0x5a5a]);

            // Sloppy callees binding primitives, callees without a template and
            // empty free lists get their environment from the runtime.
            for case in [
                inline(false, true, value::int32(3), true),
                Case {
                    template: false,
                    ..inline(true, true, value::int32(3), true)
                },
                Case {
                    free_cell: false,
                    ..inline(true, true, value::int32(3), true)
                },
            ] {
                let (_, frame, from_runtime, heap, _) = run(case);
                assert!(from_runtime);
                assert_eq!(
                    (frame.lexical_environment, frame.this_value),
                    (0xe9e9_0000, value::int32(5))
                );
                assert_eq!(heap.allocated_bytes, 100);
            }
        }

        #[test]
        fn apply_copies_packed_arguments_within_capacity() {
            let caller = assemble(|_| {
                vec![
                    Instruction::Enter,
                    call(r(5), argument(0), argument(2), vec![c(1), argument(1)]),
                    Instruction::Return { value: r(5) },
                ]
            });
            let mut callee = DynamicCallee::new(1, CAN_INLINE_CALL | STRICT | USES_THIS);
            let apply = fake_heap::cell(&[0]).as_ptr() as u64;
            let (snapshot, compiled) = compile_program_with(&caller, caller_layout(), &[], |snapshot| {
                dynamic_runtime(&mut snapshot.runtime, &callee);
                snapshot.executables[0].feedback.call = snapshot.add(&[CallFeedbackSnapshot {
                    target: Some(CellId::from_address(apply)),
                    target_intrinsic: Some(crate::snapshot::Intrinsic::FunctionPrototypeApply),
                    ..CallFeedbackSnapshot::default()
                }]);
            });
            let elements = [2, value::int32(11), value::int32(12)];
            let array = fake_heap::cell_of(FakeObject {
                flags: FLAG_HAS_MAGICAL_LENGTH,
                indexed_elements: elements[1..].as_ptr() as u64,
                indexed_storage_kind: PACKED,
                indexed_array_like_size: 2,
                ..FakeObject::default()
            });
            let arguments = [
                fake_heap::object_value(apply),
                fake_heap::object_value(address(array)),
                callee.value(),
            ];
            let (result, machine) = run_dynamic_code(&mut callee, &arguments, &snapshot, &compiled);
            assert_eq!(result, returned(value::int32(99)));
            let state = machine.state.borrow();
            let frame = &state.direct.callee_frames[0];
            assert_eq!(frame.this_value, value::int32(10));
            assert_eq!(frame.passed_argument_count, 2);
            assert_eq!(frame.slots()[9..11], elements[1..]);

            // A length beyond the buffer must take the generic path before copying.
            array.indexed_array_like_size = 3;
            let (_, machine) = run_dynamic_code(&mut callee, &arguments, &snapshot, &compiled);
            assert_eq!(machine.state.borrow().generic_calls, 1);
        }

        #[test]
        fn calls_through_function_prototype_call_call_the_this_value() {
            // `callee.call(a2, a1, 10)` with Function.prototype.call in a0 and
            // the called function in a2: it gets a1 as its `this` and 10.
            let mut callee = DynamicCallee::new(2, CAN_INLINE_CALL | STRICT | USES_THIS);
            let call_function = fake_heap::object_value(call_function_cell());
            let arguments = [call_function, value::int32(7), callee.value()];
            let (result, machine) = run_dynamic(&mut callee, &arguments, true);
            assert_eq!(result, returned(value::int32(99)));
            let state = machine.state.borrow();
            let frame = &state.direct.callee_frames[0];
            assert_eq!(frame.this_value, value::int32(7), "this");
            assert_eq!(frame.passed_argument_count, 1, "passed argument count");
            assert_eq!(frame.slots()[9..11], [value::int32(10), value::UNDEFINED]);

            // Other callees at such a site take the generic path.
            let mut callee = DynamicCallee::new(2, CAN_INLINE_CALL | STRICT);
            let arguments = [callee.value(), value::int32(7), callee.value()];
            let (_, machine) = run_dynamic(&mut callee, &arguments, true);
            assert_eq!(machine.state.borrow().generic_calls, 1);
        }

        /// A fake raw native function: returns the sum of its `this` value
        /// and its arguments (as int32s), and records its frame.
        extern "sysv64" fn fake_native(vm: *mut FakeVm) -> JitResult {
            // SAFETY: The running frame is the native frame on the fake
            // interpreter stack.
            unsafe {
                let frame = FakeFrame::copy_of((*vm).running_frame as *const FakeFrameHeader);
                let mut sum = int(frame.this_value);
                for argument in frame.slots() {
                    sum = sum.wrapping_add(int(*argument));
                }
                test_state(vm).borrow_mut().direct.callee_frames.push(frame);
                JitResult {
                    value: value::int32(sum),
                    status: 0,
                }
            }
        }

        /// `fake_native()` as a raw native function that gives its result through a pointer, by the C calling
        /// convention of the host.
        extern "C" fn fake_native_through_pointer(result: *mut JitResult, vm: *mut FakeVm) {
            // SAFETY: The caller passes room for the result.
            unsafe { result.write(fake_native(vm)) };
        }

        #[test]
        fn dynamic_calls_call_raw_native_functions_in_their_frame() {
            use crate::snapshot::RawNativeResult;

            let cases = [false, true].into_iter().flat_map(|through_call| {
                [
                    (
                        through_call,
                        RawNativeResult::Registers,
                        fake_native as *const () as u64,
                    ),
                    (
                        through_call,
                        RawNativeResult::Memory,
                        fake_native_through_pointer as *const () as u64,
                    ),
                ]
            });
            for (through_call, raw_native_result, native_entry) in cases {
                let mut callee = DynamicCallee::new(0, 0);
                let realm = fake_heap::cell(&[0]).as_ptr() as u64;
                let shape = fake_heap::cell_of(FakeShape {
                    realm: fake_heap::compressed(realm),
                    ..FakeShape::default()
                });
                // Native function index 1, with a bit above the table's index mask that the call stub drops.
                let native = fake_heap::cell_of(FakeNativeFunction {
                    object: FakeObject {
                        shape: fake_heap::compressed(address(shape)),
                        flags: FLAG_IS_RAW_NATIVE_FUNCTION,
                        ..FakeObject::default()
                    },
                    native_function_index: 0x1_0001,
                    ..FakeNativeFunction::default()
                });
                #[derive(Clone, Copy, Default)]
                #[repr(C, align(16))]
                struct NativeFunctionTableEntry {
                    function: u64,
                }
                let table = [
                    NativeFunctionTableEntry::default(),
                    NativeFunctionTableEntry { function: native_entry },
                ];
                let native_value = object_value(address(native));
                let call_function = fake_heap::object_value(call_function_cell());
                // `a0.call(a2, a1, 10)`: with Function.prototype.call in a0,
                // the native function gets this = a1 and 10.
                let arguments = if through_call {
                    [call_function, value::int32(7), native_value]
                } else {
                    [native_value, value::int32(7), value::int32(1)]
                };
                let (snapshot, compiled) = compile_program_with(&caller(), caller_layout(), &[], |snapshot| {
                    dynamic_runtime(&mut snapshot.runtime, &callee);
                    snapshot.runtime.raw_native_exception = 1;
                    snapshot.runtime.raw_native_result = raw_native_result;
                    let layout = &mut snapshot.runtime.dynamic_calls;
                    layout.object_flag_is_raw_native_function = FLAG_IS_RAW_NATIVE_FUNCTION;
                    layout.raw_native_function_index = offset_of!(FakeNativeFunction, native_function_index) as u32;
                    layout.vm_native_function_table = offset_of!(FakeVm, native_function_table) as u32;
                    layout.native_function_table_index_mask = 0xFFFF;
                    layout.native_function_table_entry_size = size_of::<NativeFunctionTableEntry>() as u32;
                    layout.native_function_table_entry_function = offset_of!(NativeFunctionTableEntry, function) as u32;
                    install_call_stub(&mut snapshot.runtime);
                    snapshot.executables[0].feedback.call = snapshot.add(&[CallFeedbackSnapshot {
                        target: Some(CellId::from_address(call_function_cell())),
                        flags: if through_call { 0 } else { 1 },
                        target_intrinsic: through_call.then_some(crate::snapshot::Intrinsic::FunctionPrototypeCall),
                        ..CallFeedbackSnapshot::default()
                    }]);
                });
                let mut machine = Machine::new(caller_layout(), &arguments);
                machine.vm.use_interpreter_stack(&mut callee.callee.interpreter_stack);
                machine.vm.native_function_table = table.as_ptr() as u64;
                machine.vm.current_realm = realm;
                let result = machine.run(&snapshot, &compiled);
                // this + 10, plus a1 (7) when called directly with this = 1.
                assert_eq!(result, returned(value::int32(if through_call { 17 } else { 18 })));
                let state = machine.state.borrow();
                assert_eq!(state.generic_calls, 0);
                let frame = &state.direct.callee_frames[0];
                assert_eq!(frame.function, address(native), "function");
                assert_eq!(frame.executable, 0, "no executable");
                assert_eq!(machine.vm.running_frame, machine.frame.address());
                assert_eq!(
                    machine.vm.interpreter_stack_top,
                    callee.callee.interpreter_stack.as_ptr() as u64
                );
                let _ = &callee.shape;
            }
        }

        #[test]
        fn direct_calls_enter_compiled_callees() {
            // `function (a) { return a; }`, compiled for real.
            let callee_program = assemble(|_| vec![Instruction::Enter, Instruction::Return { value: a(0) }]);
            let callee_layout = test_layout();
            let (_, callee_code) = compile_program(&callee_program, callee_layout, &[]);
            let code = crate::asm::executable_code::ExecutableCode::new(&callee_code.code);
            let mut callee = Callee::new();
            // SAFETY: Compiled code implements the JIT entry ABI.
            let entry: extern "sysv64" fn(*mut FakeVm, *mut FakeFrameHeader) -> JitResult = unsafe { code.function() };
            callee.set_entry(entry as *const () as u64);
            let mut target = callee.target(true, false);
            target.function.formal_parameter_count = callee_layout.number_of_arguments;
            target.registers_and_locals_count = callee_layout.registers_and_locals_count;
            target.registers_and_locals_and_constants_count = callee_layout.arguments_base();
            let arguments = [callee.function_value(), value::int32(7), value::NULL];
            let (result, machine, _) = run_direct(&mut callee, target, &arguments, |_| {});
            assert_eq!(result, returned(value::int32(7)));
            assert_eq!(machine.vm.running_frame, machine.frame.address());
        }
    }
}

#[test]
fn aarch64_direct_calls_disassemble() {
    use crate::builder::tests::inlining::call;
    use crate::snapshot::CallFeedbackSnapshot;
    use crate::snapshot::CellId;
    use crate::snapshot::DirectCallTarget;
    use crate::snapshot::InlinedFunctionSnapshot;

    let caller = assemble(|_| {
        vec![
            Instruction::Enter,
            call(r(5), r(6), r(7), vec![c(1)]),
            Instruction::Return { value: r(5) },
        ]
    });
    let mut snapshot = crate::builder::tests::snapshot_for(&caller, test_layout());
    snapshot.runtime = runtime();
    let target = DirectCallTarget {
        function: InlinedFunctionSnapshot {
            super_base: None,
            has_own_new_target: true,
            function: CellId::from_address(0x5000),
            formal_parameter_count: 2,
            strict: false,
            uses_this: true,
            global_this: CellId::from_address(0x6000),
            realm: CellId::from_address(0x8000),
            shared_data: crate::snapshot::CellId::from_address(0x5d00),
        },
        executable: CellId::from_address(0x7000),
        entry: 0x7100,
        registers_and_locals_count: 7,
        registers_and_locals_and_constants_count: 9,
        function_fields: FunctionFrameFields::default(),
        environment: None,
        closures: false,
    };
    snapshot.executables[0].feedback.call = snapshot.add(&[CallFeedbackSnapshot {
        target: Some(target.function.function),
        direct_call: Some(target),
        ..CallFeedbackSnapshot::default()
    }]);
    let compiled =
        compile_for::<crate::asm::aarch64::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new())
            .unwrap();
    let text = crate::asm::disassembler::aarch64(&compiled.code[..compiled.data_offset as usize]).join("\n");
    // The callee's entry, the runtime's finish helper, and the generic path.
    assert!(text.matches("blr").count() >= 3, "{text}");
}

#[test]
fn aarch64_inlined_calls_disassemble() {
    use crate::builder::tests::inlining::call;
    use crate::builder::tests::inlining::function;
    use crate::builder::tests::inlining::snapshot_with_callee;

    let caller = assemble(|_| {
        vec![
            Instruction::Enter,
            call(r(5), a(0), c(0), vec![c(1)]),
            Instruction::Return { value: r(5) },
        ]
    });
    let callee = assemble(|_| {
        vec![
            Instruction::Enter,
            Instruction::Exp {
                arith_feedback: 0,
                dst: r(5),
                lhs: a(0),
                rhs: a(0),
            },
            Instruction::Return { value: r(5) },
        ]
    });
    let mut snapshot = snapshot_with_callee(&caller, &callee, function(true, false));
    snapshot.runtime = runtime();
    let compiled =
        compile_for::<crate::asm::aarch64::MacroAssembler>(&snapshot, &|_| true, &mut crate::scratch::Scratch::new())
            .unwrap();
    let text = crate::asm::disassembler::aarch64(&compiled.code[..compiled.data_offset as usize]).join("\n");
    // The slow path, the exit stub and the leave stub are the only calls:
    // the callee's frame is published and popped inline.
    assert_eq!(text.matches("blr").count(), 3, "{text}");
}

#[cfg(target_arch = "x86_64")]
mod lowerings;
