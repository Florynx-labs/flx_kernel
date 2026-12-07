//! Pure helpers shared by split-ring VirtIO drivers.

/// Returns the number of newly completed descriptors, rejecting a ring overrun.
///
/// VirtIO indices are wrapping `u16` counters. A valid device can have at most one
/// queue's worth of completions outstanding; a larger distance means the ring state
/// cannot be trusted and the owning driver should reset the device.
pub fn used_delta(observed: u16, consumed: u16, queue_size: u16) -> Option<u16> {
    if queue_size == 0 {
        return None;
    }
    let pending = observed.wrapping_sub(consumed);
    (pending <= queue_size).then_some(pending)
}

/// Finds the next free descriptor in a bounded bitmap-backed descriptor pool.
pub fn free_descriptor(inflight_mask: u8, start: u8, count: u8) -> Option<u8> {
    if count == 0 || count > u8::BITS as u8 || start >= count {
        return None;
    }
    (0..count)
        .map(|offset| start.wrapping_add(offset) % count)
        .find(|index| inflight_mask & (1u8 << *index) == 0)
}

/// Clears a completed descriptor only when it is currently owned by the device.
pub fn complete_descriptor(inflight_mask: u8, descriptor: u8, count: u8) -> Option<u8> {
    if count == 0 || count > u8::BITS as u8 || descriptor >= count {
        return None;
    }
    let bit = 1u8 << descriptor;
    (inflight_mask & bit != 0).then_some(inflight_mask & !bit)
}

#[cfg(test)]
mod tests {
    use super::{complete_descriptor, free_descriptor, used_delta};

    #[test]
    fn accepts_idle_and_wrapping_indices() {
        assert_eq!(used_delta(12, 12, 8), Some(0));
        assert_eq!(used_delta(0, u16::MAX, 8), Some(1));
    }

    #[test]
    fn rejects_empty_queues_and_overruns() {
        assert_eq!(used_delta(0, 0, 0), None);
        assert_eq!(used_delta(9, 0, 8), None);
    }

    #[test]
    fn descriptor_pool_wraps_and_reports_full() {
        assert_eq!(free_descriptor(0b1000_0001, 7, 8), Some(1));
        assert_eq!(free_descriptor(u8::MAX, 0, 8), None);
        assert_eq!(free_descriptor(0, 0, 0), None);
    }

    #[test]
    fn descriptor_completion_requires_device_ownership() {
        assert_eq!(complete_descriptor(0b0000_0101, 2, 8), Some(0b0000_0001));
        assert_eq!(complete_descriptor(0b0000_0001, 2, 8), None);
        assert_eq!(complete_descriptor(u8::MAX, 8, 8), None);
    }
}
