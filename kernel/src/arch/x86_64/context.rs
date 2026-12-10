//! Single-core x86_64 kernel-task context and timer-preemption bring-up.
//!
//! Interrupt entry saves every general-purpose register in the interrupt frame. The scheduler
//! stores one frame per task and returns the frame to restore from the common ISR epilogue.
//! FXSAVE preserves the x87/SSE baseline. AVX-family code is rejected until XSAVE is implemented.

#[cfg(any(
    target_feature = "avx",
    target_feature = "avx2",
    target_feature = "avx512f",
    target_feature = "amx-tile"
))]
compile_error!("x86_64 task switching requires XSAVE before AVX/AMX code can be enabled");

use core::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

use crate::mm::frame::{self, FrameError, FRAME_SIZE};
use crate::mm::paging::{ActivePageTable, PageFlags, PagingError};
use crate::sync::Spinlock;
use crate::task::{Scheduler, SchedulerError, TaskId, MAX_TASKS};

pub const FXSAVE_AREA_SIZE: usize = 512;
const DEFAULT_MXCSR: u32 = 0x1f80;
const WORKER_MXCSR: u32 = 0x3f80;
const SECOND_WORKER_MXCSR: u32 = 0x5f80;
pub const TASK_EXIT_VECTOR: u8 = 0xF1;

#[repr(C, align(16))]
pub(super) struct FxSaveArea {
    bytes: [u8; FXSAVE_AREA_SIZE],
}

impl FxSaveArea {
    const fn initial() -> Self {
        let mut bytes = [0; FXSAVE_AREA_SIZE];
        bytes[0] = 0x7f; // x87 control word 0x037f
        bytes[1] = 0x03;
        bytes[24] = 0x80; // MXCSR 0x1f80
        bytes[25] = 0x1f;
        Self { bytes }
    }
}

pub(super) static mut IRQ_FPU_SCRATCH: FxSaveArea = FxSaveArea::initial();
pub(super) static mut NMI_FPU_SCRATCH: FxSaveArea = FxSaveArea::initial();
pub(super) static IRQ_FPU_RESTORE: AtomicUsize = AtomicUsize::new(0);

const TASK_STACK_SIZE: usize = 16 * 1024;
const TASK_STACK_PAGES: usize = TASK_STACK_SIZE / FRAME_SIZE as usize;
const TASK_STACK_GUARD_PAGES: u64 = 1;
const TASK_STACK_SLOT_PAGES: u64 = TASK_STACK_PAGES as u64 + TASK_STACK_GUARD_PAGES;
// Reserved in the canonical kernel half, which is shared into every process address space.
const TASK_STACK_POOL_BASE: u64 = 0xffff_9000_0000_0000;

#[derive(Clone, Copy)]
struct TaskStack {
    base: u64,
    frames: [u64; TASK_STACK_PAGES],
}

impl TaskStack {
    const EMPTY: Self = Self {
        base: 0,
        frames: [0; TASK_STACK_PAGES],
    };
}

struct TaskContext {
    task_id: u64,
    interrupt_frame: usize,
    fpu: FxSaveArea,
    stack: TaskStack,
    reserved: bool,
}

impl TaskContext {
    const fn empty() -> Self {
        Self {
            task_id: 0,
            interrupt_frame: 0,
            fpu: FxSaveArea::initial(),
            stack: TaskStack::EMPTY,
            reserved: false,
        }
    }
}

#[derive(Clone, Copy)]
struct ContextMap {
    task_id: u64,
    context_index: u8,
}

impl ContextMap {
    const EMPTY: Self = Self {
        task_id: 0,
        context_index: 0,
    };
}

static mut TASK_CONTEXTS: [TaskContext; MAX_TASKS] = [const { TaskContext::empty() }; MAX_TASKS];
static mut CONTEXT_MAP: [ContextMap; MAX_TASKS] = [ContextMap::EMPTY; MAX_TASKS];
static mut CONTEXT_MAP_LEN: usize = 0;

