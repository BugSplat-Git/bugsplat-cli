//! Reader for `bugsplat-replay.bsr`, the BSR1 ring of JPEG frames the game engine SDKs attach
//! to a crash report. It implements the format's reader rule and nothing more: the blob comes
//! from a crashed process, so every field is checked before it is used.

const MAGIC: &[u8; 8] = b"BSREPLAY";
const HEADER_SIZE: usize = 128;
const MAX_SLOTS: u32 = 120;
const MAX_SLOT_CAPACITY: u32 = 1024 * 1024;
/// The largest replay worth loading: every slot at its largest, plus 1 MiB for the
/// header and slot directory, which take 4 KiB in the SDKs' rings.
pub const MAX_FILE_SIZE: u64 = MAX_SLOTS as u64 * MAX_SLOT_CAPACITY as u64 + 1024 * 1024;
const MIN_ENTRY_SIZE: u32 = 32;

pub const CONTENT_TYPE_JPEG: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub slot_count: u32,
    pub slot_capacity: u32,
    pub data_offset: u32,
    pub total_size: u32,
    pub content_type: u32,
    pub interval_ms: u32,
    pub max_width: u16,
    pub max_height: u16,
    pub session_start_micros: i64,
    pub sdk: String,
    pub sdk_version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame<'a> {
    pub seq: u32,
    pub slot: u32,
    pub width: u16,
    pub height: u16,
    pub capture_time_micros: i64,
    pub data: &'a [u8],
}

#[derive(Debug)]
pub struct Replay<'a> {
    pub header: Header,
    /// Oldest first.
    pub frames: Vec<Frame<'a>>,
    /// Slots that were written to but fail the reader rule: torn, corrupt or cut off.
    pub invalid_slots: usize,
}

/// `None` when `blob` is not a BSR1 replay.
pub fn read(blob: &[u8]) -> Option<Replay<'_>> {
    let header = blob.get(..HEADER_SIZE)?;
    if &header[..8] != MAGIC || u16_at(header, 8) != 1 {
        return None;
    }
    if crc32(&header[..124]) != u32_at(header, 124) {
        return None;
    }
    let header_size = u32_at(header, 12);
    let slot_count = u32_at(header, 16);
    let slot_capacity = u32_at(header, 20);
    let directory_offset = u32_at(header, 24);
    let entry_size = u32_at(header, 28);
    let data_offset = u32_at(header, 32);
    if (header_size as usize) < HEADER_SIZE
        || !(1..=MAX_SLOTS).contains(&slot_count)
        || slot_capacity > MAX_SLOT_CAPACITY
        || entry_size < MIN_ENTRY_SIZE
        || u64::from(data_offset)
            < u64::from(directory_offset) + u64::from(slot_count) * u64::from(entry_size)
    {
        return None;
    }

    let mut frames = Vec::new();
    let mut invalid_slots = 0;
    for slot in 0..slot_count {
        let start = u64::from(directory_offset) + u64::from(slot) * u64::from(entry_size);
        let Some(entry) = range(blob, start, 32) else {
            continue;
        };
        let seq = u32_at(entry, 0);
        if seq == 0 {
            continue;
        }
        let length = u32_at(entry, 4);
        let payload_start = u64::from(data_offset) + u64::from(slot) * u64::from(slot_capacity);
        let payload = (seq.is_multiple_of(2) && length <= slot_capacity)
            .then(|| range(blob, payload_start, u64::from(length)))
            .flatten()
            .filter(|payload| entry_crc(entry, payload) == u32_at(entry, 8));
        match payload {
            Some(data) => frames.push(Frame {
                seq,
                slot,
                width: u16_at(entry, 12),
                height: u16_at(entry, 14),
                capture_time_micros: i64_at(entry, 16),
                data,
            }),
            None => invalid_slots += 1,
        }
    }
    frames.sort_by_key(|frame| frame.seq);

    Some(Replay {
        header: Header {
            slot_count,
            slot_capacity,
            data_offset,
            total_size: u32_at(header, 36),
            content_type: u32_at(header, 40),
            interval_ms: u32_at(header, 44),
            max_width: u16_at(header, 48),
            max_height: u16_at(header, 50),
            session_start_micros: i64_at(header, 56),
            sdk: text(&header[64..80]),
            sdk_version: text(&header[80..96]),
        },
        frames,
        invalid_slots,
    })
}

