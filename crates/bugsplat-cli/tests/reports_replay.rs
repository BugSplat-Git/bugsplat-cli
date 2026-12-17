//! `reports replay`, run as the real binary on archives on disk and against a mock server.

use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const TOKEN: &str = "replay-test-token";

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/replay")
        .join(name)
}

fn golden(name: &str) -> Vec<u8> {
    std::fs::read(fixture(name)).unwrap()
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
        "SYMBOL_UPLOAD_CLIENT_ID",
        "SYMBOL_UPLOAD_CLIENT_SECRET",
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

fn run(dir: &Path, args: &[&str]) -> Run {
    let output = command(dir).args(args).output().unwrap();
    Run {
        code: output.status.code().unwrap(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

async fn run_against(server: &MockServer, dir: &Path, args: &[&str]) -> Run {
    let mut command = command(dir);
    command.env("BUGSPLAT_API_URL", server.uri());
    command.env("BUGSPLAT_ACCESS_TOKEN", TOKEN);
    command.args(args);
    let output = tokio::task::spawn_blocking(move || command.output().unwrap())
        .await
        .unwrap();
    Run {
        code: output.status.code().unwrap(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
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

fn uecrash_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut container = b"CR1".to_vec();
    container.extend(std::iter::repeat_n(0u8, 4 + 260 + 4 + 260 + 8));
    for (index, (name, data)) in entries.iter().enumerate() {
        container.extend_from_slice(&(index as u32 + 1).to_le_bytes());
        container.extend_from_slice(&0x0401_0000u32.to_be_bytes());
        let mut field = [0u8; 260];
        field[..name.len()].copy_from_slice(name.as_bytes());
        container.extend_from_slice(&field);
        container.extend_from_slice(&(data.len() as u32).to_le_bytes());
        container.extend_from_slice(data);
    }
    let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&container).unwrap();
    encoder.finish().unwrap()
}

fn rrweb_zip(with_manifest: bool) -> Vec<u8> {
    let manifest = br#"{"version":1,"sdk":"electron","format":"rrweb","files":["bugsplat-replay-0.rrweb.ndjson"]}"#;
    let mut entries: Vec<(&str, &[u8])> = vec![
        ("app.dmp", b"MDMP"),
        (
            "bugsplat-replay-0.rrweb.ndjson",
            b"{\"type\":4,\"timestamp\":1796688000000,\"data\":{}}\n",
        ),
    ];
    if with_manifest {
        entries.push(("bugsplat-replay.json", manifest));
    }
    zip_of(&entries)
}

#[test]
fn a_bsr_file_becomes_a_page_that_plays_offline() {
    let dir = tempfile::tempdir().unwrap();
    let run = run(
        dir.path(),
        &[
            "reports",
            "replay",
            "--file",
            fixture("wrapped-ring.bsr").to_str().unwrap(),
        ],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout.starts_with("wrapped-ring-replay.html\n"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("frames    20"), "{}", run.stdout);

    let page = std::fs::read_to_string(dir.path().join("wrapped-ring-replay.html")).unwrap();
    assert_eq!(page.matches("\"mime\":\"image/jpeg\"").count(), 20);
    assert!(page.contains("default-src 'none'"));
    assert!(!page.contains("http://") && !page.contains("https://"));
}

#[test]
fn a_reader_that_closes_the_pipe_early_is_not_a_failure() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(assert_cmd::cargo::cargo_bin("bugsplat"))
        .args(["reports", "replay", "-o", "replay.html", "--file"])
        .arg(fixture("wrapped-ring.bsr"))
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
    assert_eq!(run.status.code(), Some(0), "{stderr}");
    assert!(dir.path().join("replay.html").exists());
}

#[test]
fn json_prints_the_summary() {
    let dir = tempfile::tempdir().unwrap();
    let run = run(
        dir.path(),
        &[
            "--json",
            "reports",
            "replay",
            "--file",
            fixture("torn-slot.bsr").to_str().unwrap(),
            "-o",
            "out/replay.html",
        ],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    let summary: Value = serde_json::from_str(&run.stdout).unwrap();
    assert_eq!(
        summary,
        json!({
            "recording": "frames",
            "output": "out/replay.html",
            "sdk": "unity",
            "sdkVersion": "1.2.3",
            "frames": 12,
            "start": "2026-12-08T00:00:01.000Z",
            "end": "2026-12-08T00:00:12.000Z",
            "durationSeconds": 11.0,
            "invalidSlots": 1,
        })
    );
    assert!(dir.path().join("out/replay.html").is_file());
}

#[test]
fn frames_are_written_from_the_top_level_replay_of_a_zip() {
    let dir = tempfile::tempdir().unwrap();
    let archive = dir.path().join("report.zip");
    std::fs::write(
        &archive,
        zip_of(&[
            ("nested/bugsplat-replay.bsr", &golden("wrapped-ring.bsr")),
            ("bugsplat-replay.bsr", &golden("small-geometry-wrapped.bsr")),
        ]),
    )
    .unwrap();
    let run = run(
        dir.path(),
        &[
            "reports",
            "replay",
            "--file",
            "report.zip",
            "--format",
            "frames",
        ],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);

    let folder = dir.path().join("report-replay");
    let document: Value =
        serde_json::from_slice(&std::fs::read(folder.join("frames.json")).unwrap()).unwrap();
    let frames = document["frames"].as_array().unwrap();
    assert_eq!(frames.len(), 5);
    assert_eq!(frames[0]["file"], "frame-001-2026-12-08T00-00-02.250Z.jpg");
    assert_eq!(frames[0]["capturedAt"], "2026-12-08T00:00:02.250Z");
    assert_eq!(frames[4]["offsetMs"], 0);
    assert_eq!(document["title"], "Replay from report.zip");
    assert_eq!(document["intervalMs"], 250);
    for frame in frames {
        let jpeg = std::fs::read(folder.join(frame["file"].as_str().unwrap())).unwrap();
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
    }
}

#[test]
fn existing_output_needs_force() {
    let dir = tempfile::tempdir().unwrap();
    let bsr = fixture("partial-ring.bsr");
    let args = ["reports", "replay", "--file", bsr.to_str().unwrap()];
    std::fs::write(dir.path().join("partial-ring-replay.html"), "mine").unwrap();
    let refused = run(dir.path(), &args);
    assert_eq!(refused.code, 2);
    assert!(refused.stderr.contains("--force"), "{}", refused.stderr);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("partial-ring-replay.html")).unwrap(),
        "mine"
    );

    let forced = run(dir.path(), &[&args[..], &["--force"]].concat());
    assert_eq!(forced.code, 0, "{}", forced.stderr);

    let folder = dir.path().join("partial-ring-replay");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(folder.join("frame-099-old.jpg"), "stale").unwrap();
    std::fs::write(folder.join("notes.txt"), "keep").unwrap();
    let frames = [&args[..], &["--format", "frames"]].concat();
    assert_eq!(run(dir.path(), &frames).code, 2);
    let forced = run(dir.path(), &[&frames[..], &["--force"]].concat());
    assert_eq!(forced.code, 0, "{}", forced.stderr);
    assert!(!folder.join("frame-099-old.jpg").exists());
    assert!(folder.join("notes.txt").exists());
    assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 7 + 2);
}

#[cfg(unix)]
#[test]
fn force_replaces_links_instead_of_writing_through_them() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside.txt");
    std::fs::write(&outside, "keep").unwrap();
    let bsr = fixture("partial-ring.bsr");
    let args = [
        "reports",
        "replay",
        "--file",
        bsr.to_str().unwrap(),
        "--force",
    ];

    let folder = dir.path().join("partial-ring-replay");
    std::fs::create_dir(&folder).unwrap();
    std::os::unix::fs::symlink(&outside, folder.join("frames.json")).unwrap();
    let forced = run(dir.path(), &[&args[..], &["--format", "frames"]].concat());
    assert_eq!(forced.code, 0, "{}", forced.stderr);
    assert!(!folder.join("frames.json").is_symlink());

    let page = dir.path().join("partial-ring-replay.html");
    std::os::unix::fs::symlink(&outside, &page).unwrap();
    let forced = run(dir.path(), &args);
    assert_eq!(forced.code, 0, "{}", forced.stderr);
    assert!(!page.is_symlink());
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep");
}

#[test]
fn a_uecrash_is_read() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("report.uecrash"),
        uecrash_of(&[
            ("CrashContext.runtime-xml", b"<xml/>"),
            ("bugsplat-replay.bsr", &golden("partial-ring.bsr")),
        ]),
    )
    .unwrap();
    let run = run(
        dir.path(),
        &["--json", "reports", "replay", "--file", "report.uecrash"],
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    let summary: Value = serde_json::from_str(&run.stdout).unwrap();
    assert_eq!(summary["frames"], 7);
    assert_eq!(summary["sdk"], "unreal");
}

#[test]
fn an_rrweb_recording_is_not_a_replay() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("segments.zip"), rrweb_zip(false)).unwrap();
    std::fs::write(dir.path().join("manifest.zip"), rrweb_zip(true)).unwrap();

    let segments = run(dir.path(), &["reports", "replay", "--file", "segments.zip"]);
    assert_eq!(segments.code, 1);
    assert!(
        segments.stderr.contains("has no replay"),
        "{}",
        segments.stderr
    );

    let manifest = run(dir.path(), &["reports", "replay", "--file", "manifest.zip"]);
    assert_eq!(manifest.code, 1);
    assert!(
        manifest.stderr.contains("no longer plays"),
        "{}",
        manifest.stderr
    );
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn an_archive_without_a_replay_says_so() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("report.zip"),
        zip_of(&[("app.dmp", b"MDMP")]),
    )
    .unwrap();
    let run = run(dir.path(), &["reports", "replay", "--file", "report.zip"]);
    assert_eq!(run.code, 1);
    assert!(run.stderr.contains("has no replay"), "{}", run.stderr);
}

