//! Fixed-capacity round-robin scheduling policy.
//!
//! This module deliberately contains no architecture-specific register state. It selects the
//! next runnable task and tracks lifecycle/quantum state; architecture backends own CPU context
//! save and restore. The implementation is allocation-free.

pub const MAX_TASKS: usize = 64;
pub const DEFAULT_QUANTUM_TICKS: u32 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TaskId(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum TaskState {
    Runnable = 0,
    Running = 1,
    Blocked = 2,
    Exited = 3,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Task {
    pub id: TaskId,
    pub state: TaskState,
    pub quantum_remaining: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulerError {
    Full,
    IdExhausted,
    UnknownTask,
    NoCurrentTask,
    InvalidQuantum,
}

/// A deterministic, allocation-free round-robin run-queue model.
pub struct Scheduler {
    tasks: [Option<Task>; MAX_TASKS],
    runnable: u64,
    current: Option<usize>,
    next_id: Option<u64>,
    quantum: u32,
}

impl Scheduler {
    pub const fn new(quantum: u32) -> Self {
        Self {
            tasks: [None; MAX_TASKS],
            runnable: 0,
            current: None,
            next_id: Some(1),
            quantum,
        }
    }

    pub fn add_task(&mut self) -> Result<TaskId, SchedulerError> {
        if self.quantum == 0 {
            return Err(SchedulerError::InvalidQuantum);
        }
        let slot = self
            .tasks
            .iter()
            .position(Option::is_none)
            .ok_or(SchedulerError::Full)?;
        let id = TaskId(self.next_id.ok_or(SchedulerError::IdExhausted)?);
        // Never recycle IDs: a stale TaskId must not start referring to a different task after
        // the integer space wraps, even if the original task was already reaped.
        self.next_id = id.0.checked_add(1);
        self.tasks[slot] = Some(Task {
            id,
            state: TaskState::Runnable,
            quantum_remaining: self.quantum,
        });
        self.runnable |= 1u64 << slot;
        Ok(id)
    }

    pub fn current(&self) -> Option<TaskId> {
        self.current
            .and_then(|index| self.tasks[index].map(|task| task.id))
    }

    pub fn task(&self, id: TaskId) -> Option<Task> {
        self.tasks
            .iter()
            .flatten()
            .find(|task| task.id == id)
            .copied()
    }

    /// Selects the next runnable task, starting after the previously running slot.
    pub fn schedule_next(&mut self) -> Option<TaskId> {
        let start = self.current.map_or(0, |index| (index + 1) % MAX_TASKS);
        if let Some(index) = self.current.take() {
            if let Some(task) = self.tasks[index].as_mut() {
                if task.state == TaskState::Running {
                    task.state = TaskState::Runnable;
                    task.quantum_remaining = self.quantum;
                }
            }
        }

        #[cfg(feature = "scheduler-linear")]
        {
            for offset in 0..MAX_TASKS {
                let index = (start + offset) % MAX_TASKS;
                if let Some(task) = self.tasks[index].as_mut() {
                    if task.state == TaskState::Runnable {
                        task.state = TaskState::Running;
                        if task.quantum_remaining == 0 {
                            task.quantum_remaining = self.quantum;
                        }
                        self.current = Some(index);
                        return Some(task.id);
                    }
                }
            }
            None
        }
        #[cfg(not(feature = "scheduler-linear"))]
        {
            let after_start = if start < MAX_TASKS {
                self.runnable & (u64::MAX << start)
            } else {
                0
            };
            let candidates = if after_start == 0 {
                self.runnable
            } else {
                after_start
            };
            if candidates == 0 {
                return None;
            }
            let index = candidates.trailing_zeros() as usize;
            let task = self.tasks[index].as_mut()?;
            debug_assert_eq!(task.state, TaskState::Runnable);
            task.state = TaskState::Running;
            if task.quantum_remaining == 0 {
                task.quantum_remaining = self.quantum;
            }
            self.current = Some(index);
            Some(task.id)
        }
    }

    /// Accounts for one timer tick. Returns the next task only when a quantum expires.
    pub fn on_tick(&mut self) -> Option<TaskId> {
        let index = self.current?;
        let task = self.tasks[index].as_mut()?;
        if task.state != TaskState::Running {
            self.current = None;
            return self.schedule_next();
        }
        task.quantum_remaining = task.quantum_remaining.saturating_sub(1);
        if task.quantum_remaining == 0 {
            self.schedule_next()
        } else {
            None
        }
    }

    /// Voluntarily gives up the current task's remaining quantum and dispatches the next one.
    ///
    /// A yield does not change the task's lifecycle state: the current task becomes runnable
    /// through `schedule_next`, and can be selected again if it is the only runnable task.
    pub fn yield_current(&mut self) -> Result<Option<TaskId>, SchedulerError> {
        if self.current.is_none() {
            return Err(SchedulerError::NoCurrentTask);
        }
        Ok(self.schedule_next())
    }

    /// Blocks the running task and immediately dispatches the next runnable task.
    pub fn block_current(&mut self) -> Result<Option<TaskId>, SchedulerError> {
        let index = self.current.ok_or(SchedulerError::NoCurrentTask)?;
        let task = self.tasks[index]
            .as_mut()
            .ok_or(SchedulerError::NoCurrentTask)?;
        task.state = TaskState::Blocked;
        task.quantum_remaining = self.quantum;
        self.runnable &= !(1u64 << index);
        Ok(self.schedule_next())
    }

    pub fn wake(&mut self, id: TaskId) -> Result<(), SchedulerError> {
        let index = self
            .tasks
            .iter()
            .position(|entry| entry.map(|task| task.id) == Some(id))
            .ok_or(SchedulerError::UnknownTask)?;
        let task = self.tasks[index]
            .as_mut()
            .ok_or(SchedulerError::UnknownTask)?;
        if task.state == TaskState::Blocked {
            task.state = TaskState::Runnable;
            task.quantum_remaining = self.quantum;
            self.runnable |= 1u64 << index;
        }
        Ok(())
    }

    /// Exits the running task and immediately dispatches the next runnable task.
    /// The exited task remains allocated until `reap` releases its slot.
    pub fn exit_current(&mut self) -> Result<Option<TaskId>, SchedulerError> {
        let index = self.current.ok_or(SchedulerError::NoCurrentTask)?;
        let task = self.tasks[index]
            .as_mut()
            .ok_or(SchedulerError::NoCurrentTask)?;
        task.state = TaskState::Exited;
        task.quantum_remaining = 0;
        self.runnable &= !(1u64 << index);
        Ok(self.schedule_next())
    }

    pub fn runnable_count(&self) -> usize {
        self.runnable.count_ones() as usize
    }

    pub fn reap(&mut self, id: TaskId) -> Result<(), SchedulerError> {
        let index = self
            .tasks
            .iter()
            .position(|entry| {
                entry
                    .map(|task| task.id == id && task.state == TaskState::Exited)
                    .unwrap_or(false)
            })
            .ok_or(SchedulerError::UnknownTask)?;
        self.tasks[index] = None;
        self.runnable &= !(1u64 << index);
        Ok(())
    }
}

impl Default for Scheduler {
    fn default() -> Self {
        Self::new(DEFAULT_QUANTUM_TICKS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedules_tasks_in_round_robin_order() {
        let mut scheduler = Scheduler::new(2);
        let first = scheduler.add_task().unwrap();
        let second = scheduler.add_task().unwrap();
        assert_eq!(scheduler.schedule_next(), Some(first));
        assert_eq!(scheduler.on_tick(), None);
        assert_eq!(scheduler.on_tick(), Some(second));
        assert_eq!(scheduler.current(), Some(second));
        assert_eq!(scheduler.on_tick(), None);
        assert_eq!(scheduler.on_tick(), Some(first));
    }

    #[test]
    fn runnable_bitmap_rotates_across_bit_63_and_wraps() {
        let mut scheduler = Scheduler::new(1);
        let tasks: [TaskId; MAX_TASKS] = core::array::from_fn(|_| scheduler.add_task().unwrap());
        assert_eq!(scheduler.runnable_count(), MAX_TASKS);
        assert_eq!(scheduler.schedule_next(), Some(tasks[0]));
        for expected in tasks.iter().skip(1) {
            assert_eq!(scheduler.on_tick(), Some(*expected));
        }
        assert_eq!(scheduler.on_tick(), Some(tasks[0]));
    }

    #[test]
    fn runnable_bitmap_tracks_block_wake_exit_and_reap() {
        let mut scheduler = Scheduler::new(1);
        let first = scheduler.add_task().unwrap();
        let second = scheduler.add_task().unwrap();
        assert_eq!(scheduler.runnable_count(), 2);
        assert_eq!(scheduler.schedule_next(), Some(first));
        assert_eq!(scheduler.block_current(), Ok(Some(second)));
        assert_eq!(scheduler.runnable_count(), 1);
        assert_eq!(scheduler.exit_current(), Ok(None));
        assert_eq!(scheduler.runnable_count(), 0);
        scheduler.wake(first).unwrap();
        assert_eq!(scheduler.runnable_count(), 1);
        assert_eq!(scheduler.schedule_next(), Some(first));
        assert_eq!(scheduler.exit_current(), Ok(None));
        scheduler.reap(first).unwrap();
        assert_eq!(scheduler.runnable_count(), 0);
    }

    #[test]
    fn blocked_task_is_skipped_and_can_be_woken() {
        let mut scheduler = Scheduler::default();
        let first = scheduler.add_task().unwrap();
        let second = scheduler.add_task().unwrap();
        assert_eq!(scheduler.schedule_next(), Some(first));
        assert_eq!(scheduler.block_current(), Ok(Some(second)));
        assert_eq!(scheduler.current(), Some(second));
        scheduler.wake(first).unwrap();
        assert_eq!(scheduler.schedule_next(), Some(first));
    }

    #[test]
    fn exited_task_is_not_scheduled_and_can_be_reaped() {
        let mut scheduler = Scheduler::default();
        let first = scheduler.add_task().unwrap();
        let second = scheduler.add_task().unwrap();
        assert_eq!(scheduler.schedule_next(), Some(first));
        assert_eq!(scheduler.exit_current(), Ok(Some(second)));
        assert_eq!(scheduler.current(), Some(second));
        assert_eq!(scheduler.task(first).unwrap().state, TaskState::Exited);
        scheduler.reap(first).unwrap();
        assert_eq!(scheduler.task(first), None);
    }

    #[test]
    fn rejects_zero_quantum_and_full_queue() {
        let mut invalid = Scheduler::new(0);
        assert_eq!(invalid.add_task(), Err(SchedulerError::InvalidQuantum));
        let mut scheduler = Scheduler::new(1);
        for _ in 0..MAX_TASKS {
            scheduler.add_task().unwrap();
        }
        assert_eq!(scheduler.add_task(), Err(SchedulerError::Full));
    }

    #[test]
    fn wake_unknown_task_fails() {
        let mut scheduler = Scheduler::default();
        assert_eq!(
            scheduler.wake(TaskId(999)),
            Err(SchedulerError::UnknownTask)
        );
    }

    #[test]
    fn task_ids_never_wrap_and_alias_reaped_tasks() {
        let mut scheduler = Scheduler::default();
        scheduler.next_id = Some(u64::MAX);
        let last = scheduler.add_task().unwrap();
        assert_eq!(last, TaskId(u64::MAX));
        assert_eq!(scheduler.add_task(), Err(SchedulerError::IdExhausted));
        assert_eq!(scheduler.task(last).unwrap().state, TaskState::Runnable);
    }

    #[test]
    fn yield_requires_a_current_task_and_selects_the_next_runnable_task() {
        let mut scheduler = Scheduler::new(3);
        let first = scheduler.add_task().unwrap();
        let second = scheduler.add_task().unwrap();

        assert_eq!(
            scheduler.yield_current(),
            Err(SchedulerError::NoCurrentTask)
        );
        assert_eq!(scheduler.schedule_next(), Some(first));
        assert_eq!(scheduler.yield_current(), Ok(Some(second)));
        assert_eq!(scheduler.task(first).unwrap().state, TaskState::Runnable);
        assert_eq!(scheduler.current(), Some(second));
    }

    #[test]
    fn yielding_the_only_runnable_task_selects_it_again() {
        let mut scheduler = Scheduler::default();
        let only = scheduler.add_task().unwrap();
        assert_eq!(scheduler.schedule_next(), Some(only));
        assert_eq!(scheduler.yield_current(), Ok(Some(only)));
        assert_eq!(scheduler.current(), Some(only));
        assert_eq!(scheduler.task(only).unwrap().state, TaskState::Running);
    }

    #[test]
    fn blocking_the_only_task_leaves_no_current_task() {
        let mut scheduler = Scheduler::default();
        let only = scheduler.add_task().unwrap();
        assert_eq!(scheduler.schedule_next(), Some(only));
        assert_eq!(scheduler.block_current(), Ok(None));
        assert_eq!(scheduler.current(), None);
        assert_eq!(scheduler.task(only).unwrap().state, TaskState::Blocked);
    }

    #[test]
    fn exiting_the_only_task_leaves_it_reapable_but_not_current() {
        let mut scheduler = Scheduler::default();
        let only = scheduler.add_task().unwrap();
        assert_eq!(scheduler.schedule_next(), Some(only));
        assert_eq!(scheduler.exit_current(), Ok(None));
        assert_eq!(scheduler.current(), None);
        assert_eq!(scheduler.task(only).unwrap().state, TaskState::Exited);
        scheduler.reap(only).unwrap();
        assert_eq!(scheduler.task(only), None);
    }
}
