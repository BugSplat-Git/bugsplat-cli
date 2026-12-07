//! `reports replay`: save a crash report's session replay, the last seconds on screen before
//! the crash, as a page that plays it offline or as its JPEG frames.

mod archive;
mod bsr;
mod html;
mod rrweb;
mod time;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use bugsplat_core::Error;
use clap::{Args as ClapArgs, ValueEnum};
use serde::Serialize;
use serde_json::Value;

use self::archive::ReplayFiles;
use super::tool::{self, ToolArguments};
use crate::context::Context;
use crate::output;

const MAX_ARCHIVE: u64 = 4 * 1024 * 1024 * 1024;

const RRWEB_HTML: &str = "This session replay is an rrweb recording of the app's window, which the CLI can't save as a page yet. Watch it on the crash's page in BugSplat, which can also export it.";
const RRWEB_FRAMES: &str = "--format frames is for recordings made of screenshots; this session replay is an rrweb recording of the app's window. Watch it on the crash's page in BugSplat.";
const LEGACY: &str = "This session replay was recorded by a pre-release SDK in a format the CLI doesn't read. Watch it on the crash's page in BugSplat.";

#[derive(Debug, ClapArgs)]
#[command(after_help = "\
Examples:
  bugsplat reports replay 42                    write crash-42-replay.html
  bugsplat reports replay 42 --format frames    write crash-42-replay/ with frame-NNN-<time>.jpg and frames.json
  bugsplat reports replay --file report.zip -o replay.html")]
