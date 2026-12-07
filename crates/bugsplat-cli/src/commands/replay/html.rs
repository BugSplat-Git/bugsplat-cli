use base64::Engine;
use serde_json::json;

use super::bsr::Replay;
use super::time;

const VIEWER: &str = include_str!("viewer.html");
const PLACEHOLDER: &str = "__BUGSPLAT_REPLAY_DATA__";

/// A page that plays `replay` with no network access: the frames are inlined as data URIs.
pub fn page(replay: &Replay) -> String {
    let first = replay.frames.first().map_or(0, |f| f.capture_time_micros);
    let last = replay.frames.last().map_or(0, |f| f.capture_time_micros);
    let frames: Vec<_> = replay
        .frames
        .iter()
        .map(|frame| {
            json!({
                "src": format!(
                    "data:image/jpeg;base64,{}",
                    base64::engine::general_purpose::STANDARD.encode(frame.data)
                ),
                "time": time::iso(frame.capture_time_micros),
                "offsetMs": frame.capture_time_micros.saturating_sub(first) / 1000,
                "width": frame.width,
                "height": frame.height,
            })
        })
        .collect();
    let header = &replay.header;
    let data = json!({
        "sdk": header.sdk,
        "sdkVersion": header.sdk_version,
        "intervalMs": header.interval_ms,
        "width": header.max_width,
        "height": header.max_height,
        "start": time::iso(first),
        "end": time::iso(last),
        "invalidSlots": replay.invalid_slots,
        "frames": frames,
    });
    VIEWER.replacen(PLACEHOLDER, &script_safe(&data.to_string()), 1)
}

/// JSON that can't end the `<script>` element it sits in.
fn script_safe(json: &str) -> String {
    json.replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_viewer_has_one_placeholder() {
        assert_eq!(VIEWER.matches(PLACEHOLDER).count(), 1);
    }

    #[test]
    fn embedded_json_cannot_close_the_script() {
        let safe = script_safe(r#"{"sdk":"</script><script>alert(1)</script>"}"#);
        assert!(!safe.contains('<'), "{safe}");
        let back: serde_json::Value = serde_json::from_str(&safe).unwrap();
        assert_eq!(back["sdk"], "</script><script>alert(1)</script>");
    }

    #[test]
    fn the_page_makes_no_requests() {
        assert!(VIEWER.contains("default-src 'none'"));
        for needle in ["http://", "https://", "src=\"/", "url("] {
            assert!(!VIEWER.contains(needle), "{needle}");
        }
    }
}
