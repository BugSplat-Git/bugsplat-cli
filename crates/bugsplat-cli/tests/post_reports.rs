//! `feedback create` and `reports upload` through the binary, against a mock server.

use std::fs;
use std::path::Path;

use assert_cmd::Command;
use serde_json::{Value, json};
use wiremock::matchers::{method, path, path_regex};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const ENVIRONMENT: [(&str, &str); 7] = [
    ("USER", "env-user-name"),
    ("USERNAME", "env-username"),
    ("LOGNAME", "env-logname"),
    ("HOSTNAME", "env-host-name"),
    ("EMAIL", "env-email@example.com"),
    ("BUGSPLAT_ACCESS_TOKEN", "env-access-token"),
    ("BUGSPLAT_CLIENT_SECRET", "env-client-secret"),
];

fn bugsplat(server: &MockServer, dir: &Path) -> Command {
    let mut command = Command::cargo_bin("bugsplat").unwrap();
    for name in [
        "BUGSPLAT_HOST",
        "BUGSPLAT_DATABASE",
        "BUGSPLAT_CLIENT_ID",
        "SYMBOL_UPLOAD_CLIENT_ID",
        "SYMBOL_UPLOAD_CLIENT_SECRET",
    ] {
        command.env_remove(name);
    }
    command
        .envs(ENVIRONMENT)
        .env("BUGSPLAT_TOKEN_STORE", "file")
        .env("BUGSPLAT_CONFIG_DIR", dir.join("config"))
        .env("BUGSPLAT_API_URL", server.uri())
        .current_dir(dir);
    command
}

async fn run(mut command: Command) -> assert_cmd::assert::Assert {
    tokio::task::spawn_blocking(move || command.assert())
        .await
        .unwrap()
}

async fn server() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/post/feedback/"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "status": "success", "message": "Feedback received", "crash_id": 4821
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/post/js/"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "status": "success", "message": "Crash successfully posted", "crash_id": 4823
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/getCrashUploadUrl"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "status": "success",
            "url": format!("{}/bucket/crash.zip?X-Amz-Signature=hunter2", server.uri()),
        })))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path_regex("^/bucket/"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/commitS3CrashUpload"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "status": "success", "crashId": 4822, "stackKeyId": -1, "messageId": -1
        })))
        .mount(&server)
        .await;
    server
}

async fn requests(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.unwrap()
}

fn sent(requests: &[Request]) -> Vec<String> {
    requests
        .iter()
        .map(|request| format!("{} {}", request.method, request.url.path()))
        .collect()
}

fn body_text(request: &Request) -> String {
    String::from_utf8_lossy(&request.body).into_owned()
}

fn field(name: &str, value: &str) -> String {
    format!("name=\"{name}\"\r\n\r\n{value}\r\n")
}

fn stdout(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8(assert.get_output().stdout.clone()).unwrap()
}

fn stderr(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8(assert.get_output().stderr.clone()).unwrap()
}

/// Nothing the command was not given: no credentials, and nothing from the environment.
fn assert_only_what_was_passed(requests: &[Request]) {
    for request in requests {
        assert!(request.headers.get("authorization").is_none());
        assert!(request.headers.get("cookie").is_none());
        let headers = format!("{:?}", request.headers);
        let everything = format!("{} {headers} {}", request.url, body_text(request));
        for (name, value) in ENVIRONMENT {
            assert!(!everything.contains(value), "{name} was sent: {everything}");
        }
    }
}

const WINDOWS: u32 = 2;
const MACOS: u32 = 0x8101;

fn minidump(platform_id: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"MDMP");
    for value in [0xa793u32, 1, 32] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes.extend_from_slice(&[0; 16]);
    for value in [7u32, 56, 44] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    let mut system_info = [0u8; 56];
    system_info[20..24].copy_from_slice(&platform_id.to_le_bytes());
    bytes.extend_from_slice(&system_info);
    bytes
}

const CRASH_REPORT: &str = "Incident Identifier: 84053325\nProcess: MyApp [8227]\n\n\
    Thread 0 Crashed:\n0   MyApp   0x000000010d4d0d7f 0x10d4cf000 + 7551\n\n\
    Binary Images:\n       0x10d4cf000 -        0x10d4d2fff +MyApp x86_64  <uuid> /MyApp\n";