static PREEMPTIVE_SCHEDULER: Spinlock<Scheduler> = Spinlock::new(Scheduler::new(5));
static PREEMPTIVE_ACTIVE: AtomicBool = AtomicBool::new(false);
static PREEMPTIVE_SWITCHES: AtomicU64 = AtomicU64::new(0);
static TASK_STACK_PHYS_OFFSET: AtomicU64 = AtomicU64::new(u64::MAX);
static SWITCH_CYCLE_MIN: AtomicU64 = AtomicU64::new(u64::MAX);
static SWITCH_CYCLE_MAX: AtomicU64 = AtomicU64::new(0);
static SWITCH_CYCLE_TOTAL: AtomicU64 = AtomicU64::new(0);
static SWITCH_CYCLE_SAMPLES: AtomicU64 = AtomicU64::new(0);
static WORKER_FPU_VALIDATED: [AtomicBool; 2] = [AtomicBool::new(false), AtomicBool::new(false)];
static FIRST_WORKER_TASK: AtomicU64 = AtomicU64::new(0);
static EXITED_TEST_TASK: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TaskSpawnError {
    Scheduler(SchedulerError),
    Paging(PagingError),
    Frame(FrameError),
    NoContextSlot,
    InvalidStack,
    OutOfMemory,
    MissingContext,
}

fn stack_base_for_context(index: usize) -> Result<u64, TaskSpawnError> {
    let slot_offset = (index as u64)
        .checked_mul(TASK_STACK_SLOT_PAGES * FRAME_SIZE)
        .ok_or(TaskSpawnError::InvalidStack)?;
    TASK_STACK_POOL_BASE
        .checked_add(slot_offset)
        .and_then(|guard| guard.checked_add(TASK_STACK_GUARD_PAGES * FRAME_SIZE))
        .ok_or(TaskSpawnError::InvalidStack)
}

fn free_stack_frames(frames: &[u64; TASK_STACK_PAGES]) {
    for physical in frames.iter().copied() {
        if physical != 0 {
            if let Err(error) = frame::free_frame(physical) {
                crate::kerror!(
                    "Could not return task stack frame {:#x}: {:?}",
                    physical,
                    error
                );
                crate::arch::halt_forever();
            }
        }
    }
}

fn rollback_task_stack_mapping(
    active: &mut ActivePageTable,
    base: u64,
    frames: &[u64; TASK_STACK_PAGES],
) {
    for index in 0..TASK_STACK_PAGES {
        let _ = active.unmap_4k(base + index as u64 * FRAME_SIZE);
    }
    free_stack_frames(frames);
}

fn allocate_task_stack(index: usize, phys_offset: u64) -> Result<TaskStack, TaskSpawnError> {
    let base = stack_base_for_context(index)?;
    let guard = base - FRAME_SIZE;
    // SAFETY: this is the bootloader-provided writable physical-memory map.
    let mut active = unsafe { ActivePageTable::current(phys_offset) };
    // Confirm the guard and stack pages are all absent before reserving this fixed slot.
    for page in 0..TASK_STACK_SLOT_PAGES {
        let address = guard + page * FRAME_SIZE;
        match active.translate(address).map_err(TaskSpawnError::Paging)? {
            None => {}
            Some(_) => return Err(TaskSpawnError::InvalidStack),
        }
    }

    let mut frames = [0u64; TASK_STACK_PAGES];
    for frame_slot in &mut frames {
        let Some(physical) = frame::alloc_frame() else {
            free_stack_frames(&frames);
            return Err(TaskSpawnError::OutOfMemory);
        };
        *frame_slot = physical;
        let Some(virtual_address) = phys_offset.checked_add(physical) else {
            free_stack_frames(&frames);
            return Err(TaskSpawnError::Paging(PagingError::AddressOverflow));
        };
        // SAFETY: the allocated frame is reachable through the bootloader physical map.
        unsafe {
            core::ptr::write_bytes(virtual_address as *mut u8, 0, FRAME_SIZE as usize);
        }
    }

    if let Err(error) = active.map_4k_range(base, &frames, PageFlags::KERNEL_DATA) {
        free_stack_frames(&frames);
        return Err(TaskSpawnError::Paging(error));
    }

    // Verify the central invariant after mapping: the guard is absent and every usable
    // page resolves to the exact frame owned by this context slot.
    match active.translate(guard) {
        Ok(None) => {}
        Ok(Some(_)) => {
            rollback_task_stack_mapping(&mut active, base, &frames);
            return Err(TaskSpawnError::Paging(PagingError::AlreadyMapped));
        }
        Err(error) => {
            rollback_task_stack_mapping(&mut active, base, &frames);
            return Err(TaskSpawnError::Paging(error));
        }
    }
    for (index, expected) in frames.iter().copied().enumerate() {
        let address = base + index as u64 * FRAME_SIZE;
        match active.translate(address) {
            Ok(Some(mapped)) if mapped & !(FRAME_SIZE - 1) == expected => {}
            Ok(_) => {
                rollback_task_stack_mapping(&mut active, base, &frames);
                return Err(TaskSpawnError::Paging(PagingError::InvalidPageTable));
            }
            Err(error) => {
                rollback_task_stack_mapping(&mut active, base, &frames);
                return Err(TaskSpawnError::Paging(error));
            }
        }
    }
    Ok(TaskStack { base, frames })
}

