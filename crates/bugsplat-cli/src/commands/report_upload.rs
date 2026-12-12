//! `reports upload`. https://github.com/BugSplat-Git/bugsplat-cli/issues/52

use std::io::Read;
use std::path::{Path, PathBuf};

use bugsplat_core::Error;
use bugsplat_upload::{Content, CrashFileType, Minidump, MinidumpOs};
use clap::{Args as ClapArgs, ValueEnum};

use super::post::{self, NOTHING_ADDED, ReportArgs};
use crate::context::Context;

pub const ABOUT: &str = "\
Post a crash file, or an error from a stack trace in text, to a database.

  bugsplat reports upload <FILE> ...
      A crash file: a minidump. Use it to move crashes into BugSplat from another
      system, or to check that a database, its symbol files and its alerts are set up.

  bugsplat reports upload --stack-trace <FILE|-> --type javascript ...
      An error, from the text of its stack trace, with no crash file. Use it to report
      an error from a script, a build step or other software that has no BugSplat SDK.
      The text is what a JavaScript Error's `stack` holds: the error's name and message
      on the first line, then one `at ...` line per frame.

The report is filed under the application and version you name, like one sent by a
BugSplat SDK. For function names and line numbers in a crash file's stack, upload that
version's symbol files with `bugsplat symbols upload`. To record a problem that is not
a crash or an error, use `bugsplat feedback create`.";

pub const EXAMPLES: &str = "\
Examples:
  bugsplat reports upload crash.dmp -b fred -a MyApp -v 2.1.0 --attach app.log

  bugsplat reports upload --stack-trace error.txt --type javascript \\
      -b fred -a build-script -v 3.0.2 --description \"Nightly build failed\"

  node -p \"new Error('Config has no user').stack\" | bugsplat reports upload \\
      --stack-trace - --type javascript -b fred -a build-script -v 3.0.2

  bugsplat reports upload ... --dry-run    print what would be sent, and send nothing
  bugsplat --json reports upload ...       print the report's id and link as JSON

Prints the new report's id and its link in the web app. `bugsplat reports get <id>`
shows the report once BugSplat has processed it.
";

pub fn after_help() -> String {
    format!("{EXAMPLES}\n{NOTHING_ADDED}")
}

#[derive(Debug, ClapArgs)]
pub struct Args {
    /// The crash file to upload: a minidump. Pass either the file or --stack-trace
    #[arg(
        value_name = "FILE",
        required_unless_present = "stack_trace",
        conflicts_with = "stack_trace"
    )]
    pub file: Option<PathBuf>,
    /// Upload an error from a stack trace in text: a file holding the stack trace, or - to
    /// read it from standard input. Needs --type
    #[arg(long, value_name = "FILE|-")]
    pub stack_trace: Option<PathBuf>,
    /// What the report holds. Optional for a crash file, required with --stack-trace
    ///
    /// Without --type, the CLI reads the operating system recorded in the minidump: windows
    /// for a minidump made on Windows, crashpad for one made anywhere else. Pass --type
    /// crashpad for a Windows minidump whose symbols were uploaded as Breakpad .sym files.
    #[arg(long = "type", value_name = "TYPE", value_enum)]
    pub kind: Option<ReportType>,
    #[command(flatten)]
    pub report: ReportArgs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum ReportType {
    /// Crash file: a minidump from a Windows application
    Windows,
    /// Crash file: a minidump from Crashpad or Breakpad, on any operating system
    Crashpad,
    /// Crash file: a minidump from a .NET Framework application
    Dotnet,
    /// Stack trace: the text of a JavaScript Error's `stack`, from a browser or Node.js
    Javascript,
}

impl ReportType {
    fn crash_file_type(self) -> Option<CrashFileType> {
        match self {
            Self::Windows => Some(CrashFileType::Windows),
            Self::Crashpad => Some(CrashFileType::Crashpad),
            Self::Dotnet => Some(CrashFileType::DotNet),
            Self::Javascript => None,
        }
    }
}

pub async fn run(args: Args, ctx: &Context) -> anyhow::Result<()> {
    let client = post::client(ctx)?;
    let dry_run = args.report.dry_run;
    let report = match (&args.file, &args.stack_trace) {
        (None, Some(source)) => {
            let content = stack_trace(source, args.kind)?;
            args.report.into_report(content, is_stack_trace_file)?
        }
        (Some(path), None) => {
            let content = crash_file(path, args.kind, ctx.config.quiet)?;
            args.report.into_report(content, is_dump_file)?
        }
        _ => {
            return Err(
                Error::Usage("Pass either a crash file or --stack-trace.".to_string()).into(),
            );
        }
    };
    post::run(ctx, &client, &report, dry_run).await
}

