//! `reports upload`. https://github.com/BugSplat-Git/bugsplat-cli/issues/52

use std::io::Read;
use std::path::{Path, PathBuf};

use bugsplat_core::Error;
use bugsplat_upload::{Content, CrashFileType, Minidump, MinidumpOs, ReportFile};
use clap::{Args as ClapArgs, ValueEnum};

use super::crash_file;
use super::post::{self, NOTHING_ADDED, ReportArgs};
use crate::context::Context;

pub const ABOUT: &str = "\
Post a crash file, or an error from a stack trace in text, to a database.

  bugsplat reports upload <FILE> ...
      A crash file: a minidump, or with --type another kind of crash file, such as an
      Apple crash report or an XML report. Use it to move crashes into BugSplat from
      another system, or to check that a database, its symbol files and its alerts are
      set up. Files that belong to the same crash, such as logs, go along with --attach.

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

  bugsplat reports upload UEMinidump.dmp --type unreal -b fred -a MyGame -v 1.0 \\
      --attach CrashContext.runtime-xml --attach MyGame.log

  bugsplat reports upload MyApp.crash --type macos -b fred -a MyApp -v 2.1.0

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
    /// The crash file to upload: a minidump, or the file that --type names. Pass either
    /// the file or --stack-trace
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
    /// What the report holds. Optional for a minidump, required for any other crash file
    /// and with --stack-trace
    ///
    /// Without --type, the file has to be a minidump, and the CLI reads the operating
    /// system recorded in it: windows for a minidump made on Windows, crashpad for one
    /// made anywhere else. Pass --type crashpad for a Windows minidump whose symbols were
    /// uploaded as Breakpad .sym files. The CLI checks that the file is what its type
    /// takes before it sends anything.
    ///
    /// When a report includes Unreal Engine's CrashContext.runtime-xml, BugSplat takes the
    /// report's attributes from that file, and --attribute values are not kept.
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
    /// Crash file: a minidump from an Electron application
    Electron,
    /// Crash file: a minidump from a Unity player on Windows. Attach Player.log
    Unity,
    /// Crash file: the minidump from the crash folder of an Unreal Engine game on Windows.
    /// Attach the folder's CrashContext.runtime-xml and log
    Unreal,
    /// Crash file: CrashContext.runtime-xml from an Unreal Engine crash folder that has no
    /// minidump, as on a Linux server. Attach the folder's log
    UnrealLinux,
    /// Crash file: a crash report in Apple's text format from a macOS application, as
    /// PLCrashReporter writes it
    Macos,
    /// Crash file: a crash report in Apple's text format from an iOS application, as
    /// PLCrashReporter writes it
    Ios,
    /// Crash file: the .jdmp file that the BugSplat Java SDK writes for an exception
    Java,
    /// Crash file: a report in BugSplat's XML format, sent as bsCrashReport.xml
    Xml,
    /// Stack trace: the text of a JavaScript Error's `stack`, from a browser or Node.js
    Javascript,
}

impl ReportType {
    fn crash_file_type(self) -> Option<CrashFileType> {
        match self {
            Self::Windows => Some(CrashFileType::Windows),
            Self::Crashpad => Some(CrashFileType::Crashpad),
            Self::Dotnet => Some(CrashFileType::DotNet),
            Self::Electron => Some(CrashFileType::Electron),
            Self::Unity => Some(CrashFileType::Unity),
            Self::Unreal => Some(CrashFileType::Unreal),
            Self::UnrealLinux => Some(CrashFileType::UnrealLinux),
            Self::Macos => Some(CrashFileType::MacOs),
            Self::Ios => Some(CrashFileType::Ios),
            Self::Java => Some(CrashFileType::Java),
            Self::Xml => Some(CrashFileType::Xml),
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
            let (kind, file) = crash_file(path, args.kind, ctx.config.quiet)?;
            let content = Content::CrashFile { kind, file };
            args.report
                .into_report(content, |name| crash_file::is_reserved_name(kind, name))?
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
) -> bugsplat_core::Result<(CrashFileType, ReportFile)> {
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
    let kind = match kind {
        Some(kind) => {
            crash_file::check(path, kind)?;
            kind
        }
        None => {
            let kind = minidump_type(path)?;
            if !quiet {
                eprintln!(
                    "Type: {}, from the operating system recorded in the minidump.",
                    kind.name()
                );
            }
            kind
        }
    };
    file.name = crash_file::stored_name(kind, &file.name);
    Ok((kind, file))
}

fn minidump_type(path: &Path) -> bugsplat_core::Result<CrashFileType> {
    match bugsplat_upload::minidump(path)
        .map_err(|error| Error::Other(format!("Can't read {}: {error}", path.display())))?
    {
        Minidump::Yes(Some(MinidumpOs::Windows)) => Ok(CrashFileType::Windows),
        Minidump::Yes(Some(MinidumpOs::Other)) => Ok(CrashFileType::Crashpad),
        Minidump::Yes(None) => Err(Error::Usage(format!(
            "{} does not say which operating system it was made on. Pass --type: {}.",
            path.display(),
            type_names(crash_file::takes_a_minidump)
        ))),
        Minidump::No => Err(Error::Usage(format!(
            "{} is not a minidump, so it needs --type: {}. For a stack trace in text, use --stack-trace.",
            path.display(),
            type_names(|kind| !crash_file::takes_a_minidump(kind))
        ))),
    }
}

fn type_names(wanted: impl Fn(CrashFileType) -> bool) -> String {
    let names: Vec<&str> = CrashFileType::ALL
        .into_iter()
        .filter(|kind| wanted(*kind))
        .map(CrashFileType::name)
        .collect();
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => names.concat(),
    }
}

fn type_name(kind: ReportType) -> String {
    kind.to_possible_value()
        .map(|value| value.get_name().to_string())
        .unwrap_or_default()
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
    fn every_crash_file_type_has_a_type_value_of_the_same_name() {
        let names: Vec<String> = ReportType::value_variants()
            .iter()
            .filter(|kind| kind.crash_file_type().is_some())
            .map(|kind| type_name(*kind))
            .collect();
        let expected: Vec<&str> = ReportType::value_variants()
            .iter()
            .filter_map(|kind| kind.crash_file_type())
            .map(CrashFileType::name)
            .collect();
        assert_eq!(expected.len(), CrashFileType::ALL.len());
        assert_eq!(names, expected);
    }

    #[test]
    fn type_lists_read_as_a_sentence() {
        assert_eq!(
            type_names(|kind| !crash_file::takes_a_minidump(kind)),
            "unreal-linux, macos, ios, java or xml"
        );
        assert_eq!(
            type_names(crash_file::takes_a_minidump),
            "windows, crashpad, dotnet, electron, unity or unreal"
        );
    }
}