fn release_task_stack(stack: TaskStack, phys_offset: u64) -> Result<(), TaskSpawnError> {
    if stack.base == 0 {
        return Ok(());
    }
    // SAFETY: the task is already off this stack and phys_offset remains the bootloader map.
    let mut active = unsafe { ActivePageTable::current(phys_offset) };
    for (index, expected) in stack.frames.iter().copied().enumerate() {
        let address = stack.base + index as u64 * FRAME_SIZE;
        match active.translate(address).map_err(TaskSpawnError::Paging)? {
            Some(mapped) if mapped & !(FRAME_SIZE - 1) == expected => {}
            _ => return Err(TaskSpawnError::Paging(PagingError::InvalidPageTable)),
        }
    }

    // Scrub through the contiguous virtual stack while every page is still mapped.
    unsafe {
        core::ptr::write_bytes(stack.base as *mut u8, 0, TASK_STACK_SIZE);
    }
    for (index, expected) in stack.frames.iter().copied().enumerate() {
        let address = stack.base + index as u64 * FRAME_SIZE;
        let unmapped = active.unmap_4k(address).map_err(TaskSpawnError::Paging)?;
        if unmapped != expected {
            return Err(TaskSpawnError::Paging(PagingError::InvalidPageTable));
        }
    }
    for physical in stack.frames.iter().copied() {
        frame::free_frame(physical).map_err(TaskSpawnError::Frame)?;
    }
    Ok(())
}

/// Selects the non-NMI restore area before Rust handlers run.
///
/// NMIs save and restore through their dedicated assembly path. They must never overwrite
/// IRQ_FPU_RESTORE: an NMI can interrupt a timer switch after it has selected the next task.
pub(super) fn select_fpu_scratch(vector: usize) {
    if vector != 2 {
        IRQ_FPU_RESTORE.store(
            core::ptr::addr_of_mut!(IRQ_FPU_SCRATCH) as usize,
            Ordering::Relaxed,
        );
    }
}

fn context_map_index(task_id: u64, map_len: usize) -> Option<usize> {
    let map = core::ptr::addr_of!(CONTEXT_MAP).cast::<ContextMap>();
    // IDs are strictly increasing and never reused. Spawn appends, and the cold reaper shifts
    // later entries down, so binary search is valid for every published map snapshot.
    let mut low = 0usize;
    let mut high = map_len;
    while low < high {
        let middle = low + (high - low) / 2;
        // SAFETY: map_len is bounded by MAX_TASKS and middle is inside [low, high).
        let id = unsafe { (*map.add(middle)).task_id };
        if id < task_id {
            low = middle + 1;
        } else {
            high = middle;
        }
    }
    if low < map_len && unsafe { (*map.add(low)).task_id } == task_id {
        Some(low)
    } else {
        None
    }
}

fn context_slots(task: TaskId) -> Option<(*mut usize, *mut FxSaveArea)> {
    let map_len = unsafe { CONTEXT_MAP_LEN };
    let index = context_map_index(task.0, map_len)?;
    let map = core::ptr::addr_of!(CONTEXT_MAP).cast::<ContextMap>();
    let entry = unsafe { map.add(index) };
    let contexts = core::ptr::addr_of_mut!(TASK_CONTEXTS).cast::<TaskContext>();
    // SAFETY: Published indices are always in [0, MAX_TASKS), and dispatch runs with IRQs masked.
    let context = unsafe { contexts.add((*entry).context_index as usize) };
    // SAFETY: These fields belong to the uniquely selected context on this single-core backend.
    Some(unsafe {
        (
            core::ptr::addr_of_mut!((*context).interrupt_frame),
            core::ptr::addr_of_mut!((*context).fpu),
        )
    })
}

fn free_context_map_entry() -> Option<*mut ContextMap> {
    let map = core::ptr::addr_of_mut!(CONTEXT_MAP).cast::<ContextMap>();
    // SAFETY: The caller holds the scheduler lock or is in single-threaded boot setup.
    let map_len = unsafe { CONTEXT_MAP_LEN };
    if map_len < MAX_TASKS {
        // SAFETY: map_len is strictly less than the array capacity.
        Some(unsafe { map.add(map_len) })
    } else {
        None
    }
}

