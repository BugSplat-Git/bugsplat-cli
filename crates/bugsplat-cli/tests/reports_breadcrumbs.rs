//! `reports breadcrumbs`, run as the real binary on files on disk and against a mock server.

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/breadcrumbs")
        .join(name)
}

fn command(dir: &Path) -> Command {
    let mut command = Command::cargo_bin("bugsplat").unwrap();
    for name in [
        "BUGSPLAT_ACCESS_TOKEN",
        "BUGSPLAT_API_URL",
        "BUGSPLAT_HOST",
        "BUGSPLAT_DATABASE",
        "BUGSPLAT_CLIENT_ID",
        "BUGSPLAT_CLIENT_SECRET",
    ] {
        command.env_remove(name);
    }
    command.env("BUGSPLAT_TOKEN_STORE", "file");
    command.env(
        "BUGSPLAT_CONFIG_DIR",
        std::env::temp_dir().join("bugsplat-cli-tests"),
    );
    command.current_dir(dir);
    command
}

fn finish(output: std::process::Output) -> Run {
    Run {
        code: output.status.code().unwrap(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

fn run(dir: &Path, args: &[&str]) -> Run {
    finish(command(dir).args(args).output().unwrap())
}

fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in entries {
        writer
            .start_file(*name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

struct Crumb<'a> {
    lane: usize,
    time_us: i64,
    last_us: i64,
    repeat: u32,
    level: u8,
    category: &'a str,
    message: &'a str,
}

fn crumb(time_us: i64, message: &str) -> Crumb<'_> {
    Crumb {
        lane: 1,
        time_us,
        last_us: time_us,
        repeat: 1,
        level: 1,
        category: "",
        message,
    }
}

fn crc(parts: &[&[u8]]) -> u32 {
    let mut hasher = crc32fast::Hasher::new();
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize()
}

/// A BSB1 file with two lanes, of kinds 1 and 2, as the first SDK builds wrote them.
fn bsb(crumbs: &[Crumb]) -> Vec<u8> {
    const SLOT: usize = 2048;
    let lanes: Vec<Vec<&Crumb>> = [0, 1]
        .iter()
        .map(|&lane| crumbs.iter().filter(|c| c.lane == lane).collect())
        .collect();
    let mut out = vec![0u8; 128 + 64];
    out[..8].copy_from_slice(b"BSCRUMBS");
    out[8..10].copy_from_slice(&1u16.to_le_bytes());
    out[12..16].copy_from_slice(&128u32.to_le_bytes());
    out[16..20].copy_from_slice(&2u32.to_le_bytes());
    out[20..24].copy_from_slice(&128u32.to_le_bytes());
    out[24..28].copy_from_slice(&32u32.to_le_bytes());
    out[40..46].copy_from_slice(b"native");
    let header_crc = crc(&[&out[..124]]);
    out[124..128].copy_from_slice(&header_crc.to_le_bytes());
    let mut seq = 0u32;
    for (lane, entries) in lanes.iter().enumerate() {
        let slots = entries.len().max(1);
        let at = 128 + lane * 32;
        out[at..at + 4].copy_from_slice(&(lane as u32 + 1).to_le_bytes());
        out[at + 4..at + 8].copy_from_slice(&(slots as u32).to_le_bytes());
        out[at + 8..at + 12].copy_from_slice(&(SLOT as u32).to_le_bytes());
        let offset = out.len() as u32;
        out[at + 12..at + 16].copy_from_slice(&offset.to_le_bytes());
        let lane_crc = crc(&[&out[at..at + 16]]);
        out[at + 16..at + 20].copy_from_slice(&lane_crc.to_le_bytes());
        let mut region = vec![0u8; slots * SLOT];
        for (index, c) in entries.iter().enumerate() {
            seq += 2;
            let slot = &mut region[index * SLOT..(index + 1) * SLOT];
            slot[..4].copy_from_slice(&seq.to_le_bytes());
            slot[8..16].copy_from_slice(&c.time_us.to_le_bytes());
            slot[16..24].copy_from_slice(&c.last_us.to_le_bytes());
            slot[24..28].copy_from_slice(&c.repeat.to_le_bytes());
            slot[28] = c.level;
            slot[30..32].copy_from_slice(&(c.category.len() as u16).to_le_bytes());
            slot[32..34].copy_from_slice(&(c.message.len() as u16).to_le_bytes());
            let used = 40 + c.category.len() + c.message.len();
            slot[40..40 + c.category.len()].copy_from_slice(c.category.as_bytes());
            slot[40 + c.category.len()..used].copy_from_slice(c.message.as_bytes());
            let slot_crc = crc(&[&slot[..4], &slot[8..used]]);
            slot[4..8].copy_from_slice(&slot_crc.to_le_bytes());
        }
        out.extend(region);
    }
    out
}

const BASIC: &str = "\
-6.400s  info     navigation  Scene loaded  {\"scene\":\"MainMenu\"}
-3.200s  info     default     Opened inventory
-2.300s  warning  log         Texture \"sword_d\" has no mipmaps
-1.100s  warning  store       Purchase failed ⚠ réseau  {\"sku\":\"gems_100\",\"price\":4.99,\"retry\":true}
-0.000s  error    log         NullReferenceException: Object reference not set
";

#[test]
fn a_bsb_file_prints_one_aligned_line_per_entry() {
    let dir = tempfile::tempdir().unwrap();
    let file = fixture("basic.bsb");
    let run = run(
        dir.path(),
        &["reports", "breadcrumbs", "--file", file.to_str().unwrap()],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.stdout, BASIC);
    assert_eq!(
        run.stderr,
        "basic.bsb: 5 breadcrumbs from unity 5.2.0; times are before the end, 2026-12-07T13:26:47.400Z\n"
    );
}

#[test]
fn a_two_lane_file_prints_its_lanes_as_one_list() {
    let dir = tempfile::tempdir().unwrap();
    let file = fixture("two-lanes.bsb");
    let run = run(
        dir.path(),
        &["reports", "breadcrumbs", "--file", file.to_str().unwrap()],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.stdout, BASIC.replace("log  ", "unity"));
    assert!(
        run.stderr
            .starts_with("two-lanes.bsb: 5 breadcrumbs from unity 5.2.0;"),
        "{}",
        run.stderr
    );
}

#[test]
fn repeats_truncation_and_skipped_entries_and_lanes_are_shown() {
    let dir = tempfile::tempdir().unwrap();
    let repeat = run(
        dir.path(),
        &[
            "reports",
            "breadcrumbs",
            "--file",
            fixture("repeat.bsb").to_str().unwrap(),
        ],
    );
    assert!(
        repeat
            .stdout
            .contains("log  Shader not found  x120  {\"channel\":\"LogShaders\"}\n"),
        "{}",
        repeat.stdout
    );
    let long = run(
        dir.path(),
        &[
            "reports",
            "breadcrumbs",
            "--file",
            fixture("long.bsb").to_str().unwrap(),
        ],
    );
    assert!(
        long.stdout.contains("Short message  (truncated)\n"),
        "{}",
        long.stdout
    );
    let torn = run(
        dir.path(),
        &[
            "-q",
            "reports",
            "breadcrumbs",
            "--file",
            fixture("torn.bsb").to_str().unwrap(),
        ],
    );
    assert_eq!(torn.stdout.lines().count(), 4);
    assert_eq!(torn.stderr, "", "--quiet leaves out the summary");
    let torn = run(
        dir.path(),
        &[
            "reports",
            "breadcrumbs",
            "--file",
            fixture("torn.bsb").to_str().unwrap(),
        ],
    );
    assert!(
        torn.stderr.contains("(1 damaged or cut off, skipped)"),
        "{}",
        torn.stderr
    );

    const SKIPPED_LANE: &str = "1 lane of entries damaged or of an unknown kind, skipped)";
    for name in ["bad-lane-crc.bsb", "unknown-lane.bsb"] {
        let lane = run(
            dir.path(),
            &[
                "reports",
                "breadcrumbs",
                "--file",
                fixture(name).to_str().unwrap(),
            ],
        );
        assert!(
            lane.stderr.contains(&format!("({SKIPPED_LANE}")),
            "{name}: {}",
            lane.stderr
        );
    }

    let mut both = std::fs::read(fixture("two-lanes.bsb")).unwrap();
    let first_slot = u32::from_le_bytes(both[128 + 12..128 + 16].try_into().unwrap()) as usize;
    both[first_slot + 40] ^= 0xff;
    let second_lane_crc = 128 + 32 + 16;
    both[second_lane_crc] ^= 0xff;
    std::fs::write(dir.path().join("both.bsb"), both).unwrap();
    let both = run(
        dir.path(),
        &["reports", "breadcrumbs", "--file", "both.bsb"],
    );
    assert!(
        both.stderr.contains(&format!(
            "2 breadcrumbs from unity 5.2.0 (1 damaged or cut off, skipped; {SKIPPED_LANE}"
        )),
        "{}",
        both.stderr
    );
}

#[test]
fn an_empty_file_on_disk_prints_a_zero_entry_summary() {
    let dir = tempfile::tempdir().unwrap();
    let file = fixture("empty.bsb");
    let run = run(
        dir.path(),
        &["reports", "breadcrumbs", "--file", file.to_str().unwrap()],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.stdout, "");
    assert_eq!(run.stderr, "empty.bsb: 0 breadcrumbs from unity 5.2.0\n");
}

#[test]
fn json_prints_the_normalized_model() {
    let dir = tempfile::tempdir().unwrap();
    let repeated = Crumb {
        last_us: 4_500_000,
        repeat: 3,
        level: 2,
        category: "console",
        ..crumb(2_500_000, "Deprecated API")
    };
    let first = Crumb {
        lane: 0,
        ..crumb(1_000_000, "Started")
    };
    std::fs::write(
        dir.path().join("crumbs.bsb"),
        bsb(&[first, repeated, crumb(3_000_000, "later")]),
    )
    .unwrap();
    let run_format = run(
        dir.path(),
        &[
            "reports",
            "breadcrumbs",
            "--file",
            "crumbs.bsb",
            "--format",
            "json",
        ],
    );
    assert_eq!(run_format.code, 0, "{}", run_format.stderr);
    let printed: Value = serde_json::from_str(&run_format.stdout).unwrap();
    assert_eq!(
        printed["entries"][1],
        json!({
            "timeMs": 2_500,
            "lastTimeMs": 4_500,
            "repeat": 3,
            "level": "warning",
            "category": "console",
            "message": "Deprecated API",
            "data": null,
            "truncated": false,
        })
    );
    assert_eq!(printed["file"], "crumbs.bsb");
    assert_eq!(printed["endMs"], 4_500);
    assert_eq!(printed["invalidEntries"], 0);
    assert_eq!(printed["entries"].as_array().unwrap().len(), 3);

    let run_json = run(
        dir.path(),
        &["--json", "reports", "breadcrumbs", "--file", "crumbs.bsb"],
    );
    assert_eq!(run_json.stdout, run_format.stdout);
}

#[test]
fn an_archive_is_read_and_a_replay_frame_after_the_last_entry_is_the_end() {
    let dir = tempfile::tempdir().unwrap();
    let replay = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/replay/partial-ring.bsr"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("report.zip"),
        zip_of(&[
            ("app.dmp", b"MDMP"),
            (
                "breadcrumbs.bsb",
                &std::fs::read(fixture("basic.bsb")).unwrap(),
            ),
            ("replay.bsr", &replay),
        ]),
    )
    .unwrap();
    let run = run(
        dir.path(),
        &["--json", "reports", "breadcrumbs", "--file", "report.zip"],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    let printed: Value = serde_json::from_str(&run.stdout).unwrap();
    assert_eq!(printed["file"], "breadcrumbs.bsb");
    assert!(
        printed["endMs"].as_f64().unwrap() > 1_796_650_007_400.0,
        "{}",
        printed["endMs"]
    );
}

#[test]
fn control_characters_from_the_app_are_escaped() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("crumbs.bsb"),
        bsb(&[Crumb {
            category: "\u{1b}[2J",
            ..crumb(1_000_000, "a\nb\u{1b}]0;title\u{7}")
        }]),
    )
    .unwrap();
    let run = run(
        dir.path(),
        &["reports", "breadcrumbs", "--file", "crumbs.bsb"],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(
        run.stdout,
        "-0.000s  info     \\u{1b}[2J  a\\nb\\u{1b}]0;title\\u{7}\n"
    );
}

/// Windows doesn't allow control characters in file names.
#[cfg(unix)]
#[test]
fn control_characters_in_the_file_name_are_escaped() {
    let dir = tempfile::tempdir().unwrap();
    for (name, source) in [
        ("a\u{1b}[2J.bsb", "basic.bsb"),
        ("b\u{1b}[2J.bsb", "bad-header-crc.bsb"),
    ] {
        std::fs::copy(fixture(source), dir.path().join(name)).unwrap();
        let run = run(dir.path(), &["reports", "breadcrumbs", "--file", name]);
        assert!(!run.stderr.contains('\u{1b}'), "{:?}", run.stderr);
        assert!(run.stderr.contains("\\u{1b}[2J.bsb"), "{:?}", run.stderr);
    }

    let too_large = std::fs::File::create(dir.path().join("d\u{1b}[2J.bsb")).unwrap();
    (&too_large).write_all(b"BSCRUMBS").unwrap();
    too_large.set_len(16 * 1024 * 1024 + 1).unwrap();
    std::fs::write(
        dir.path().join("e\u{1b}[2J.zip"),
        zip_of(&[("app.dmp", b"MDMP")]),
    )
    .unwrap();
    std::fs::write(dir.path().join("f\u{1b}[2J.zip"), b"PK\x03\x04 and no more").unwrap();
    for (name, says) in [
        ("c\u{1b}[2J.bsb", "Could not read c\\u{1b}[2J.bsb:"),
        ("d\u{1b}[2J.bsb", "d\\u{1b}[2J.bsb is larger than"),
        ("e\u{1b}[2J.zip", "e\\u{1b}[2J.zip has no breadcrumbs."),
        ("f\u{1b}[2J.zip", "f\\u{1b}[2J.zip is not a readable zip:"),
    ] {
        let run = run(dir.path(), &["reports", "breadcrumbs", "--file", name]);
        assert_ne!(run.code, 0, "{name:?}");
        assert!(!run.stderr.contains('\u{1b}'), "{:?}", run.stderr);
        assert!(run.stderr.contains(says), "{:?}", run.stderr);
    }
}

#[test]
fn a_reader_that_closes_the_pipe_early_is_not_a_failure() {
    let dir = tempfile::tempdir().unwrap();
    let message = "a log line that is long enough to fill the pipe before the reader closes it";
    let crumbs: Vec<Crumb> = (0..4096).map(|time| crumb(time * 1000, message)).collect();
    std::fs::write(dir.path().join("crumbs.bsb"), bsb(&crumbs)).unwrap();
    for format in ["text", "json"] {
        let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("bugsplat"))
            .args(["reports", "breadcrumbs", "--file", "crumbs.bsb"])
            .args(["--format", format])
            .env("BUGSPLAT_TOKEN_STORE", "file")
            .env(
                "BUGSPLAT_CONFIG_DIR",
                std::env::temp_dir().join("bugsplat-cli-tests"),
            )
            .current_dir(dir.path())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        drop(child.stdout.take());
        let run = child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert_eq!(run.status.code(), Some(0), "{format}: {stderr}");
    }
}

#[test]
fn missing_or_damaged_breadcrumbs_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("report.zip"),
        zip_of(&[("app.dmp", b"MDMP")]),
    )
    .unwrap();
    let none = run(
        dir.path(),
        &["reports", "breadcrumbs", "--file", "report.zip"],
    );
    assert_eq!(none.code, 1);
    assert!(
        none.stderr.contains("has no breadcrumbs"),
        "{}",
        none.stderr
    );

    let damaged = run(
        dir.path(),
        &[
            "reports",
            "breadcrumbs",
            "--file",
            fixture("bad-header-crc.bsb").to_str().unwrap(),
        ],
    );
    assert_eq!(damaged.code, 1);
    assert!(damaged.stderr.contains("damaged"), "{}", damaged.stderr);

    let missing = run(
        dir.path(),
        &["reports", "breadcrumbs", "--file", "no-such-file.bsb"],
    );
    assert_eq!(missing.code, 2, "{}", missing.stderr);
}

