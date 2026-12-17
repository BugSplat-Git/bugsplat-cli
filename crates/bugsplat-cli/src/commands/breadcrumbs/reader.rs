//! Reader for the breadcrumb files SDKs attach to a crash report: `bugsplat-breadcrumbs.bsb`, the
//! BSB1 ring of breadcrumbs and log lines from the game engine and native SDKs, and Electron's
//! `bugsplat-breadcrumbs.ndjson`. It implements the formats' reader rule and nothing more: a
//! `.bsb` comes from a crashed process, so every field is checked before it is used.

use serde::{Serialize, Serializer};
use serde_json::{Map, Value};

const MAGIC: &[u8; 8] = b"BSCRUMBS";
const HEADER_SIZE: usize = 128;
const SLOT_HEADER: usize = 40;
const MAX_CATEGORY: usize = 64;
const LEVELS: [&str; 5] = ["debug", "info", "warning", "error", "fatal"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Breadcrumb,
    Log,
}

/// One entry in the normalized model every viewer and API returns.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub kind: Kind,
    #[serde(serialize_with = "milliseconds")]
    pub time_ms: f64,
    #[serde(serialize_with = "milliseconds")]
    pub last_time_ms: f64,
    pub repeat: u32,
    pub level: &'static str,
    pub category: String,
    pub message: String,
    pub data: Option<Map<String, Value>>,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Breadcrumbs {
    pub sdk: String,
    pub sdk_version: String,
    #[serde(serialize_with = "milliseconds")]
    pub session_start_ms: f64,
    pub session_id: String,
    /// Slots, or ndjson lines, that fail the reader rule: torn, corrupt or cut off.
    pub invalid_entries: usize,
    pub skipped_lanes: usize,
    /// By time. At equal times a BSB1 file puts breadcrumbs before log lines, then entry number;
    /// an ndjson file keeps its own line order, as the web app's reader does.
    pub entries: Vec<Entry>,
}

pub fn is_bsb(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC)
}

/// `None` when `blob` is not a BSB1 breadcrumb file.
pub fn read_bsb(blob: &[u8]) -> Option<Breadcrumbs> {
    let header = blob.get(..HEADER_SIZE)?;
    if &header[..8] != MAGIC
        || u16_at(header, 8) != 1
        || crc32(&header[..124]) != u32_at(header, 124)
    {
        return None;
    }
    let header_size = u32_at(header, 12);
    let lane_count = u32_at(header, 16);
    let table_offset = u64::from(u32_at(header, 20));
    let entry_size = u64::from(u32_at(header, 24));
    if (header_size as usize) < HEADER_SIZE
        || !(1..=4).contains(&lane_count)
        || entry_size < 32
        || table_offset + u64::from(lane_count) * entry_size > blob.len() as u64
    {
        return None;
    }

    let mut entries = Vec::new();
    let mut invalid_entries = 0;
    let mut skipped_lanes = 0;
    for lane in 0..u64::from(lane_count) {
        let at = table_offset + lane * entry_size;
        let lane_entry = range(blob, at, 32)?;
        let kind = match u32_at(lane_entry, 0) {
            1 => Some(Kind::Breadcrumb),
            2 => Some(Kind::Log),
            _ => None,
        };
        let slots = u32_at(lane_entry, 4);
        let slot_size = u32_at(lane_entry, 8);
        let slots_offset = u64::from(u32_at(lane_entry, 12));
        let (Some(kind), true, true, true) = (
            kind,
            crc32(&lane_entry[..16]) == u32_at(lane_entry, 16),
            (1..=4096).contains(&slots),
            (128..=4096).contains(&slot_size),
        ) else {
            skipped_lanes += 1;
            continue;
        };
        for index in 0..u64::from(slots) {
            let Some(slot) = range(
                blob,
                slots_offset + index * u64::from(slot_size),
                u64::from(slot_size),
            ) else {
                break;
            };
            let seq = u32_at(slot, 0);
            if seq == 0 {
                continue;
            }
            match read_slot(slot, seq, kind) {
                Some(entry) => entries.push(entry),
                None => invalid_entries += 1,
            }
        }
    }
    entries.sort_by(|(a, a_seq), (b, b_seq)| {
        a.time_ms
            .total_cmp(&b.time_ms)
            .then(a.kind.cmp(&b.kind))
            .then(a_seq.cmp(b_seq))
    });

    Some(Breadcrumbs {
        sdk: text_field(&header[40..56]),
        sdk_version: text_field(&header[56..72]),
        session_start_ms: i64_at(header, 32) as f64 / 1000.0,
        session_id: header[72..88].iter().map(|b| format!("{b:02x}")).collect(),
        invalid_entries,
        skipped_lanes,
        entries: entries.into_iter().map(|(entry, _)| entry).collect(),
    })
}