pub fn is_bsr(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}

fn range(blob: &[u8], start: u64, length: u64) -> Option<&[u8]> {
    let start = usize::try_from(start).ok()?;
    let end = start.checked_add(usize::try_from(length).ok()?)?;
    blob.get(start..end)
}

fn u16_at(bytes: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([bytes[at], bytes[at + 1]])
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn i64_at(bytes: &[u8], at: usize) -> i64 {
    i64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}

/// A NUL-padded UTF-8 field, without anything that could disturb a terminal or a page.
fn text(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end])
        .chars()
        .filter(|c| !c.is_control())
        .collect()
}

pub fn crc32(bytes: &[u8]) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(bytes);
    hasher.finalize()
}

/// A slot's CRC covers its committed seq and the rest of its directory entry as well as the
/// payload, so a copy taken while the slot was rewritten, holding the old seq next to the new
/// frame, fails it rather than putting the new frame in the old one's place.
fn entry_crc(entry: &[u8], payload: &[u8]) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&entry[..8]);
    hasher.update(&entry[12..32]);
    hasher.update(payload);
    hasher.finalize()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::Value;

    use super::*;

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/replay")
    }

    fn golden(name: &str) -> (Vec<u8>, Value) {
        let dir = fixtures();
        let blob = std::fs::read(dir.join(format!("{name}.bsr"))).unwrap();
        let expected = std::fs::read_to_string(dir.join(format!("{name}.expected.json"))).unwrap();
        (blob, serde_json::from_str(&expected).unwrap())
    }

    fn check(name: &str) {
        let (blob, expected) = golden(name);
        let replay = read(&blob);
        assert_eq!(replay.is_some(), expected["valid"], "{name}: valid");
        let Some(replay) = replay else {
            return;
        };
        let header = &expected["header"];
        let h = &replay.header;
        assert_eq!(h.slot_count, header["slotCount"], "{name}");
        assert_eq!(h.slot_capacity, header["slotCapacity"], "{name}");
        assert_eq!(h.interval_ms, header["intervalMs"], "{name}");
        assert_eq!(h.max_width, header["maxWidth"], "{name}");
        assert_eq!(h.max_height, header["maxHeight"], "{name}");
        assert_eq!(h.sdk, header["sdk"], "{name}");
        assert_eq!(h.sdk_version, header["sdkVersion"], "{name}");
        assert_eq!(h.content_type, header["contentType"], "{name}");
        assert_eq!(
            h.session_start_micros, header["sessionStartMicros"],
            "{name}"
        );
        assert_eq!(h.data_offset, header["dataOffset"], "{name}");
        assert_eq!(h.total_size, header["totalSize"], "{name}");

        let frames: Vec<Value> = replay
            .frames
            .iter()
            .map(|f| {
                serde_json::json!({
                    "seq": f.seq,
                    "slot": f.slot,
                    "length": f.data.len(),
                    "width": f.width,
                    "height": f.height,
                    "captureTimeMicros": f.capture_time_micros,
                })
            })
            .collect();
        assert_eq!(Value::from(frames), expected["frames"], "{name}: frames");
        assert_eq!(replay.invalid_slots, expected["invalidSlots"], "{name}");
        for frame in &replay.frames {
            assert!(frame.data.starts_with(&[0xFF, 0xD8]), "{name}: not a JPEG");
        }
    }

    #[test]
    fn golden_vectors() {
        let mut names: Vec<String> = std::fs::read_dir(fixtures())
            .unwrap()
            .filter_map(|entry| {
                let name = entry.unwrap().file_name().into_string().unwrap();
                name.strip_suffix(".bsr").map(str::to_string)
            })
            .collect();
        names.sort();
        assert!(names.len() >= 10, "{names:?}");
        for name in names {
            check(&name);
        }
    }

    #[test]
    fn crc32_is_the_zip_crc() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    fn with_header_crc(mut blob: Vec<u8>) -> Vec<u8> {
        let crc = crc32(&blob[..124]);
        blob[124..128].copy_from_slice(&crc.to_le_bytes());
        blob
    }

    fn patched(at: usize, bytes: &[u8]) -> Vec<u8> {
        let (mut blob, _) = golden("partial-ring");
        blob[at..at + bytes.len()].copy_from_slice(bytes);
        with_header_crc(blob)
    }

    #[test]
    fn short_or_foreign_blobs_are_not_replays() {
        let (blob, _) = golden("partial-ring");
        assert!(read(&blob[..127]).is_none());
        assert!(read(&[]).is_none());
        assert!(read(&patched(0, b"BSREPLAX")).is_none());
    }

    #[test]
    fn an_unknown_minor_version_is_read() {
        let blob = patched(10, &7u16.to_le_bytes());
        let replay = read(&blob).unwrap();
        assert_eq!(replay.frames.len(), 7);
    }

    #[test]
    fn header_sanity_limits_are_enforced() {
        for (at, value) in [
            (12, 127u32),
            (16, 0),
            (16, 121),
            (20, 1024 * 1024 + 1),
            (28, 31),
            (32, 128 + 32 * 20 - 1),
        ] {
            assert!(
                read(&patched(at, &value.to_le_bytes())).is_none(),
                "offset {at} = {value}"
            );
        }
    }

    #[test]
    fn huge_offsets_neither_panic_nor_read_out_of_bounds() {
        let blob = patched(24, &(u32::MAX - 10).to_le_bytes());
        assert!(read(&blob).is_none());

        let (mut blob, _) = golden("partial-ring");
        blob[32..36].copy_from_slice(&u32::MAX.to_le_bytes());
        let blob = with_header_crc(blob);
        let replay = read(&blob).unwrap();
        assert!(replay.frames.is_empty());
        assert_eq!(replay.invalid_slots, 7);
    }

    #[test]
    fn a_length_over_the_slot_capacity_is_invalid() {
        let (mut blob, _) = golden("partial-ring");
        let entry = 128 + 32 * 2;
        blob[entry + 4..entry + 8].copy_from_slice(&4097u32.to_le_bytes());
        let replay = read(&blob).unwrap();
        assert_eq!(replay.frames.len(), 6);
        assert_eq!(replay.invalid_slots, 1);
    }

    #[test]
    fn a_blob_cut_inside_the_directory_keeps_the_entries_present() {
        let (blob, _) = golden("partial-ring");
        let replay = read(&blob[..128 + 32 * 3 + 5]).unwrap();
        assert!(replay.frames.is_empty());
        assert_eq!(replay.invalid_slots, 3);
    }

    /// The golden `stale-seq` file holds one such copy; this builds another from a writer's output:
    /// an even seq other than the one slot 2 was committed with, then a capture time changed.
    #[test]
    fn a_copy_with_an_old_seq_and_a_new_frame_is_dropped() {
        let (blob, _) = golden("partial-ring");
        let entry = 128 + 32 * 2;
        assert_eq!(u32_at(&blob, entry), 6);
        let mut torn = blob.clone();
        torn[entry..entry + 4].copy_from_slice(&2u32.to_le_bytes());
        let replay = read(&torn).unwrap();
        assert_eq!(replay.invalid_slots, 1);
        assert!(replay.frames.iter().all(|f| f.slot != 2));

        let mut torn = blob;
        torn[entry + 16] ^= 1;
        assert_eq!(read(&torn).unwrap().invalid_slots, 1);
    }

    #[test]
    fn text_fields_drop_control_characters() {
        assert_eq!(text(b"uni\x1b[2Jty\0\0\0"), "uni[2Jty");
        assert_eq!(text(b"0123456789abcdef"), "0123456789abcdef");
    }
}