#[test]
fn a_damaged_replay_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["bad-header-crc.bsr", "format-major-2.bsr"] {
        let run = run(
            dir.path(),
            &[
                "reports",
                "replay",
                "--file",
                fixture(name).to_str().unwrap(),
            ],
        );
        assert_eq!(run.code, 1, "{name}");
        assert!(run.stderr.contains("damaged"), "{name}: {}", run.stderr);
    }
}

#[test]
fn an_id_or_a_file_is_required_but_not_both() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(run(dir.path(), &["reports", "replay"]).code, 2);
    assert_eq!(
        run(dir.path(), &["reports", "replay", "1", "--file", "x.zip"]).code,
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

/// Mounts a mock MCP server on `server` whose `get-report` returns `report` as JSON text.
async fn mount_mcp(server: &MockServer, report: Value) {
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
        .mount(server)
        .await;
    rpc("notifications/initialized")
        .respond_with(ResponseTemplate::new(202))
        .mount(server)
        .await;
    let text = report.to_string();
    rpc("tools/call")
        .respond_with(move |request: &Request| {
            result(
                request,
                json!({"content": [{"type": "text", "text": text}], "isError": false}),
            )
        })
        .mount(server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/mcp"))
        .respond_with(ResponseTemplate::new(200))
        .mount(server)
        .await;
}

async fn server_linking_an_archive(status: u16, archive: Vec<u8>) -> MockServer {
    let server = MockServer::start().await;
    let report = json!({
        "id": 42,
        "crashArchive": {
            "url": format!("{}/bucket/42.zip?X-Amz-Signature=secret-signature", server.uri()),
            "sizeKb": archive.len() as f64 / 1024.0,
            "expiresInMinutes": 15,
            "unavailable": null,
        },
    });
    mount_mcp(&server, report).await;
    Mock::given(method("GET"))
        .and(path("/bucket/42.zip"))
        .respond_with(ResponseTemplate::new(status).set_body_bytes(archive))
        .mount(&server)
        .await;
    server
}

#[tokio::test]
async fn a_crash_id_downloads_the_archive_get_report_links() {
    let archive = zip_of(&[
        ("app.dmp", b"MDMP"),
        ("bugsplat-replay.bsr", &golden("partial-ring.bsr")),
    ]);
    let server = server_linking_an_archive(200, archive).await;
    let dir = tempfile::tempdir().unwrap();
    let run = run_against(
        &server,
        dir.path(),
        &["-b", "Fred", "reports", "replay", "42"],
    )
    .await;
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout.starts_with("crash-42-replay.html\n"),
        "{}",
        run.stdout
    );
    assert!(dir.path().join("crash-42-replay.html").is_file());

    let requests = server.received_requests().await.unwrap();
    let call = requests
        .iter()
        .map(|r| serde_json::from_slice::<Value>(&r.body).unwrap_or_default())
        .find(|body| body["method"] == "tools/call")
        .unwrap();
    assert_eq!(
        call["params"],
        json!({"name": "get-report", "arguments": {"database": "Fred", "id": 42, "format": "json"}})
    );
    let download = requests
        .iter()
        .find(|r| r.url.path() == "/bucket/42.zip")
        .unwrap();
    assert!(
        !download.headers.contains_key("authorization"),
        "the signed link must not get the bearer token"
    );
}

#[tokio::test]
async fn a_failed_download_never_prints_the_signed_link() {
    let server = server_linking_an_archive(403, b"denied".to_vec()).await;
    let dir = tempfile::tempdir().unwrap();
    let run = run_against(
        &server,
        dir.path(),
        &["--verbose", "reports", "replay", "42"],
    )
    .await;
    assert_eq!(run.code, 1);
    assert!(run.stderr.contains("403"), "{}", run.stderr);
    assert!(!run.stderr.contains("secret-signature"), "{}", run.stderr);
    assert!(!run.stdout.contains("secret-signature"), "{}", run.stdout);
}

#[tokio::test]
async fn a_report_without_an_archive_says_so() {
    let server = MockServer::start().await;
    mount_mcp(&server, json!({"id": 42, "crashArchive": null})).await;
    let dir = tempfile::tempdir().unwrap();
    let run = run_against(&server, dir.path(), &["reports", "replay", "42"]).await;
    assert_eq!(run.code, 1);
    assert!(run.stderr.contains("no crash archive"), "{}", run.stderr);

    let server = MockServer::start().await;
    mount_mcp(
        &server,
        json!({"id": 42, "crashArchive": {"url": null, "unavailable": "not found in storage"}}),
    )
    .await;
    let run = run_against(&server, dir.path(), &["reports", "replay", "42"]).await;
    assert_eq!(run.code, 1);
    assert!(
        run.stderr.contains("not found in storage"),
        "{}",
        run.stderr
    );
}

#[tokio::test]
async fn existing_output_is_refused_before_anything_is_downloaded() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("crash-42-replay.html"), "mine").unwrap();
    let run = run_against(&server, dir.path(), &["reports", "replay", "42"]).await;
    assert_eq!(run.code, 2);
    assert!(server.received_requests().await.unwrap().is_empty());
}