pub struct Args {
    /// Crash id, from `reports list` or `groups get`
    #[arg(required_unless_present = "file", conflicts_with = "file")]
    pub id: Option<u64>,
    /// Read a crash report archive (.zip or .uecrash) or a bugsplat-replay.bsr on disk instead
    /// of downloading one
    #[arg(long, value_name = "FILE")]
    pub file: Option<PathBuf>,
    /// The page to write, or with --format frames the folder [default: crash-<ID>-replay.html,
    /// or <FILE>-replay.html]
    #[arg(short, long, value_name = "PATH")]
    pub output: Option<PathBuf>,
    /// html: one page that plays the recording with no network access; frames: the JPEG frames
    /// and a frames.json describing them
    #[arg(long, value_enum, default_value_t = Format::Html)]
    pub format: Format,
    /// Replace the page, or the frames in the folder, if they exist
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Html,
    Frames,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct FramesSummary {
    recording: &'static str,
    output: PathBuf,
    sdk: String,
    sdk_version: String,
    frames: usize,
    start: String,
    end: String,
    duration_seconds: f64,
    invalid_slots: usize,
}

pub async fn run(args: Args, ctx: &Context) -> anyhow::Result<()> {
    let output = args.output.clone().unwrap_or_else(|| default_output(&args));
    check_output(&output, args.format, args.force)?;

    let files = match (&args.file, args.id) {
        (Some(path), _) => read_file(path.clone()).await?,
        (None, Some(id)) => download(ctx, id).await?,
        (None, None) => unreachable!("clap requires an id or --file"),
    };

    if let Some(blob) = &files.bsr {
        return write_frames(blob, &output, &args, ctx);
    }
    if let Some(recording) = rrweb::find(&files) {
        if ctx.config.is_json() {
            output::print_json(&recording)?;
        }
        return Err(match args.format {
            Format::Html => Error::Other(RRWEB_HTML.to_string()),
            Format::Frames => Error::Usage(RRWEB_FRAMES.to_string()),
        }
        .into());
    }
    if files.manifest.is_some() || files.legacy_frames > 0 {
        return Err(Error::Other(LEGACY.to_string()).into());
    }
    let from = match &args.file {
        Some(path) => path.display().to_string(),
        None => format!("Crash {}", args.id.unwrap_or_default()),
    };
    Err(Error::Other(format!("{from} has no session replay.")).into())
}

fn default_output(args: &Args) -> PathBuf {
    let stem = match (&args.file, args.id) {
        (Some(path), _) => {
            let stem = path
                .file_stem()
                .map(|stem| stem.to_string_lossy().into_owned())
                .unwrap_or_default();
            if stem.eq_ignore_ascii_case("bugsplat-replay") {
                "bugsplat-replay".to_string()
            } else {
                format!("{stem}-replay")
            }
        }
        (None, id) => format!("crash-{}-replay", id.unwrap_or_default()),
    };
    match args.format {
        Format::Html => PathBuf::from(format!("{stem}.html")),
        Format::Frames => PathBuf::from(stem),
    }
}

fn check_output(output: &Path, format: Format, force: bool) -> Result<(), Error> {
    let exists = |what: &str| {
        Error::Usage(format!(
            "{} already {what}. Pass --force to replace it, or --output to write somewhere else.",
            output.display()
        ))
    };
    match format {
        Format::Html if output.is_dir() => Err(Error::Usage(format!(
            "{} is a folder; --output names the page to write.",
            output.display()
        ))),
        Format::Html if output.exists() && !force => Err(exists("exists")),
        Format::Frames if output.exists() && !output.is_dir() => Err(Error::Usage(format!(
            "{} is a file; with --format frames, --output names a folder.",
            output.display()
        ))),
        Format::Frames if !force && fs::read_dir(output).is_ok_and(|mut d| d.next().is_some()) => {
            Err(exists("exists and isn't empty"))
        }
        _ => Ok(()),
    }
}

async fn read_file(path: PathBuf) -> anyhow::Result<ReplayFiles> {
    tokio::task::spawn_blocking(move || {
        let kind = archive::sniff(&path)
            .map_err(|error| Error::Usage(format!("Could not read {}: {error}", path.display())))?;
        archive::read(&path, kind)
    })
    .await?
    .map_err(Into::into)
}

/// `get-report` links the archive the app uploaded; the link is signed, so it is fetched
/// without the bearer token and never printed.
async fn download(ctx: &Context, id: u64) -> anyhow::Result<ReplayFiles> {
    let report = tool::call_for_json(
        ctx,
        "get-report",
        ToolArguments::for_database(ctx).set("id", id),
    )
    .await?;
    let archive = report.get("crashArchive").filter(|a| !a.is_null());
    let Some(archive) = archive else {
        return Err(Error::Other(format!(
            "Crash {id} has no crash archive, so it has no session replay."
        ))
        .into());
    };
    let Some(url) = archive.get("url").and_then(Value::as_str) else {
        let why = archive
            .get("unavailable")
            .and_then(Value::as_str)
            .unwrap_or("not available");
        return Err(Error::Other(format!("The crash archive of crash {id} is {why}.")).into());
    };
    let url = url::Url::parse(url)
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .ok_or_else(|| {
            Error::Other("get-report returned a crash archive link that isn't a URL.".to_string())
        })?;
    let size = archive
        .get("sizeKb")
        .and_then(Value::as_f64)
        .map_or(0, |kb| (kb * 1024.0) as u64);
    if !ctx.config.quiet {
        let size = if size < 1024 * 1024 {
            format!("{} KB", size.div_ceil(1024))
        } else {
            format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
        };
        eprintln!("Downloading the crash archive of crash {id} ({size})");
    }

    let http = bugsplat_core::http_client()?;
    let mut response = http
        .get(url)
        .timeout(
            bugsplat_core::REQUEST_TIMEOUT + std::time::Duration::from_secs(size / (16 * 1024)),
        )
        .send()
        .await
        .map_err(|error| {
            Error::Other(format!(
                "Downloading the crash archive failed: {}",
                error.without_url()
            ))
        })?;
    if !response.status().is_success() {
        return Err(Error::api(
            response.status().as_u16(),
            format!(
                "Downloading the crash archive failed: HTTP {}",
                response.status()
            ),
        )
        .into());
    }
    let mut file = tempfile::NamedTempFile::new()?;
    let mut written = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(|error| {
        Error::Other(format!(
            "Downloading the crash archive failed: {}",
            error.without_url()
        ))
    })? {
        written += chunk.len() as u64;
        if written > MAX_ARCHIVE {
            return Err(Error::Other("The crash archive is larger than 4 GiB.".to_string()).into());
        }
        file.write_all(&chunk)?;
    }
    file.flush()?;
    let path = file.into_temp_path();
    tokio::task::spawn_blocking(move || {
        let kind = archive::sniff(&path)?;
        archive::read(&path, kind)
    })
    .await?
    .map_err(Into::into)
}

fn write_frames(blob: &[u8], output: &Path, args: &Args, ctx: &Context) -> anyhow::Result<()> {
    let Some(replay) = bsr::read(blob) else {
        return Err(Error::Other(format!(
            "{} is damaged or not a session replay.",
            archive::BSR_NAME
        ))
        .into());
    };
    if replay.header.content_type != bsr::CONTENT_TYPE_JPEG {
        return Err(Error::Other(format!(
            "The session replay's frames are not JPEG images (content type {}), which this version of the CLI can't read.",
            replay.header.content_type
        ))
        .into());
    }
    let (Some(first), Some(last)) = (replay.frames.first(), replay.frames.last()) else {
        let message = match replay.invalid_slots {
            0 => "The session replay has no frames.".to_string(),
            n => format!("The session replay has no complete frames ({n} damaged or cut off)."),
        };
        return Err(Error::Other(message).into());
    };
    let summary = FramesSummary {
        recording: "frames",
        output: output.to_path_buf(),
        sdk: replay.header.sdk.clone(),
        sdk_version: replay.header.sdk_version.clone(),
        frames: replay.frames.len(),
        start: time::iso(first.capture_time_micros),
        end: time::iso(last.capture_time_micros),
        duration_seconds: last
            .capture_time_micros
            .saturating_sub(first.capture_time_micros) as f64
            / 1_000_000.0,
        invalid_slots: replay.invalid_slots,
    };

    match args.format {
        Format::Html => {
            let page = html::page(&replay);
            write_file(output, page.as_bytes())?;
        }
        Format::Frames => write_frame_folder(&replay, &summary, output, args.force)?,
    }

    if ctx.config.is_json() {
        return output::print_json(&summary);
    }
    println!("{}", output.display());
    if !ctx.config.quiet {
        let skipped = match summary.invalid_slots {
            0 => String::new(),
            n => format!(" ({n} damaged or cut off, skipped)"),
        };
        println!("  frames    {}{skipped}", summary.frames);
        println!("  start     {}", summary.start);
        println!("  end       {}", summary.end);
        println!("  duration  {:.1} s", summary.duration_seconds);
        if !summary.sdk.is_empty() {
            println!(
                "  sdk       {}",
                format!("{} {}", summary.sdk, summary.sdk_version).trim_end()
            );
        }
    }
    Ok(())
}

fn write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, bytes)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FrameFile {
    file: String,
    time: String,
    width: u16,
    height: u16,
}