fn read_slot(slot: &[u8], seq: u32, kind: Kind) -> Option<(Entry, u32)> {
    let level = usize::from(slot[28]);
    let repeat = u32_at(slot, 24);
    let category_len = usize::from(u16_at(slot, 30));
    let message_len = usize::from(u16_at(slot, 32));
    let data_len = usize::from(u16_at(slot, 34));
    let used = SLOT_HEADER + category_len + message_len + data_len;
    if !seq.is_multiple_of(2)
        || level >= LEVELS.len()
        || repeat < 1
        || category_len > MAX_CATEGORY
        || used > slot.len()
        || slot_crc(slot, used) != u32_at(slot, 4)
    {
        return None;
    }
    let body = &slot[SLOT_HEADER..used];
    let (category, rest) = body.split_at(category_len);
    let (message, data) = rest.split_at(message_len);
    let data = (!data.is_empty())
        .then(|| serde_json::from_str::<Value>(&String::from_utf8_lossy(data)).ok())
        .flatten();
    let entry = Entry {
        kind,
        time_ms: i64_at(slot, 8) as f64 / 1000.0,
        last_time_ms: i64_at(slot, 16) as f64 / 1000.0,
        repeat,
        level: LEVELS[level],
        category: category_or_default(String::from_utf8_lossy(category).into_owned()),
        message: String::from_utf8_lossy(message).into_owned(),
        data: object(data),
        truncated: slot[29] & 3 != 0,
    };
    Some((entry, seq / 2))
}

/// Editors and some tools put a byte order mark at the start of a UTF-8 file.
pub fn without_bom(bytes: &[u8]) -> &[u8] {
    bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes)
}

/// `None` when `bytes` is not a breadcrumb ndjson file.
pub fn read_ndjson(bytes: &[u8]) -> Option<Breadcrumbs> {
    let text = String::from_utf8_lossy(without_bom(bytes));
    let mut lines = text.split('\n');
    let header: Value = serde_json::from_str(lines.next()?).ok()?;
    if header.get("kind")?.as_str()? != "header"
        || header.get("format")?.as_str()? != "bugsplat-breadcrumbs"
        || header.get("version")?.as_f64()? != 1.0
    {
        return None;
    }

    let mut entries = Vec::new();
    let mut invalid_entries = 0;
    for (number, line) in lines.enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<Value>(line)
            .ok()
            .and_then(ndjson_entry)
        {
            Some(entry) => entries.push((entry, number)),
            None => invalid_entries += 1,
        }
    }
    entries.sort_by(|(a, a_line), (b, b_line)| {
        a.time_ms.total_cmp(&b.time_ms).then(a_line.cmp(b_line))
    });

    let string = |key: &str| {
        header
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    Some(Breadcrumbs {
        sdk: string("sdk"),
        sdk_version: string("sdkVersion"),
        session_start_ms: header
            .get("sessionStartMs")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        session_id: String::new(),
        invalid_entries,
        skipped_lanes: 0,
        entries: entries.into_iter().map(|(entry, _)| entry).collect(),
    })
}

fn ndjson_entry(mut item: Value) -> Option<Entry> {
    let kind = match item.get("kind")?.as_str()? {
        "breadcrumb" => Kind::Breadcrumb,
        "log" => Kind::Log,
        _ => return None,
    };
    let time_ms = item.get("timeMs")?.as_f64()?;
    let message = item.get("message")?.as_str()?.to_string();
    let level = item.get("level").and_then(Value::as_str);
    Some(Entry {
        kind,
        time_ms,
        last_time_ms: item
            .get("lastTimeMs")
            .and_then(Value::as_f64)
            .unwrap_or(time_ms),
        repeat: item
            .get("repeat")
            .and_then(Value::as_u64)
            .and_then(|repeat| u32::try_from(repeat).ok())
            .filter(|&repeat| repeat >= 1)
            .unwrap_or(1),
        level: LEVELS
            .into_iter()
            .find(|&known| Some(known) == level)
            .unwrap_or("info"),
        category: category_or_default(
            item.get("category")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        ),
        message,
        data: object(item.get_mut("data").map(Value::take)),
        truncated: item.get("truncated").and_then(Value::as_bool) == Some(true),
    })
}

fn object(value: Option<Value>) -> Option<Map<String, Value>> {
    match value {
        Some(Value::Object(map)) => Some(map),
        _ => None,
    }
}