/// Builds the initial frame consumed by the common interrupt-return epilogue.
fn prepare_interrupt_stack(
    stack: &mut [u8],
    entry: extern "C" fn() -> !,
) -> Option<*mut crate::arch::x86_64::interrupts::InterruptFrame> {
    use crate::arch::x86_64::gdt::KERNEL_CODE_SELECTOR;
    use crate::arch::x86_64::interrupts::InterruptFrame;

    let base = stack.as_mut_ptr() as usize;
    let end = base.checked_add(stack.len())?;
    // IRETQ leaves RSP at the ABI-required 8 mod 16 at a C function entry. Reserve an
    // explicit RSP/SS tail after the synthetic frame: QEMU showed that the first task entry
    // consumes that tail, and without it the adjacent FPU-state address was read as SS.
    let top = (end & !0xf).checked_sub(40)?;
    let frame_address = top.checked_sub(core::mem::size_of::<InterruptFrame>())?;
    if frame_address < base {
        return None;
    }

    let frame = frame_address as *mut InterruptFrame;
    // SAFETY: The range is inside the exclusively borrowed stack and properly aligned for the
    // repr(C) frame. The ring-0 IRET frame consists of the 15 GPRs, vector/error, RIP/CS/RFLAGS.
    unsafe {
        frame.write(InterruptFrame {
            r15: 0,
            r14: 0,
            r13: 0,
            r12: 0,
            r11: 0,
            r10: 0,
            r9: 0,
            r8: 0,
            rdi: 0,
            rsi: 0,
            rbp: 0,
            rdx: 0,
            rcx: 0,
            rbx: 0,
            rax: 0,
            vector: 0,
            error_code: 0,
            rip: entry as usize as u64,
            cs: KERNEL_CODE_SELECTOR as u64,
            rflags: 0x202,
        });
        // SAFETY: The worker stack reservation includes these two tail words after the
        // standard interrupt frame, and both values describe a valid ring-0 stack.
        let iret_tail = (frame as *mut u64).add(20);
        iret_tail.write(top as u64);
        iret_tail
            .add(1)
            .write(crate::arch::x86_64::gdt::KERNEL_DATA_SELECTOR as u64);
    }
    Some(frame)
}

fn read_mxcsr() -> u32 {
    let mut value = 0u32;
    // SAFETY: `value` is 4-byte aligned and STMXCSR writes exactly four bytes.
    unsafe {
        core::arch::asm!("stmxcsr [{}]", in(reg) &mut value, options(nostack, preserves_flags));
    }
    value
}

fn write_mxcsr(value: u32) {
    // SAFETY: `value` is 4-byte aligned and 0x3f80 is a valid MXCSR control value.
    unsafe {
        core::arch::asm!("ldmxcsr [{}]", in(reg) &value, options(nostack, preserves_flags));
    }
}

extern "C" fn preemptive_worker() -> ! {
    run_preemptive_worker(WORKER_MXCSR, "worker-1", 0, 4, true);
}

extern "C" fn second_preemptive_worker() -> ! {
    run_preemptive_worker(SECOND_WORKER_MXCSR, "worker-2", 1, 5, false);
}

extern "C" fn replacement_worker() -> ! {
    const REPLACEMENT_MXCSR: u32 = 0x7f80;
    write_mxcsr(REPLACEMENT_MXCSR);
    crate::serial_println!("[TASK] replacement worker started in a reaped context slot");
    loop {
        if read_mxcsr() != REPLACEMENT_MXCSR {
            crate::kerror!("Replacement worker MXCSR was not preserved");
            crate::arch::halt_forever();
        }
        core::hint::spin_loop();
    }
}

/// Spawns the replacement task used to verify that an exited context slot is reusable.
pub fn spawn_replacement_worker() -> Result<TaskId, TaskSpawnError> {
    spawn_kernel_task(replacement_worker)
}

fn run_preemptive_worker(
    expected_mxcsr: u32,
    name: &str,
    validation_slot: usize,
    after_switch: u64,
    exit_after_validation: bool,
) -> ! {
    write_mxcsr(expected_mxcsr);
    crate::serial_println!("[TASK] timer-preempted {} started", name);
    let mut iterations = 0u64;
    let mut validated_after_preemption = false;
    loop {
        iterations = iterations.wrapping_add(1);
        if iterations & 0x3ffff == 0 && read_mxcsr() != expected_mxcsr {
            crate::kerror!("{} MXCSR was not preserved across timer preemption", name);
            crate::arch::halt_forever();
        }
        if !validated_after_preemption && preemptive_switches() >= after_switch {
            if read_mxcsr() != expected_mxcsr {
                crate::kerror!("{} MXCSR changed after the task resumed", name);
                crate::arch::halt_forever();
            }
            WORKER_FPU_VALIDATED[validation_slot].store(true, Ordering::Release);
            validated_after_preemption = true;
            crate::serial_println!("[TASK] {} FPU state survived preemption", name);
            if exit_after_validation {
                exit_current();
            }
        }
        core::hint::spin_loop();
    }
}