const XML_REPORT: &str = "<report>\n <process>\n  <exception><code>FATAL ERROR</code></exception>\n </process>\n</report>\n";

const CRASH_CONTEXT: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<FGenericCrashContext>\n\
    <RuntimeProperties><CrashType>Crash</CrashType></RuntimeProperties>\n</FGenericCrashContext>\n";

const STACK: &str = "TypeError: Cannot read properties of undefined (reading 'name')\n    at loadConfig (/work/build.js:12:25)\n    at main (/work/build.js:40:3)\n";

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("build.log"), b"started\nfailed\n").unwrap();
    fs::write(dir.path().join("error.txt"), STACK).unwrap();
    fs::write(dir.path().join("crash.dmp"), minidump(MACOS)).unwrap();
    fs::write(dir.path().join("windows.dmp"), minidump(WINDOWS)).unwrap();
    fs::write(dir.path().join("MyApp.crash"), CRASH_REPORT).unwrap();
    fs::write(dir.path().join("report.xml"), XML_REPORT).unwrap();
    fs::write(dir.path().join("stack.jdmp"), XML_REPORT).unwrap();
    fs::write(dir.path().join("context.xml"), CRASH_CONTEXT).unwrap();
    fs::write(dir.path().join("Player.log"), b"Crash!!!\n").unwrap();
    dir
}

