//! Posting reports against a mock server: the request each kind of report sends, the
//! three steps of a crash file, and what a rejection turns into.

use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;

use bugsplat_core::{Config, Error};
use bugsplat_upload::{Content, CrashFileType, Report, ReportClient, ReportFile};
use serde_json::json;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

fn client(server: &MockServer) -> ReportClient {
    let config = Config::new(Some(&server.uri())).unwrap();
    ReportClient::new(reqwest::Client::new(), &config, "Fred").unwrap()
}

fn file(dir: &Path, name: &str, contents: &[u8]) -> ReportFile {
    let path = dir.join(name);
    fs::write(&path, contents).unwrap();
    ReportFile {
        name: name.to_string(),
        path,
        size: contents.len() as u64,
    }
}

fn report(content: Content) -> Report {
    Report {
        application: "my-agent".to_string(),
        version: "1.4.0".to_string(),
        description: Some("It takes a minute".to_string()),
        user: Some("build-bot".to_string()),
        email: None,
        key: None,
        attributes: vec![("runner".to_string(), "linux-arm64".to_string())],
        attachments: Vec::new(),
        content,
    }
}

async fn accepts(server: &MockServer, route: &str, body: serde_json::Value) {
    Mock::given(method("POST"))
        .and(path(route))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

async fn requests(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.unwrap()
}

fn body_text(request: &Request) -> String {
    String::from_utf8_lossy(&request.body).into_owned()
}

fn field(name: &str, value: &str) -> String {
    format!("name=\"{name}\"\r\n\r\n{value}\r\n")
}

fn assert_sent_to_the_database_without_credentials(request: &Request) {
    assert_eq!(
        request.headers.get("host").unwrap().to_str().unwrap(),
        "fred.bugsplat.com"
    );
    assert!(request.headers.get("authorization").is_none());
    assert!(request.headers.get("cookie").is_none());
}

#[tokio::test]
async fn feedback_is_one_form_with_its_attachments() {
    let server = MockServer::start().await;
    accepts(
        &server,
        "/post/feedback/",
        json!({ "status": "success", "message": "Feedback received", "crash_id": 4821 }),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut report = report(Content::Feedback {
        group: "Friction".to_string(),
    });
    report.attachments = vec![
        file(dir.path(), "build.log", b"started\nfailed\n"),
        file(dir.path(), "notes [1].txt", b"see the log"),
    ];
    let client = client(&server);

    let id = client.send(&client.request(&report)).await.unwrap();

    assert_eq!(id, 4821);
    let requests = requests(&server).await;
    assert_eq!(requests.len(), 1);
    assert_sent_to_the_database_without_credentials(&requests[0]);
    let body = body_text(&requests[0]);
    for expected in [
        field("database", "Fred"),
        field("appName", "my-agent"),
        field("appVersion", "1.4.0"),
        field("title", "Friction"),
        field("description", "It takes a minute"),
        field("user", "build-bot"),
        field("attributes", r#"{"runner":"linux-arm64"}"#),
        "name=\"attachment1\"; filename=\"build.log\"\r\n\r\nstarted\nfailed\n\r\n".to_string(),
        "name=\"attachment2\"; filename=\"notes [1].txt\"\r\n\r\nsee the log\r\n".to_string(),
    ] {
        assert!(body.contains(&expected), "missing {expected:?} in {body}");
    }
    for absent in ["name=\"email\"", "name=\"appKey\"", "name=\"callstack\""] {
        assert!(!body.contains(absent), "{absent} in {body}");
    }
    let path = dir.path().to_string_lossy().into_owned();
    assert!(!body.contains(&path), "the folder's path was sent: {body}");
}

#[tokio::test]
async fn a_javascript_stack_trace_is_the_callstack_field() {
    let server = MockServer::start().await;
    accepts(
        &server,
        "/post/js/",
        json!({ "status": "success", "crash_id": "4823" }),
    )
    .await;
    let stack = "TypeError: boom\n    at main (/work/build.js:40:3)\n";
    let client = client(&server);
    let report = report(Content::JavaScriptStackTrace {
        text: stack.to_string(),
    });

    let id = client.send(&client.request(&report)).await.unwrap();

    assert_eq!(id, 4823);
    let requests = requests(&server).await;
    assert_eq!(requests.len(), 1);
    assert_sent_to_the_database_without_credentials(&requests[0]);
    let body = body_text(&requests[0]);
    assert!(body.contains(&field("database", "Fred")), "{body}");
    assert!(body.contains(&field("callstack", stack)), "{body}");
}

#[tokio::test]
async fn a_crash_file_is_zipped_stored_and_committed() {
    let server = MockServer::start().await;
    let upload_url = format!(
        "{}/bucket/fred/crash.zip?X-Amz-Signature=hunter2",
        server.uri()
    );
    Mock::given(method("GET"))
        .and(path("/api/getCrashUploadUrl"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!({ "status": "success", "url": upload_url })),
        )
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path("/bucket/fred/crash.zip"))
        .respond_with(ResponseTemplate::new(200))
        .mount(&server)
        .await;
    accepts(
        &server,
        "/api/commitS3CrashUpload",
        json!({ "status": "success", "crashId": 4822, "stackKeyId": -1, "messageId": -1 }),
    )
    .await;
    let dir = tempfile::tempdir().unwrap();
    let mut report = report(Content::CrashFile {
        kind: CrashFileType::Crashpad,
        file: file(dir.path(), "crash.dmp", b"MDMP and the rest of the dump"),
    });
    report.attachments = vec![file(dir.path(), "app.log", b"started\n")];
    let client = client(&server);

    let id = client.send(&client.request(&report)).await.unwrap();

    assert_eq!(id, 4822);
    let requests = requests(&server).await;
    let sent: Vec<_> = requests
        .iter()
        .map(|request| format!("{} {}", request.method, request.url.path()))
        .collect();
    assert_eq!(
        sent,
        [
            "GET /api/getCrashUploadUrl",
            "PUT /bucket/fred/crash.zip",
            "POST /api/commitS3CrashUpload"
        ]
    );

    let (ask, put, commit) = (&requests[0], &requests[1], &requests[2]);
    assert_sent_to_the_database_without_credentials(ask);
    let query: Vec<(String, String)> = ask.url.query_pairs().into_owned().collect();
    let archive_size = put.body.len().to_string();
    assert_eq!(
        query,
        [
            ("database".to_string(), "Fred".to_string()),
            ("appName".to_string(), "my-agent".to_string()),
            ("appVersion".to_string(), "1.4.0".to_string()),
            ("crashPostSize".to_string(), archive_size.clone()),
        ]
    );

    let header = |name: &str| put.headers.get(name).unwrap().to_str().unwrap().to_string();
    assert_eq!(header("content-type"), "application/octet-stream");
    assert_eq!(header("content-length"), archive_size);
    assert_ne!(header("host"), "fred.bugsplat.com");
    let mut archive = zip::ZipArchive::new(Cursor::new(put.body.clone())).unwrap();
    let mut entries = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive.by_index(index).unwrap();
        let mut contents = String::new();
        entry.read_to_string(&mut contents).unwrap();
        entries.push((entry.name().unwrap().to_string(), contents));
    }
    assert_eq!(
        entries,
        [
            (
                "crash.dmp".to_string(),
                "MDMP and the rest of the dump".to_string()
            ),
            ("app.log".to_string(), "started\n".to_string()),
        ]
    );

    assert_sent_to_the_database_without_credentials(commit);
    let body = body_text(commit);
    for expected in [
        field("database", "Fred"),
        field("appName", "my-agent"),
        field("appVersion", "1.4.0"),
        field("crashType", "Crashpad"),
        field("crashTypeId", "5"),
        field("description", "It takes a minute"),
        field("user", "build-bot"),
        field("attributes", r#"{"runner":"linux-arm64"}"#),
        field("s3key", &upload_url),
    ] {
        assert!(body.contains(&expected), "missing {expected:?} in {body}");
    }
}

#[tokio::test]
async fn a_failed_storage_upload_stops_before_the_commit_and_hides_the_signed_url() {
    let server = MockServer::start().await;
    let upload_url = format!("{}/bucket/crash.zip?X-Amz-Signature=hunter2", server.uri());
    Mock::given(method("GET"))
        .and(path("/api/getCrashUploadUrl"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "url": upload_url })))
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(403).set_body_string("SignatureDoesNotMatch"))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let report = report(Content::CrashFile {
        kind: CrashFileType::Windows,
        file: file(dir.path(), "crash.dmp", b"MDMP"),
    });
    let client = client(&server);

    let error = client.send(&client.request(&report)).await.unwrap_err();

    assert!(
        matches!(
            error,
            Error::Api {
                status: Some(403),
                ..
            }
        ),
        "{error:?}"
    );
    let message = format!("{error} {error:?}");
    assert!(message.contains("storage answered status 403"), "{message}");
    assert!(!message.contains("hunter2"), "{message}");
    assert_eq!(requests(&server).await.len(), 2);
}

