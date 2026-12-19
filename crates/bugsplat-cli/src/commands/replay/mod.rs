//! `reports replay`: save a crash report's replay, the last seconds on screen before
//! the crash, as a page that plays it offline or as its JPEG frames.

pub(crate) mod archive;
pub(crate) mod bsr;
mod html;
pub(crate) mod time;

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use bugsplat_core::Error;
use clap::{Args as ClapArgs, ValueEnum};
use serde::Serialize;
use serde_json::Value;

use self::archive::ReplayFiles;
use super::report_download;
use crate::context::Context;
use crate::output;

#[derive(Debug, ClapArgs)]
#[command(after_help = "\
Examples:
  bugsplat reports replay 42                    write crash-42-replay.html
  bugsplat reports replay 42 --format frames    write crash-42-replay/ with frame-NNN-<time>.jpg files and frames.json
  bugsplat reports replay --file report.zip -o replay.html

Replay is experimental: this command and the file format may change. The frames are
screenshots and can contain personal data.")]
pub struct Args {
    /// Crash id, from `reports list` or `groups get`
    #[arg(required_unless_present = "file", conflicts_with = "file")]
    pub id: Option<u64>,
    /// Read a crash report archive (.zip) or a replay.bsr on disk instead of downloading one
    #[arg(long, value_name = "FILE")]
    pub file: Option<PathBuf>,
    /// The page to write, or with --format frames the folder [default: crash-<ID>-replay.html, or
    /// with --file the file's name without its extension plus -replay.html (replay.bsr writes
    /// replay.html); a folder has no .html]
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
    let from = match &args.file {
        Some(path) => output::clean_path(path),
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
            if stem.eq_ignore_ascii_case("replay") {
                "replay".to_string()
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

/// An early check, before the download; the writes enforce it again because another
/// run can create the output in between.
fn check_output(output: &Path, format: Format, force: bool) -> Result<(), Error> {
    let exists = |what: &str| output::already_exists(output, what);
    match format {
        Format::Html if output.is_dir() => Err(Error::Usage(format!(
            "{} is a folder; --output names the page to write.",
            output::clean_path(output)
        ))),
        Format::Html if output.exists() && !force => Err(exists("exists")),
        Format::Frames if output.exists() && !output.is_dir() => Err(Error::Usage(format!(
            "{} is a file; with --format frames, --output names a folder.",
            output::clean_path(output)
        ))),
        Format::Frames if !force && fs::read_dir(output).is_ok_and(|mut d| d.next().is_some()) => {
            Err(exists("exists and isn't empty"))
        }
        _ => Ok(()),
    }
}

async fn read_file(path: PathBuf) -> anyhow::Result<ReplayFiles> {
    tokio::task::spawn_blocking(move || {
        let kind = archive::sniff(&path).map_err(|error| {
            Error::Usage(format!(
                "Could not read {}: {error}",
                output::clean_path(&path)
            ))
        })?;
        let Some(kind) = kind else {
            return Err(unrecognized(&path.to_string_lossy()));
        };
        archive::read(&path, kind, archive::Purpose::Replay)
    })
    .await?
    .map_err(Into::into)
}

pub(crate) async fn download(
    ctx: &Context,
    id: u64,
    purpose: archive::Purpose,
) -> anyhow::Result<ReplayFiles> {
    let what = match purpose {
        archive::Purpose::Replay => "replay",
        archive::Purpose::Breadcrumbs => "breadcrumbs",
    };
    let path = report_download::fetch(ctx, id, None, Some(what))
        .await?
        .into_temp_path();
    tokio::task::spawn_blocking(move || {
        let kind = archive::sniff(&path)?.ok_or_else(archive::unreadable)?;
        archive::read(&path, kind, purpose)
    })
    .await?
    .map_err(Into::into)
}

/// What to say about `name`, a file that is neither a replay nor a zip.
pub(crate) fn unrecognized(name: &str) -> Error {
    if archive::is_uecrash_name(name) {
        archive::unprocessed()
    } else {
        archive::unreadable()
    }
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
        duration_seconds: html::duration_seconds(&replay),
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
    let mut text = output::clean_path(output);
    if !ctx.config.quiet {
        let skipped = match summary.invalid_slots {
            0 => String::new(),
            n => format!(" ({n} damaged or cut off, skipped)"),
        };
        let unknown = || "unknown".to_string();
        let duration = summary
            .duration_seconds
            .map_or_else(unknown, |seconds| format!("{seconds:.1} s"));
        text += &format!("\n  frames    {}{skipped}", summary.frames);
        text += &format!("\n  start     {}", summary.start.unwrap_or_else(unknown));
        text += &format!("\n  end       {}", summary.end.unwrap_or_else(unknown));
        text += &format!("\n  duration  {duration}");
        if !summary.sdk.is_empty() {
            let sdk = format!("{} {}", summary.sdk, summary.sdk_version);
            text += &format!("\n  sdk       {}", output::clean(sdk.trim_end()));
        }
    }
    output::print_text(&text)
}

/// Writes a temporary file beside `path` and renames it into place, so the page appears whole.
fn write_file(path: &Path, bytes: &[u8], force: bool) -> anyhow::Result<()> {
    let parent = output::parent(path);
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    output::persist(file, path, force)
}

/// Fails rather than replace anything already at `path`, a link included.
fn create_new(path: &Path) -> anyhow::Result<fs::File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::AlreadyExists {
                output::already_exists(path, "exists").into()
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
