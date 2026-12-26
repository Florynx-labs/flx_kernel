//! Bounded, bus-independent driver resources and device lifecycle primitives.
//!
//! PCI, ACPI and Device Tree backends translate their descriptions into these validated
//! records. This module does not map memory, program a controller, or enable DMA. A platform
//! backend must validate its own address translation and serialize access to the claim ledger.

pub const MAX_DEVICE_RESOURCES: usize = 16;

/// Hardware resource classes whose address spaces must not be mixed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    Mmio,
    IoPort,
    Interrupt,
    DmaWindow,
}

/// A checked half-open range `[start, start + length)` exposed by a bus backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceResource {
    pub kind: ResourceKind,
    pub start: u64,
    pub length: u64,
    /// Shared interrupt lines may be claimed by multiple devices if both request sharing.
    pub shareable: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceError {
    EmptyRange,
    AddressOverflow,
    InvalidInterruptRange,
    InvalidIoPortRange,
    InvalidSharing,
    ResourceCapacity,
    ResourceOverlap,
    DuplicateOwner,
    ClaimCapacity,
}

impl DeviceResource {
    pub const fn new(kind: ResourceKind, start: u64, length: u64) -> Self {
        Self {
            kind,
            start,
            length,
            shareable: false,
        }
    }

    pub const fn shared_interrupt(vector: u64) -> Self {
        Self {
            kind: ResourceKind::Interrupt,
            start: vector,
            length: 1,
            shareable: true,
        }
    }

    pub fn end_exclusive(self) -> Result<u64, ResourceError> {
        if self.length == 0 {
            return Err(ResourceError::EmptyRange);
        }
        self.start
            .checked_add(self.length)
            .ok_or(ResourceError::AddressOverflow)
    }

    pub fn validate(self) -> Result<(), ResourceError> {
        let end = self.end_exclusive()?;
        match self.kind {
            ResourceKind::Interrupt => {
                if self.length != 1 {
                    return Err(ResourceError::InvalidInterruptRange);
                }
                if self.shareable && self.start < 16 {
                    // Legacy ISA IRQs are edge-sensitive and cannot use shared-level semantics.
                    return Err(ResourceError::InvalidSharing);
                }
            }
            ResourceKind::IoPort if end > 0x1_0000 => {
                return Err(ResourceError::InvalidIoPortRange);
            }
            _ => {}
        }
        if self.shareable && self.kind != ResourceKind::Interrupt {
            return Err(ResourceError::InvalidSharing);
        }
        Ok(())
    }

    fn overlaps(self, other: Self) -> bool {
        self.kind == other.kind
            && self.start < other.start.saturating_add(other.length)
            && other.start < self.start.saturating_add(self.length)
    }

    fn conflicts(self, other: Self) -> bool {
        !self.shareable || !other.shareable || self.kind != ResourceKind::Interrupt
    }
}

/// Validated, fixed-capacity resource list for one discovered device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceSet {
    entries: [Option<DeviceResource>; MAX_DEVICE_RESOURCES],
    length: usize,
}

impl ResourceSet {
    pub const fn new() -> Self {
        Self {
            entries: [None; MAX_DEVICE_RESOURCES],
            length: 0,
        }
    }

    pub fn push(&mut self, resource: DeviceResource) -> Result<(), ResourceError> {
        resource.validate()?;
        if self.length == MAX_DEVICE_RESOURCES {
            return Err(ResourceError::ResourceCapacity);
        }
        if self
            .iter()
            .any(|existing| existing == resource && resource.shareable)
        {
            return Ok(());
        }
        if self
            .iter()
            .any(|existing| resource.overlaps(existing) && resource.conflicts(existing))
        {
            return Err(ResourceError::ResourceOverlap);
        }
        self.entries[self.length] = Some(resource);
        self.length += 1;
        Ok(())
    }

    pub fn len(&self) -> usize {
        self.length
    }

    pub fn is_empty(&self) -> bool {
        self.length == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = DeviceResource> + '_ {
        self.entries[..self.length]
            .iter()
            .filter_map(|entry| *entry)
    }
}

impl Default for ResourceSet {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResourceClaim {
    owner: u64,
    resource: DeviceResource,
}

/// Fixed-capacity claim table. Callers must hold a kernel lock around mutations.
///
/// `claim` checks the full request before inserting any entry, so errors never leave a partial
/// claim behind. The owner key should be a stable bus identifier (for PCI, the full BDF).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResourceClaims<const N: usize> {
    claims: [Option<ResourceClaim>; N],
}

impl<const N: usize> ResourceClaims<N> {
    pub const fn new() -> Self {
        Self { claims: [None; N] }
    }

