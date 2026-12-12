use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// Where a minidump says it was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MinidumpOs {
    Windows,
    Other,
}

/// What the start of a file says it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Minidump {
    No,
    /// `None` when the dump has no readable system information.
    Yes(Option<MinidumpOs>),
}

const SYSTEM_INFO_STREAM: u32 = 7;
const MAX_STREAMS: u32 = 4096;

/// Reads the header and the system information stream, which records the operating system
/// the dump was made on.
pub fn minidump(path: &Path) -> io::Result<Minidump> {
    let mut file = File::open(path)?;
    let mut header = [0u8; 16];
    if !read_fully(&mut file, &mut header)? || &header[..4] != b"MDMP" {
        return Ok(Minidump::No);
    }
    Ok(Minidump::Yes(os(&mut file, &header)?))
}

fn os(file: &mut File, header: &[u8; 16]) -> io::Result<Option<MinidumpOs>> {
    let streams = u32_at(header, 8).min(MAX_STREAMS);
    file.seek(SeekFrom::Start(u64::from(u32_at(header, 12))))?;
    for _ in 0..streams {
        let mut entry = [0u8; 12];
        if !read_fully(file, &mut entry)? {
            return Ok(None);
        }
        if u32_at(&entry, 0) != SYSTEM_INFO_STREAM {
            continue;
        }
        if u32_at(&entry, 4) < 24 {
            return Ok(None);
        }
        // PlatformId, 20 bytes into MINIDUMP_SYSTEM_INFO: VER_PLATFORM_* (0 to 3) on
        // Windows, Breakpad's MD_OS_* (0x8000 and up) everywhere else.
        file.seek(SeekFrom::Start(u64::from(u32_at(&entry, 8)) + 20))?;
        let mut platform = [0u8; 4];
        if !read_fully(file, &mut platform)? {
            return Ok(None);
        }
        return Ok(Some(if u32::from_le_bytes(platform) < 0x8000 {
            MinidumpOs::Windows
        } else {
            MinidumpOs::Other
        }));
    }
    Ok(None)
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("four bytes"))
}

/// False when the file ends first.
fn read_fully(file: &mut File, buffer: &mut [u8]) -> io::Result<bool> {
    match file.read_exact(buffer) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dump(platform_id: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"MDMP");
        bytes.extend_from_slice(&0xa793u32.to_le_bytes());
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&32u32.to_le_bytes());
        bytes.extend_from_slice(&[0; 16]);
        for (kind, size, rva) in [(3u32, 0u32, 0u32), (SYSTEM_INFO_STREAM, 56, 56)] {
            bytes.extend_from_slice(&kind.to_le_bytes());
            bytes.extend_from_slice(&size.to_le_bytes());
            bytes.extend_from_slice(&rva.to_le_bytes());
        }
        let mut system_info = [0u8; 56];
        system_info[20..24].copy_from_slice(&platform_id.to_le_bytes());
        bytes.extend_from_slice(&system_info);
        bytes
    }

    fn sniff(contents: &[u8]) -> Minidump {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("crash.dmp");
        std::fs::write(&path, contents).unwrap();
        minidump(&path).unwrap()
    }

    #[test]
    fn a_windows_minidump() {
        assert_eq!(sniff(&dump(2)), Minidump::Yes(Some(MinidumpOs::Windows)));
    }

    #[test]
    fn a_minidump_made_elsewhere() {
        for platform_id in [0x8101, 0x8201, 0x8203] {
            assert_eq!(
                sniff(&dump(platform_id)),
                Minidump::Yes(Some(MinidumpOs::Other)),
                "{platform_id:#x}"
            );
        }
    }

    #[test]
    fn a_minidump_without_system_information() {
        assert_eq!(sniff(&dump(2)[..40]), Minidump::Yes(None));
        let mut no_stream = dump(2);
        no_stream[44..48].copy_from_slice(&9u32.to_le_bytes());
        assert_eq!(sniff(&no_stream), Minidump::Yes(None));
    }

    #[test]
    fn other_files_are_not_minidumps() {
        assert_eq!(sniff(b""), Minidump::No);
        assert_eq!(sniff(b"MDM"), Minidump::No);
        assert_eq!(sniff(b"PK\x03\x04 a zip archive, not a dump"), Minidump::No);
        assert_eq!(
            sniff(b"Error: boom\n    at main (app.js:1:1)\n"),
            Minidump::No
        );
    }
}
