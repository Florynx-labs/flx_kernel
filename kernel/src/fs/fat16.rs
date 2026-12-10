//! Minimal read-only FAT16 volume reader on top of the VirtIO block sector API.
//!
//! This first version mounts a super-floppy or one primary MBR FAT16 partition and reads
//! short-name files from its root directory. It validates volume bounds and cluster chains;
//! GPT, extended/logical partitions, subdirectories, long names and writes are unsupported.

use crate::drivers::virtio_block::{self, VirtioBlockError};

const SECTOR_SIZE: usize = 512;
const ROOT_ENTRY_SIZE: usize = 32;
const FAT16_MIN_CLUSTERS: u32 = 4_085;
const FAT16_MAX_CLUSTERS: u32 = 65_524;
const ATTR_LONG_NAME: u8 = 0x0f;
const ATTR_VOLUME_ID: u8 = 0x08;
const ATTR_DIRECTORY: u8 = 0x10;
const DELETED_ENTRY: u8 = 0xe5;
const FAT16_BAD_CLUSTER: u16 = 0xfff7;
const FAT16_RESERVED_START: u16 = 0xfff0;
const FAT16_EOC_START: u16 = 0xfff8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fat16Error {
    Device(VirtioBlockError),
    InvalidBootSector,
    UnsupportedVolume,
    InvalidPartitionTable,
    InvalidPartition,
    VolumeOutsideDevice,
    FileNotFound,
    BufferTooSmall,
    CorruptClusterChain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fat16 {
    partition_start: u32,
    sectors_per_cluster: u8,
    fat_start: u32,
    sectors_per_fat: u32,
    root_start: u32,
    root_sectors: u32,
    data_start: u32,
    cluster_count: u32,
}

impl Fat16 {
    /// Mounts a super-floppy volume or one primary FAT16 MBR partition.
    pub fn mount(device_sectors: u64) -> Result<Self, Fat16Error> {
        let mut sector_zero = [0u8; SECTOR_SIZE];
        virtio_block::read_sector(0, &mut sector_zero).map_err(Fat16Error::Device)?;
        if looks_like_fat_boot_sector(&sector_zero) {
            return parse_boot_sector(&sector_zero, device_sectors);
        }
        if sector_zero[510..512] != [0x55, 0xaa] {
            return Err(Fat16Error::InvalidPartitionTable);
        }

        for entry_index in 0..4 {
            let offset = 446 + entry_index * 16;
            let entry = &sector_zero[offset..offset + 16];
            let partition_type = entry[4];
            if partition_type == 0 {
                continue;
            }
            if entry[0] != 0 && entry[0] != 0x80 {
                return Err(Fat16Error::InvalidPartitionTable);
            }
            if !matches!(partition_type, 0x04 | 0x06 | 0x0e) {
                continue;
            }

            let partition_start = read_u32(entry, 8);
            let partition_sectors = read_u32(entry, 12);
            let partition_end = partition_start
                .checked_add(partition_sectors)
                .ok_or(Fat16Error::InvalidPartition)?;
            if partition_start == 0
                || partition_sectors == 0
                || partition_end as u64 > device_sectors
            {
                return Err(Fat16Error::VolumeOutsideDevice);
            }

            let mut boot_sector = [0u8; SECTOR_SIZE];
            virtio_block::read_sector(partition_start as u64, &mut boot_sector)
                .map_err(Fat16Error::Device)?;
            if !looks_like_fat_boot_sector(&boot_sector) {
                return Err(Fat16Error::InvalidPartition);
            }
            let mut volume = parse_boot_sector(&boot_sector, partition_sectors as u64)?;
            volume.partition_start = partition_start;
            return Ok(volume);
        }
        Err(Fat16Error::UnsupportedVolume)
    }

    /// Reads one 8.3 short-name file from the volume root into the caller's buffer.
    ///
    /// `short_name` is the 11-byte on-disk name field, padded with spaces and uppercase.
    /// The returned length is the exact file length; bytes beyond it are left untouched.
    pub fn read_root_file(
        &self,
        short_name: &[u8; 11],
        output: &mut [u8],
    ) -> Result<usize, Fat16Error> {
        let mut root_sector = [0u8; SECTOR_SIZE];
        let mut file = None;
        'root: for index in 0..self.root_sectors {
            let sector = self.root_start + index;
            virtio_block::read_sector((self.partition_start + sector) as u64, &mut root_sector)
                .map_err(Fat16Error::Device)?;
            for entry in root_sector.chunks_exact(ROOT_ENTRY_SIZE) {
                if entry[0] == 0 {
                    break 'root;
                }
                if entry[0] == DELETED_ENTRY
                    || entry[11] == ATTR_LONG_NAME
                    || entry[11] & (ATTR_VOLUME_ID | ATTR_DIRECTORY) != 0
                {
                    continue;
                }
                if &entry[..11] == short_name {
                    file = Some((read_u16(entry, 26), read_u32(entry, 28)));
                    break 'root;
                }
            }
        }

        let (first_cluster, file_size) = file.ok_or(Fat16Error::FileNotFound)?;
        let file_size = usize::try_from(file_size).map_err(|_| Fat16Error::BufferTooSmall)?;
        if file_size > output.len() {
            return Err(Fat16Error::BufferTooSmall);
        }
        if file_size == 0 {
            return Ok(0);
        }

        let mut cluster = first_cluster;
        let mut copied = 0usize;
        for _ in 0..self.cluster_count {
            if cluster < 2 || cluster as u32 >= self.cluster_count + 2 {
                return Err(Fat16Error::CorruptClusterChain);
            }
            let first_sector =
                self.data_start + (cluster as u32 - 2) * self.sectors_per_cluster as u32;
            for sector_index in 0..self.sectors_per_cluster as u32 {
                if copied == file_size {
                    return Ok(file_size);
                }
                let mut data_sector = [0u8; SECTOR_SIZE];
                let absolute_sector = self.partition_start + first_sector + sector_index;
                virtio_block::read_sector(absolute_sector as u64, &mut data_sector)
                    .map_err(Fat16Error::Device)?;
                let count = (file_size - copied).min(SECTOR_SIZE);
                output[copied..copied + count].copy_from_slice(&data_sector[..count]);
                copied += count;
            }
            if copied == file_size {
                return Ok(file_size);
            }
            cluster = self
                .next_cluster(cluster)?
                .ok_or(Fat16Error::CorruptClusterChain)?;
        }
        Err(Fat16Error::CorruptClusterChain)
    }

    fn next_cluster(&self, cluster: u16) -> Result<Option<u16>, Fat16Error> {
        let byte_offset = cluster as u32 * 2;
        let fat_sector = self.fat_start + byte_offset / SECTOR_SIZE as u32;
        if fat_sector >= self.fat_start + self.sectors_per_fat {
            return Err(Fat16Error::CorruptClusterChain);
        }
        let mut sector = [0u8; SECTOR_SIZE];
        virtio_block::read_sector((self.partition_start + fat_sector) as u64, &mut sector)
            .map_err(Fat16Error::Device)?;
        let offset = (byte_offset % SECTOR_SIZE as u32) as usize;
        let next = u16::from_le_bytes([sector[offset], sector[offset + 1]]);
        if next >= FAT16_EOC_START {
            return Ok(None);
        }
        if next < 2 || next == FAT16_BAD_CLUSTER || next >= FAT16_RESERVED_START {
            return Err(Fat16Error::CorruptClusterChain);
        }
        Ok(Some(next))
    }
}