/// Initializes the boot and worker slots, then enables timer-driven scheduling.
///
/// The boot task is the already-running `kernel_main` stack. Its saved interrupt frame is
/// captured on the first timer tick before a switch can select the worker.
pub fn start_preemptive_demo(phys_offset: u64) -> bool {
    TASK_STACK_PHYS_OFFSET.store(phys_offset, Ordering::Release);
    let boot_task = {
        let mut scheduler = PREEMPTIVE_SCHEDULER.lock();
        let boot_task = match scheduler.add_task() {
            Ok(task) => task,
            Err(error) => {
                crate::kerror!("Could not register boot task: {:?}", error);
                return false;
            }
        };
        // SAFETY: The scheduler lock masks local interrupts and startup runs once before
        // publishing the active flag, so this context-table slot is exclusively owned.
        let contexts = unsafe { &mut *core::ptr::addr_of_mut!(TASK_CONTEXTS) };
        let Some((context_index, context)) = contexts
            .iter_mut()
            .enumerate()
            .find(|(_, context)| context.task_id == 0 && !context.reserved)
        else {
            crate::kerror!("No architecture context slot available for boot task");
            return false;
        };
        context.task_id = boot_task.0;
        let Some(map_entry) = free_context_map_entry() else {
            crate::kerror!("No task-to-context map slot available for boot task");
            return false;
        };
        // SAFETY: The scheduler lock serializes this boot-time map publication.
        unsafe {
            map_entry.write(ContextMap {
                task_id: boot_task.0,
                context_index: context_index as u8,
            });
            CONTEXT_MAP_LEN += 1;
        }
        if scheduler.schedule_next() != Some(boot_task) {
            crate::kerror!("Could not select boot task for preemption");
            return false;
        }
        boot_task
    };

    let first_worker = match spawn_kernel_task(preemptive_worker) {
        Ok(task) => task,
        Err(error) => {
            crate::kerror!("Could not register preemptive worker: {:?}", error);
            return false;
        }
    };
    FIRST_WORKER_TASK.store(first_worker.0, Ordering::Release);
    if let Err(error) = spawn_kernel_task(second_preemptive_worker) {
        crate::kerror!("Could not register second preemptive worker: {:?}", error);
        return false;
    }
    debug_assert_eq!(PREEMPTIVE_SCHEDULER.lock().current(), Some(boot_task));
    PREEMPTIVE_ACTIVE.store(true, Ordering::Release);
    true
}

/// Allocates a kernel task's fixed stack/context slot before making it runnable.
///
/// This backend is single-core. The scheduler lock masks local interrupts while reserving the
/// slot and publishing its TaskId, so the timer handler cannot observe a partial context.
pub fn spawn_kernel_task(entry: extern "C" fn() -> !) -> Result<TaskId, TaskSpawnError> {
    let phys_offset = TASK_STACK_PHYS_OFFSET.load(Ordering::Acquire);
    if phys_offset == u64::MAX {
        return Err(TaskSpawnError::Paging(PagingError::InvalidPageTable));
    }

    // Reserve a context index first so its fixed virtual stack slot cannot be claimed twice.
    let context_index = {
        let _scheduler = PREEMPTIVE_SCHEDULER.lock();
        let contexts = core::ptr::addr_of_mut!(TASK_CONTEXTS).cast::<TaskContext>();
        let mut free = None;
        for index in 0..MAX_TASKS {
            // SAFETY: index is bounded and this lock serializes context reservations.
            let context = unsafe { &mut *contexts.add(index) };
            if context.task_id == 0 && !context.reserved {
                context.reserved = true;
                free = Some(index);
                break;
            }
        }
        free.ok_or(TaskSpawnError::NoContextSlot)?
    };

    let stack = match allocate_task_stack(context_index, phys_offset) {
        Ok(stack) => stack,
        Err(error) => {
            clear_context_reservation(context_index);
            return Err(error);
        }
    };
    // SAFETY: the fixed stack pages are mapped and exclusively reserved for this task.
    let stack_bytes =
        unsafe { core::slice::from_raw_parts_mut(stack.base as *mut u8, TASK_STACK_SIZE) };
    let Some(frame) = prepare_interrupt_stack(stack_bytes, entry) else {
        release_task_stack(stack, phys_offset)?;
        clear_context_reservation(context_index);
        return Err(TaskSpawnError::InvalidStack);
    };

    let mut scheduler = PREEMPTIVE_SCHEDULER.lock();
    let Some(map_entry) = free_context_map_entry() else {
        drop(scheduler);
        release_task_stack(stack, phys_offset)?;
        clear_context_reservation(context_index);
        return Err(TaskSpawnError::NoContextSlot);
    };
    let task = match scheduler.add_task() {
        Ok(task) => task,
        Err(error) => {
            drop(scheduler);
            release_task_stack(stack, phys_offset)?;
            clear_context_reservation(context_index);
            return Err(TaskSpawnError::Scheduler(error));
        }
    };
    let contexts = core::ptr::addr_of_mut!(TASK_CONTEXTS).cast::<TaskContext>();
    // SAFETY: context_index remains reserved until this atomic publication under the lock.
    let context = unsafe { &mut *contexts.add(context_index) };
    unsafe {
        if CONTEXT_MAP_LEN != 0 {
            let previous = map_entry.sub(1);
            debug_assert!(
                (*previous).task_id < task.0,
                "context map TaskIds must stay sorted"
            );
        }
        context.interrupt_frame = frame as usize;
        context.fpu = FxSaveArea::initial();
        context.stack = stack;
        context.task_id = task.0;
        context.reserved = false;
        map_entry.write(ContextMap {
            task_id: task.0,
            context_index: context_index as u8,
        });
        CONTEXT_MAP_LEN += 1;
    }
    drop(scheduler);
    Ok(task)
}

