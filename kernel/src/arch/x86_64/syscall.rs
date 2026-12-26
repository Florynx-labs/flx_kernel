//! Initial int 0x80 ABI for the single-task Ring 3 bring-up prototype.
//!
//! SYS_WRITE copies bytes through the active AddressSpace's validated physical mapping. The
//! ABI is intentionally small and not yet a stable userspace contract.

use super::interrupts::{self, InterruptFrame};

pub const SYSCALL_VECTOR: u8 = 0x80;
pub const SYS_EXIT: u64 = 0;
pub const SYS_WRITE: u64 = 1;
pub const SYS_GETPID: u64 = 2;

const ENOSYS: i64 = -38;
const EBADF: i64 = -9;
const EFAULT: i64 = -14;
const EINVAL: i64 = -22;
#[cfg(feature = "userspace-smoke")]
const ENOMEM: i64 = -12;
const MAX_WRITE_BYTES: usize = 1024;

/// Installs the user-callable interrupt gate's kernel-side dispatcher.
pub fn init() {
    interrupts::register_handler(SYSCALL_VECTOR, dispatch);
}

fn dispatch(frame: &mut InterruptFrame) {
    match frame.rax {
        // A successful exit must stop this process from running. Until Ring 3 tasks can be
        // scheduled and reaped, report the operation as unsupported instead of lying to the ABI.
        SYS_EXIT => frame.rax = ENOSYS as u64,
        SYS_GETPID => {
            // PID 1 is reserved for the single bring-up task.
            frame.rax = 1;
        }
        SYS_WRITE => {
            // ABI: RDI=fd (1 stdout or 2 stderr), RSI=user pointer, RDX=byte length.
            if frame.rdi != 1 && frame.rdi != 2 {
                frame.rax = EBADF as u64;
                return;
            }
            let Ok(length) = usize::try_from(frame.rdx) else {
                frame.rax = EINVAL as u64;
                return;
            };
            if length > MAX_WRITE_BYTES {
                frame.rax = EINVAL as u64;
                return;
            }
            #[cfg(feature = "userspace-smoke")]
            if !verify_growth_heap_after_cr3() {
                frame.rax = ENOMEM as u64;
                return;
            }
            let mut bytes = [0u8; MAX_WRITE_BYTES];
            if crate::mm::process::copy_from_current_user(frame.rsi, &mut bytes[..length]).is_err()
            {
                frame.rax = EFAULT as u64;
                return;
            }
            // Raw bytes are emitted without assuming that userspace supplied valid UTF-8.
            let mut serial = crate::drivers::serial::SERIAL1.lock();
            for byte in bytes[..length].iter().copied() {
                serial.send(byte);
            }
            frame.rax = length as u64;
        }
        _ => frame.rax = ENOSYS as u64,
    }
}

/// Ring 3 smoke assertion: touch allocator metadata and memory in a frame-backed arena after
/// the process CR3 is active. This proves the dynamic kernel heap mapping is shared into user roots.
#[cfg(feature = "userspace-smoke")]
fn verify_growth_heap_after_cr3() -> bool {
    use core::alloc::Layout;

    let layout = match Layout::from_size_align(128, 16) {
        Ok(layout) => layout,
        Err(_) => return false,
    };
    let allocation = crate::GLOBAL_ALLOCATOR.allocate_growth_probe(layout);
    if allocation.is_null() {
        crate::kerror!("Ring 3 smoke could not allocate from the kernel growth heap");
        return false;
    }
    // SAFETY: allocation came from this allocator with this exact layout.
    unsafe {
        crate::GLOBAL_ALLOCATOR.deallocate(allocation, layout);
    }
    crate::serial_println!("[OK   ] Kernel growth heap accessible after Ring 3 CR3 switch");
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(number: u64) -> InterruptFrame {
        InterruptFrame {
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
            rax: number,
            vector: SYSCALL_VECTOR as u64,
            error_code: 0,
            rip: 0x400000,
            cs: 0x23,
            rflags: 0x202,
        }
    }

    #[test]
    fn getpid_returns_initial_pid() {
        let mut f = frame(SYS_GETPID);
        dispatch(&mut f);
        assert_eq!(f.rax, 1);
    }

    #[test]
    fn unknown_syscall_returns_enosys() {
        let mut f = frame(u64::MAX);
        dispatch(&mut f);
        assert_eq!(f.rax as i64, ENOSYS);
    }

    #[test]
    fn write_rejects_invalid_file_descriptor() {
        let mut f = frame(SYS_WRITE);
        dispatch(&mut f);
        assert_eq!(f.rax as i64, EBADF);
    }

    #[test]
    fn write_rejects_excessive_length() {
        let mut f = frame(SYS_WRITE);
        f.rdi = 1;
        f.rdx = (MAX_WRITE_BYTES + 1) as u64;
        dispatch(&mut f);
        assert_eq!(f.rax as i64, EINVAL);
    }

    #[test]
    fn exit_returns_enosys_until_user_tasks_can_be_reaped() {
        let mut f = frame(SYS_EXIT);
        dispatch(&mut f);
        assert_eq!(f.rax as i64, ENOSYS);
    }

    #[test]
    fn write_rejects_unmapped_user_buffer() {
        let mut f = frame(SYS_WRITE);
        f.rdi = 1;
        f.rsi = 0;
        f.rdx = 1;
        dispatch(&mut f);
        assert_eq!(f.rax as i64, EFAULT);
    }

    #[test]
    fn write_accepts_stderr_descriptor_before_pointer_validation() {
        let mut f = frame(SYS_WRITE);
        f.rdi = 2;
        f.rsi = 0;
        f.rdx = 1;
        dispatch(&mut f);
        assert_eq!(f.rax as i64, EFAULT);
    }

    #[test]
    fn write_rejects_bad_descriptor_before_length() {
        let mut f = frame(SYS_WRITE);
        f.rdi = 3;
        f.rdx = u64::MAX;
        dispatch(&mut f);
        assert_eq!(f.rax as i64, EBADF);
    }

    #[test]
    fn getpid_ignores_argument_registers() {
        let mut f = frame(SYS_GETPID);
        f.rdi = u64::MAX;
        f.rsi = 0xdead_beef;
        f.rdx = 1024;
        dispatch(&mut f);
        assert_eq!(f.rax, 1);
    }

    #[test]
    fn unknown_syscall_preserves_argument_registers() {
        let mut f = frame(u64::MAX);
        f.rdi = 0x1111;
        f.rsi = 0x2222;
        f.rdx = 0x3333;
        dispatch(&mut f);
        assert_eq!(f.rax as i64, ENOSYS);
        assert_eq!(f.rdi, 0x1111);
        assert_eq!(f.rsi, 0x2222);
        assert_eq!(f.rdx, 0x3333);
    }

    #[test]
    fn write_returns_efault_without_active_process() {
        let mut f = frame(SYS_WRITE);
        f.rdi = 1;
        f.rsi = 0x400000;
        f.rdx = 8;
        dispatch(&mut f);
        assert_eq!(f.rax as i64, EFAULT);
    }

    #[test]
    fn write_rejects_length_just_over_limit() {
        let mut f = frame(SYS_WRITE);
        f.rdi = 1;
        f.rdx = (MAX_WRITE_BYTES + 1) as u64;
        dispatch(&mut f);
        assert_eq!(f.rax as i64, EINVAL);
    }
}
