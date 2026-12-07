//! Bounded, allocation-free reader for the Flattened Device Tree boot handoff.
//!
//! This validates the FDT container and token stream before platform code is allowed to
//! interpret nodes. It does not map MMIO or initialize devices.

const FDT_MAGIC: u32 = 0xd00d_feed;
const HEADER_SIZE: usize = 40;
const MAX_DTB_SIZE: usize = 16 * 1024 * 1024;
const MAX_TREE_DEPTH: usize = 64;
const FDT_BEGIN_NODE: u32 = 1;
const FDT_END_NODE: u32 = 2;
const FDT_PROP: u32 = 3;
const FDT_NOP: u32 = 4;
const FDT_END: u32 = 9;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DtbError {
    Truncated,
    InvalidMagic,
    InvalidSize,
    UnsupportedVersion,
    InvalidBlockLayout,
    MissingReservationTerminator,
    InvalidStructure,
    InvalidPropertyName,
    ExcessiveDepth,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryReservation {
    pub address: u64,
    pub size: u64,
}

#[derive(Clone, Copy)]
struct NodeSearchFrame<'a> {
    compatible: bool,
    property: Option<&'a [u8]>,
}

/// Validated borrowed views into an FDT blob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceTree<'a> {
    structure: &'a [u8],
    strings: &'a [u8],
    reservations: &'a [u8],
}

impl<'a> DeviceTree<'a> {
    /// Validates the version-17-compatible FDT header, block bounds, reserve map and token stream.
    pub fn parse(blob: &'a [u8]) -> Result<Self, DtbError> {
        if blob.len() < HEADER_SIZE {
            return Err(DtbError::Truncated);
        }
        if be_u32(&blob[0..4]) != FDT_MAGIC {
            return Err(DtbError::InvalidMagic);
        }

        let total_size = be_u32(&blob[4..8]) as usize;
        if !(HEADER_SIZE..=MAX_DTB_SIZE).contains(&total_size) || total_size > blob.len() {
            return Err(DtbError::InvalidSize);
        }
        let version = be_u32(&blob[20..24]);
        let last_compatible = be_u32(&blob[24..28]);
        if version < 17 || last_compatible > 17 || last_compatible > version {
            return Err(DtbError::UnsupportedVersion);
        }

        let reserve_offset = be_u32(&blob[16..20]) as usize;
        let structure_offset = be_u32(&blob[8..12]) as usize;
        let strings_offset = be_u32(&blob[12..16]) as usize;
        let strings_size = be_u32(&blob[32..36]) as usize;
        let structure_size = be_u32(&blob[36..40]) as usize;
        let structure_end = structure_offset
            .checked_add(structure_size)
            .ok_or(DtbError::InvalidBlockLayout)?;
        let strings_end = strings_offset
            .checked_add(strings_size)
            .ok_or(DtbError::InvalidBlockLayout)?;

        if reserve_offset < HEADER_SIZE
            || reserve_offset & 7 != 0
            || structure_offset & 3 != 0
            || structure_offset < HEADER_SIZE
            || structure_size < 4
            || structure_end > total_size
            || strings_offset < structure_end
            || strings_end > total_size
            || reserve_offset >= structure_offset
        {
            return Err(DtbError::InvalidBlockLayout);
        }

        let mut reserve_end = reserve_offset;
        loop {
            let entry_end = reserve_end
                .checked_add(16)
                .ok_or(DtbError::InvalidBlockLayout)?;
            if entry_end > structure_offset {
                return Err(DtbError::MissingReservationTerminator);
            }
            let address = be_u64(&blob[reserve_end..reserve_end + 8]);
            let size = be_u64(&blob[reserve_end + 8..entry_end]);
            reserve_end = entry_end;
            if address == 0 && size == 0 {
                break;
            }
        }

        let tree = Self {
            structure: &blob[structure_offset..structure_end],
            strings: &blob[strings_offset..strings_end],
            reservations: &blob[reserve_offset..reserve_end],
        };
        tree.validate_structure()?;
        Ok(tree)
    }