fn clear_context_reservation(index: usize) {
    let _scheduler = PREEMPTIVE_SCHEDULER.lock();
    let contexts = core::ptr::addr_of_mut!(TASK_CONTEXTS).cast::<TaskContext>();
    // SAFETY: index originated from the bounded context-slot scan in spawn_kernel_task.
    let context = unsafe { &mut *contexts.add(index) };
    if context.task_id == 0 {
        context.reserved = false;
    }
}

/// Ends the calling kernel task through a dedicated interrupt so the CPU leaves its stack
/// before the architecture context slot can be reaped.
pub fn exit_current() -> ! {
    // SAFETY: The IDT reserves TASK_EXIT_VECTOR for the scheduler's task-exit dispatcher.
    unsafe {
        core::arch::asm!("int {vector}", vector = const TASK_EXIT_VECTOR, options(nomem, nostack));
    }
    crate::arch::halt_forever()
}

/// Reaps an exited task and releases its architecture context slot after the scheduler has
/// switched away from the task's stack.
pub fn reap_kernel_task(task: TaskId) -> Result<(), TaskSpawnError> {
    let mut scheduler = PREEMPTIVE_SCHEDULER.lock();
    let map = core::ptr::addr_of_mut!(CONTEXT_MAP).cast::<ContextMap>();
    let mut mapping = None;
    // SAFETY: The scheduler lock prevents concurrent mapping changes.
    let map_len = unsafe { CONTEXT_MAP_LEN };
    for index in 0..map_len {
        // SAFETY: The scheduler lock masks interrupts and serializes mapping edits.
        let entry = unsafe { map.add(index) };
        if unsafe { (*entry).task_id } == task.0 {
            // SAFETY: entry points to a valid mapping slot in the static map.
            mapping = Some((entry, unsafe { (*entry).context_index as usize }));
            break;
        }
    }
    let (_, context_index) = mapping.ok_or(TaskSpawnError::MissingContext)?;
    let contexts = core::ptr::addr_of_mut!(TASK_CONTEXTS).cast::<TaskContext>();
    // Keep a raw pointer because cleanup runs after dropping the lock; do not hold an aliased
    // Rust mutable reference across scheduler/interrupt activity.
    let context = unsafe { contexts.add(context_index) };
    scheduler.reap(task).map_err(TaskSpawnError::Scheduler)?;
    // Keep the context reserved until its mappings and frames are released outside the lock.
    let stack = unsafe { (*context).stack };
    unsafe {
        (*context).reserved = true;
    }
    drop(scheduler);

    if let Err(error) = release_task_stack(stack, TASK_STACK_PHYS_OFFSET.load(Ordering::Acquire)) {
        crate::kerror!("Could not release reaped task stack: {:?}", error);
        crate::arch::halt_forever();
    }

    let scheduler = PREEMPTIVE_SCHEDULER.lock();
    let map = core::ptr::addr_of_mut!(CONTEXT_MAP).cast::<ContextMap>();
    let map_len = unsafe { CONTEXT_MAP_LEN };
    let mut mapping_index = None;
    for index in 0..map_len {
        // SAFETY: the lock serializes edits to the dense task-context map.
        let entry = unsafe { map.add(index) };
        if unsafe { (*entry).task_id } == task.0 {
            mapping_index = Some(index);
            break;
        }
    }
    let Some(mapping_index) = mapping_index else {
        crate::kerror!("Reaped task disappeared from context map");
        crate::arch::halt_forever();
    };
    let last_index = map_len - 1;
    let last = unsafe { map.add(last_index) };
    unsafe {
        for index in mapping_index..last_index {
            map.add(index).write(map.add(index + 1).read());
        }
        last.write(ContextMap::EMPTY);
        CONTEXT_MAP_LEN = last_index;
    }
    unsafe {
        (*context).task_id = 0;
        (*context).interrupt_frame = 0;
        (*context).stack = TaskStack::EMPTY;
        (*context).fpu = FxSaveArea::initial();
        (*context).reserved = false;
    }
    drop(scheduler);
    Ok(())
}

