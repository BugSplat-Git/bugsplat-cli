//! `reports breadcrumbs`: print the breadcrumbs and log lines an app recorded before a crash.

mod reader;

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use bugsplat_core::Error;
use clap::{Args as ClapArgs, ValueEnum};
use serde::Serialize;

use self::reader::{Breadcrumbs, Entry, Kind};
use super::replay::{self, archive, bsr, time};
use crate::context::Context;
use crate::output::{self, clean};

#[derive(Debug, ClapArgs)]
#[command(after_help = "\
Examples:
  bugsplat reports breadcrumbs 42                              one line per entry, oldest first
  bugsplat reports breadcrumbs 42 --format json                the entries in the normalized model
  bugsplat reports breadcrumbs --file breadcrumbs.bsb          a file on disk, with no network

Breadcrumbs are experimental: this command and the file format may change. They include log
lines and can contain personal data.")]
pub struct Args {
    /// Crash id, from `reports list` or `groups get`
    #[arg(required_unless_present = "file", conflicts_with = "file")]
    pub id: Option<u64>,
    /// Read a breadcrumbs.bsb or a crash report archive (.zip) on disk instead of downloading one
    #[arg(long, value_name = "FILE")]
    pub file: Option<PathBuf>,
    /// text: one aligned line per entry with its time before the end of the session, level,
    /// kind, category, message, repeat count and data; json: the entries in the normalized model
    #[arg(long, value_enum, default_value_t = Format::Text)]
    pub format: Format,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Format {
    Text,
    Json,
}

const MAX_CATEGORY_WIDTH: usize = 24;

struct Found {
    file: String,
    bytes: Vec<u8>,
    replay_end_ms: Option<f64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Output<'a> {
    file: &'a str,
    end_ms: Option<serde_json::Value>,
    #[serde(flatten)]
    breadcrumbs: &'a Breadcrumbs,
}

pub async fn run(args: Args, ctx: &Context) -> anyhow::Result<()> {
    let found = match (&args.file, args.id) {
        (Some(path), _) => {
            let path = path.clone();
            tokio::task::spawn_blocking(move || read_file(&path)).await??
        }
        (None, Some(id)) => {
            let files = replay::download(ctx, id, archive::Purpose::Breadcrumbs).await?;
            found_in(files)
                .ok_or_else(|| Error::Other(format!("Crash {id} has no breadcrumbs.")))?
        }
        (None, None) => unreachable!("clap requires an id or --file"),
    };

    let Some(breadcrumbs) = reader::read_bsb(&found.bytes) else {
        return Err(Error::Other(format!(
            "{} is damaged or not a breadcrumb file.",
            clean(&found.file)
        ))
        .into());
    };
    if let (None, Some(id)) = (&args.file, args.id)
        && breadcrumbs.entries.is_empty()
    {
        return Err(Error::Other(format!("Crash {id} has no breadcrumbs.")).into());
    }
    let end_ms = breadcrumbs
        .entries
        .iter()
        .map(|entry| entry.time_ms.max(entry.last_time_ms))
        .chain(found.replay_end_ms)
        .reduce(f64::max);

    if args.format == Format::Json || ctx.config.is_json() {
        return output::print_json(&Output {
            file: &found.file,
            end_ms: end_ms.map(reader::milliseconds_value),
            breadcrumbs: &breadcrumbs,
        });
    }
    if !ctx.config.quiet {
        eprintln!("{}", summary(&found.file, &breadcrumbs, end_ms));
    }
    if breadcrumbs.entries.is_empty() {
        return Ok(());
    }
    output::print_text(&lines(&breadcrumbs.entries, end_ms.unwrap_or_default()).join("\n"))
}

fn read_file(path: &Path) -> anyhow::Result<Found> {
    let unreadable = |error: std::io::Error| {
        Error::Usage(format!(
            "Could not read {}: {error}",
            output::clean_path(path)
        ))
    };
    let mut start = [0u8; 8];
    let read = File::open(path)
        .and_then(|mut file| file.read(&mut start))
        .map_err(unreadable)?;
    if reader::is_bsb(&start[..read]) {
        let mut bytes = Vec::new();
        File::open(path)
            .map_err(unreadable)?
            .take(archive::MAX_BREADCRUMBS + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > archive::MAX_BREADCRUMBS {
            return Err(Error::Other(format!(
                "{} is larger than a breadcrumb file can be.",
                output::clean_path(path)
            ))
            .into());
        }
        return Ok(Found {
            file: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            bytes,
            replay_end_ms: None,
        });
    }
    let kind = archive::sniff(path)
        .map_err(unreadable)?
        .ok_or_else(|| replay::unrecognized(&path.to_string_lossy()))?;
    found_in(archive::read(path, kind, archive::Purpose::Breadcrumbs)?).ok_or_else(|| {
        Error::Other(format!("{} has no breadcrumbs.", output::clean_path(path))).into()
    })
}

fn found_in(files: archive::ReplayFiles) -> Option<Found> {
    let replay_end_ms = files
        .bsr
        .as_deref()
        .and_then(bsr::read)
        // The replay export ends on the last frame in sequence order, even if the clock moved back.
        .and_then(|replay| replay.frames.last().map(|frame| frame.capture_time_micros))
        .map(|micros| micros as f64 / 1000.0);
    let (file, bytes) = files.breadcrumbs?;
    Some(Found {
        file,
        bytes,
        replay_end_ms,
    })
}

fn summary(file: &str, breadcrumbs: &Breadcrumbs, end_ms: Option<f64>) -> String {
    let count = |kind: Kind| {
        breadcrumbs
            .entries
            .iter()
            .filter(|entry| entry.kind == kind)
            .count()
    };
    let mut text = format!(
        "{}: {} {}, {} log {}",
        clean(file),
        count(Kind::Breadcrumb),
        plural(count(Kind::Breadcrumb), "breadcrumb"),
        count(Kind::Log),
        plural(count(Kind::Log), "line"),
    );
    let sdk = format!("{} {}", breadcrumbs.sdk, breadcrumbs.sdk_version);
    if !sdk.trim().is_empty() {
        text += &format!(" from {}", clean(sdk.trim()));
    }
    let mut skipped = Vec::new();
    if breadcrumbs.invalid_entries > 0 {
        skipped.push(format!(
            "{} damaged or cut off, skipped",
            breadcrumbs.invalid_entries
        ));
    }
    if breadcrumbs.skipped_lanes > 0 {
        skipped.push(format!(
            "{} {} of entries damaged or of an unknown kind, skipped",
            breadcrumbs.skipped_lanes,
            plural(breadcrumbs.skipped_lanes, "lane"),
        ));
    }
    if !skipped.is_empty() {
        text += &format!(" ({})", skipped.join("; "));
    }
    if let Some(end) = end_ms.filter(|_| !breadcrumbs.entries.is_empty()) {
        text += &format!(
            "; times are before the end, {}",
            time::iso((end * 1000.0) as i64)
        );
    }
    text
}

fn plural(count: usize, word: &str) -> String {
    if count == 1 {
        word.to_string()
    } else {
        format!("{word}s")
    }
}

fn lines(entries: &[Entry], end_ms: f64) -> Vec<String> {
    let times: Vec<String> = entries
        .iter()
        .map(|entry| format!("-{:.3}s", ((end_ms - entry.time_ms) / 1000.0).max(0.0)))
        .collect();
    let categories: Vec<String> = entries.iter().map(|entry| clean(&entry.category)).collect();
    let time_width = times.iter().map(String::len).max().unwrap_or(0);
    let category_width = categories
        .iter()
        .map(|c| c.chars().count())
        .max()
        .unwrap_or(0)
        .min(MAX_CATEGORY_WIDTH);
    entries
        .iter()
        .zip(times.iter().zip(&categories))
        .map(|(entry, (time, category))| {
            let kind = match entry.kind {
                Kind::Breadcrumb => "breadcrumb",
                Kind::Log => "log",
            };
            let mut line = format!(
                "{time:>time_width$}  {:<7}  {kind:<10}  {category:<category_width$}  {}",
                entry.level,
                clean(&entry.message)
            );
            if entry.repeat > 1 {
                line += &format!("  x{}", entry.repeat);
            }
            if entry.truncated {
                line += "  (truncated)";
            }
            if let Some(data) = &entry.data {
                line += "  ";
                line += &clean(&serde_json::to_string(data).unwrap_or_default());
            }
            line.trim_end().to_string()
        })
        .collect()
}