#[tokio::test(flavor = "multi_thread")]
async fn feedback_create_posts_what_the_flags_pass_and_prints_the_id_and_link() {
    let server = server().await;
    let dir = project();
    let mut command = bugsplat(&server, dir.path());
    command.args([
        "feedback",
        "create",
        "-b",
        "fred",
        "-a",
        "my-agent",
        "-v",
        "1.4.0",
        "--group",
        "Friction",
        "--description",
        "The cache key includes the build timestamp.",
        "--user",
        "build-bot",
        "--email",
        "bot@example.com",
        "--key",
        "en-US",
        "--attribute",
        "runner=linux-arm64",
        "--attribute",
        "attempt=2",
        "--attach",
        "build.log",
    ]);

    let assert = run(command).await.success();

    assert_eq!(
        stdout(&assert),
        format!(
            "Created user feedback 4821 in fred\n{}/v2/crash?database=fred&id=4821\n",
            server.uri()
        )
    );
    assert_eq!(stderr(&assert), "");
    let requests = requests(&server).await;
    assert_eq!(sent(&requests), ["POST /post/feedback/"]);
    assert_only_what_was_passed(&requests);
    assert_eq!(
        requests[0].headers.get("host").unwrap().to_str().unwrap(),
        "fred.bugsplat.com"
    );
    let body = body_text(&requests[0]);
    for expected in [
        field("database", "fred"),
        field("appName", "my-agent"),
        field("appVersion", "1.4.0"),
        field("title", "Friction"),
        field("description", "The cache key includes the build timestamp."),
        field("user", "build-bot"),
        field("email", "bot@example.com"),
        field("appKey", "en-US"),
        field("attributes", r#"{"runner":"linux-arm64","attempt":"2"}"#),
        "filename=\"build.log\"\r\n\r\nstarted\nfailed\n\r\n".to_string(),
    ] {
        assert!(body.contains(&expected), "missing {expected:?} in {body}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_report_without_optional_flags_holds_no_user_or_email() {
    let server = server().await;
    let dir = project();
    let mut command = bugsplat(&server, dir.path());
    command
        .env("BUGSPLAT_DATABASE", "fred")
        .args(["feedback", "create", "-a", "my-agent", "-v", "1.4.0"])
        .args(["--group", "Friction"]);

    run(command).await.success();

    let requests = requests(&server).await;
    assert_only_what_was_passed(&requests);
    let body = body_text(&requests[0]);
    let names: Vec<&str> = body
        .split("name=\"")
        .skip(1)
        .filter_map(|part| part.split('"').next())
        .collect();
    assert_eq!(names, ["database", "appName", "appVersion", "title"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn json_output_has_the_id_the_link_and_the_request() {
    let server = server().await;
    let dir = project();
    let mut command = bugsplat(&server, dir.path());
    command.args(["--json", "feedback", "create", "-b", "fred"]);
    command.args(["-a", "my-agent", "-v", "1.4.0", "--group", "Friction"]);
    command.args(["--attribute", "runner=linux-arm64", "--attach", "build.log"]);

    let assert = run(command).await.success();

    let output: Value = serde_json::from_str(&stdout(&assert)).unwrap();
    assert_eq!(
        output,
        json!({
            "dryRun": false,
            "id": 4821,
            "url": format!("{}/v2/crash?database=fred&id=4821", server.uri()),
            "database": "fred",
            "application": "my-agent",
            "version": "1.4.0",
            "type": "feedback",
            "request": {
                "url": format!("{}/post/feedback/", server.uri()),
                "fields": {
                    "database": "fred",
                    "appName": "my-agent",
                    "appVersion": "1.4.0",
                    "title": "Friction",
                    "attributes": "{\"runner\":\"linux-arm64\"}"
                },
                "files": [{ "name": "build.log", "path": "build.log", "size": 15 }],
                "zipped": false
            }
        })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_dry_run_prints_every_field_and_file_and_sends_nothing() {
    let server = server().await;
    let dir = project();
    let arguments = [
        "reports",
        "upload",
        "crash.dmp",
        "-b",
        "fred",
        "-a",
        "MyApp",
        "-v",
        "2.1.0",
        "--description",
        "Crashed opening a project\nSecond line",
        "--attach",
        "build.log",
        "--dry-run",
    ];
    let mut command = bugsplat(&server, dir.path());
    command.args(arguments);

    let assert = run(command).await.success();

    assert_eq!(
        stdout(&assert),
        format!(
            "Dry run: nothing was sent.\n\
             POST {}/api/commitS3CrashUpload\n\
             \x20 database: fred\n\
             \x20 appName: MyApp\n\
             \x20 appVersion: 2.1.0\n\
             \x20 crashType: Crashpad\n\
             \x20 crashTypeId: 5\n\
             \x20 description: Crashed opening a project\n\
             \x20   Second line\n\
             Files (sent first, as one zip archive, to a storage URL BugSplat provides):\n\
             \x20 crash.dmp (100 bytes)\n\
             \x20 build.log (15 bytes)\n",
            server.uri()
        )
    );

    let mut command = bugsplat(&server, dir.path());
    command.arg("--json").args(arguments);
    let assert = run(command).await.success();
    let output: Value = serde_json::from_str(&stdout(&assert)).unwrap();
    assert_eq!(output["dryRun"], json!(true));
    assert_eq!(output["id"], Value::Null);
    assert_eq!(output["url"], Value::Null);
    assert_eq!(output["type"], json!("crashpad"));
    assert_eq!(
        output["request"]["files"],
        json!([
            { "name": "crash.dmp", "path": "crash.dmp", "size": 100 },
            { "name": "build.log", "path": "build.log", "size": 15 }
        ])
    );
    assert_eq!(output["request"]["zipped"], json!(true));

    let mut command = bugsplat(&server, dir.path());
    command.args([
        "reports",
        "upload",
        "--stack-trace",
        "error.txt",
        "--dry-run",
    ]);
    command.args(["--type", "javascript", "-b", "fred", "-a", "x", "-v", "1"]);
    let assert = run(command).await.success();
    let out = stdout(&assert);
    assert!(
        out.starts_with("Dry run: nothing was sent.\nPOST "),
        "{out}"
    );
    assert!(
        out.ends_with(
            "  callstack: TypeError: Cannot read properties of undefined (reading 'name')\n\
             \x20       at loadConfig (/work/build.js:12:25)\n\
             \x20       at main (/work/build.js:40:3)\n"
        ),
        "{out}"
    );

    assert!(requests(&server).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_feedback_dry_run_sends_nothing() {
    let server = server().await;
    let dir = project();
    let mut command = bugsplat(&server, dir.path());
    command.args(["feedback", "create", "-b", "fred", "-a", "my-agent"]);
    command.args([
        "-v",
        "1.4.0",
        "--group",
        "Friction",
        "--attach",
        "build.log",
    ]);
    command.arg("--dry-run");

    let assert = run(command).await.success();

    assert_eq!(
        stdout(&assert),
        format!(
            "Dry run: nothing was sent.\n\
             POST {}/post/feedback/\n\
             \x20 database: fred\n\
             \x20 appName: my-agent\n\
             \x20 appVersion: 1.4.0\n\
             \x20 title: Friction\n\
             Files (sent with the form):\n\
             \x20 build.log (15 bytes)\n",
            server.uri()
        )
    );
    assert!(requests(&server).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_crash_file_gets_its_type_from_the_minidump() {
    for (file, kind, name, id) in [
        ("crash.dmp", "crashpad", "Crashpad", "5"),
        ("windows.dmp", "windows", "Windows.Native", "1"),
    ] {
        let server = server().await;
        let dir = project();
        let mut command = bugsplat(&server, dir.path());
        command.args(["reports", "upload", file, "-b", "fred"]);
        command.args(["-a", "MyApp", "-v", "2.1.0", "--attach", "build.log"]);

        let assert = run(command).await.success();

        assert_eq!(
            stdout(&assert),
            format!(
                "Uploaded crash report 4822 to fred\n{}/v2/crash?database=fred&id=4822\n",
                server.uri()
            )
        );
        let err = stderr(&assert);
        assert!(err.contains(&format!("Type: {kind},")), "{err}");
        assert!(!format!("{}{err}", stdout(&assert)).contains("hunter2"));
        let requests = requests(&server).await;
        assert_eq!(
            sent(&requests),
            [
                "GET /api/getCrashUploadUrl",
                "PUT /bucket/crash.zip",
                "POST /api/commitS3CrashUpload"
            ]
        );
        assert_only_what_was_passed(&requests);
        let commit = body_text(&requests[2]);
        assert!(commit.contains(&field("crashType", name)), "{commit}");
        assert!(commit.contains(&field("crashTypeId", id)), "{commit}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_explicit_type_wins_and_the_dump_is_stored_as_a_dmp_file() {
    let server = server().await;
    let dir = project();
    fs::write(dir.path().join("app.mdmp"), minidump(WINDOWS)).unwrap();
    let mut command = bugsplat(&server, dir.path());
    command.args([
        "--json", "reports", "upload", "app.mdmp", "--type", "dotnet",
    ]);
    command.args(["-b", "fred", "-a", "MyApp", "-v", "2.1.0"]);

    let assert = run(command).await.success();

    assert_eq!(stderr(&assert), "");
    let output: Value = serde_json::from_str(&stdout(&assert)).unwrap();
    assert_eq!(output["id"], json!(4822));
    assert_eq!(output["type"], json!("dotnet"));
    assert_eq!(
        output["request"]["fields"]["crashType"],
        json!("Windows.NET")
    );
    assert_eq!(output["request"]["fields"]["crashTypeId"], json!("8"));
    assert_eq!(
        output["request"]["files"],
        json!([{ "name": "app.mdmp.dmp", "path": "app.mdmp", "size": 100 }])
    );
    assert!(!stdout(&assert).contains("hunter2"));
    assert!(!stdout(&assert).to_lowercase().contains("s3key"));
}

#[tokio::test(flavor = "multi_thread")]
async fn each_crash_file_type_is_committed_under_its_id_with_its_file_named_as_the_type_needs() {
    struct Case {
        kind: &'static str,
        file: &'static str,
        attachments: &'static [&'static str],
        sent_as: (&'static str, &'static str),
        stored: &'static [&'static str],
    }
    let case = |kind, file, attachments, sent_as, stored| Case {
        kind,
        file,
        attachments,
        sent_as,
        stored,
    };
    let cases = [
        case(
            "electron",
            "crash.dmp",
            &[],
            ("Electron", "22"),
            &["crash.dmp"],
        ),
        case(
            "unity",
            "windows.dmp",
            &["Player.log"],
            ("Unity.Native", "15"),
            &["windows.dmp", "Player.log"],
        ),
        case(
            "unreal",
            "windows.dmp",
            &["CrashContext.runtime-xml", "build.log"],
            ("UE4Native", "17"),
            &["windows.dmp", "CrashContext.runtime-xml", "build.log"],
        ),
        case(
            "unreal-linux",
            "context.xml",
            &["build.log"],
            ("UE4LinuxServer", "16"),
            &["CrashContext.runtime-xml", "build.log"],
        ),
        case(
            "macos",
            "MyApp.crash",
            &[],
            ("macOS", "13"),
            &["MyApp.crash.crashlog"],
        ),
        case(
            "ios",
            "MyApp.crash",
            &["build.log"],
            ("iOS", "26"),
            &["MyApp.crash.crashlog", "build.log"],
        ),
        case("java", "stack.jdmp", &[], ("Java", "4"), &["stack.jdmp"]),
        case(
            "xml",
            "report.xml",
            &["build.log"],
            ("Xml.Report", "21"),
            &["bsCrashReport.xml", "build.log"],
        ),
    ];
    for Case {
        kind,
        file,
        attachments,
        sent_as: (name, id),
        stored,
    } in cases
    {
        let server = server().await;
        let dir = project();
        fs::write(dir.path().join("CrashContext.runtime-xml"), CRASH_CONTEXT).unwrap();
        let mut command = bugsplat(&server, dir.path());
        command.args(["--json", "reports", "upload", file, "--type", kind]);
        command.args(["-b", "fred", "-a", "MyApp", "-v", "2.1.0"]);
        for attachment in attachments {
            command.args(["--attach", attachment]);
        }

        let assert = run(command).await.success();

        assert_eq!(stderr(&assert), "", "{kind}");
        let output: Value = serde_json::from_str(&stdout(&assert)).unwrap();
        assert_eq!(output["id"], json!(4822), "{kind}");
        assert_eq!(output["type"], json!(kind));
        assert_eq!(output["request"]["fields"]["crashType"], json!(name));
        assert_eq!(output["request"]["fields"]["crashTypeId"], json!(id));
        assert_eq!(output["request"]["files"][0]["path"], json!(file));
        let names: Vec<&str> = output["request"]["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, stored, "{kind}");
        let requests = requests(&server).await;
        assert_eq!(
            sent(&requests),
            [
                "GET /api/getCrashUploadUrl",
                "PUT /bucket/crash.zip",
                "POST /api/commitS3CrashUpload"
            ],
            "{kind}"
        );
        assert_only_what_was_passed(&requests);
        let archive = body_text(&requests[1]);
        for name in stored {
            assert!(archive.contains(name), "{kind}: no {name} in the archive");
        }
        let commit = body_text(&requests[2]);
        assert!(commit.contains(&field("crashType", name)), "{commit}");
        assert!(commit.contains(&field("crashTypeId", id)), "{commit}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stack_trace_is_posted_from_a_file_or_standard_input() {
    for from_stdin in [false, true] {
        let server = server().await;
        let dir = project();
        let mut command = bugsplat(&server, dir.path());
        command.args(["reports", "upload", "--type", "javascript", "-b", "fred"]);
        command.args(["-a", "build-script", "-v", "3.0.2", "--stack-trace"]);
        if from_stdin {
            command.arg("-").write_stdin(STACK);
        } else {
            command.arg("error.txt");
        }

        let assert = run(command).await.success();

        assert_eq!(
            stdout(&assert),
            format!(
                "Uploaded error report 4823 to fred\n{}/v2/crash?database=fred&id=4823\n",
                server.uri()
            )
        );
        let requests = requests(&server).await;
        assert_eq!(sent(&requests), ["POST /post/js/"]);
        assert_only_what_was_passed(&requests);
        let body = body_text(&requests[0]);
        assert!(body.contains(&field("database", "fred")), "{body}");
        assert!(body.contains(&field("callstack", STACK)), "{body}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn mistakes_are_reported_before_anything_is_sent() {
    let server = server().await;
    let dir = project();
    fs::write(dir.path().join("empty.log"), b"").unwrap();
    fs::write(dir.path().join("feedback.json"), b"{}").unwrap();
    fs::write(dir.path().join("other.dmp"), minidump(MACOS)).unwrap();
    fs::write(dir.path().join("bsCrashReport.xml"), XML_REPORT).unwrap();
    fs::write(dir.path().join("CrashContext.runtime-xml"), CRASH_CONTEXT).unwrap();
    fs::write(dir.path().join("other.crashlog"), CRASH_REPORT).unwrap();
    fs::write(dir.path().join("other.netdmp"), minidump(WINDOWS)).unwrap();
    fs::create_dir(dir.path().join("logs")).unwrap();
    fs::write(dir.path().join("logs/build.log"), b"another").unwrap();
    let upload = [
        "reports", "upload", "-b", "fred", "-a", "MyApp", "-v", "2.1.0",
    ];
    let feedback = [
        "feedback", "create", "-b", "fred", "-a", "my-agent", "-v", "1",
    ];
    let cases: [(&[&str], &[&str], i32, &str); 29] = [
        (&upload, &[], 2, "<FILE>"),
        (
            &upload,
            &["crash.dmp", "--stack-trace", "error.txt"],
            2,
            "cannot be used with",
        ),
        (
            &upload,
            &["--stack-trace", "error.txt"],
            2,
            "--stack-trace needs --type",
        ),
        (
            &upload,
            &["--stack-trace", "error.txt", "--type", "windows"],
            2,
            "is for a crash file",
        ),
        (
            &upload,
            &["crash.dmp", "--type", "javascript"],
            2,
            "Pass the file with --stack-trace",
        ),
        (
            &upload,
            &["crash.dmp", "--type", "python"],
            2,
            "invalid value",
        ),
        (
            &upload,
            &["error.txt"],
            2,
            "error.txt is not a minidump, so it needs --type: unreal-linux, macos, ios, java or xml.",
        ),
        (
            &upload,
            &["error.txt", "--type", "unreal"],
            1,
            "error.txt is not a minidump, which --type unreal takes.",
        ),
        (
            &upload,
            &["MyApp.crash", "--type", "electron"],
            1,
            "MyApp.crash is not a minidump, which --type electron takes.",
        ),
        (
            &upload,
            &["error.txt", "--type", "macos"],
            1,
            "error.txt is not a crash report in Apple's text format",
        ),
        (
            &upload,
            &["crash.dmp", "--type", "ios"],
            1,
            "which --type ios takes.",
        ),
        (
            &upload,
            &["context.xml", "--type", "xml"],
            1,
            "context.xml is not a report in BugSplat's XML format",
        ),
        (
            &upload,
            &["error.txt", "--type", "java"],
            1,
            "error.txt is not the .jdmp file of the BugSplat Java SDK",
        ),
        (
            &upload,
            &["report.xml", "--type", "unreal-linux"],
            1,
            "report.xml is not Unreal Engine's CrashContext.runtime-xml",
        ),
        (
            &upload,
            &[
                "report.xml",
                "--type",
                "xml",
                "--attach",
                "bsCrashReport.xml",
            ],
            2,
            "Can't attach bsCrashReport.xml",
        ),
        (
            &upload,
            &[
                "context.xml",
                "--type",
                "unreal-linux",
                "--attach",
                "CrashContext.runtime-xml",
            ],
            2,
            "Can't attach CrashContext.runtime-xml",
        ),
        (
            &upload,
            &[
                "MyApp.crash",
                "--type",
                "macos",
                "--attach",
                "other.crashlog",
            ],
            2,
            "Can't attach other.crashlog",
        ),
        (
            &upload,
            &["windows.dmp", "--type", "unity", "--attach", "other.dmp"],
            2,
            "Can't attach other.dmp",
        ),
        (
            &upload,
            &[
                "windows.dmp",
                "--type",
                "unreal",
                "--attach",
                "other.netdmp",
            ],
            2,
            "Can't attach other.netdmp",
        ),
        (&upload, &["missing.dmp"], 1, "Can't read missing.dmp"),
        (
            &upload,
            &["--stack-trace", "crash.dmp", "--type", "javascript"],
            1,
            "is not text",
        ),
        (
            &upload,
            &["crash.dmp", "--attach", "other.dmp"],
            2,
            "Can't attach other.dmp",
        ),
        (
            &upload,
            &["crash.dmp", "--attach", "empty.log"],
            1,
            "empty.log is empty",
        ),
        (
            &upload,
            &["crash.dmp", "--attribute", "runner"],
            2,
            "--attribute takes NAME=VALUE",
        ),
        (&feedback, &[], 2, "--group"),
        (&feedback, &["--group", " "], 2, "--group can't be empty"),
        (
            &feedback,
            &["--title", "x"],
            2,
            "unexpected argument '--title'",
        ),
        (
            &feedback,
            &["--group", "x", "--attach", "feedback.json"],
            2,
            "Can't attach feedback.json",
        ),
        (
            &feedback,
            &[
                "--group",
                "x",
                "--attach",
                "build.log",
                "--attach",
                "logs/build.log",
            ],
            2,
            "another file of this report is named build.log",
        ),
    ];
    for (base, arguments, code, message) in cases {
        let mut command = bugsplat(&server, dir.path());
        command.args(base).args(arguments);

        let assert = run(command).await.code(code);

        assert_eq!(stdout(&assert), "", "{arguments:?}");
        let err = stderr(&assert);
        assert!(err.contains(message), "{arguments:?}: {err}");
    }

    let mut command = bugsplat(&server, dir.path());
    command.args(["feedback", "create", "-a", "x", "-v", "1", "--group", "x"]);
    let assert = run(command).await.code(2);
    assert!(stderr(&assert).contains("No database"));

    let mut command = bugsplat(&server, dir.path());
    command.args([
        "feedback",
        "create",
        "-b",
        "evil.example/",
        "-a",
        "x",
        "-v",
        "1",
    ]);
    command.args(["--group", "x"]);
    let assert = run(command).await.code(2);
    assert!(stderr(&assert).contains("Invalid database"));

    assert!(requests(&server).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_report_the_server_turns_down_fails_with_its_reason() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/post/feedback/"))
        .respond_with(ResponseTemplate::new(400))
        .mount(&server)
        .await;
    let dir = project();
    let mut command = bugsplat(&server, dir.path());
    command.args(["--json", "feedback", "create", "-b", "nosuchdatabase"]);
    command.args(["-a", "x", "-v", "1", "--group", "x"]);

    let assert = run(command).await.code(1);

    assert_eq!(stdout(&assert), "");
    let err = stderr(&assert);
    assert!(
        err.contains("BugSplat did not take the report (status 400)"),
        "{err}"
    );
    assert!(err.contains("Check the database name"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn help_says_what_each_command_is_for() {
    let server = MockServer::start().await;
    let dir = project();
    let help = |arguments: &'static [&'static str]| {
        let mut command = bugsplat(&server, dir.path());
        command.args(arguments);
        async move { stdout(&run(command).await.success()) }
    };

    let root = help(&["--help"]).await;
    assert!(root.contains("feedback"), "{root}");
    let reports = help(&["reports", "--help"]).await;
    assert!(reports.contains("upload"), "{reports}");

    let feedback = help(&["feedback", "create", "--help"]).await;
    for expected in [
        "User Feedback report",
        "a problem that is not a crash",
        "No sign-in is needed",
        "adds no\nuser name, email, host name or environment variable",
        "Examples:",
        "--group <TEXT>",
        "for example Bug, Friction, Configuration or Idea",
        "A group can be narrower, for example \"UX (Menus)\"",
        "Feedback in the same group forms one crash group",
        "--attribute <NAME=VALUE>",
        "--attach <FILE>",
        "--dry-run",
    ] {
        assert!(
            feedback.contains(expected),
            "missing {expected:?} in {feedback}"
        );
    }
    assert!(!feedback.to_lowercase().contains("title"), "{feedback}");

    let upload = help(&["reports", "upload", "--help"]).await;
    for expected in [
        "A crash file: a minidump, or with --type another kind of crash file",
        "move crashes into BugSplat from",
        "An error, from the text of its stack trace",
        "--stack-trace <FILE|->",
        "Without --type",
        "--attribute values are not kept",
        "No sign-in is needed",
        "Examples:",
    ] {
        assert!(
            upload.contains(expected),
            "missing {expected:?} in {upload}"
        );
    }
    let types: Vec<&str> = upload
        .lines()
        .skip_while(|line| !line.contains("Possible values:"))
        .skip(1)
        .map_while(|line| line.trim().strip_prefix("- "))
        .filter_map(|line| line.split(':').next())
        .collect();
    assert_eq!(
        types,
        [
            "windows",
            "crashpad",
            "dotnet",
            "electron",
            "unity",
            "unreal",
            "unreal-linux",
            "macos",
            "ios",
            "java",
            "xml",
            "javascript"
        ]
    );
}