    pub fn claim(&mut self, owner: u64, requested: &ResourceSet) -> Result<(), ResourceError> {
        if self
            .claims
            .iter()
            .flatten()
            .any(|claim| claim.owner == owner)
        {
            return Err(ResourceError::DuplicateOwner);
        }

        let mut required_slots = 0usize;
        for resource in requested.iter() {
            resource.validate()?;
            required_slots = required_slots
                .checked_add(1)
                .ok_or(ResourceError::ClaimCapacity)?;
            if self.claims.iter().flatten().any(|claim| {
                claim.owner != owner
                    && resource.overlaps(claim.resource)
                    && resource.conflicts(claim.resource)
            }) {
                return Err(ResourceError::ResourceOverlap);
            }
        }

        let free_slots = self.claims.iter().filter(|entry| entry.is_none()).count();
        if required_slots > free_slots {
            return Err(ResourceError::ClaimCapacity);
        }

        for resource in requested.iter() {
            let slot = self
                .claims
                .iter_mut()
                .find(|entry| entry.is_none())
                .ok_or(ResourceError::ClaimCapacity)?;
            *slot = Some(ResourceClaim { owner, resource });
        }
        Ok(())
    }

    pub fn release(&mut self, owner: u64) -> usize {
        let mut released = 0usize;
        for claim in &mut self.claims {
            if claim.is_some_and(|claim| claim.owner == owner) {
                *claim = None;
                released += 1;
            }
        }
        released
    }

    pub fn claim_count(&self) -> usize {
        self.claims.iter().filter(|claim| claim.is_some()).count()
    }
}

impl<const N: usize> Default for ResourceClaims<N> {
    fn default() -> Self {
        Self::new()
    }
}

/// Ordered states for a device instance. Driver code must not skip resource validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceState {
    Discovered,
    Matched,
    ResourcesValidated,
    Probed,
    Active,
    Failed,
    Removed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LifecycleError {
    InvalidTransition { from: DeviceState, to: DeviceState },
    AlreadyTerminal,
}

/// State for one device-driver binding attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceLifecycle {
    pub owner: u64,
    pub driver_id: Option<u16>,
    pub state: DeviceState,
    pub failure_code: Option<u16>,
}

impl DeviceLifecycle {
    pub const fn discovered(owner: u64) -> Self {
        Self {
            owner,
            driver_id: None,
            state: DeviceState::Discovered,
            failure_code: None,
        }
    }

    pub fn bind(&mut self, driver_id: u16) -> Result<(), LifecycleError> {
        self.transition(DeviceState::Matched)?;
        self.driver_id = Some(driver_id);
        Ok(())
    }

    pub fn transition(&mut self, next: DeviceState) -> Result<(), LifecycleError> {
        let allowed = matches!(
            (self.state, next),
            (DeviceState::Discovered, DeviceState::Matched)
                | (DeviceState::Matched, DeviceState::ResourcesValidated)
                | (DeviceState::ResourcesValidated, DeviceState::Probed)
                | (DeviceState::Probed, DeviceState::Active)
                | (DeviceState::Discovered, DeviceState::Removed)
                | (DeviceState::Matched, DeviceState::Removed)
                | (DeviceState::ResourcesValidated, DeviceState::Removed)
                | (DeviceState::Probed, DeviceState::Removed)
                | (DeviceState::Active, DeviceState::Removed)
                | (DeviceState::Discovered, DeviceState::Failed)
                | (DeviceState::Matched, DeviceState::Failed)
                | (DeviceState::ResourcesValidated, DeviceState::Failed)
                | (DeviceState::Probed, DeviceState::Failed)
        );
        if !allowed {
            if matches!(self.state, DeviceState::Failed | DeviceState::Removed) {
                return Err(LifecycleError::AlreadyTerminal);
            }
            return Err(LifecycleError::InvalidTransition {
                from: self.state,
                to: next,
            });
        }
        self.state = next;
        Ok(())
    }

    pub fn fail(&mut self, failure_code: u16) -> Result<(), LifecycleError> {
        self.transition(DeviceState::Failed)?;
        self.failure_code = Some(failure_code);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DeviceLifecycle, DeviceResource, DeviceState, LifecycleError, ResourceClaims,
        ResourceError, ResourceKind, ResourceSet, MAX_DEVICE_RESOURCES,
    };

    fn mmio(start: u64, length: u64) -> DeviceResource {
        DeviceResource::new(ResourceKind::Mmio, start, length)
    }

    #[test]
    fn validates_ranges_and_rejects_overflow_empty_and_invalid_bus_ranges() {
        assert_eq!(mmio(0x1000, 0x1000).validate(), Ok(()));
        assert_eq!(mmio(0, 0).validate(), Err(ResourceError::EmptyRange));
        assert_eq!(
            mmio(u64::MAX - 1, 4).validate(),
            Err(ResourceError::AddressOverflow)
        );
        assert_eq!(
            DeviceResource::new(ResourceKind::Interrupt, 40, 2).validate(),
            Err(ResourceError::InvalidInterruptRange)
        );
        assert_eq!(
            DeviceResource::new(ResourceKind::IoPort, 0xfffe, 4).validate(),
            Err(ResourceError::InvalidIoPortRange)
        );
    }

