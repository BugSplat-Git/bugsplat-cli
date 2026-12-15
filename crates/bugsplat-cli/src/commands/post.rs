//! What `feedback create` and `reports upload` share: the flags every report takes, and
//! sending or printing the request. https://github.com/BugSplat-Git/bugsplat-cli/issues/52

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use bugsplat_core::Error;
use bugsplat_upload::{Content, Report, ReportClient, ReportFile, Request};
use clap::Args;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::context::Context;
use crate::output::print_json;

/// Shown at the end of both commands' `--help`.
pub const NOTHING_ADDED: &str = "\
No sign-in is needed, as with BugSplat's SDKs. The report goes to
https://<database>.bugsplat.com and holds only what the flags pass: the CLI adds no
user name, email, host name or environment variable. BugSplat records the IP address
every report arrives from. --api-url sends the report to another server, for testing.";

#[derive(Debug, Args)]
pub struct ReportArgs {
    /// Application name to file the report under
    #[arg(short = 'a', long, value_name = "APPLICATION")]
    pub application: String,
    /// Application version to file the report under
    #[arg(short = 'v', long, value_name = "VERSION")]
    pub version: String,
    /// Description of the problem, shown on the report
    #[arg(long, value_name = "TEXT")]
    pub description: Option<String>,
    /// User to record on the report. No user is recorded unless you pass one
    #[arg(long, value_name = "TEXT")]
    pub user: Option<String>,
    /// Email address to record on the report. None is recorded unless you pass one
    #[arg(long, value_name = "TEXT")]
    pub email: Option<String>,
    /// Application key to record on the report
    #[arg(long, value_name = "TEXT")]
    pub key: Option<String>,
    /// Custom attribute to record on the report, for example runner=linux-arm64; repeat for more
    #[arg(long = "attribute", value_name = "NAME=VALUE")]
    pub attributes: Vec<String>,
    /// File to store with the report, under its file name; repeat for more
    #[arg(long = "attach", value_name = "FILE")]
    pub attachments: Vec<PathBuf>,
    /// Print what would be sent, including each file and its size, and send nothing
    #[arg(long)]
    pub dry_run: bool,
}

impl ReportArgs {
    /// `own_file` says whether a name belongs to the file BugSplat reads the report from,
    /// which an attachment stored under the same name would replace or hide.
    pub fn into_report(
        self,
        content: Content,
        own_file: impl Fn(&str) -> bool,
    ) -> bugsplat_core::Result<Report> {
        let mut names = HashSet::new();
        if let Content::CrashFile { file, .. } = &content {
            names.insert(file.name.to_lowercase());
        }
        let mut attachments = Vec::new();
        for path in &self.attachments {
            let file = report_file(path)?;
            if own_file(&file.name) {
                return Err(Error::Usage(format!(
                    "Can't attach {}: BugSplat keeps the report itself under a name like that. Rename the file.",
                    path.display()
                )));
            }
            if !names.insert(file.name.to_lowercase()) {
                return Err(Error::Usage(format!(
                    "Can't attach {}: another file of this report is named {}, and files are stored by name.",
                    path.display(),
                    file.name
                )));
            }
            attachments.push(file);
        }
        Ok(Report {
            application: required("--application", self.application)?,
            version: required("--version", self.version)?,
            description: given(self.description),
            user: given(self.user),
            email: given(self.email),
            key: given(self.key),
            attributes: attributes(&self.attributes)?,
            attachments,
            content,
        })
    }
}

pub fn required(flag: &str, value: String) -> bugsplat_core::Result<String> {
    if value.trim().is_empty() {
        return Err(Error::Usage(format!("{flag} can't be empty.")));
    }
    Ok(value)
}

fn given(value: Option<String>) -> Option<String> {
    value.filter(|value| !value.is_empty())
}

fn attributes(pairs: &[String]) -> bugsplat_core::Result<Vec<(String, String)>> {
    let mut attributes: Vec<(String, String)> = Vec::new();
    for pair in pairs {
        let Some((name, value)) = pair.split_once('=').filter(|(name, _)| !name.is_empty()) else {
            return Err(Error::Usage(format!(
                "--attribute takes NAME=VALUE, for example --attribute runner=linux-arm64. Got {pair:?}."
            )));
        };
        if attributes.iter().any(|(existing, _)| existing == name) {
            return Err(Error::Usage(format!(
                "--attribute {name} is given more than once."
            )));
        }
        attributes.push((name.to_string(), value.to_string()));
    }
    Ok(attributes)
}