/// Reaps the worker used by the boot-time lifecycle smoke test, if it has exited.
pub fn reap_exited_test_worker() -> bool {
    let id = EXITED_TEST_TASK.load(Ordering::Acquire);
    if id == 0 {
        return false;
    }
    if reap_kernel_task(TaskId(id)).is_ok() {
        EXITED_TEST_TASK
            .compare_exchange(id, 0, Ordering::AcqRel, Ordering::Acquire)
            .ok();
        true
    } else {
        false
    }
}

/// Timer IRQ hook: saves the interrupted context and returns the next frame when its quantum
/// expires. The ISR epilogue restores the selected task's GPRs, FPU state, and instruction flow.
pub fn on_timer_interrupt(
    frame: &mut crate::arch::x86_64::interrupts::InterruptFrame,
) -> *mut crate::arch::x86_64::interrupts::InterruptFrame {
    let dispatch_started = crate::arch::x86_64::cpu::read_tsc();
    if !PREEMPTIVE_ACTIVE.load(Ordering::Acquire) {
        return frame;
    }

    let (current, next) = {
        // SAFETY: The PIT uses an x86 interrupt gate, so IF is clear for this handler's duration.
        let mut scheduler = unsafe { PREEMPTIVE_SCHEDULER.lock_with_interrupts_disabled() };
        let Some(current) = scheduler.current() else {
            return frame;
        };
        let Some((frame_slot, _)) = context_slots(current) else {
            return frame;
        };
        // SAFETY: Interrupts are disabled in this handler; this task exclusively owns the slot.
        unsafe { frame_slot.write(frame as *mut _ as usize) };
        (current, scheduler.on_tick())
    };

    let Some(next) = next else {
        return frame;
    };
    if next == current {
        return frame;
    }

    let Some((_, previous_fpu)) = context_slots(current) else {
        crate::kerror!("Preempted task has no saved FPU slot");
        crate::arch::halt_forever();
    };
    let Some((next_frame_slot, next_fpu)) = context_slots(next) else {
        crate::kerror!("Selected task has no saved context slot");
        crate::arch::halt_forever();
    };

    // SAFETY: The IRQ scratch area was filled by FXSAVE at ISR entry, both areas are 16-byte
    // aligned and disjoint, and the current task is suspended until its saved frame is restored.
    unsafe {
        core::ptr::copy_nonoverlapping(
            core::ptr::addr_of!(IRQ_FPU_SCRATCH).cast::<u8>(),
            previous_fpu.cast::<u8>(),
            FXSAVE_AREA_SIZE,
        );
    }
    IRQ_FPU_RESTORE.store(next_fpu as usize, Ordering::Relaxed);
    let dispatch_cycles = crate::arch::x86_64::cpu::read_tsc().wrapping_sub(dispatch_started);
    SWITCH_CYCLE_MIN.fetch_min(dispatch_cycles, Ordering::Relaxed);
    SWITCH_CYCLE_MAX.fetch_max(dispatch_cycles, Ordering::Relaxed);
    SWITCH_CYCLE_TOTAL.fetch_add(dispatch_cycles, Ordering::Relaxed);
    SWITCH_CYCLE_SAMPLES.fetch_add(1, Ordering::Relaxed);
    PREEMPTIVE_SWITCHES.fetch_add(1, Ordering::Relaxed);

    let next_frame: *mut crate::arch::x86_64::interrupts::InterruptFrame =
        unsafe { next_frame_slot.read() as *mut _ };
    if next_frame.is_null() {
        crate::kerror!("Selected task has no initialized interrupt frame");
        crate::arch::halt_forever();
    }
    next_frame
}