#[test]
fn usage_errors_exit_2() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(run(dir.path(), &["reports", "breadcrumbs"]).code, 2);
    assert_eq!(
        run(
            dir.path(),
            &["reports", "breadcrumbs", "1", "--file", "x.bsb"]
        )
        .code,
        2
    );
    assert_eq!(
        run(
            dir.path(),
            &["reports", "breadcrumbs", "1", "--format", "xml"]
        )
        .code,
        2
    );
}

fn rpc(name: &str) -> wiremock::MockBuilder {
    Mock::given(method("POST"))
        .and(path("/mcp"))
        .and(body_partial_json(json!({"method": name})))
}

fn result(request: &Request, result: Value) -> ResponseTemplate {
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    ResponseTemplate::new(200).set_body_json(json!({
        "jsonrpc": "2.0",
        "id": body["id"],
        "result": result,
    }))
}

async fn server_linking_an_archive(archive: Vec<u8>) -> MockServer {
    let server = MockServer::start().await;
    rpc("initialize")
        .respond_with(|request: &Request| {
            result(
                request,
                json!({
                    "protocolVersion": "2025-06-18",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "BugSplat", "version": "test"},
                }),
            )
        })
        .mount(&server)
        .await;
    rpc("notifications/initialized")
        .respond_with(ResponseTemplate::new(202))
        .mount(&server)
        .await;
    let text = json!({
        "id": 42,
        "crashArchive": {
            "url": format!("{}/bucket/42.zip?X-Amz-Signature=secret-signature", server.uri()),
            "sizeKb": archive.len() as f64 / 1024.0,
            "expiresInMinutes": 15,
            "unavailable": null,
        },
    })
    .to_string();
    rpc("tools/call")
        .respond_with(move |request: &Request| {
            result(
                request,
                json!({"content": [{"type": "text", "text": text}], "isError": false}),
            )
        })
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/mcp"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/bucket/42.zip"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(archive))
        .mount(&server)
        .await;
    server
}