fn category_or_default(category: String) -> String {
    if category.is_empty() {
        "default".to_string()
    } else {
        category
    }
}

/// Whole milliseconds print as integers; a binary file's microseconds keep their fraction.
fn milliseconds<S: Serializer>(value: &f64, serializer: S) -> Result<S::Ok, S::Error> {
    milliseconds_value(*value).serialize(serializer)
}

pub fn milliseconds_value(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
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

fn text_field(field: &[u8]) -> String {
    let end = field
        .iter()
        .rposition(|&b| b != 0)
        .map_or(0, |last| last + 1);
    String::from_utf8_lossy(&field[..end]).into_owned()
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(bytes);
    hasher.finalize()
}

/// A slot's CRC covers its committed seq (bytes 0..4) as well as bytes 8..used, so a copy taken
/// while the slot was rewritten, holding the old seq next to the new entry, fails it rather than
/// putting the new entry in the old one's place.
fn slot_crc(slot: &[u8], used: usize) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    hasher.update(&slot[..4]);
    hasher.update(&slot[8..used]);
    hasher.finalize()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use serde_json::json;

    use super::*;

    fn fixtures() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/breadcrumbs")
    }

    fn read(path: &Path) -> Option<Breadcrumbs> {
        let bytes = std::fs::read(path).unwrap();
        if path.extension().is_some_and(|e| e == "ndjson") {
            read_ndjson(&bytes)
        } else {
            read_bsb(&bytes)
        }
    }

    /// The golden JSON in the normalized model: Unix milliseconds, and without the seq the
    /// golden files carry only to make the order testable.
    fn expected(path: &Path) -> Value {
        let golden: Value =
            serde_json::from_str(&std::fs::read_to_string(path.with_extension("json")).unwrap())
                .unwrap();
        if golden["valid"] == false {
            return Value::Null;
        }
        let entries: Vec<Value> = golden["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| {
                json!({
                    "kind": entry["kind"],
                    "timeUs": entry["timeUs"],
                    "lastTimeUs": entry["lastTimeUs"],
                    "repeat": entry["repeat"],
                    "level": entry["level"],
                    "category": entry["category"],
                    "message": entry["message"],
                    "data": entry["data"],
                    "truncated": entry["truncated"],
                })
            })
            .collect();
        json!({
            "sdk": golden["sdk"],
            "sdkVersion": golden["sdkVersion"],
            "sessionStartUs": golden["sessionStartUs"],
            "sessionId": golden["sessionId"],
            "invalidEntries": golden["invalidSlots"],
            "skippedLanes": golden["skippedLanes"],
            "entries": entries,
        })
    }

    fn actual(breadcrumbs: Option<Breadcrumbs>) -> Value {
        let Some(b) = breadcrumbs else {
            return Value::Null;
        };
        let us = |ms: f64| (ms * 1000.0).round() as i64;
        let entries: Vec<Value> = b
            .entries
            .iter()
            .map(|e| {
                json!({
                    "kind": e.kind,
                    "timeUs": us(e.time_ms),
                    "lastTimeUs": us(e.last_time_ms),
                    "repeat": e.repeat,
                    "level": e.level,
                    "category": e.category,
                    "message": e.message,
                    "data": e.data,
                    "truncated": e.truncated,
                })
            })
            .collect();
        json!({
            "sdk": b.sdk,
            "sdkVersion": b.sdk_version,
            "sessionStartUs": us(b.session_start_ms),
            "sessionId": b.session_id,
            "invalidEntries": b.invalid_entries,
            "skippedLanes": b.skipped_lanes,
            "entries": entries,
        })
    }

    #[test]
    fn every_golden_file_reads_as_expected() {
        let mut files: Vec<PathBuf> = std::fs::read_dir(fixtures())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.extension()
                    .is_some_and(|e| e == "bsb" || e == "ndjson")
            })
            .collect();
        files.sort();
        assert_eq!(files.len(), 14);
        for path in files {
            assert_eq!(actual(read(&path)), expected(&path), "{}", path.display());
        }
    }

    #[test]
    fn entries_serialize_as_the_normalized_model() {
        let basic = read(&fixtures().join("basic.bsb")).unwrap();
        assert_eq!(
            serde_json::to_value(&basic.entries[3]).unwrap(),
            json!({
                "kind": "breadcrumb",
                "timeMs": 1_796_650_006_300_i64,
                "lastTimeMs": 1_796_650_006_300_i64,
                "repeat": 1,
                "level": "warning",
                "category": "store",
                "message": "Purchase failed ⚠ réseau",
                "data": {"sku": "gems_100", "price": 4.99, "retry": true},
                "truncated": false,
            })
        );
        let mut entry = basic.entries[0].clone();
        entry.time_ms = 1_796_650_001_000.25;
        assert_eq!(
            serde_json::to_value(&entry).unwrap()["timeMs"],
            json!(1_796_650_001_000.25)
        );
    }

    #[test]
    fn an_ndjson_entry_keeps_its_truncated_mark() {
        let file = concat!(
            r#"{"kind":"header","format":"bugsplat-breadcrumbs","version":1}"#,
            "\n",
            r#"{"kind":"breadcrumb","timeMs":1,"message":"a","truncated":true}"#,
            "\n",
            r#"{"kind":"log","timeMs":2,"message":"b"}"#,
        );
        let read = read_ndjson(file.as_bytes()).unwrap();
        let marks: Vec<bool> = read.entries.iter().map(|e| e.truncated).collect();
        assert_eq!(marks, [true, false]);
    }

    fn with(blob: &[u8], at: usize, bytes: &[u8]) -> Vec<u8> {
        let mut changed = blob.to_vec();
        changed[at..at + bytes.len()].copy_from_slice(bytes);
        let crc = crc32(&changed[..124]);
        changed[124..128].copy_from_slice(&crc.to_le_bytes());
        changed
    }

    #[test]
    fn headers_outside_the_reader_rule_are_not_breadcrumbs() {
        let blob = std::fs::read(fixtures().join("basic.bsb")).unwrap();
        assert_eq!(read_bsb(&blob).unwrap().entries.len(), 5);
        let too_far = (blob.len() as u32).to_le_bytes();
        for (what, bad) in [
            ("format major 2", with(&blob, 8, &2u16.to_le_bytes())),
            ("header size", with(&blob, 12, &127u32.to_le_bytes())),
            ("no lanes", with(&blob, 16, &0u32.to_le_bytes())),
            ("five lanes", with(&blob, 16, &5u32.to_le_bytes())),
            ("lane table outside", with(&blob, 20, &too_far)),
            ("entry size", with(&blob, 24, &31u32.to_le_bytes())),
            ("short", blob[..127].to_vec()),
        ] {
            assert!(read_bsb(&bad).is_none(), "{what}");
        }
        assert!(
            read_bsb(&with(&blob, 10, &7u16.to_le_bytes())).is_some(),
            "an unknown minor is read"
        );
        assert_eq!(
            read_bsb(&blob[..192 + 256]).unwrap().entries.len(),
            1,
            "only the slots fully present"
        );

        for text in [
            "",
            "\n",
            r#"{"kind":"header","format":"bugsplat-breadcrumbs","version":2}"#,
            r#"{"kind":"header","format":"other","version":1}"#,
            r#"{"kind":"breadcrumb","timeMs":1,"message":"m"}"#,
        ] {
            assert!(read_ndjson(text.as_bytes()).is_none(), "{text}");
        }
    }

    /// The golden `stale-seq` file holds one such copy; this builds another from a writer's output:
    /// slot 0 of the breadcrumb lane, where entry 9 replaced entry 5, with entry 5's seq.
    #[test]
    fn a_copy_with_an_old_seq_and_new_contents_is_dropped() {
        let blob = std::fs::read(fixtures().join("wrapped.bsb")).unwrap();
        let slot = u32_at(&blob, 128 + 12) as usize;
        assert_eq!(u32_at(&blob, slot), 18);
        let before = read_bsb(&blob).unwrap();
        let mut torn = blob;
        torn[slot..slot + 4].copy_from_slice(&10u32.to_le_bytes());
        let after = read_bsb(&torn).unwrap();
        assert_eq!(after.invalid_entries, before.invalid_entries + 1);
        assert_eq!(after.entries.len(), before.entries.len() - 1);
    }

    #[test]
    fn hostile_lengths_never_read_past_the_blob() {
        let blob = std::fs::read(fixtures().join("basic.bsb")).unwrap();
        for at in [12, 20, 24] {
            read_bsb(&with(&blob, at, &u32::MAX.to_le_bytes()));
        }
        let mut lane = blob.clone();
        lane[128 + 12..128 + 16].copy_from_slice(&u32::MAX.to_le_bytes());
        let crc = crc32(&lane[128..144]);
        lane[144..148].copy_from_slice(&crc.to_le_bytes());
        assert_eq!(
            read_bsb(&lane).unwrap().entries.len(),
            2,
            "a lane whose slots lie outside yields nothing"
        );
    }
}
