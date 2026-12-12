//! Post a report to a BugSplat database: User Feedback, a crash file, or an error from a
//! stack trace. https://github.com/BugSplat-Git/bugsplat-cli/issues/52
//!
//! BugSplat takes reports without credentials, as it does from its SDKs, so nothing here
//! reads a session or sends a token.

use std::path::{Path, PathBuf};
use std::time::Duration;

use bugsplat_core::{Config, DEFAULT_API_URL, Error, Result};
use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE, HOST};
use reqwest::multipart::{Form, Part};
use reqwest::{Body, RequestBuilder, Response, Url};
use serde_json::{Map, Value};
use tokio::io::AsyncReadExt;
use tokio_util::io::ReaderStream;

use crate::client::{retry_after, transfer_timeout};
use crate::compress;

const WEB_APP_URL: &str = "https://app.bugsplat.com";

/// A file sent with a report, stored under `name`. The path stays on this machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReportFile {
    pub name: String,
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrashFileType {
    Windows,
    Crashpad,
    DotNet,
    Electron,
    Unity,
    Unreal,
    UnrealLinux,
    MacOs,
    Ios,
    Java,
    Xml,
}

impl CrashFileType {
    pub const ALL: [Self; 11] = [
        Self::Windows,
        Self::Crashpad,
        Self::DotNet,
        Self::Electron,
        Self::Unity,
        Self::Unreal,
        Self::UnrealLinux,
        Self::MacOs,
        Self::Ios,
        Self::Java,
        Self::Xml,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Windows => "windows",
            Self::Crashpad => "crashpad",
            Self::DotNet => "dotnet",
            Self::Electron => "electron",
            Self::Unity => "unity",
            Self::Unreal => "unreal",
            Self::UnrealLinux => "unreal-linux",
            Self::MacOs => "macos",
            Self::Ios => "ios",
            Self::Java => "java",
            Self::Xml => "xml",
        }
    }

    /// The `crashType` and `crashTypeId` of the commit request. BugSplat goes by the id;
    /// the names are the ones its SDKs and `@bugsplat/js-api-client` send, or else the
    /// ones in its Crash Type Reference.
    fn server_type(self) -> (&'static str, u32) {
        match self {
            Self::Windows => ("Windows.Native", 1),
            Self::Crashpad => ("Crashpad", 5),
            Self::DotNet => ("Windows.NET", 8),
            Self::Electron => ("Electron", 22),
            Self::Unity => ("Unity.Native", 15),
            Self::Unreal => ("UE4Native", 17),
            Self::UnrealLinux => ("UE4LinuxServer", 16),
            Self::MacOs => ("macOS", 13),
            Self::Ios => ("iOS", 26),
            Self::Java => ("Java", 4),
            Self::Xml => ("Xml.Report", 21),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Content {
    Feedback {
        group: String,
    },
    /// The text of a JavaScript `Error`'s `stack`.
    JavaScriptStackTrace {
        text: String,
    },
    CrashFile {
        kind: CrashFileType,
        file: ReportFile,
    },
}

impl Content {
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Feedback { .. } => "feedback",
            Self::JavaScriptStackTrace { .. } => "javascript",
            Self::CrashFile { kind, .. } => kind.name(),
        }
    }
}

/// Everything a report holds. Nothing else is sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub application: String,
    pub version: String,
    pub description: Option<String>,
    pub user: Option<String>,
    pub email: Option<String>,
    pub key: Option<String>,
    pub attributes: Vec<(String, String)>,
    pub attachments: Vec<ReportFile>,
    pub content: Content,
}

/// The request that files a report, as it is sent, so a dry run can print it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub url: Url,
    pub fields: Vec<(&'static str, String)>,
    pub files: Vec<ReportFile>,
    /// For a crash file: where to ask for a storage URL. The files go there as one zip
    /// archive before the request is sent. Otherwise the files are parts of the form.
    storage: Option<Url>,
}

impl Request {
    pub fn zipped(&self) -> bool {
        self.storage.is_some()
    }
}