fn stack_trace(source: &Path, kind: Option<ReportType>) -> bugsplat_core::Result<Content> {
    match kind {
        Some(ReportType::Javascript) => {}
        None => {
            return Err(Error::Usage(
                "--stack-trace needs --type. The type of a stack trace is javascript.".to_string(),
            ));
        }
        Some(other) => {
            return Err(Error::Usage(format!(
                "--type {} is for a crash file. With --stack-trace, pass --type javascript.",
                type_name(other)
            )));
        }
    }
    let (bytes, from) = if source == Path::new("-") {
        let mut bytes = Vec::new();
        std::io::stdin().read_to_end(&mut bytes)?;
        (bytes, "Standard input".to_string())
    } else {
        let bytes = std::fs::read(source)
            .map_err(|error| Error::Other(format!("Can't read {}: {error}", source.display())))?;
        (bytes, source.display().to_string())
    };
    let text = String::from_utf8(bytes)
        .map_err(|_| Error::Other(format!("{from} is not text: a stack trace is UTF-8 text.")))?;
    if text.trim().is_empty() {
        return Err(Error::Other(format!(
            "{from} is empty: there is no stack trace to send."
        )));
    }
    Ok(Content::JavaScriptStackTrace { text })
}

fn crash_file(
    path: &Path,
    kind: Option<ReportType>,
    quiet: bool,
) -> bugsplat_core::Result<Content> {
    let kind = kind
        .map(|kind| {
            kind.crash_file_type().ok_or_else(|| {
                Error::Usage(
                    "--type javascript is for a stack trace in text. Pass the file with --stack-trace."
                        .to_string(),
                )
            })
        })
        .transpose()?;
    let mut file = post::report_file(path)?;
    let os = match bugsplat_upload::minidump(path)
        .map_err(|error| Error::Other(format!("Can't read {}: {error}", path.display())))?
    {
        Minidump::Yes(os) => os,
        Minidump::No => {
            return Err(Error::Other(format!(
                "{} is not a minidump, the crash file this command uploads. For a stack trace in text, use --stack-trace.",
                path.display()
            )));
        }
    };
    let kind = match (kind, os) {
        (Some(kind), _) => kind,
        (None, Some(os)) => {
            let kind = match os {
                MinidumpOs::Windows => CrashFileType::Windows,
                MinidumpOs::Other => CrashFileType::Crashpad,
            };
            if !quiet {
                eprintln!(
                    "Type: {}, from the operating system recorded in the minidump.",
                    kind.name()
                );
            }
            kind
        }
        (None, None) => {
            return Err(Error::Usage(format!(
                "{} does not say which operating system it was made on. Pass --type windows, crashpad or dotnet.",
                path.display()
            )));
        }
    };
    // BugSplat expects a minidump in a file named *.dmp.
    if !is_dump_file(&file.name) {
        file.name.push_str(".dmp");
    }
    Ok(Content::CrashFile { kind, file })
}

fn type_name(kind: ReportType) -> String {
    kind.to_possible_value()
        .map(|value| value.get_name().to_string())
        .unwrap_or_default()
}

fn is_dump_file(name: &str) -> bool {
    let name = name.to_lowercase();
    [".dmp", ".netdmp", ".net64dmp"]
        .iter()
        .any(|extension| name.ends_with(extension))
}

fn is_stack_trace_file(name: &str) -> bool {
    ["javascriptcallstack.txt", "exceptions.json"].contains(&name.to_lowercase().as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stack_trace_needs_its_type() {
        let source = Path::new("error.txt");
        for kind in [None, Some(ReportType::Windows), Some(ReportType::Crashpad)] {
            assert!(
                matches!(stack_trace(source, kind), Err(Error::Usage(_))),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn a_crash_file_is_not_a_stack_trace() {
        let result = crash_file(Path::new("crash.dmp"), Some(ReportType::Javascript), true);
        assert!(matches!(result, Err(Error::Usage(_))));
    }

    #[test]
    fn dump_names() {
        for name in ["crash.dmp", "CRASH.DMP", "app.netdmp", "app.net64dmp"] {
            assert!(is_dump_file(name), "{name}");
        }
        for name in ["crash.mdmp", "minidump", "dmp", "app.log"] {
            assert!(!is_dump_file(name), "{name}");
        }
    }
}