fn frame_file_name(index: usize, frame: &bsr::Frame) -> String {
    format!(
        "frame-{:03}-{}.jpg",
        index + 1,
        time::iso_basic(frame.capture_time_micros)
    )
}

fn write_frame_folder(
    replay: &bsr::Replay,
    summary: &FramesSummary,
    output: &Path,
    force: bool,
) -> anyhow::Result<()> {
    fs::create_dir_all(output)?;
    if force {
        for entry in fs::read_dir(output)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let ours =
                name == "frames.json" || (name.starts_with("frame-") && name.ends_with(".jpg"));
            if ours && entry.file_type()?.is_file() {
                fs::remove_file(entry.path())?;
            }
        }
    }
    let mut frames = Vec::new();
    for (index, frame) in replay.frames.iter().enumerate() {
        let file = frame_file_name(index, frame);
        fs::write(output.join(&file), frame.data)?;
        frames.push(FrameFile {
            file,
            time: time::iso(frame.capture_time_micros),
            width: frame.width,
            height: frame.height,
        });
    }
    let header = &replay.header;
    let document = serde_json::json!({
        "sdk": header.sdk,
        "sdkVersion": header.sdk_version,
        "intervalMs": header.interval_ms,
        "maxWidth": header.max_width,
        "maxHeight": header.max_height,
        "sessionStart": time::iso(header.session_start_micros),
        "start": summary.start,
        "end": summary.end,
        "durationSeconds": summary.duration_seconds,
        "invalidSlots": summary.invalid_slots,
        "frames": frames,
    });
    fs::write(
        output.join("frames.json"),
        serde_json::to_string_pretty(&document)? + "\n",
    )?;
    Ok(())
}