/// Posts reports to one database.
#[derive(Debug, Clone)]
pub struct ReportClient {
    http: reqwest::Client,
    database: String,
    base: Url,
    /// Set when the API URL is overridden: BugSplat reads the database of a crash from
    /// the host name, which another server's URL does not carry.
    host: Option<String>,
    web_app: Url,
}

impl ReportClient {
    pub fn new(http: reqwest::Client, config: &Config, database: &str) -> Result<Self> {
        // The name becomes a host name, so anything else could send the report elsewhere.
        if database.is_empty()
            || !database
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        {
            return Err(Error::Usage(
                "Invalid database: a database name has only letters, numbers, dashes and underscores."
                    .to_string(),
            ));
        }
        let host = format!("{}.bugsplat.com", database.to_ascii_lowercase());
        let production = Url::parse(DEFAULT_API_URL).expect("the default API URL is a URL");
        let (base, host, web_app) = if config.api_url == production {
            let base = Url::parse(&format!("https://{host}"))
                .map_err(|_| Error::Usage("Invalid database name.".to_string()))?;
            let web_app = Url::parse(WEB_APP_URL).expect("the web app URL is a URL");
            (base, None, web_app)
        } else {
            (config.api_url.clone(), Some(host), config.api_url.clone())
        };
        Ok(Self {
            http,
            database: database.to_string(),
            base,
            host,
            web_app,
        })
    }

    /// The report's page in the web app.
    pub fn report_url(&self, id: u64) -> Url {
        let mut url = join(&self.web_app, "v2/crash");
        url.query_pairs_mut()
            .append_pair("database", &self.database)
            .append_pair("id", &id.to_string());
        url
    }

    pub fn request(&self, report: &Report) -> Request {
        let mut fields = vec![
            ("database", self.database.clone()),
            ("appName", report.application.clone()),
            ("appVersion", report.version.clone()),
        ];
        let (path, storage) = match &report.content {
            Content::Feedback { group } => {
                // The feedback endpoint takes the group under the name "title".
                fields.push(("title", group.clone()));
                ("post/feedback/", None)
            }
            Content::JavaScriptStackTrace { .. } => ("post/js/", None),
            Content::CrashFile { kind, .. } => {
                let (name, id) = kind.server_type();
                fields.push(("crashType", name.to_string()));
                fields.push(("crashTypeId", id.to_string()));
                (
                    "api/commitS3CrashUpload",
                    Some(join(&self.base, "api/getCrashUploadUrl")),
                )
            }
        };
        let optional = [
            ("description", &report.description),
            ("user", &report.user),
            ("email", &report.email),
            ("appKey", &report.key),
        ];
        for (name, value) in optional {
            if let Some(value) = value {
                fields.push((name, value.clone()));
            }
        }
        if !report.attributes.is_empty() {
            let attributes: Map<String, Value> = report
                .attributes
                .iter()
                .map(|(name, value)| (name.clone(), Value::String(value.clone())))
                .collect();
            fields.push(("attributes", Value::Object(attributes).to_string()));
        }
        let mut files = Vec::new();
        match &report.content {
            Content::JavaScriptStackTrace { text } => fields.push(("callstack", text.clone())),
            Content::CrashFile { file, .. } => files.push(file.clone()),
            Content::Feedback { .. } => {}
        }
        files.extend(report.attachments.iter().cloned());
        Request {
            url: join(&self.base, path),
            fields,
            files,
            storage,
        }
    }

