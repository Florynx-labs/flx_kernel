pub fn nx_enabled() -> bool {
        panic!("hardware NX state is unavailable in host tests")
    }

    pub unsafe fn activate_address_space(_root_phys: u64) {
        panic!("hardware address-space activation is unavailable in host tests")
    }

    pub fn current_address_space_root() -> u64 {
        panic!("hardware address-space state is unavailable in host tests")
    }

    pub unsafe fn invalidate_tlb_page(_address: u64) {
        // The page-table rollback unit test operates on an inactive fake page table.
    }

    #[path = "../x86_64.rs"]
pub mod x86_64;

