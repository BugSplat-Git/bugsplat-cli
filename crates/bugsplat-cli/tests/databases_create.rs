//! `databases create` through the binary, against a mock server.

use std::path::Path;

use assert_cmd::Command;
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

const TOKEN: &str = "cli-test-token";

fn bugsplat(server: &MockServer, dir: &Path) -> Command {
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
        .env("BUGSPLAT_CONFIG_DIR", dir.join("config"))
        .env("BUGSPLAT_API_URL", server.uri())
        .env("BUGSPLAT_ACCESS_TOKEN", TOKEN);
    command
}

async fn run(mut command: Command) -> assert_cmd::assert::Assert {
    tokio::task::spawn_blocking(move || command.assert())
        .await
        .unwrap()
}

async fn server(status: u16, body: Value) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/databases.php"))
        .respond_with(ResponseTemplate::new(status).set_body_json(body))
        .mount(&server)
        .await;
    server
}

async fn requests(server: &MockServer) -> Vec<Request> {
    server.received_requests().await.unwrap()
}

fn form(request: &Request) -> Vec<(String, String)> {
    url::form_urlencoded::parse(&request.body)
        .into_owned()
        .collect()
}

fn stdout(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8(assert.get_output().stdout.clone()).unwrap()
}

fn stderr(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8(assert.get_output().stderr.clone()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn creates_a_database_from_the_one_given_and_prints_the_servers_name() {
    let server = server(200, json!({ "status": "success", "database": "MyNewDb" })).await;
    let dir = tempfile::tempdir().unwrap();
    let mut command = bugsplat(&server, dir.path());
    command.args(["databases", "create", "My_New Db", "--from", "fred"]);

    let assert = run(command).await.success();

    assert_eq!(
        stdout(&assert),
        "Created database MyNewDb (settings copied from fred).\n"
    );
    let requests = requests(&server).await;
    assert_eq!(requests.len(), 1);
    let authorization = requests[0].headers.get("authorization").unwrap();
    assert_eq!(authorization.to_str().unwrap(), format!("Bearer {TOKEN}"));
    assert_eq!(
        form(&requests[0]),
        [
            ("database".to_string(), "My_New Db".to_string()),
            ("from".to_string(), "fred".to_string())
        ]
    );
    assert!(!format!("{}{}", stdout(&assert), stderr(&assert)).contains(TOKEN));
}

#[tokio::test(flavor = "multi_thread")]
async fn from_defaults_to_the_database_option() {
    let server = server(200, json!({ "status": "success", "database": "barney" })).await;
    let dir = tempfile::tempdir().unwrap();
    let mut command = bugsplat(&server, dir.path());
    command
        .env("BUGSPLAT_DATABASE", "fred")
        .args(["databases", "create", "barney"]);

    let assert = run(command).await.success();

    assert_eq!(
        stdout(&assert),
        "Created database barney (settings copied from fred).\n"
    );
    let requests = requests(&server).await;
    assert_eq!(
        form(&requests[0]),
        [
            ("database".to_string(), "barney".to_string()),
            ("from".to_string(), "fred".to_string())
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_database_no_from_is_sent() {
    let server = server(200, json!({ "status": "success", "database": "barney" })).await;
    let dir = tempfile::tempdir().unwrap();
    let mut command = bugsplat(&server, dir.path());
    command.args(["databases", "create", "barney"]);

    let assert = run(command).await.success();

    assert_eq!(stdout(&assert), "Created database barney.\n");
    let requests = requests(&server).await;
    assert_eq!(
        form(&requests[0]),
        [("database".to_string(), "barney".to_string())]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn json_prints_the_servers_object() {
    let server = server(200, json!({ "status": "success", "database": "barney" })).await;
    let dir = tempfile::tempdir().unwrap();
    let mut command = bugsplat(&server, dir.path());
    command.args(["databases", "create", "barney", "--json"]);

    let assert = run(command).await.success();

    let printed: Value = serde_json::from_str(&stdout(&assert)).unwrap();
    assert_eq!(
        printed,
        json!({ "status": "success", "database": "barney" })
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_name_fails_with_the_servers_message() {
    let server = server(400, json!({ "message": "Database barney already exists" })).await;
    let dir = tempfile::tempdir().unwrap();
    let mut command = bugsplat(&server, dir.path());
    command.args(["databases", "create", "barney"]);

    let assert = run(command).await.code(1);

    let err = stderr(&assert);
    assert!(
        err.contains("Error creating database barney: Database barney already exists"),
        "{err}"
    );
    assert!(stdout(&assert).is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn client_credentials_cannot_create_databases() {
    let server = server(200, json!({ "status": "success", "database": "barney" })).await;
    Mock::given(method("POST"))
        .and(path("/oauth2/authorize"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let dir = tempfile::tempdir().unwrap();
    let mut command = bugsplat(&server, dir.path());
    command
        .env_remove("BUGSPLAT_ACCESS_TOKEN")
        .env("BUGSPLAT_CLIENT_ID", "cli-test-client")
        .env("BUGSPLAT_CLIENT_SECRET", "cli-test-secret")
        .args(["databases", "create", "barney"]);

    let assert = run(command).await.code(2);

    let err = stderr(&assert);
    assert!(err.contains("bugsplat login"), "{err}");
    assert!(
        !err.contains("cli-test-secret") && !err.contains(TOKEN),
        "{err}"
    );
    assert!(requests(&server).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_token_exits_3() {
    let server = server(401, json!({ "error": "invalid_token" })).await;
    let dir = tempfile::tempdir().unwrap();
    let mut command = bugsplat(&server, dir.path());
    command.args(["databases", "create", "barney"]);

    let assert = run(command).await.code(3);

    assert!(stderr(&assert).contains("bugsplat login"));
}

#[tokio::test(flavor = "multi_thread")]
async fn not_signed_in_exits_3_without_calling_the_server() {
    let server = server(200, json!({ "status": "success", "database": "barney" })).await;
    let dir = tempfile::tempdir().unwrap();
    let mut command = bugsplat(&server, dir.path());
    command
        .env_remove("BUGSPLAT_ACCESS_TOKEN")
        .args(["databases", "create", "barney"]);

    run(command).await.code(3);

    assert!(requests(&server).await.is_empty());
}