    /// Returns the new report's id.
    pub async fn send(&self, request: &Request) -> Result<u64> {
        let Some(storage) = &request.storage else {
            let mut form = text_form(&request.fields);
            let mut size = 0;
            for (index, file) in request.files.iter().enumerate() {
                let part =
                    Part::stream_with_length(file_body(&file.path, file.size).await?, file.size)
                        .file_name(file.name.clone());
                form = form.part(format!("attachment{}", index + 1), part);
                size += file.size;
            }
            let response = self
                .to_bugsplat(self.http.post(request.url.clone()))
                .multipart(form)
                .timeout(transfer_timeout(size))
                .send()
                .await;
            return report_id(response, "crash_id").await;
        };

        let entries: Vec<(String, PathBuf, u64)> = request
            .files
            .iter()
            .map(|file| (file.name.clone(), file.path.clone(), file.size))
            .collect();
        let scratch = tempfile::Builder::new()
            .prefix("bugsplat-report-")
            .tempdir()?;
        let scratch_path = scratch.path().to_path_buf();
        let archive = tokio::task::spawn_blocking(move || {
            let entries: Vec<(&str, &Path, u64)> = entries
                .iter()
                .map(|(name, path, size)| (name.as_str(), path.as_path(), *size))
                .collect();
            compress::zip_files(&entries, &scratch_path)
        })
        .await
        .map_err(|error| Error::Other(format!("Could not zip the report: {error}")))??;

        let target: Vec<(&str, &str)> = request
            .fields
            .iter()
            .filter(|(name, _)| ["database", "appName", "appVersion"].contains(name))
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        let response = self
            .to_bugsplat(self.http.get(storage.clone()))
            .query(&target)
            .query(&[("crashPostSize", archive.size)])
            .send()
            .await;
        let upload_url = json(response)
            .await?
            .get("url")
            .and_then(Value::as_str)
            .filter(|url| !url.is_empty())
            .map(str::to_string)
            .ok_or_else(|| Error::api(200, format!("{FAILED}: BugSplat returned no upload URL")))?;

        // The upload URL carries a signature, so it stays out of every error message.
        let response = self
            .http
            .put(&upload_url)
            .header(CONTENT_TYPE, "application/octet-stream")
            .header(CONTENT_LENGTH, archive.size)
            .timeout(transfer_timeout(archive.size))
            .body(file_body(&archive.path, archive.size).await?)
            .send()
            .await
            .map_err(|error| Error::Http(error.without_url()))?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(Error::api(
                status,
                format!("{FAILED}: storage answered status {status}"),
            ));
        }

        let form = text_form(&request.fields).text("s3key", upload_url);
        let response = self
            .to_bugsplat(self.http.post(request.url.clone()))
            .multipart(form)
            .send()
            .await;
        report_id(response, "crashId").await
    }

    fn to_bugsplat(&self, request: RequestBuilder) -> RequestBuilder {
        match &self.host {
            Some(host) => request.header(HOST, host),
            None => request,
        }
    }
}

fn join(base: &Url, path: &str) -> Url {
    let base = base.as_str().trim_end_matches('/');
    Url::parse(&format!("{base}/{path}")).expect("a URL joined with a path is a URL")
}

const FAILED: &str = "BugSplat did not take the report";