#[tokio::test]
async fn an_upload_url_request_that_is_turned_down_sends_nothing_else() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/getCrashUploadUrl"))
        .respond_with(ResponseTemplate::new(413).set_body_json(json!({
            "message": "crash post size limit exceeded fred my-agent-1.4.0 (9 > 5)"
        })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let report = report(Content::CrashFile {
        kind: CrashFileType::Windows,
        file: file(dir.path(), "crash.dmp", b"MDMP"),
    });
    let client = client(&server);

    let error = client.send(&client.request(&report)).await.unwrap_err();

    assert!(
        matches!(
            error,
            Error::Api {
                status: Some(413),
                ..
            }
        ),
        "{error:?}"
    );
    assert!(error.to_string().contains("size limit exceeded"), "{error}");
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn a_rejected_report_is_an_error_with_the_servers_reason() {
    for (status, body, expected) in [
        (400, "", "Check the database name"),
        (400, "Missing title POST param", "Missing title POST param"),
        (429, "", "too many requests"),
        (
            500,
            r#"{"status":"fail","message":"Could not POST"}"#,
            "Could not POST",
        ),
    ] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/post/feedback/"))
            .respond_with(ResponseTemplate::new(status).set_body_string(body))
            .mount(&server)
            .await;
        let client = client(&server);
        let report = report(Content::Feedback {
            group: "Friction".to_string(),
        });

        let error = client.send(&client.request(&report)).await.unwrap_err();

        assert!(
            matches!(error, Error::Api { status: Some(s), .. } if s == status),
            "{error:?}"
        );
        assert!(error.to_string().contains(expected), "{error}");
    }
}

#[tokio::test]
async fn a_rate_limited_report_says_how_long_to_wait_and_is_not_sent_again() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/post/feedback/"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("Retry-After", "42")
                .set_body_json(json!({
                    "message": "Crash rejected: IP flood rule fred-my-app-1.0.0-203.0.113.9"
                })),
        )
        .mount(&server)
        .await;
    let client = client(&server);
    let report = report(Content::Feedback {
        group: "Friction".to_string(),
    });

    let error = client.send(&client.request(&report)).await.unwrap_err();

    assert!(
        matches!(
            error,
            Error::Api {
                status: Some(429),
                ..
            }
        ),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(message.contains("IP flood rule"), "{message}");
    assert!(
        message.ends_with("wait 42 seconds, then try again."),
        "{message}"
    );
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn a_200_that_says_it_failed_is_an_error_with_the_servers_reason() {
    let server = MockServer::start().await;
    accepts(
        &server,
        "/post/feedback/",
        json!({ "status": "fail", "message": "Could not queue the report" }),
    )
    .await;
    let client = client(&server);
    let report = report(Content::Feedback {
        group: "Friction".to_string(),
    });

    let error = client.send(&client.request(&report)).await.unwrap_err();

    assert!(
        error.to_string().contains("Could not queue the report"),
        "{error}"
    );
}

#[tokio::test]
async fn an_upload_url_answer_that_says_it_failed_stops_the_upload() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/getCrashUploadUrl"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "status": "failure",
            "message": "database not found"
        })))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let report = report(Content::CrashFile {
        kind: CrashFileType::Windows,
        file: file(dir.path(), "crash.dmp", b"MDMP"),
    });
    let client = client(&server);

    let error = client.send(&client.request(&report)).await.unwrap_err();

    assert!(error.to_string().contains("database not found"), "{error}");
    assert_eq!(requests(&server).await.len(), 1);
}

#[tokio::test]
async fn a_success_without_a_report_id_is_an_error() {
    let server = MockServer::start().await;
    accepts(&server, "/post/feedback/", json!({ "status": "success" })).await;
    let client = client(&server);
    let report = report(Content::Feedback {
        group: "Friction".to_string(),
    });

    let error = client.send(&client.request(&report)).await.unwrap_err();

    assert!(error.to_string().contains("no report id"), "{error}");
}

#[tokio::test]
async fn an_answer_that_is_not_json_is_an_error_with_its_status_and_what_it_says() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/post/feedback/"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("<br />\n<b>Fatal error</b>:  Path cannot be empty in file.php"),
        )
        .mount(&server)
        .await;
    let client = client(&server);
    let report = report(Content::Feedback {
        group: "Friction".to_string(),
    });

    let error = client.send(&client.request(&report)).await.unwrap_err();

    assert!(
        matches!(
            error,
            Error::Api {
                status: Some(200),
                ..
            }
        ),
        "{error:?}"
    );
    let message = error.to_string();
    assert!(message.contains("answered status 200"), "{message}");
    assert!(message.contains("not JSON"), "{message}");
    assert!(
        message.contains("Fatal error : Path cannot be empty in file.php"),
        "{message}"
    );
}