fn looks_like_fat_boot_sector(boot: &[u8; SECTOR_SIZE]) -> bool {
    boot[510..512] == [0x55, 0xaa]
        && read_u16(boot, 11) as usize == SECTOR_SIZE
        && boot[13] != 0
        && boot[13].is_power_of_two()
        && read_u16(boot, 14) != 0
        && boot[16] != 0
        && read_u16(boot, 17) != 0
        && read_u16(boot, 22) != 0
}

fn parse_boot_sector(boot: &[u8; SECTOR_SIZE], device_sectors: u64) -> Result<Fat16, Fat16Error> {
    if boot[510] != 0x55 || boot[511] != 0xaa {
        return Err(Fat16Error::InvalidBootSector);
    }
    let bytes_per_sector = read_u16(boot, 11);
    let sectors_per_cluster = boot[13];
    let reserved_sectors = read_u16(boot, 14) as u32;
    let fat_count = boot[16] as u32;
    let root_entries = read_u16(boot, 17) as u32;
    let total16 = read_u16(boot, 19) as u32;
    let sectors_per_fat = read_u16(boot, 22) as u32;
    let total_sectors = if total16 != 0 {
        total16
    } else {
        read_u32(boot, 32)
    };

    if bytes_per_sector as usize != SECTOR_SIZE
        || sectors_per_cluster == 0
        || !sectors_per_cluster.is_power_of_two()
        || reserved_sectors == 0
        || fat_count == 0
        || root_entries == 0
        || sectors_per_fat == 0
        || total_sectors == 0
    {
        return Err(Fat16Error::InvalidBootSector);
    }
    if total_sectors as u64 > device_sectors {
        return Err(Fat16Error::VolumeOutsideDevice);
    }

    let root_bytes = root_entries
        .checked_mul(ROOT_ENTRY_SIZE as u32)
        .ok_or(Fat16Error::InvalidBootSector)?;
    let root_sectors = root_bytes.div_ceil(SECTOR_SIZE as u32);
    let fat_span = fat_count
        .checked_mul(sectors_per_fat)
        .ok_or(Fat16Error::InvalidBootSector)?;
    let root_start = reserved_sectors
        .checked_add(fat_span)
        .ok_or(Fat16Error::InvalidBootSector)?;
    let data_start = root_start
        .checked_add(root_sectors)
        .ok_or(Fat16Error::InvalidBootSector)?;
    if data_start >= total_sectors {
        return Err(Fat16Error::InvalidBootSector);
    }
    let data_sectors = total_sectors - data_start;
    let cluster_count = data_sectors / sectors_per_cluster as u32;
    if !(FAT16_MIN_CLUSTERS..=FAT16_MAX_CLUSTERS).contains(&cluster_count) {
        return Err(Fat16Error::UnsupportedVolume);
    }
    let fat_entries = sectors_per_fat
        .checked_mul(SECTOR_SIZE as u32)
        .ok_or(Fat16Error::InvalidBootSector)?
        / 2;
    if fat_entries < cluster_count + 2 {
        return Err(Fat16Error::InvalidBootSector);
    }

    Ok(Fat16 {
        partition_start: 0,
        sectors_per_cluster,
        fat_start: reserved_sectors,
        sectors_per_fat,
        root_start,
        root_sectors,
        data_start,
        cluster_count,
    })
}