fn text_form(fields: &[(&'static str, String)]) -> Form {
    fields.iter().fold(Form::new(), |form, (name, value)| {
        form.text(*name, value.clone())
    })
}

/// Stops at `size`, the size the request was planned with, so a file that is still being
/// written, such as a log, can't make the body longer than its declared length.
async fn file_body(path: &Path, size: u64) -> Result<Body> {
    let file = tokio::fs::File::open(path).await?;
    Ok(Body::wrap_stream(ReaderStream::with_capacity(
        file.take(size),
        64 * 1024,
    )))
}

async fn report_id(response: reqwest::Result<Response>, id_field: &str) -> Result<u64> {
    let json = json(response).await?;
    let id = match json.get(id_field) {
        Some(Value::Number(id)) => id.as_u64(),
        Some(Value::String(id)) => id.parse().ok(),
        _ => None,
    };
    id.filter(|id| *id > 0)
        .ok_or_else(|| Error::api(200, format!("{FAILED}: the response had no report id")))
}

async fn json(response: reqwest::Result<Response>) -> Result<Value> {
    let response = response?;
    let status = response.status().as_u16();
    let wait = retry_after(&response);
    let body = response.text().await?;
    if status != 200 {
        return Err(Error::api(status, rejection(status, &body, wait)));
    }
    let json: Value =
        serde_json::from_str(&body).map_err(|_| Error::api(status, not_json(status, &body)))?;
    match refusal(&json) {
        Some(refusal) => Err(Error::api(status, refusal)),
        None => Ok(json),
    }
}

/// BugSplat's answers carry a `status`, and a 200 whose status is not "success" is a refusal.
fn refusal(json: &Value) -> Option<String> {
    let status = json.get("status")?.as_str()?;
    if status.eq_ignore_ascii_case("success") {
        return None;
    }
    let message = json.get("message").and_then(Value::as_str).and_then(line);
    Some(match message {
        Some(message) => format!("{FAILED}: {message}"),
        None => format!("{FAILED}: the server answered status 200 with \"{status}\""),
    })
}

fn not_json(status: u16, body: &str) -> String {
    let said = match plain_text(body) {
        Some(text) => format!(": {text}"),
        None => String::new(),
    };
    format!("{FAILED}: the server answered status {status} with something that is not JSON{said}")
}

/// What a page of HTML or plain text says, without its tags, cut to a line.
fn plain_text(body: &str) -> Option<String> {
    let mut text = String::new();
    let mut in_tag = false;
    for c in body.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                text.push(' ');
            }
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    let text: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect();
    (!text.is_empty()).then_some(text)
}

/// `wait` is the server's Retry-After.
fn rejection(status: u16, body: &str, wait: Option<Duration>) -> String {
    const LIMITS: &str =
        "BugSplat limits how fast reports arrive for one application version and from one address";
    match (status, server_message(body)) {
        (429, Some(message)) => {
            let message = message.trim_end_matches('.');
            let wait = wait_for(wait);
            format!(
                "{FAILED}: too many requests (status 429): {message}. {LIMITS}; {wait}, then try again."
            )
        }
        (429, None) => {
            let wait = wait_for(wait);
            format!("{FAILED}: too many requests (status 429). {LIMITS}; {wait}, then try again.")
        }
        (_, Some(message)) => format!("{FAILED}: {message} (status {status})"),
        // A 400 with no body gives nothing to go on, and a server may answer one for a
        // report that arrives too fast.
        (400, None) => format!(
            "{FAILED} (status 400), and gave no reason. Check the database name, and that this application version is not retired or over the database's limits. If you are posting many reports, they may be arriving too fast: wait a minute, then try again."
        ),
        (_, None) => format!("{FAILED}: status {status}"),
    }
}

fn wait_for(wait: Option<Duration>) -> String {
    match wait.map(|wait| wait.as_secs()) {
        None => "wait".into(),
        Some(1) => "wait 1 second".into(),
        Some(seconds) if seconds < 120 => format!("wait {seconds} seconds"),
        Some(seconds) => format!("wait {} minutes", seconds.div_ceil(60)),
    }
}

/// The `message` of a JSON error, or a short plain-text body. Never a page of HTML.
fn server_message(body: &str) -> Option<String> {
    match serde_json::from_str::<Value>(body) {
        Ok(json) => line(json.get("message")?.as_str()?),
        Err(_) if body.contains('<') => None,
        Err(_) => line(body),
    }
}

fn line(text: &str) -> Option<String> {
    let text: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    (!text.is_empty()).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(api_url: Option<&str>, database: &str) -> Result<ReportClient> {
        ReportClient::new(
            reqwest::Client::new(),
            &Config::new(api_url).unwrap(),
            database,
        )
    }

    fn feedback() -> Report {
        Report {
            application: "my-agent".to_string(),
            version: "1.4.0".to_string(),
            description: None,
            user: None,
            email: None,
            key: None,
            attributes: Vec::new(),
            attachments: Vec::new(),
            content: Content::Feedback {
                group: "Friction".to_string(),
            },
        }
    }

    #[test]
    fn reports_go_to_the_databases_own_host() {
        let client = client(None, "Fred").unwrap();
        let request = client.request(&feedback());
        assert_eq!(
            request.url.as_str(),
            "https://fred.bugsplat.com/post/feedback/"
        );
        assert_eq!(client.host, None);
        assert_eq!(
            client.report_url(42).as_str(),
            "https://app.bugsplat.com/v2/crash?database=Fred&id=42"
        );
    }

    #[test]
    fn an_api_url_override_takes_the_reports_and_names_the_database_in_the_host() {
        let client = client(Some("http://localhost:8085"), "Fred").unwrap();
        let request = client.request(&feedback());
        assert_eq!(request.url.as_str(), "http://localhost:8085/post/feedback/");
        assert_eq!(client.host.as_deref(), Some("fred.bugsplat.com"));
        assert_eq!(
            client.report_url(42).as_str(),
            "http://localhost:8085/v2/crash?database=Fred&id=42"
        );
    }

    #[test]
    fn a_database_name_that_is_not_a_host_label_is_refused() {
        for database in [
            "",
            "evil.example/",
            "fred.evil.example",
            "fred@evil",
            "a b",
            "fred#",
        ] {
            assert!(
                matches!(client(None, database), Err(Error::Usage(_))),
                "{database:?}"
            );
        }
        for database in ["fred", "Fred-2", "my_db"] {
            let client = client(None, database).unwrap();
            let host = client.base.host_str().unwrap().to_string();
            assert!(host.ends_with(".bugsplat.com"), "{host}");
        }
    }

    #[test]
    fn a_report_holds_only_what_it_was_given() {
        let client = client(None, "fred").unwrap();
        let request = client.request(&feedback());
        assert_eq!(
            request.fields,
            [
                ("database", "fred".to_string()),
                ("appName", "my-agent".to_string()),
                ("appVersion", "1.4.0".to_string()),
                ("title", "Friction".to_string()),
            ]
        );
        assert!(request.files.is_empty());
        assert!(!request.zipped());
    }

    #[test]
    fn optional_values_and_attributes_become_fields() {
        let client = client(None, "fred").unwrap();
        let report = Report {
            description: Some("It takes a minute".to_string()),
            user: Some("build-bot".to_string()),
            email: Some("bot@example.com".to_string()),
            key: Some("en-US".to_string()),
            attributes: vec![
                ("runner".to_string(), "linux \"arm64\"".to_string()),
                ("attempt".to_string(), "2".to_string()),
            ],
            content: Content::JavaScriptStackTrace {
                text: "Error: boom\n    at main (app.js:1:1)".to_string(),
            },
            ..feedback()
        };
        let request = client.request(&report);
        assert_eq!(request.url.as_str(), "https://fred.bugsplat.com/post/js/");
        let fields: Vec<_> = request
            .fields
            .iter()
            .skip(3)
            .map(|(name, value)| (*name, value.as_str()))
            .collect();
        assert_eq!(
            fields,
            [
                ("description", "It takes a minute"),
                ("user", "build-bot"),
                ("email", "bot@example.com"),
                ("appKey", "en-US"),
                (
                    "attributes",
                    r#"{"runner":"linux \"arm64\"","attempt":"2"}"#
                ),
                ("callstack", "Error: boom\n    at main (app.js:1:1)"),
            ]
        );
    }

    #[test]
    fn a_crash_file_is_committed_with_its_type_and_sent_zipped() {
        let client = client(None, "fred").unwrap();
        let file = |name: &str| ReportFile {
            name: name.to_string(),
            path: PathBuf::from(name),
            size: 1,
        };
        let types = [
            (CrashFileType::Windows, "Windows.Native", "1"),
            (CrashFileType::Crashpad, "Crashpad", "5"),
            (CrashFileType::DotNet, "Windows.NET", "8"),
            (CrashFileType::Electron, "Electron", "22"),
            (CrashFileType::Unity, "Unity.Native", "15"),
            (CrashFileType::Unreal, "UE4Native", "17"),
            (CrashFileType::UnrealLinux, "UE4LinuxServer", "16"),
            (CrashFileType::MacOs, "macOS", "13"),
            (CrashFileType::Ios, "iOS", "26"),
            (CrashFileType::Java, "Java", "4"),
            (CrashFileType::Xml, "Xml.Report", "21"),
        ];
        assert_eq!(types.map(|(kind, ..)| kind), CrashFileType::ALL);
        for (kind, name, id) in types {
            let report = Report {
                attachments: vec![file("app.log")],
                content: Content::CrashFile {
                    kind,
                    file: file("crash.dmp"),
                },
                ..feedback()
            };
            let request = client.request(&report);
            assert_eq!(
                request.url.as_str(),
                "https://fred.bugsplat.com/api/commitS3CrashUpload"
            );
            assert_eq!(
                request.storage.as_ref().map(Url::as_str),
                Some("https://fred.bugsplat.com/api/getCrashUploadUrl")
            );
            assert_eq!(request.fields[3], ("crashType", name.to_string()));
            assert_eq!(request.fields[4], ("crashTypeId", id.to_string()));
            let names: Vec<_> = request.files.iter().map(|f| f.name.as_str()).collect();
            assert_eq!(names, ["crash.dmp", "app.log"]);
            assert!(request.zipped());
        }
    }

    #[test]
    fn a_rejection_says_what_the_server_said() {
        assert_eq!(
            rejection(
                400,
                r#"{"message":"Crash rejected: retired appname/version fred-a-1"}"#,
                None
            ),
            "BugSplat did not take the report: Crash rejected: retired appname/version fred-a-1 (status 400)"
        );
        assert_eq!(
            rejection(400, "Missing title POST param", None),
            "BugSplat did not take the report: Missing title POST param (status 400)"
        );
        assert!(rejection(400, "", None).contains("Check the database name"));
        assert!(rejection(400, "", None).contains("arriving too fast"));
        assert_eq!(
            rejection(
                429,
                r#"{"message":"Crash rejected: IP flood rule fred-a-1-203.0.113.9"}"#,
                None
            ),
            "BugSplat did not take the report: too many requests (status 429): Crash rejected: IP flood rule fred-a-1-203.0.113.9. BugSplat limits how fast reports arrive for one application version and from one address; wait, then try again."
        );
        assert!(
            rejection(429, "", None).contains("too many requests (status 429). BugSplat limits")
        );
        assert_eq!(
            rejection(502, "<html>Bad Gateway</html>", None),
            "BugSplat did not take the report: status 502"
        );
        assert_eq!(
            rejection(400, "line one\r\n\x1b[31mline two", None),
            "BugSplat did not take the report: line one [31mline two (status 400)"
        );
    }

    #[test]
    fn a_rate_limit_says_how_long_the_server_asked_for() {
        let wait = |seconds| rejection(429, "", Some(Duration::from_secs(seconds)));

        assert!(wait(1).ends_with("; wait 1 second, then try again."));
        assert!(wait(55).ends_with("; wait 55 seconds, then try again."));
        assert!(wait(119).ends_with("; wait 119 seconds, then try again."));
        assert!(wait(120).ends_with("; wait 2 minutes, then try again."));
        assert!(wait(1741).ends_with("; wait 30 minutes, then try again."));
        assert!(
            rejection(400, "", Some(Duration::from_secs(55))).contains("wait a minute"),
            "only a 429 is a rate limit"
        );
    }

    #[test]
    fn a_200_whose_status_is_not_success_is_a_refusal() {
        use serde_json::json;

        assert_eq!(
            refusal(&json!({ "status": "failure", "message": "database not found" })).unwrap(),
            "BugSplat did not take the report: database not found"
        );
        assert_eq!(
            refusal(&json!({ "status": "fail", "crash_id": 7 })).unwrap(),
            "BugSplat did not take the report: the server answered status 200 with \"fail\""
        );
        assert_eq!(
            refusal(&json!({ "status": "success", "crash_id": 7 })),
            None
        );
        assert_eq!(refusal(&json!({ "crashId": 7 })), None);
    }

    #[test]
    fn an_answer_that_is_not_json_is_reported_with_its_status_and_text() {
        assert_eq!(
            not_json(
                200,
                "<br />\n<b>Fatal error</b>:  Uncaught ValueError: Path cannot be empty in /var/www/file_fns.php:12"
            ),
            "BugSplat did not take the report: the server answered status 200 with something that is not JSON: Fatal error : Uncaught ValueError: Path cannot be empty in /var/www/file_fns.php:12"
        );
        assert_eq!(
            not_json(200, ""),
            "BugSplat did not take the report: the server answered status 200 with something that is not JSON"
        );
        assert_eq!(plain_text(&"x".repeat(500)).unwrap().len(), 200);
        assert_eq!(plain_text("<html><body>\n</body></html>"), None);
    }
}