async fn run_against(server: &MockServer, args: &[&str]) -> Run {
    let dir = tempfile::tempdir().unwrap();
    let mut command = command(dir.path());
    command.env("BUGSPLAT_API_URL", server.uri());
    command.env("BUGSPLAT_ACCESS_TOKEN", "breadcrumbs-test-token");
    command.args(args);
    finish(
        tokio::task::spawn_blocking(move || command.output().unwrap())
            .await
            .unwrap(),
    )
}

#[tokio::test]
async fn a_crash_id_downloads_the_archive_and_prints_its_breadcrumbs() {
    let archive = zip_of(&[
        ("upload_file_minidump", b"MDMP"),
        (
            "breadcrumbs.bsb",
            &std::fs::read(fixture("basic.bsb")).unwrap(),
        ),
    ]);
    let server = server_linking_an_archive(archive).await;
    let run = run_against(&server, &["-q", "reports", "breadcrumbs", "42"]).await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.stdout, BASIC);
    let download = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.url.path() == "/bucket/42.zip")
        .unwrap();
    assert!(!download.headers.contains_key("authorization"));

    let empty = std::fs::read(fixture("empty.bsb")).unwrap();
    for archive in [
        zip_of(&[("app.dmp", b"MDMP")]),
        zip_of(&[("app.dmp", b"MDMP"), ("breadcrumbs.bsb", &empty)]),
    ] {
        let server = server_linking_an_archive(archive).await;
        let run = run_against(&server, &["reports", "breadcrumbs", "42"]).await;
        assert_eq!(run.code, 1);
        assert!(
            run.stderr.contains("Crash 42 has no breadcrumbs."),
            "{}",
            run.stderr
        );
        assert_eq!(run.stdout, "");
    }
}
