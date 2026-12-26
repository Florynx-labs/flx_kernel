//! Bounded, read-only ACPI MADT discovery for the x86_64 platform bring-up.
//!
//! This module inventories processor APIC IDs, I/O APICs, and legacy IRQ overrides. It does not
//! map devices, program interrupt controllers, or enable SMP; those steps require separate tests.

const RSDP_V1_LEN: usize = 20;
const RSDP_V2_LEN: usize = 36;
const SDT_HEADER_LEN: usize = 36;
const MAX_TABLE_LEN: usize = 4096;
const MAX_CPUS: usize = 256;
const MAX_IO_APICS: usize = 8;
const MAX_OVERRIDES: usize = 16;

use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcpiError {
    ReadFailed,
    InvalidRsdp,
    InvalidRootTable,
    MadTNotFound,
    InvalidMadT,
    EntryOverflow,
    AllocationFailed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IoApicInfo {
    pub id: u8,
    pub address: u32,
    pub gsi_base: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IrqOverride {
    pub source: u8,
    pub gsi: u32,
    pub flags: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MadtInfo {
    pub local_apic_address: u32,
    pub cpu_apic_ids: [u32; MAX_CPUS],
    pub cpu_count: usize,
    pub io_apics: [IoApicInfo; MAX_IO_APICS],
    pub io_apic_count: usize,
    pub irq_overrides: [IrqOverride; MAX_OVERRIDES],
    pub irq_override_count: usize,
}

impl MadtInfo {
    const fn empty() -> Self {
        Self {
            local_apic_address: 0,
            cpu_apic_ids: [0; MAX_CPUS],
            cpu_count: 0,
            io_apics: [IoApicInfo {
                id: 0,
                address: 0,
                gsi_base: 0,
            }; MAX_IO_APICS],
            io_apic_count: 0,
            irq_overrides: [IrqOverride {
                source: 0,
                gsi: 0,
                flags: 0,
            }; MAX_OVERRIDES],
            irq_override_count: 0,
        }
    }
}

/// Reads and validates ACPI tables using a caller-provided physical-memory reader.
///
/// The kernel heap must be initialized before this function is called; bounded table buffers
/// are allocated fallibly on the heap so firmware parsing does not exhaust the boot stack.
pub fn discover_with(
    rsdp_address: u64,
    mut read: impl FnMut(u64, &mut [u8]) -> bool,
) -> Result<MadtInfo, AcpiError> {
    let mut rsdp = [0u8; RSDP_V2_LEN];
    if !read(rsdp_address, &mut rsdp[..RSDP_V1_LEN]) {
        return Err(AcpiError::ReadFailed);
    }
    if &rsdp[..8] != b"RSD PTR " || !checksum_ok(&rsdp[..RSDP_V1_LEN]) {
        return Err(AcpiError::InvalidRsdp);
    }
    let revision = rsdp[15];
    let (root_address, root_signature) = if revision >= 2 {
        if !read(rsdp_address, &mut rsdp) {
            return Err(AcpiError::ReadFailed);
        }
        let length = le_u32(&rsdp[20..24]) as usize;
        if !(RSDP_V2_LEN..=MAX_TABLE_LEN).contains(&length) {
            return Err(AcpiError::InvalidRsdp);
        }
        // RSDP v2 extensions are bounded but live on the heap: firmware parsing must not
        // consume several kilobytes of the small boot stack.
        let mut full = Vec::new();
        full.try_reserve_exact(length)
            .map_err(|_| AcpiError::AllocationFailed)?;
        full.resize(length, 0);
        if !read(rsdp_address, &mut full)
            || &full[..8] != b"RSD PTR "
            || !checksum_ok(&full)
        {
            return Err(AcpiError::InvalidRsdp);
        }
        let xsdt = le_u64(&full[24..32]);
        if xsdt != 0 {
            (xsdt, *b"XSDT")
        } else {
            (le_u32(&full[16..20]) as u64, *b"RSDT")
        }
    } else {
        (le_u32(&rsdp[16..20]) as u64, *b"RSDT")
    };
    if root_address == 0 {
        return Err(AcpiError::InvalidRootTable);
    }

    let root = read_sdt(root_address, &mut read)?;
    if root.signature != root_signature {
        return Err(AcpiError::InvalidRootTable);
    }
    let entry_size = if root_signature == *b"XSDT" { 8 } else { 4 };
    let entries = &root.bytes[SDT_HEADER_LEN..root.length];
    if entries.len() % entry_size != 0 {
        return Err(AcpiError::InvalidRootTable);
    }
    for entry in entries.chunks_exact(entry_size) {
        let address = if entry_size == 8 {
            le_u64(entry)
        } else {
            le_u32(entry) as u64
        };
        if address == 0 {
            continue;
        }
        let table = read_sdt(address, &mut read)?;
        if table.signature == *b"APIC" {
            return parse_madt(&table.bytes[..table.length]);
        }
    }
    Err(AcpiError::MadTNotFound)
}

struct Sdt {
    bytes: Vec<u8>,
    length: usize,
    signature: [u8; 4],
}

fn read_sdt(address: u64, read: &mut impl FnMut(u64, &mut [u8]) -> bool) -> Result<Sdt, AcpiError> {
    // Keep large ACPI tables off the boot stack. The caller reaches this parser only after
    // the kernel heap has been initialized; allocation failure is returned, never panicked.
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(MAX_TABLE_LEN)
        .map_err(|_| AcpiError::AllocationFailed)?;
    bytes.resize(MAX_TABLE_LEN, 0);

    if !read(address, &mut bytes[..SDT_HEADER_LEN]) {
        return Err(AcpiError::ReadFailed);
    }
    let mut signature = [0u8; 4];
    signature.copy_from_slice(&bytes[..4]);
    let length = le_u32(&bytes[4..8]) as usize;
    if !(SDT_HEADER_LEN..=MAX_TABLE_LEN).contains(&length) {
        return Err(AcpiError::InvalidRootTable);
    }
    if !read(address, &mut bytes[..length]) || !checksum_ok(&bytes[..length]) {
        return Err(AcpiError::InvalidRootTable);
    }
    Ok(Sdt {
        bytes,
        length,
        signature,
    })
}

fn parse_madt(bytes: &[u8]) -> Result<MadtInfo, AcpiError> {
    if bytes.len() < SDT_HEADER_LEN + 8 || &bytes[..4] != b"APIC" {
        return Err(AcpiError::InvalidMadT);
    }
    if le_u32(&bytes[4..8]) as usize != bytes.len()
        || le_u32(&bytes[SDT_HEADER_LEN + 4..SDT_HEADER_LEN + 8]) & !1 != 0
    {
        return Err(AcpiError::InvalidMadT);
    }
    let mut result = MadtInfo::empty();
    result.local_apic_address = le_u32(&bytes[SDT_HEADER_LEN..SDT_HEADER_LEN + 4]);
    let mut cursor = SDT_HEADER_LEN + 8;
    while cursor < bytes.len() {
        if bytes.len() - cursor < 2 {
            return Err(AcpiError::InvalidMadT);
        }
        let kind = bytes[cursor];
        let length = bytes[cursor + 1] as usize;
        if length < 2 || length > bytes.len() - cursor {
            return Err(AcpiError::InvalidMadT);
        }
        let entry = &bytes[cursor..cursor + length];
        match kind {
            0 if length == 8 => {
                if le_u32(&entry[4..8]) & 3 != 0 {
                    if result.cpu_count == MAX_CPUS {
                        return Err(AcpiError::EntryOverflow);
                    }
                    result.cpu_apic_ids[result.cpu_count] = entry[3] as u32;
                    result.cpu_count += 1;
                }
            }
            1 if length == 12 => {
                if result.io_apic_count == MAX_IO_APICS {
                    return Err(AcpiError::EntryOverflow);
                }
                result.io_apics[result.io_apic_count] = IoApicInfo {
                    id: entry[2],
                    address: le_u32(&entry[4..8]),
                    gsi_base: le_u32(&entry[8..12]),
                };
                result.io_apic_count += 1;
            }
            2 if length == 10 && entry[2] == 0 => {
                let flags = le_u16(&entry[8..10]);
                let polarity = flags & 0b11;
                let trigger = (flags >> 2) & 0b11;
                if flags & !0b1111 != 0 || polarity == 0b10 || trigger == 0b10 {
                    return Err(AcpiError::InvalidMadT);
                }
                if result.irq_override_count == MAX_OVERRIDES {
                    return Err(AcpiError::EntryOverflow);
                }
                result.irq_overrides[result.irq_override_count] = IrqOverride {
                    source: entry[3],
                    gsi: le_u32(&entry[4..8]),
                    flags,
                };
                result.irq_override_count += 1;
            }
            9 if length == 16 => {
                if le_u32(&entry[8..12]) & 3 != 0 {
                    if result.cpu_count == MAX_CPUS {
                        return Err(AcpiError::EntryOverflow);
                    }
                    result.cpu_apic_ids[result.cpu_count] = le_u32(&entry[4..8]);
                    result.cpu_count += 1;
                }
            }
            0..=2 | 9 => return Err(AcpiError::InvalidMadT),
            _ => {} // Unknown ACPI-defined entries are safely skipped using their declared length.
        }
        cursor += length;
    }
    if result.local_apic_address == 0 || result.cpu_count == 0 || result.io_apic_count == 0 {
        return Err(AcpiError::InvalidMadT);
    }
    Ok(result)
}

fn checksum_ok(bytes: &[u8]) -> bool {
    bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte)) == 0
}
fn le_u16(bytes: &[u8]) -> u16 {
    u16::from_le_bytes([bytes[0], bytes[1]])
}
fn le_u32(bytes: &[u8]) -> u32 {
    u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}
fn le_u64(bytes: &[u8]) -> u64 {
    u64::from_le_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

/// Discovers platform topology from the bootloader-provided physical memory map.
///
/// # Safety
/// `physical_memory_offset` must identify a valid linear map covering ACPI firmware tables.
pub unsafe fn discover(
    rsdp_address: u64,
    physical_memory_offset: u64,
) -> Result<MadtInfo, AcpiError> {
    discover_with(rsdp_address, |physical, output| {
        let Some(virtual_address) = physical_memory_offset.checked_add(physical) else {
            return false;
        };
        // SAFETY: Caller guarantees this physical map is valid; all reads are bounded by output.
        unsafe {
            core::ptr::copy_nonoverlapping(
                virtual_address as *const u8,
                output.as_mut_ptr(),
                output.len(),
            );
        }
        true
    })
}

#[cfg(test)]
mod tests {
    use super::{parse_madt, AcpiError};

    #[test]
    fn parses_cpu_io_apic_and_legacy_irq_override() {
        let mut table = [0u8; 74];
        table[..4].copy_from_slice(b"APIC");
        table[4..8].copy_from_slice(&74u32.to_le_bytes());
        table[36..40].copy_from_slice(&0xfee0_0000u32.to_le_bytes());
        table[44..52].copy_from_slice(&[0, 8, 2, 0x34, 1, 0, 0, 0]);
        table[52..64].copy_from_slice(&[1, 12, 3, 0, 0, 0, 0xc0, 0xfe, 0, 0, 0, 0]);
        table[64..74].copy_from_slice(&[2, 10, 0, 0, 2, 0, 0, 0, 0, 0]);

        let info = parse_madt(&table).unwrap();
        assert_eq!(info.local_apic_address, 0xfee0_0000);
        assert_eq!(info.cpu_count, 1);
        assert_eq!(info.cpu_apic_ids[0], 0x34);
        assert_eq!(info.io_apics[0].address, 0xfec0_0000);
        assert_eq!(info.irq_overrides[0].gsi, 2);
    }

    #[test]
    fn rejects_truncated_or_zero_length_entries() {
        let mut table = [0u8; 46];
        table[..4].copy_from_slice(b"APIC");
        table[4..8].copy_from_slice(&46u32.to_le_bytes());
        table[36..40].copy_from_slice(&0xfee0_0000u32.to_le_bytes());
        table[44..46].copy_from_slice(&[1, 0]);
        assert_eq!(parse_madt(&table), Err(AcpiError::InvalidMadT));
    }

    #[test]
    fn preserves_wide_x2apic_ids() {
        let mut table = [0u8; 72];
        table[..4].copy_from_slice(b"APIC");
        table[4..8].copy_from_slice(&72u32.to_le_bytes());
        table[36..40].copy_from_slice(&0xfee0_0000u32.to_le_bytes());
        table[44..60].copy_from_slice(&[9, 16, 0, 0, 0x23, 0x01, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
        table[60..72].copy_from_slice(&[1, 12, 3, 0, 0, 0, 0xc0, 0xfe, 0, 0, 0, 0]);
        let info = parse_madt(&table).unwrap();
        assert_eq!(info.cpu_apic_ids[0], 0x123);
    }

    #[test]
    fn rejects_inconsistent_lengths_and_reserved_irq_flags() {
        let mut table = [0u8; 74];
        table[..4].copy_from_slice(b"APIC");
        table[36..40].copy_from_slice(&0xfee0_0000u32.to_le_bytes());
        table[44..52].copy_from_slice(&[0, 8, 2, 0x34, 1, 0, 0, 0]);
        table[52..64].copy_from_slice(&[1, 12, 3, 0, 0, 0, 0xc0, 0xfe, 0, 0, 0, 0]);
        table[64..74].copy_from_slice(&[2, 10, 0, 0, 2, 0, 0, 0, 0, 0]);
        table[4..8].copy_from_slice(&74u32.to_le_bytes());

        table[72] = 0x10;
        assert_eq!(parse_madt(&table), Err(AcpiError::InvalidMadT));
        table[72] = 0;
        table[4] = 73;
        assert_eq!(parse_madt(&table), Err(AcpiError::InvalidMadT));
    }
    fn set_checksum(bytes: &mut [u8], checksum_offset: usize) {
        bytes[checksum_offset] = 0;
        let sum = bytes.iter().fold(0u8, |sum, byte| sum.wrapping_add(*byte));
        bytes[checksum_offset] = 0u8.wrapping_sub(sum);
    }

    #[test]
    fn discovers_acpi_v2_tables_with_heap_backed_sdt_buffers() {
        let mut rsdp = [0u8; 36];
        rsdp[..8].copy_from_slice(b"RSD PTR ");
        rsdp[15] = 2;
        rsdp[20..24].copy_from_slice(&36u32.to_le_bytes());
        rsdp[24..32].copy_from_slice(&0x1000u64.to_le_bytes());
        set_checksum(&mut rsdp[..20], 8);
        set_checksum(&mut rsdp, 32);

        let mut xsdt = [0u8; 44];
        xsdt[..4].copy_from_slice(b"XSDT");
        xsdt[4..8].copy_from_slice(&44u32.to_le_bytes());
        xsdt[8] = 1;
        xsdt[36..44].copy_from_slice(&0x2000u64.to_le_bytes());
        set_checksum(&mut xsdt, 9);

        let mut madt = [0u8; 74];
        madt[..4].copy_from_slice(b"APIC");
        madt[4..8].copy_from_slice(&74u32.to_le_bytes());
        madt[8] = 1;
        madt[36..40].copy_from_slice(&0xfee0_0000u32.to_le_bytes());
        madt[44..52].copy_from_slice(&[0, 8, 2, 0x34, 1, 0, 0, 0]);
        madt[52..64].copy_from_slice(&[1, 12, 3, 0, 0, 0, 0xc0, 0xfe, 0, 0, 0, 0]);
        madt[64..74].copy_from_slice(&[2, 10, 0, 0, 2, 0, 0, 0, 0, 0]);
        set_checksum(&mut madt, 9);

        let mut read = |address: u64, output: &mut [u8]| {
            let source: &[u8] = match address {
                0x1000 => &xsdt,
                0x2000 => &madt,
                0x3000 => &rsdp,
                _ => return false,
            };
            if output.len() > source.len() {
                return false;
            }
            output.copy_from_slice(&source[..output.len()]);
            true
        };

        let info = super::discover_with(0x3000, &mut read).expect("valid ACPI v2 tables");
        assert_eq!(info.local_apic_address, 0xfee0_0000);
        assert_eq!(info.cpu_count, 1);
        assert_eq!(info.cpu_apic_ids[0], 0x34);
        assert_eq!(info.io_apics[0].address, 0xfec0_0000);
        assert_eq!(info.irq_overrides[0].gsi, 2);
    }

}