    /// Iterates the firmware-supplied physical-memory reservations, excluding the terminator.
    pub fn reservations(&self) -> impl Iterator<Item = MemoryReservation> + 'a {
        self.reservations[..self.reservations.len() - 16]
            .chunks_exact(16)
            .map(|entry| MemoryReservation {
                address: be_u64(&entry[..8]),
                size: be_u64(&entry[8..16]),
            })
    }

    /// Returns the validated structure and strings blocks for the platform node walker.
    pub fn blocks(&self) -> (&'a [u8], &'a [u8]) {
        (self.structure, self.strings)
    }

    /// Finds a property on the first node whose `compatible` list contains `compatible`.
    ///
    /// The returned bytes are borrowed from the validated FDT. Cells and address ranges stay
    /// encoded as big-endian bytes; platform code must interpret them using the parent node's
    /// `#address-cells` and `#size-cells` values.
    pub fn compatible_property(
        &self,
        compatible: &str,
        property_name: &str,
    ) -> Option<&'a [u8]> {
        let mut stack: [Option<NodeSearchFrame<'a>>; MAX_TREE_DEPTH] = [None; MAX_TREE_DEPTH];
        let mut depth = 0usize;
        let mut cursor = 0usize;

        while cursor < self.structure.len() {
            let token = be_u32(self.structure.get(cursor..cursor + 4)?);
            cursor += 4;
            match token {
                FDT_BEGIN_NODE => {
                    let name_end = self.structure.get(cursor..)?.iter().position(|byte| *byte == 0)? + cursor;
                    cursor = align4(name_end.checked_add(1)?).ok()?;
                    let slot = stack.get_mut(depth)?;
                    *slot = Some(NodeSearchFrame { compatible: false, property: None });
                    depth += 1;
                }
                FDT_END_NODE => {
                    let frame = stack.get_mut(depth.checked_sub(1)?)?.take()?;
                    depth -= 1;
                    if frame.compatible {
                        if let Some(value) = frame.property {
                            return Some(value);
                        }
                    }
                }
                FDT_PROP => {
                    let header = self.structure.get(cursor..cursor.checked_add(8)?)?;
                    let size = be_u32(&header[..4]) as usize;
                    let name_offset = be_u32(&header[4..8]) as usize;
                    cursor += 8;
                    let value_end = cursor.checked_add(size)?;
                    let value = self.structure.get(cursor..value_end)?;
                    let name_bytes = self.strings.get(name_offset..)?;
                    let name_len = name_bytes.iter().position(|byte| *byte == 0)?;
                    let name = core::str::from_utf8(&name_bytes[..name_len]).ok()?;
                    let frame = stack.get_mut(depth.checked_sub(1)?)?.as_mut()?;
                    if name == "compatible" {
                        frame.compatible = value
                            .split(|byte| *byte == 0)
                            .any(|item| item == compatible.as_bytes());
                    } else if name == property_name {
                        frame.property = Some(value);
                    }
                    cursor = align4(value_end).ok()?;
                }
                FDT_NOP => {}
                FDT_END => return None,
                _ => return None,
            }
        }
        None
    }

    fn validate_structure(&self) -> Result<(), DtbError> {
        let mut cursor = 0usize;
        let mut depth = 0usize;
        let mut root_seen = false;
        let mut root_closed = false;

        while cursor < self.structure.len() {
            let token_end = cursor.checked_add(4).ok_or(DtbError::InvalidStructure)?;
            if token_end > self.structure.len() {
                return Err(DtbError::InvalidStructure);
            }
            let token = be_u32(&self.structure[cursor..token_end]);
            cursor = token_end;
            match token {
                FDT_BEGIN_NODE => {
                    if root_closed || depth == MAX_TREE_DEPTH {
                        return Err(if depth == MAX_TREE_DEPTH {
                            DtbError::ExcessiveDepth
                        } else {
                            DtbError::InvalidStructure
                        });
                    }
                    let name_end = self.structure[cursor..]
                        .iter()
                        .position(|byte| *byte == 0)
                        .and_then(|len| cursor.checked_add(len))
                        .ok_or(DtbError::InvalidStructure)?;
                    if depth == 0 {
                        if root_seen || name_end != cursor {
                            return Err(DtbError::InvalidStructure);
                        }
                        root_seen = true;
                    }
                    cursor = align4(name_end.checked_add(1).ok_or(DtbError::InvalidStructure)?)?;
                    if cursor > self.structure.len() {
                        return Err(DtbError::InvalidStructure);
                    }
                    depth += 1;
                }
                FDT_END_NODE => {
                    if depth == 0 {
                        return Err(DtbError::InvalidStructure);
                    }
                    depth -= 1;
                    if depth == 0 {
                        root_closed = true;
                    }
                }
                FDT_PROP => {
                    if depth == 0
                        || cursor
                            .checked_add(8)
                            .filter(|end| *end <= self.structure.len())
                            .is_none()
                    {
                        return Err(DtbError::InvalidStructure);
                    }
                    let property_size = be_u32(&self.structure[cursor..cursor + 4]) as usize;
                    let name_offset = be_u32(&self.structure[cursor + 4..cursor + 8]) as usize;
                    cursor += 8;
                    let name = self
                        .strings
                        .get(name_offset..)
                        .ok_or(DtbError::InvalidPropertyName)?;
                    if !name.contains(&0) {
                        return Err(DtbError::InvalidPropertyName);
                    }
                    cursor = cursor
                        .checked_add(property_size)
                        .ok_or(DtbError::InvalidStructure)?;
                    cursor = align4(cursor)?;
                    if cursor > self.structure.len() {
                        return Err(DtbError::InvalidStructure);
                    }
                }
                FDT_NOP => {}
                FDT_END => {
                    if !root_seen || !root_closed || depth != 0 || cursor != self.structure.len() {
                        return Err(DtbError::InvalidStructure);
                    }
                    return Ok(());
                }
                _ => return Err(DtbError::InvalidStructure),
            }
        }
        Err(DtbError::InvalidStructure)
    }
}