/// Switches away from the task that invoked the non-returning task-exit interrupt.
pub fn on_task_exit_interrupt(
    frame: &mut crate::arch::x86_64::interrupts::InterruptFrame,
) -> *mut crate::arch::x86_64::interrupts::InterruptFrame {
    if !PREEMPTIVE_ACTIVE.load(Ordering::Acquire) {
        crate::kerror!("Task exit interrupt received before scheduler activation");
        crate::arch::halt_forever();
    }

    let (current, next) = {
        // SAFETY: TASK_EXIT_VECTOR is also installed as an interrupt gate with IF clear on entry.
        let mut scheduler = unsafe { PREEMPTIVE_SCHEDULER.lock_with_interrupts_disabled() };
        let Some(current) = scheduler.current() else {
            crate::kerror!("Task exit interrupt has no current task");
            crate::arch::halt_forever();
        };
        let Some((frame_slot, _)) = context_slots(current) else {
            crate::kerror!("Exiting task has no architecture context");
            crate::arch::halt_forever();
        };
        // SAFETY: The exit interrupt frame belongs to the current task and that task cannot
        // execute again after Scheduler::exit_current marks it Exited.
        unsafe { frame_slot.write(frame as *mut _ as usize) };
        let next = match scheduler.exit_current() {
            Ok(next) => next,
            Err(error) => {
                crate::kerror!("Scheduler rejected task exit: {:?}", error);
                crate::arch::halt_forever();
            }
        };
        (current, next)
    };

    let Some(next) = next else {
        crate::kerror!("No runnable task remains after task exit");
        crate::arch::halt_forever();
    };
    let Some((_, previous_fpu)) = context_slots(current) else {
        crate::kerror!("Exited task has no FPU context");
        crate::arch::halt_forever();
    };
    let Some((next_frame_slot, next_fpu)) = context_slots(next) else {
        crate::kerror!("Next task has no architecture context");
        crate::arch::halt_forever();
    };
    // SAFETY: IRQ scratch contains the exiting task's state and both context areas are aligned.
    unsafe {
        core::ptr::copy_nonoverlapping(
            core::ptr::addr_of!(IRQ_FPU_SCRATCH).cast::<u8>(),
            previous_fpu.cast::<u8>(),
            FXSAVE_AREA_SIZE,
        );
    }
    IRQ_FPU_RESTORE.store(next_fpu as usize, Ordering::Relaxed);
    if current.0 == FIRST_WORKER_TASK.load(Ordering::Relaxed) {
        EXITED_TEST_TASK.store(current.0, Ordering::Release);
    }
    PREEMPTIVE_SWITCHES.fetch_add(1, Ordering::Relaxed);
    // SAFETY: The scheduler selected a runnable task with a saved or synthetic interrupt frame.
    let next_frame =
        unsafe { next_frame_slot.read() as *mut crate::arch::x86_64::interrupts::InterruptFrame };
    if next_frame.is_null() {
        crate::kerror!("Next task has no saved interrupt frame");
        crate::arch::halt_forever();
    }
    next_frame
}

/// Number of timer-driven task switches completed since scheduling started.
pub fn preemptive_switches() -> u64 {
    PREEMPTIVE_SWITCHES.load(Ordering::Relaxed)
}

/// Returns `(sample_count, min_cycles, average_cycles, max_cycles)` for timer dispatches that
/// switched tasks. The metric excludes assembly entry/IRET and counts scheduler/context/FPU work.
pub fn switch_cycle_metrics() -> (u64, u64, u64, u64) {
    let samples = SWITCH_CYCLE_SAMPLES.load(Ordering::Relaxed);
    let minimum = SWITCH_CYCLE_MIN.load(Ordering::Relaxed);
    let average = if samples == 0 {
        0
    } else {
        SWITCH_CYCLE_TOTAL.load(Ordering::Relaxed) / samples
    };
    let maximum = SWITCH_CYCLE_MAX.load(Ordering::Relaxed);
    (
        samples,
        if samples == 0 { 0 } else { minimum },
        average,
        maximum,
    )
}

/// True after each test worker has resumed and verified its distinct MXCSR value.
pub fn workers_fpu_validated() -> bool {
    WORKER_FPU_VALIDATED
        .iter()
        .all(|validated| validated.load(Ordering::Acquire))
}

/// Confirms the idle/boot task's MXCSR control state after it has been preempted and resumed.
pub fn boot_mxcsr_is_valid() -> bool {
    read_mxcsr() == DEFAULT_MXCSR
}