    #[test]
    fn resource_sets_reject_overlap_but_keep_address_spaces_separate() {
        let mut resources = ResourceSet::new();
        resources.push(mmio(0x1000, 0x1000)).unwrap();
        resources
            .push(DeviceResource::new(ResourceKind::IoPort, 0x1000, 0x100))
            .unwrap();
        assert_eq!(resources.len(), 2);
        assert_eq!(
            resources.push(mmio(0x1800, 0x100)),
            Err(ResourceError::ResourceOverlap)
        );
    }

    #[test]
    fn resource_sets_enforce_fixed_capacity_and_interrupt_sharing_rules() {
        let mut resources = ResourceSet::new();
        for index in 0..MAX_DEVICE_RESOURCES {
            resources
                .push(mmio(0x1000 + index as u64 * 0x1000, 0x100))
                .unwrap();
        }
        assert_eq!(
            resources.push(mmio(0x20_0000, 0x100)),
            Err(ResourceError::ResourceCapacity)
        );

        let mut interrupts = ResourceSet::new();
        interrupts
            .push(DeviceResource::shared_interrupt(32))
            .unwrap();
        interrupts
            .push(DeviceResource::shared_interrupt(32))
            .unwrap();
        assert_eq!(
            interrupts.len(),
            1,
            "duplicate shared IRQs are coalesced per device"
        );
        assert_eq!(
            DeviceResource::shared_interrupt(5).validate(),
            Err(ResourceError::InvalidSharing)
        );
        assert_eq!(
            DeviceResource {
                kind: ResourceKind::Mmio,
                start: 0x1000,
                length: 0x100,
                shareable: true,
            }
            .validate(),
            Err(ResourceError::InvalidSharing)
        );
    }

    #[test]
    fn claims_are_transactional_and_released_by_owner() {
        let mut requested = ResourceSet::new();
        requested.push(mmio(0x1000, 0x1000)).unwrap();
        requested
            .push(DeviceResource::new(ResourceKind::IoPort, 0x3f8, 8))
            .unwrap();

        let mut claims = ResourceClaims::<2>::new();
        claims.claim(10, &requested).unwrap();
        assert_eq!(claims.claim_count(), 2);
        assert_eq!(
            claims.claim(10, &requested),
            Err(ResourceError::DuplicateOwner)
        );

        let mut conflicting = ResourceSet::new();
        conflicting.push(mmio(0x1800, 0x1000)).unwrap();
        assert_eq!(
            claims.claim(11, &conflicting),
            Err(ResourceError::ResourceOverlap)
        );
        assert_eq!(
            claims.claim_count(),
            2,
            "failed claims must not partially mutate the ledger"
        );
        assert_eq!(claims.release(10), 2);
        claims.claim(11, &conflicting).unwrap();
        assert_eq!(claims.claim_count(), 1);
    }

    #[test]
    fn shared_interrupt_claims_coexist_but_conflict_with_exclusive_request() {
        let mut shared = ResourceSet::new();
        shared.push(DeviceResource::shared_interrupt(40)).unwrap();
        let mut exclusive = ResourceSet::new();
        exclusive
            .push(DeviceResource::new(ResourceKind::Interrupt, 40, 1))
            .unwrap();

        let mut claims = ResourceClaims::<4>::new();
        claims.claim(1, &shared).unwrap();
        claims.claim(2, &shared).unwrap();
        assert_eq!(
            claims.claim(3, &exclusive),
            Err(ResourceError::ResourceOverlap)
        );
        assert_eq!(claims.claim_count(), 2);
    }

    #[test]
    fn claim_capacity_failure_does_not_leave_partial_claims() {
        let mut requested = ResourceSet::new();
        requested.push(mmio(0x1000, 0x100)).unwrap();
        requested
            .push(DeviceResource::new(ResourceKind::IoPort, 0x300, 8))
            .unwrap();
        let mut claims = ResourceClaims::<1>::new();
        assert_eq!(
            claims.claim(3, &requested),
            Err(ResourceError::ClaimCapacity)
        );
        assert_eq!(claims.claim_count(), 0);
    }

    #[test]
    fn lifecycle_requires_validation_before_probe_and_activation() {
        let mut device = DeviceLifecycle::discovered(0x102);
        assert_eq!(
            device.transition(DeviceState::Active),
            Err(LifecycleError::InvalidTransition {
                from: DeviceState::Discovered,
                to: DeviceState::Active,
            })
        );
        device.bind(5).unwrap();
        device.transition(DeviceState::ResourcesValidated).unwrap();
        device.transition(DeviceState::Probed).unwrap();
        device.transition(DeviceState::Active).unwrap();
        device.transition(DeviceState::Removed).unwrap();
        assert_eq!(
            device.transition(DeviceState::Matched),
            Err(LifecycleError::AlreadyTerminal)
        );
    }

    #[test]
    fn failed_lifecycle_preserves_reason_and_cannot_be_restarted() {
        let mut device = DeviceLifecycle::discovered(0x103);
        device.bind(8).unwrap();
        device.fail(0x22).unwrap();
        assert_eq!(device.state, DeviceState::Failed);
        assert_eq!(device.failure_code, Some(0x22));
        assert_eq!(device.fail(0x23), Err(LifecycleError::AlreadyTerminal));
    }
}
