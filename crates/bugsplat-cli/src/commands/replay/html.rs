//! The offline viewer BugSplat's web app also uses, without its breadcrumbs list. The template's
//! Content-Security-Policy pins its script by hash: it is embedded byte for byte and only the
//! data placeholder is replaced.

use base64::Engine;
use serde_json::{Value, json};

use super::bsr::Replay;
use super::time;

const VIEWER: &str = include_str!("viewer.html");
const PLACEHOLDER: &str = "__BUGSPLAT_REPLAY_DATA__";
const DEFAULT_INTERVAL_MS: u32 = 1000;

/// Whether every frame has a capture time; without one the frames have no times at all.
pub fn has_times(replay: &Replay) -> bool {
    replay.frames.iter().all(|f| f.capture_time_micros > 0)
}

/// Seconds from the first frame to the last. `None` when the frames have no times, or when the
/// clock moved back in between: frames are in sequence order, so the last can be the earlier one.
pub fn duration_seconds(replay: &Replay) -> Option<f64> {
    let (first, last) = (replay.frames.first()?, replay.frames.last()?);
    (has_times(replay) && last.capture_time_micros >= first.capture_time_micros)
        .then(|| (last.capture_time_micros - first.capture_time_micros) as f64 / 1_000_000.0)
}

/// The viewer's data: `version`, `kind`, `title`, `sdk`, `intervalMs`, `width`, `height`,
/// `generatedAt`, and `frames` of `{mime, data, offsetMs, capturedAt}`, oldest first. Without
/// `embed_frames` the frames have no `mime` or `data`, for `frames_json`.
pub fn export_data(
    replay: &Replay,
    title: &str,
    generated_at_micros: i64,
    embed_frames: bool,
) -> Value {
    let header = &replay.header;
    let last = replay.frames.last();
    let last_time = last.map_or(0, |f| f.capture_time_micros);
    let has_times = has_times(replay);
    let or_null = |value: u16| {
        if value == 0 {
            Value::Null
        } else {
            json!(value)
        }
    };
    let width = last.map_or(0, |f| f.width);
    let height = last.map_or(0, |f| f.height);
    let frames: Vec<Value> = replay
        .frames
        .iter()
        .map(|frame| {
            let (offset, captured) = if has_times {
                let offset_micros = frame.capture_time_micros.saturating_sub(last_time);
                (
                    json!(offset_micros.saturating_add(500).div_euclid(1000)),
                    json!(time::iso(frame.capture_time_micros)),
                )
            } else {
                (Value::Null, Value::Null)
            };
            if embed_frames {
                json!({
                    "mime": "image/jpeg",
                    "data": base64::engine::general_purpose::STANDARD.encode(frame.data),
                    "offsetMs": offset,
                    "capturedAt": captured,
                })
            } else {
                json!({ "offsetMs": offset, "capturedAt": captured })
            }
        })
        .collect();
    json!({
        "version": 1,
        "kind": "frames",
        "title": title,
        "sdk": if header.sdk.is_empty() { Value::Null } else { json!(header.sdk) },
        "intervalMs": if header.interval_ms == 0 { DEFAULT_INTERVAL_MS } else { header.interval_ms },
        "width": or_null(if width == 0 { header.max_width } else { width }),
        "height": or_null(if height == 0 { header.max_height } else { height }),
        "generatedAt": time::iso(generated_at_micros),
        "frames": frames,
    })
}

pub fn page(data: &Value) -> String {
    VIEWER.replacen(PLACEHOLDER, &data.to_string().replace('<', "\\u003c"), 1)
}

/// `frames.json` for `--format frames`: the viewer's data with each frame's file name in place
/// of its bytes.
pub fn frames_json(data: &Value, files: &[String]) -> Value {
    let mut document = data.clone();
    let frames: Vec<Value> = data["frames"]
        .as_array()
        .into_iter()
        .flatten()
        .zip(files)
        .map(|(frame, file)| {
            json!({
                "file": file,
                "offsetMs": frame["offsetMs"],
                "capturedAt": frame["capturedAt"],
            })
        })
        .collect();
    document["frames"] = Value::from(frames);
    document
}