#[inline]
fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

#[inline]
fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

#[cfg(test)]
mod tests {
    use super::{parse_boot_sector, Fat16Error, SECTOR_SIZE};

    fn fixture_boot_sector() -> [u8; SECTOR_SIZE] {
        let mut boot = [0u8; SECTOR_SIZE];
        boot[11..13].copy_from_slice(&512u16.to_le_bytes());
        boot[13] = 1;
        boot[14..16].copy_from_slice(&1u16.to_le_bytes());
        boot[16] = 2;
        boot[17..19].copy_from_slice(&512u16.to_le_bytes());
        boot[19..21].copy_from_slice(&8192u16.to_le_bytes());
        boot[21] = 0xf8;
        boot[22..24].copy_from_slice(&32u16.to_le_bytes());
        boot[510] = 0x55;
        boot[511] = 0xaa;
        boot
    }

    #[test]
    fn parses_fat16_volume_geometry() {
        let volume = parse_boot_sector(&fixture_boot_sector(), 8192).unwrap();
        assert_eq!(volume.fat_start, 1);
        assert_eq!(volume.root_start, 65);
        assert_eq!(volume.root_sectors, 32);
        assert_eq!(volume.data_start, 97);
        assert_eq!(volume.cluster_count, 8095);
    }

    #[test]
    fn rejects_invalid_signature_and_device_overrun() {
        let mut boot = fixture_boot_sector();
        boot[511] = 0;
        assert_eq!(
            parse_boot_sector(&boot, 8192),
            Err(Fat16Error::InvalidBootSector)
        );
        assert_eq!(
            parse_boot_sector(&fixture_boot_sector(), 100),
            Err(Fat16Error::VolumeOutsideDevice)
        );
    }

    #[test]
    fn rejects_fat12_sized_volumes_instead_of_mislabeling_them_fat16() {
        let mut boot = fixture_boot_sector();
        boot[19..21].copy_from_slice(&4096u16.to_le_bytes());
        assert_eq!(
            parse_boot_sector(&boot, 8192),
            Err(Fat16Error::UnsupportedVolume)
        );
    }
}
