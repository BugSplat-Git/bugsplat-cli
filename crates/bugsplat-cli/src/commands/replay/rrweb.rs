//! What the CLI can say about an rrweb recording without replaying it.

use serde::Serialize;
use serde_json::Value;

use super::archive::{ReplayFiles, base_name};
use super::time;

#[derive(Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Recording {
    pub recording: &'static str,
    pub segments: usize,
    pub events: usize,
    pub start: Option<String>,
    pub end: Option<String>,
    pub duration_seconds: f64,
}

/// `None` when `files` holds no rrweb recording.
pub fn find(files: &ReplayFiles) -> Option<Recording> {
    let manifest: Option<Value> = files
        .manifest
        .as_deref()
        .and_then(|bytes| serde_json::from_slice(bytes).ok());
    let is_rrweb = manifest
        .as_ref()
        .is_some_and(|m| m.get("format").and_then(Value::as_str) == Some("rrweb"));
    if !is_rrweb && (manifest.is_some() || files.segments.is_empty()) {
        return None;
    }

    let listed: Vec<String> = manifest
        .as_ref()
        .and_then(|m| m.get("files"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|name| base_name(name).to_ascii_lowercase())
        .filter(|name| files.segments.contains_key(name))
        .collect();
    let mut names: Vec<&String> = if listed.is_empty() {
        files.segments.keys().collect()
    } else {
        listed.iter().collect()
    };
    names.sort();
    names.dedup();

    let mut events = 0;
    let mut first: Option<f64> = None;
    let mut last: Option<f64> = None;
    for name in &names {
        for timestamp in timestamps(&files.segments[*name]) {
            events += 1;
            first = Some(first.map_or(timestamp, |t| t.min(timestamp)));
            last = Some(last.map_or(timestamp, |t| t.max(timestamp)));
        }
    }
    let as_iso = |ms: f64| time::iso((ms * 1000.0) as i64);
    Some(Recording {
        recording: "rrweb",
        segments: names.len(),
        events,
        start: first.map(as_iso),
        end: last.map(as_iso),
        duration_seconds: match (first, last) {
            (Some(first), Some(last)) => (last - first) / 1000.0,
            _ => 0.0,
        },
    })
}

/// One event per line. The last line of a segment is cut off when the app crashed while
/// writing it, so a line that doesn't parse is skipped.
fn timestamps(segment: &[u8]) -> impl Iterator<Item = f64> + '_ {
    segment.split(|&b| b == b'\n').filter_map(|line| {
        let event: Value = serde_json::from_slice(line).ok()?;
        event.get("type")?.as_u64()?;
        event.get("timestamp")?.as_f64().filter(|t| t.is_finite())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(manifest: Option<&str>, segments: &[(&str, &str)]) -> ReplayFiles {
        ReplayFiles {
            manifest: manifest.map(|m| m.as_bytes().to_vec()),
            segments: segments
                .iter()
                .map(|(name, text)| (name.to_string(), text.as_bytes().to_vec()))
                .collect(),
            ..ReplayFiles::default()
        }
    }

    #[test]
    fn counts_events_and_skips_a_cut_off_last_line() {
        let manifest = r#"{"version":1,"sdk":"electron","format":"rrweb","files":["bugsplat-replay-1.rrweb.ndjson","bugsplat-replay-0.rrweb.ndjson"]}"#;
        let found = find(&files(
            Some(manifest),
            &[
                (
                    "bugsplat-replay-1.rrweb.ndjson",
                    "{\"type\":4,\"timestamp\":1796688000000}\n{\"type\":2,\"timestamp\":1796688000500}\n",
                ),
                (
                    "bugsplat-replay-0.rrweb.ndjson",
                    "{\"type\":3,\"timestamp\":1796688015000}\n{\"type\":3,\"timest",
                ),
            ],
        ))
        .unwrap();
        assert_eq!(found.segments, 2);
        assert_eq!(found.events, 3);
        assert_eq!(found.start.as_deref(), Some("2026-12-08T00:00:00.000Z"));
        assert_eq!(found.end.as_deref(), Some("2026-12-08T00:00:15.000Z"));
        assert_eq!(found.duration_seconds, 15.0);
    }

    #[test]
    fn segments_without_a_manifest_are_rrweb() {
        let found = find(&files(None, &[("bugsplat-replay-0.rrweb.ndjson", "")])).unwrap();
        assert_eq!(found.events, 0);
        assert_eq!(found.start, None);
    }

    #[test]
    fn a_frames_manifest_is_not_rrweb() {
        assert!(find(&files(Some(r#"{"frames":[]}"#), &[])).is_none());
        assert!(find(&files(None, &[])).is_none());
    }
}
