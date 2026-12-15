//! `reports replay`: save a crash report's replay, the last seconds on screen before
//! the crash, as a page that plays it offline or as its JPEG frames.

pub(crate) mod archive;
pub(crate) mod bsr;
mod html;
mod rrweb;
pub(crate) mod time;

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

const RRWEB_HTML: &str = "This replay is an rrweb recording of the app's window, which the CLI can't save yet. Open the crash's page in BugSplat to watch it, or use Download recording there to save it as a page.";
const RRWEB_FRAMES: &str = "--format frames is for recordings made of screenshots; this replay is an rrweb recording of the app's window. Watch it on the crash's page in BugSplat.";
const LEGACY: &str = "This replay was recorded by a pre-release SDK in a format the CLI doesn't read. Watch it on the crash's page in BugSplat.";

#[derive(Debug, ClapArgs)]
#[command(after_help = "\
Examples:
  bugsplat reports replay 42                    write crash-42-replay.html
  bugsplat reports replay 42 --format frames    write crash-42-replay/ with frame-NNN-<time>.jpg files and frames.json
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
    start: Option<String>,
    end: Option<String>,
    duration_seconds: Option<f64>,
    invalid_slots: usize,
}

pub async fn run(args: Args, ctx: &Context) -> anyhow::Result<()> {
    let output = args.output.clone().unwrap_or_else(|| default_output(&args));
    check_output(&output, args.format, args.force)?;

    let files = match (&args.file, args.id) {
        (Some(path), _) => read_file(path.clone()).await?,
        (None, Some(id)) => download(ctx, id, archive::Purpose::Replay).await?,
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
    Err(Error::Other(format!("{from} has no replay.")).into())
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

fn already_exists(output: &Path, what: &str) -> Error {
    Error::Usage(format!(
        "{} already {what}. Pass --force to replace it, or --output to write somewhere else.",
        output.display()
    ))
}

/// An early check, before the download; the writes enforce it again because another
/// run can create the output in between.
fn check_output(output: &Path, format: Format, force: bool) -> Result<(), Error> {
    let exists = |what: &str| already_exists(output, what);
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
        archive::read(&path, kind, archive::Purpose::Replay)
    })
    .await?
    .map_err(Into::into)
}

/// `get-report` links the archive the app uploaded; the link is signed, so it is fetched
/// without the bearer token and never printed.
pub(crate) async fn download(
    ctx: &Context,
    id: u64,
    purpose: archive::Purpose,
) -> anyhow::Result<ReplayFiles> {
    let what = match purpose {
        archive::Purpose::Replay => "replay",
        archive::Purpose::Breadcrumbs => "breadcrumbs",
    };
    let report = tool::call_for_json(
        ctx,
        "get-report",
        ToolArguments::for_database(ctx).set("id", id),
    )
    .await?;
    let archive = report.get("crashArchive").filter(|a| !a.is_null());
    let Some(archive) = archive else {
        return Err(Error::Other(format!(
            "Crash {id} has no crash archive, so it has no {what}."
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
        archive::read(&path, kind, purpose)
    })
    .await?
    .map_err(Into::into)
}

fn write_frames(blob: &[u8], output: &Path, args: &Args, ctx: &Context) -> anyhow::Result<()> {
    let Some(replay) = bsr::read(blob) else {
        return Err(
            Error::Other(format!("{} is damaged or not a replay.", archive::BSR_NAME)).into(),
        );
    };
    if replay.header.content_type != bsr::CONTENT_TYPE_JPEG {
        return Err(Error::Other(format!(
            "The replay's frames are not JPEG images (content type {}), which this version of the CLI can't read.",
            replay.header.content_type
        ))
        .into());
    }
    let (Some(first), Some(last)) = (replay.frames.first(), replay.frames.last()) else {
        let message = match replay.invalid_slots {
            0 => "The replay has no frames.".to_string(),
            n => format!("The replay has no complete frames ({n} damaged or cut off)."),
        };
        return Err(Error::Other(message).into());
    };
    let has_times = html::has_times(&replay);
    let summary = FramesSummary {
        recording: "frames",
        output: output.to_path_buf(),
        sdk: replay.header.sdk.clone(),
        sdk_version: replay.header.sdk_version.clone(),
        frames: replay.frames.len(),
        start: has_times.then(|| time::iso(first.capture_time_micros)),
        end: has_times.then(|| time::iso(last.capture_time_micros)),
        duration_seconds: has_times.then(|| {
            last.capture_time_micros
                .saturating_sub(first.capture_time_micros) as f64
                / 1_000_000.0
        }),
        invalid_slots: replay.invalid_slots,
    };

    let title = match (&args.file, args.id) {
        (Some(path), _) => format!(
            "Replay from {}",
            path.file_name().unwrap_or_default().to_string_lossy()
        ),
        (None, id) => format!("Replay for crash {}", id.unwrap_or_default()),
    };
    let data = html::export_data(&replay, &title, now_micros(), args.format == Format::Html);
    match args.format {
        Format::Html => write_file(output, html::page(&data).as_bytes(), args.force)?,
        Format::Frames => write_frame_folder(&replay, &data, output, args.force)?,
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
        let unknown = || "unknown".to_string();
        println!(
            "  start     {}",
            summary.start.clone().unwrap_or_else(unknown)
        );
        println!(
            "  end       {}",
            summary.end.clone().unwrap_or_else(unknown)
        );
        match summary.duration_seconds {
            Some(seconds) => println!("  duration  {seconds:.1} s"),
            None => println!("  duration  unknown"),
        }
        if !summary.sdk.is_empty() {
            println!(
                "  sdk       {}",
                format!("{} {}", summary.sdk, summary.sdk_version).trim_end()
            );
        }
    }
    Ok(())
}

/// Writes a temporary file beside `path` and renames it into place, so the page appears
/// whole, `--force` replaces a link at `path` instead of writing through it, and without
/// `--force` the rename fails if the page appeared since `check_output`.
fn write_file(path: &Path, bytes: &[u8], force: bool) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    if force {
        file.persist(path)?;
    } else {
        file.persist_noclobber(path).map_err(|error| {
            if error.error.kind() == std::io::ErrorKind::AlreadyExists {
                anyhow::Error::from(already_exists(path, "exists"))
            } else {
                error.error.into()
            }
        })?;
    }
    Ok(())
}

/// Fails rather than replace anything already at `path`, a link included.
fn create_new(path: &Path) -> anyhow::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                already_exists(path, "exists").into()
            } else {
                error.into()
            }
        })
}

fn now_micros() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as i64 * 1000)
}

/// The same files the web app's "Download recording" puts in its zip.
fn write_frame_folder(
    replay: &bsr::Replay,
    data: &Value,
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
            let kind = entry.file_type()?;
            if ours && (kind.is_file() || kind.is_symlink()) {
                fs::remove_file(entry.path())?;
            }
        }
    }
    // Creating frames.json first claims the folder, so a second run writing to it at
    // the same time stops here instead of mixing its frames in.
    let mut manifest = create_new(&output.join("frames.json"))?;
    let mut files = Vec::new();
    for (index, (frame, described)) in replay
        .frames
        .iter()
        .zip(data["frames"].as_array().into_iter().flatten())
        .enumerate()
    {
        let file = html::frame_file_name(index, described);
        create_new(&output.join(&file))?.write_all(frame.data)?;
        files.push(file);
    }
    manifest
        .write_all(serde_json::to_string_pretty(&html::frames_json(data, &files))?.as_bytes())?;
    Ok(())
}