pub fn frame_file_name(index: usize, frame: &Value) -> String {
    let time = frame["capturedAt"]
        .as_str()
        .map(|at| format!("-{}", at.replace(':', "-")))
        .unwrap_or_default();
    format!("frame-{:03}{time}.jpg", index + 1)
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    const GENERATED_AT: i64 = 1_796_644_800_000_000;

    fn fixture(name: &str) -> Vec<u8> {
        std::fs::read(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/replay")
                .join(name),
        )
        .unwrap()
    }

    #[test]
    fn pages_and_frames_json_carry_every_frame_oldest_first() {
        let blob = fixture("wrapped-ring.bsr");
        let replay = super::super::bsr::read(&blob).unwrap();
        let data = export_data(&replay, "Replay for crash 42", GENERATED_AT, true);
        assert_eq!(data["kind"], "frames");
        assert_eq!(data["title"], "Replay for crash 42");
        assert_eq!(data["generatedAt"], "2026-12-07T12:00:00.000Z");
        let frames = data["frames"].as_array().unwrap();
        assert_eq!(frames.len(), replay.frames.len());
        for (frame, source) in frames.iter().zip(&replay.frames) {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(frame["data"].as_str().unwrap())
                .unwrap();
            assert_eq!(bytes, source.data);
        }
        let offsets: Vec<i64> = frames
            .iter()
            .map(|f| f["offsetMs"].as_i64().unwrap())
            .collect();
        assert!(
            offsets.windows(2).all(|pair| pair[0] < pair[1]),
            "{offsets:?}"
        );
        assert_eq!(offsets.last(), Some(&0));

        let filled = page(&data);
        let inserted = &filled[VIEWER.find(PLACEHOLDER).unwrap()..];
        let back: Value =
            serde_json::from_str(&inserted[..inserted.find("</script>").unwrap()]).unwrap();
        assert_eq!(back, data);

        let data = export_data(&replay, "Replay for crash 42", GENERATED_AT, false);
        let files: Vec<String> = data["frames"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(index, frame)| frame_file_name(index, frame))
            .collect();
        let json = frames_json(&data, &files);
        assert_eq!(json["frames"][0]["file"], files[0]);
        assert!(
            files[0].starts_with("frame-001-") && files[0].ends_with(".jpg"),
            "{}",
            files[0]
        );
        assert!(json["frames"][0].get("data").is_none());
    }

    #[test]
    fn the_template_is_embedded_unmodified_with_one_placeholder() {
        assert_eq!(VIEWER.matches(PLACEHOLDER).count(), 1);
        assert!(VIEWER.contains("default-src 'none'"));
        assert!(VIEWER.contains(
            "<script type=\"application/json\" id=\"bugsplat-replay-data\">__BUGSPLAT_REPLAY_DATA__</script>"
        ));
    }

    #[test]
    fn data_cannot_close_the_script() {
        let data = json!({"title": "</script><script>alert(1)</script>"});
        let filled = page(&data);
        let inserted = &filled[VIEWER.find(PLACEHOLDER).unwrap()..];
        let json_end = inserted.find("</script>").unwrap();
        let back: Value = serde_json::from_str(&inserted[..json_end]).unwrap();
        assert_eq!(back, data);
    }

    #[test]
    fn frames_without_times_have_null_offsets_and_plain_names() {
        let blob = fixture("partial-ring.bsr");
        let mut replay = super::super::bsr::read(&blob).unwrap();
        replay.frames[0].capture_time_micros = 0;
        replay.header.sdk.clear();
        let data = export_data(&replay, "t", 0, true);
        assert_eq!(data["sdk"], Value::Null);
        assert_eq!(data["frames"][1]["offsetMs"], Value::Null);
        assert_eq!(data["frames"][1]["capturedAt"], Value::Null);
        assert_eq!(frame_file_name(1, &data["frames"][1]), "frame-002.jpg");
    }

    #[test]
    fn a_clock_that_moved_back_leaves_the_duration_unknown() {
        let blob = fixture("partial-ring.bsr");
        let mut replay = super::super::bsr::read(&blob).unwrap();
        assert_eq!(duration_seconds(&replay), Some(6.0));

        let first = replay.frames[0].capture_time_micros;
        replay.frames.last_mut().unwrap().capture_time_micros = first - 1_000_000;
        assert_eq!(duration_seconds(&replay), None);

        replay.frames[0].capture_time_micros = 0;
        assert_eq!(duration_seconds(&replay), None);
    }
}