/// A file to send, checked now so a problem is reported before anything is sent.
pub fn report_file(path: &Path) -> bugsplat_core::Result<ReportFile> {
    let metadata = std::fs::metadata(path)
        .map_err(|error| Error::Other(format!("Can't read {}: {error}", path.display())))?;
    if !metadata.is_file() {
        return Err(Error::Other(format!("{} is not a file.", path.display())));
    }
    // The server drops an empty file without saying so.
    if metadata.len() == 0 {
        return Err(Error::Other(format!(
            "{} is empty, and BugSplat does not store empty files.",
            path.display()
        )));
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            Error::Other(format!(
                "{} has no file name that can be sent as text.",
                path.display()
            ))
        })?;
    // The name travels in a form header, where these can't be written safely.
    if name
        .chars()
        .any(|c| c.is_control() || matches!(c, '"' | '\\'))
    {
        return Err(Error::Other(format!(
            "{} has a quote, a backslash or a control character in its name, which can't be sent. Rename the file.",
            path.display()
        )));
    }
    Ok(ReportFile {
        name: name.to_string(),
        path: path.to_path_buf(),
        size: metadata.len(),
    })
}

/// Called before a command reads any file, so a missing or bad database is the first error.
pub fn client(ctx: &Context) -> bugsplat_core::Result<ReportClient> {
    ReportClient::new(
        bugsplat_core::http_client()?,
        &ctx.config,
        ctx.config.database()?,
    )
}

/// Sends the report, or with `dry_run` only prints it.
pub async fn run(
    ctx: &Context,
    client: &ReportClient,
    report: &Report,
    dry_run: bool,
) -> anyhow::Result<()> {
    let database = ctx.config.database()?;
    let request = client.request(report);
    let mut output = Output {
        dry_run,
        id: None,
        url: None,
        database,
        application: &report.application,
        version: &report.version,
        kind: report.content.type_name(),
        request: RequestOutput::new(&request),
    };

    if dry_run {
        if ctx.config.is_json() {
            return print_json(&output);
        }
        println!("Dry run: nothing was sent.");
        print_request(&request);
        return Ok(());
    }

    if ctx.config.verbose {
        eprintln!("Sending the report to {}", request.url);
    }
    let id = client.send(&request).await?;
    let url = client.report_url(id).to_string();
    if ctx.config.is_json() {
        output.id = Some(id);
        output.url = Some(url);
        return print_json(&output);
    }
    match &report.content {
        Content::Feedback { .. } => println!("Created user feedback {id} in {database}"),
        Content::CrashFile { .. } => println!("Uploaded crash report {id} to {database}"),
        Content::JavaScriptStackTrace { .. } => {
            println!("Uploaded error report {id} to {database}")
        }
    }
    println!("{url}");
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Output<'a> {
    dry_run: bool,
    id: Option<u64>,
    url: Option<String>,
    database: &'a str,
    application: &'a str,
    version: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
    request: RequestOutput<'a>,
}

#[derive(Serialize)]
struct RequestOutput<'a> {
    url: &'a str,
    fields: Map<String, Value>,
    files: Vec<FileOutput<'a>>,
    zipped: bool,
}

#[derive(Serialize)]
struct FileOutput<'a> {
    name: &'a str,
    path: String,
    size: u64,
}

impl<'a> RequestOutput<'a> {
    fn new(request: &'a Request) -> Self {
        Self {
            url: request.url.as_str(),
            fields: request
                .fields
                .iter()
                .map(|(name, value)| (name.to_string(), Value::String(value.clone())))
                .collect(),
            files: request
                .files
                .iter()
                .map(|file| FileOutput {
                    name: &file.name,
                    path: file.path.to_string_lossy().into_owned(),
                    size: file.size,
                })
                .collect(),
            zipped: request.zipped(),
        }
    }
}

fn print_request(request: &Request) {
    println!("POST {}", request.url);
    for (name, value) in &request.fields {
        let mut lines = value.lines();
        println!("  {name}: {}", lines.next().unwrap_or_default());
        for line in lines {
            println!("    {line}");
        }
    }
    if request.files.is_empty() {
        return;
    }
    if request.zipped() {
        println!("Files (sent first, as one zip archive, to a storage URL BugSplat provides):");
    } else {
        println!("Files (sent with the form):");
    }
    for file in &request.files {
        if file
            .path
            .file_name()
            .is_some_and(|name| name == file.name.as_str())
        {
            println!("  {} ({} bytes)", file.name, file.size);
        } else {
            println!(
                "  {} ({} bytes, from {})",
                file.name,
                file.size,
                file.path.display()
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_split_at_the_first_equals_sign() {
        let parsed = attributes(&["url=https://x/?a=b".to_string(), "empty=".to_string()]).unwrap();
        assert_eq!(
            parsed,
            [
                ("url".to_string(), "https://x/?a=b".to_string()),
                ("empty".to_string(), String::new()),
            ]
        );
    }

    #[test]
    fn a_bad_or_repeated_attribute_is_a_usage_error() {
        for pairs in [vec!["runner"], vec!["=value"], vec!["a=1", "a=2"]] {
            let pairs: Vec<String> = pairs.into_iter().map(str::to_string).collect();
            assert!(
                matches!(attributes(&pairs), Err(Error::Usage(_))),
                "{pairs:?}"
            );
        }
    }
}