fn align4(value: usize) -> Result<usize, DtbError> {
    value
        .checked_add(3)
        .map(|aligned| aligned & !3)
        .ok_or(DtbError::InvalidStructure)
}

fn be_u32(bytes: &[u8]) -> u32 {
    u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn be_u64(bytes: &[u8]) -> u64 {
    u64::from_be_bytes([
        bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
    ])
}

#[cfg(test)]
mod tests {
    use super::{DeviceTree, DtbError};
    use std::vec::Vec;

    fn put_u32(output: &mut [u8], offset: usize, value: u32) {
        output[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
    }

    fn blob(structure: &[u8], strings: &[u8], reserve: &[u8]) -> Vec<u8> {
        let reserve_offset = 40usize;
        let structure_offset = reserve_offset + reserve.len();
        let strings_offset = structure_offset + structure.len();
        let total_size = strings_offset + strings.len();
        let mut output = vec![0u8; total_size];
        put_u32(&mut output, 0, 0xd00d_feed);
        put_u32(&mut output, 4, total_size as u32);
        put_u32(&mut output, 8, structure_offset as u32);
        put_u32(&mut output, 12, strings_offset as u32);
        put_u32(&mut output, 16, reserve_offset as u32);
        put_u32(&mut output, 20, 17);
        put_u32(&mut output, 24, 16);
        put_u32(&mut output, 32, strings.len() as u32);
        put_u32(&mut output, 36, structure.len() as u32);
        output[reserve_offset..structure_offset].copy_from_slice(reserve);
        output[structure_offset..strings_offset].copy_from_slice(structure);
        output[strings_offset..].copy_from_slice(strings);
        output
    }

    fn empty_tree() -> Vec<u8> {
        let structure = [0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 9];
        let reserve = [0u8; 16];
        blob(&structure, &[], &reserve)
    }

    #[test]
    fn validates_minimal_tree_and_reads_reserved_memory() {
        let mut reserve = Vec::new();
        reserve.extend_from_slice(&0x4000_0000u64.to_be_bytes());
        reserve.extend_from_slice(&0x2000u64.to_be_bytes());
        reserve.extend_from_slice(&[0u8; 16]);
        let tree = blob(
            &[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 9],
            &[],
            &reserve,
        );
        let parsed = DeviceTree::parse(&tree).unwrap();
        assert_eq!(
            parsed.reservations().collect::<Vec<_>>(),
            [super::MemoryReservation {
                address: 0x4000_0000,
                size: 0x2000,
            }]
        );
        assert_eq!(parsed.blocks().0.len(), 16);
    }

    #[test]
    fn finds_properties_on_a_matching_compatible_node() {
        let mut structure = Vec::new();
        structure.extend_from_slice(&1u32.to_be_bytes()); // root
        structure.extend_from_slice(&[0, 0, 0, 0]);
        structure.extend_from_slice(&1u32.to_be_bytes()); // uart node
        structure.extend_from_slice(b"serial@9000000\0");
        while structure.len() % 4 != 0 { structure.push(0); }
        structure.extend_from_slice(&3u32.to_be_bytes()); // reg first: order is arbitrary
        structure.extend_from_slice(&8u32.to_be_bytes());
        structure.extend_from_slice(&11u32.to_be_bytes()); // name offset of reg
        structure.extend_from_slice(&0x0900_0000u32.to_be_bytes());
        structure.extend_from_slice(&0x1000u32.to_be_bytes());
        structure.extend_from_slice(&3u32.to_be_bytes()); // compatible
        structure.extend_from_slice(&24u32.to_be_bytes());
        structure.extend_from_slice(&0u32.to_be_bytes());
        structure.extend_from_slice(b"arm,pl011\0arm,primecell\0");
        while structure.len() % 4 != 0 { structure.push(0); }
        structure.extend_from_slice(&2u32.to_be_bytes()); // end uart
        structure.extend_from_slice(&2u32.to_be_bytes()); // end root
        structure.extend_from_slice(&9u32.to_be_bytes());
        let tree = blob(&structure, b"compatible\0reg\0", &[0u8; 16]);
        let parsed = DeviceTree::parse(&tree).unwrap();

        assert_eq!(parsed.compatible_property("arm,pl011", "reg"), Some(&[
            0x09, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00,
        ][..]));
        assert_eq!(parsed.compatible_property("arm,pl011", "interrupts"), None);
        assert_eq!(parsed.compatible_property("snps,dw-apb-uart", "reg"), None);
    }

    #[test]
    fn rejects_truncated_blocks_and_incompatible_versions() {
        let mut tree = empty_tree();
        assert_eq!(DeviceTree::parse(&tree[..20]), Err(DtbError::Truncated));
        tree[20..24].copy_from_slice(&16u32.to_be_bytes());
        assert_eq!(DeviceTree::parse(&tree), Err(DtbError::UnsupportedVersion));
    }

    #[test]
    fn rejects_unbalanced_tokens_and_bad_property_name_offsets() {
        let reserve = [0u8; 16];
        let unbalanced = blob(&[0, 0, 0, 2, 0, 0, 0, 9], &[], &reserve);
        assert_eq!(
            DeviceTree::parse(&unbalanced),
            Err(DtbError::InvalidStructure)
        );

        let mut structure = Vec::from([0, 0, 0, 1, 0, 0, 0, 0]);
        structure.extend_from_slice(&[0, 0, 0, 3]);
        structure.extend_from_slice(&0u32.to_be_bytes());
        structure.extend_from_slice(&99u32.to_be_bytes());
        structure.extend_from_slice(&[0, 0, 0, 2, 0, 0, 0, 9]);
        let bad_name = blob(&structure, &[], &reserve);
        assert_eq!(
            DeviceTree::parse(&bad_name),
            Err(DtbError::InvalidPropertyName)
        );
    }

    #[test]
    fn rejects_reservation_map_without_a_terminator() {
        let reserve = [0x40, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        let tree = blob(
            &[0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 2, 0, 0, 0, 9],
            &[],
            &reserve,
        );
        assert_eq!(
            DeviceTree::parse(&tree),
            Err(DtbError::MissingReservationTerminator)
        );
    }
}
