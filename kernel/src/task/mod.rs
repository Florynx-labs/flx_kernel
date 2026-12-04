//! Task management and architecture-neutral scheduling policy.
//!
//! Architecture-specific saved registers and stack switching live in the architecture layer.
pub mod scheduler;

pub use scheduler::{Scheduler, SchedulerError, Task, TaskId, TaskState, MAX_TASKS};
