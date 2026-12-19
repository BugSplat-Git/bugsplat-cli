//! `reports download`, run as the real binary against a mock BugSplat and a mock storage host.

use std::io::{Cursor, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};

use assert_cmd::Command;
use serde_json::{Value, json};
use wiremock::matchers::{body_partial_json, method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const TOKEN: &str = "download-test-token";
const SIGNATURE: &str = "secret-signature";
const DOWNLOAD: [&str; 3] = ["reports", "download", "42"];

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

async fn run(server: &MockServer, dir: &Path, args: &[&str]) -> Run {
    let mut command = Command::cargo_bin("bugsplat").unwrap();
    for name in [
        "BUGSPLAT_HOST",
        "BUGSPLAT_DATABASE",
        "BUGSPLAT_CLIENT_ID",
        "BUGSPLAT_CLIENT_SECRET",
        "SYMBOL_UPLOAD_CLIENT_ID",
        "SYMBOL_UPLOAD_CLIENT_SECRET",
    ] {
        command.env_remove(name);
    }
    command
        .env("BUGSPLAT_TOKEN_STORE", "file")
        .env(
            "BUGSPLAT_CONFIG_DIR",
            std::env::temp_dir().join("bugsplat-cli-tests"),
        )
        .env("BUGSPLAT_API_URL", server.uri())
        .env("BUGSPLAT_ACCESS_TOKEN", TOKEN)
        .current_dir(dir)
        .args(args);
    let output = tokio::task::spawn_blocking(move || command.output().unwrap())
        .await
        .unwrap();
    let run = Run {
        code: output.status.code().unwrap(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    };
    for secret in [SIGNATURE, TOKEN] {
        assert!(!run.stdout.contains(secret), "{}", run.stdout);
        assert!(!run.stderr.contains(secret), "{}", run.stderr);
    }
    run
}

fn report_zip() -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for (name, bytes) in [("app.dmp", &b"MDMP"[..]), ("app.log", b"hello")] {
        writer
            .start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        writer.write_all(bytes).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

fn files_in(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect()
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

/// A mock MCP server. `call` gets the number of the `tools/call`, from 1, and returns the
/// tool's text and whether it is an error.
async fn bugsplat(call: impl Fn(usize) -> (String, bool) + Send + Sync + 'static) -> MockServer {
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
    let calls = AtomicUsize::new(0);
    rpc("tools/call")
        .respond_with(move |request: &Request| {
            let (text, is_error) = call(calls.fetch_add(1, Ordering::SeqCst) + 1);
            result(
                request,
                json!({"content": [{"type": "text", "text": text}], "isError": is_error}),
            )
        })
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path("/mcp"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    server
}

/// Links `<storage>/1.zip` the first time the report is asked for, then `/2.zip`, and so on.
async fn bugsplat_linking(storage: String) -> MockServer {
    bugsplat(move |call| {
        let report = json!({
            "id": 42,
            "crashArchive": {
                "url": format!("{storage}/{call}.zip?X-Amz-Signature={SIGNATURE}"),
                "sizeKb": 1.5,
                "expiresInMinutes": 15,
                "unavailable": null,
            },
        });
        (report.to_string(), false)
    })
    .await
}

async fn storage(objects: &[(&str, u16, Vec<u8>)]) -> MockServer {
    let server = MockServer::start().await;
    for (name, status, body) in objects {
        Mock::given(method("GET"))
            .and(path(*name))
            .respond_with(ResponseTemplate::new(*status).set_body_bytes(body.clone()))
            .mount(&server)
            .await;
    }
    server
}

/// A storage host that promises the whole `body` and closes the connection halfway, `times`
/// times, then sends all of it.
fn storage_cutting_off(times: usize, body: Vec<u8>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let uri = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for (index, stream) in listener.incoming().enumerate() {
            let mut stream = stream.unwrap();
            let mut request = Vec::new();
            let mut byte = [0u8; 1];
            while !request.ends_with(b"\r\n\r\n") && stream.read(&mut byte).unwrap() == 1 {
                request.push(byte[0]);
            }
            let sent = if index < times {
                &body[..body.len() / 2]
            } else {
                &body[..]
            };
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            stream.write_all(sent).unwrap();
        }
    });
    uri
}

#[tokio::test]
async fn the_archive_is_saved_as_uploaded_and_storage_gets_no_token() {
    let storage = storage(&[("/1.zip", 200, report_zip())]).await;
    let server = bugsplat_linking(storage.uri()).await;
    let dir = tempfile::tempdir().unwrap();

    let run = run(
        &server,
        dir.path(),
        &[&["--verbose", "-b", "Fred"], &DOWNLOAD[..]].concat(),
    )
    .await;

    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.stdout, "crash-42.zip\n");
    assert!(
        run.stderr
            .contains("Downloading the crash archive of crash 42 (2 KB)"),
        "{}",
        run.stderr
    );
    assert_eq!(
        std::fs::read(dir.path().join("crash-42.zip")).unwrap(),
        report_zip()
    );
    assert_eq!(files_in(dir.path()), ["crash-42.zip"]);

    let downloads = storage.received_requests().await.unwrap();
    assert_eq!(downloads.len(), 1);
    assert!(!downloads[0].headers.contains_key("authorization"));
    let calls = server.received_requests().await.unwrap();
    let call = calls
        .iter()
        .map(|r| serde_json::from_slice::<Value>(&r.body).unwrap_or_default())
        .find(|body| body["method"] == "tools/call")
        .unwrap();
    assert_eq!(
        call["params"],
        json!({"name": "get-report", "arguments": {"database": "Fred", "id": 42, "format": "json"}})
    );
}

#[tokio::test]
async fn json_and_quiet_go_to_the_output_path() {
    let storage = storage(&[("/1.zip", 200, report_zip()), ("/2.zip", 200, report_zip())]).await;
    let server = bugsplat_linking(storage.uri()).await;
    let dir = tempfile::tempdir().unwrap();

    let json = run(
        &server,
        dir.path(),
        &[&["--json"], &DOWNLOAD[..], &["-o", "new/a.zip"]].concat(),
    )
    .await;
    assert_eq!(json.code, 0, "{}", json.stderr);
    assert_eq!(
        serde_json::from_str::<Value>(&json.stdout).unwrap(),
        json!({"output": "new/a.zip", "sizeBytes": report_zip().len()})
    );
    assert!(dir.path().join("new/a.zip").is_file());

    let quiet = run(&server, dir.path(), &[&["-q"], &DOWNLOAD[..]].concat()).await;
    assert_eq!(quiet.code, 0, "{}", quiet.stderr);
    assert_eq!(quiet.stdout, "crash-42.zip\n");
    assert_eq!(quiet.stderr, "");
}

#[tokio::test]
async fn an_existing_file_needs_force_and_survives_a_failed_download() {
    let zip = report_zip();
    let storage = storage(&[
        ("/1.zip", 500, vec![]),
        ("/2.zip", 500, vec![]),
        ("/3.zip", 200, zip.clone()),
    ])
    .await;
    let server = bugsplat_linking(storage.uri()).await;
    let dir = tempfile::tempdir().unwrap();
    let saved = dir.path().join("crash-42.zip");
    std::fs::write(&saved, "mine").unwrap();

    let refused = run(&server, dir.path(), &DOWNLOAD).await;
    assert_eq!(refused.code, 2);
    assert!(refused.stderr.contains("--force"), "{}", refused.stderr);
    let folder = run(
        &server,
        dir.path(),
        &[&DOWNLOAD[..], &["--force", "-o", "."]].concat(),
    )
    .await;
    assert_eq!(folder.code, 2);
    assert!(folder.stderr.contains("is a folder"), "{}", folder.stderr);
    assert!(server.received_requests().await.unwrap().is_empty());

    let force = [&DOWNLOAD[..], &["--force"]].concat();
    assert_eq!(run(&server, dir.path(), &force).await.code, 1);
    assert_eq!(std::fs::read(&saved).unwrap(), b"mine");
    let forced = run(&server, dir.path(), &force).await;
    assert_eq!(forced.code, 0, "{}", forced.stderr);
    assert_eq!(std::fs::read(&saved).unwrap(), zip);
}

#[cfg(unix)]
#[tokio::test]
async fn a_dangling_link_at_the_output_is_refused_before_the_download() {
    let server = MockServer::start().await;
    let dir = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink("gone.zip", dir.path().join("crash-42.zip")).unwrap();
    let run = run(&server, dir.path(), &DOWNLOAD).await;
    assert_eq!(run.code, 2);
    assert!(run.stderr.contains("--force"), "{}", run.stderr);
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn an_expired_link_is_replaced_once() {
    let expired = b"<Error><Code>AccessDenied</Code></Error>".to_vec();
    let dir = tempfile::tempdir().unwrap();

    let recovers = storage(&[
        ("/1.zip", 403, expired.clone()),
        ("/2.zip", 200, report_zip()),
    ])
    .await;
    let server = bugsplat_linking(recovers.uri()).await;
    let run_1 = run(&server, dir.path(), &DOWNLOAD).await;
    assert_eq!(run_1.code, 0, "{}", run_1.stderr);
    assert!(run_1.stderr.contains("new link"), "{}", run_1.stderr);

    let fails = storage(&[
        ("/1.zip", 403, expired.clone()),
        ("/2.zip", 403, expired),
        ("/3.zip", 200, report_zip()),
    ])
    .await;
    let server = bugsplat_linking(fails.uri()).await;
    let run_2 = run(
        &server,
        dir.path(),
        &[&["--verbose"], &DOWNLOAD[..], &["-o", "new/b.zip"]].concat(),
    )
    .await;
    assert_eq!(run_2.code, 1);
    assert!(
        run_2.stderr.contains("failed: HTTP 403"),
        "{}",
        run_2.stderr
    );
    assert_eq!(fails.received_requests().await.unwrap().len(), 2);
    assert_eq!(files_in(dir.path()), ["crash-42.zip"]);
}

#[tokio::test]
async fn a_download_that_is_cut_off_leaves_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let server = bugsplat_linking(storage_cutting_off(2, report_zip())).await;
    let cut_off = run(&server, dir.path(), &DOWNLOAD).await;
    assert_eq!(cut_off.code, 1);
    assert!(
        cut_off
            .stderr
            .contains("Downloading the crash archive failed"),
        "{}",
        cut_off.stderr
    );
    assert!(files_in(dir.path()).is_empty());

    let server = bugsplat_linking(storage_cutting_off(1, report_zip())).await;
    let retried = run(&server, dir.path(), &DOWNLOAD).await;
    assert_eq!(retried.code, 0, "{}", retried.stderr);
    assert_eq!(
        std::fs::read(dir.path().join("crash-42.zip")).unwrap(),
        report_zip()
    );
}

#[tokio::test]
async fn an_unreachable_storage_host_never_shows_the_link() {
    let unused = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = unused.local_addr().unwrap();
    drop(unused);
    let server = bugsplat_linking(format!("http://{address}")).await;
    let dir = tempfile::tempdir().unwrap();
    let run = run(
        &server,
        dir.path(),
        &[&["--verbose"], &DOWNLOAD[..]].concat(),
    )
    .await;
    assert_eq!(run.code, 1);
    assert!(!run.stderr.contains(&address.to_string()), "{}", run.stderr);
    assert!(files_in(dir.path()).is_empty());
}

#[tokio::test]
async fn a_damaged_archive_is_not_saved() {
    let zip = report_zip();
    let storage = storage(&[("/1.zip", 200, zip[..zip.len() / 2].to_vec())]).await;
    let server = bugsplat_linking(storage.uri()).await;
    let dir = tempfile::tempdir().unwrap();
    let run = run(&server, dir.path(), &DOWNLOAD).await;
    assert_eq!(run.code, 1);
    assert!(run.stderr.contains("damaged"), "{}", run.stderr);
    assert!(files_in(dir.path()).is_empty());
}

#[tokio::test]
async fn a_report_that_is_unknown_or_has_no_archive_says_so() {
    let link = |name: &str| json!({"id": 42, "crashArchive": {"url": format!("https://storage.invalid/{name}")}});
    for (text, is_error, says) in [
        (
            "Report 42 not found.".to_string(),
            true,
            "Report 42 not found.",
        ),
        (
            json!({"id": 42, "crashArchive": null}).to_string(),
            false,
            "Crash 42 has no crash archive.",
        ),
        (
            json!({"id": 42, "crashArchive": {"url": null, "unavailable": "not found in storage"}})
                .to_string(),
            false,
            "The crash archive of crash 42 is not found in storage.",
        ),
        (link("42.uecrash").to_string(), false, "Try again shortly"),
    ] {
        let server = bugsplat(move |_| (text.clone(), is_error)).await;
        let dir = tempfile::tempdir().unwrap();
        let run = run(
            &server,
            dir.path(),
            &[&DOWNLOAD[..], &["-o", "new/a.zip"]].concat(),
        )
        .await;
        assert_eq!(run.code, 1, "{}", run.stderr);
        assert!(run.stderr.contains(says), "{}", run.stderr);
        assert_eq!(run.stdout, "");
        assert!(files_in(dir.path()).is_empty());
    }
}
