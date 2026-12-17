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

const BASIC: &str = "\
-6.400s  info     breadcrumb  navigation  Scene loaded  {\"scene\":\"MainMenu\"}
-3.200s  info     breadcrumb  default     Opened inventory
-2.300s  warning  log         unity       Texture \"sword_d\" has no mipmaps
-1.100s  warning  breadcrumb  store       Purchase failed ⚠ réseau  {\"sku\":\"gems_100\",\"price\":4.99,\"retry\":true}
-0.000s  error    log         unity       NullReferenceException: Object reference not set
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
        "basic.bsb: 3 breadcrumbs, 2 log lines from unity 5.2.0; times are before the end, 2026-12-07T13:26:47.400Z\n"
    );
}

#[test]
fn repeats_truncation_and_skipped_entries_are_shown() {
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
            .contains("LogShaders  Shader not found  x120\n"),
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
    let electron = run(
        dir.path(),
        &[
            "reports",
            "breadcrumbs",
            "--file",
            fixture("electron.ndjson").to_str().unwrap(),
        ],
    );
    assert!(
        electron.stderr.contains("(3 damaged or cut off, skipped)"),
        "{}",
        electron.stderr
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
    assert_eq!(
        run.stderr,
        "empty.bsb: 0 breadcrumbs, 0 log lines from unity 5.2.0\n"
    );
}

#[test]
fn json_prints_the_normalized_model() {
    let dir = tempfile::tempdir().unwrap();
    let file = fixture("electron.ndjson");
    let file = file.to_str().unwrap();
    let run_format = run(
        dir.path(),
        &["reports", "breadcrumbs", "--file", file, "--format", "json"],
    );
    assert_eq!(run_format.code, 0, "{}", run_format.stderr);
    let printed: Value = serde_json::from_str(&run_format.stdout).unwrap();
    assert_eq!(
        printed["entries"][1],
        json!({
            "kind": "log",
            "timeMs": 1_796_650_002_500_i64,
            "lastTimeMs": 1_796_650_004_500_i64,
            "repeat": 3,
            "level": "warning",
            "category": "console",
            "message": "Deprecated API",
            "data": null,
            "truncated": false,
        })
    );
    assert_eq!(printed["file"], "electron.ndjson");
    assert_eq!(printed["endMs"], 1_796_650_006_000_i64);
    assert_eq!(printed["invalidEntries"], 3);
    assert_eq!(printed["entries"].as_array().unwrap().len(), 4);

    let run_json = run(
        dir.path(),
        &["--json", "reports", "breadcrumbs", "--file", file],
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
                "bugsplat-breadcrumbs.bsb",
                &std::fs::read(fixture("basic.bsb")).unwrap(),
            ),
            ("bugsplat-replay.bsr", &replay),
        ]),
    )
    .unwrap();
    let run = run(
        dir.path(),
        &["--json", "reports", "breadcrumbs", "--file", "report.zip"],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    let printed: Value = serde_json::from_str(&run.stdout).unwrap();
    assert_eq!(printed["file"], "bugsplat-breadcrumbs.bsb");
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
        dir.path().join("crumbs.ndjson"),
        "{\"kind\":\"header\",\"format\":\"bugsplat-breadcrumbs\",\"version\":1}\n\
         {\"kind\":\"log\",\"timeMs\":1000,\"category\":\"\\u001b[2J\",\"message\":\"a\\nb\\u001b]0;title\\u0007\"}\n",
    )
    .unwrap();
    let run = run(
        dir.path(),
        &["reports", "breadcrumbs", "--file", "crumbs.ndjson"],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(
        run.stdout,
        "-0.000s  info     log         \\u{1b}[2J  a\\nb\\u{1b}]0;title\\u{7}\n"
    );
}

#[test]
fn an_ndjson_file_with_a_byte_order_mark_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let plain = std::fs::read(fixture("electron.ndjson")).unwrap();
    let marked = [b"\xEF\xBB\xBF", plain.as_slice()].concat();
    std::fs::write(dir.path().join("plain.ndjson"), &plain).unwrap();
    std::fs::write(dir.path().join("marked.ndjson"), &marked).unwrap();
    std::fs::write(
        dir.path().join("report.zip"),
        zip_of(&[("bugsplat-breadcrumbs.ndjson", &marked)]),
    )
    .unwrap();
    let expected = run(
        dir.path(),
        &["reports", "breadcrumbs", "--file", "plain.ndjson"],
    );
    assert!(!expected.stdout.is_empty());
    for file in ["marked.ndjson", "report.zip"] {
        let marked = run(dir.path(), &["reports", "breadcrumbs", "--file", file]);
        assert_eq!(marked.code, 0, "{file}: {}", marked.stderr);
        assert_eq!(marked.stdout, expected.stdout, "{file}");
    }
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
}

#[test]
fn a_reader_that_closes_the_pipe_early_is_not_a_failure() {
    let dir = tempfile::tempdir().unwrap();
    let mut crumbs =
        "{\"kind\":\"header\",\"format\":\"bugsplat-breadcrumbs\",\"version\":1}\n".to_string();
    for time in 0..20_000 {
        crumbs += &format!("{{\"kind\":\"log\",\"timeMs\":{time},\"message\":\"a log line\"}}\n");
    }
    std::fs::write(dir.path().join("crumbs.ndjson"), crumbs).unwrap();
    for format in ["text", "json"] {
        let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("bugsplat"))
            .args(["reports", "breadcrumbs", "--file", "crumbs.ndjson"])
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
            "bugsplat-breadcrumbs.bsb",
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
        zip_of(&[("app.dmp", b"MDMP"), ("bugsplat-breadcrumbs.bsb", &empty)]),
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
