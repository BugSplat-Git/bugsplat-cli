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
use crate::output;

#[derive(Debug, ClapArgs)]
#[command(after_help = "\
Examples:
  bugsplat reports breadcrumbs 42                              one line per entry, oldest first
  bugsplat reports breadcrumbs 42 --format json                the entries in the normalized model
  bugsplat reports breadcrumbs --file bugsplat-breadcrumbs.bsb a file on disk, with no network

Breadcrumbs are experimental: this command and the file format may change. They include log
lines and can contain personal data.")]
pub struct Args {
    /// Crash id, from `reports list` or `groups get`
    #[arg(required_unless_present = "file", conflicts_with = "file")]
    pub id: Option<u64>,
    /// Read a bugsplat-breadcrumbs.bsb or .ndjson, or a crash report archive (.zip or .uecrash),
    /// on disk instead of downloading one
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
    ndjson: bool,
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

    let read = if found.ndjson {
        reader::read_ndjson(&found.bytes)
    } else {
        reader::read_bsb(&found.bytes)
    };
    let Some(breadcrumbs) = read else {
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
    let unreadable =
        |error: std::io::Error| Error::Usage(format!("Could not read {}: {error}", path.display()));
    let mut start = [0u8; 64];
    let read = File::open(path)
        .and_then(|mut file| file.read(&mut start))
        .map_err(unreadable)?;
    let start = &start[..read];
    let json = reader::without_bom(start)
        .iter()
        .find(|b| !b.is_ascii_whitespace())
        == Some(&b'{');
    if reader::is_bsb(start) || json {
        let mut bytes = Vec::new();
        File::open(path)
            .map_err(unreadable)?
            .take(archive::MAX_BREADCRUMBS + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > archive::MAX_BREADCRUMBS {
            return Err(Error::Other(format!(
                "{} is larger than a breadcrumb file can be.",
                path.display()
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
            ndjson: json,
            replay_end_ms: None,
        });
    }
    let kind = archive::sniff(path).map_err(unreadable)?;
    found_in(archive::read(path, kind, archive::Purpose::Breadcrumbs)?)
        .ok_or_else(|| Error::Other(format!("{} has no breadcrumbs.", path.display())).into())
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
        ndjson: file.ends_with(".ndjson"),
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
    if breadcrumbs.invalid_entries > 0 {
        text += &format!(
            " ({} damaged or cut off, skipped)",
            breadcrumbs.invalid_entries
        );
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

/// The text comes from the app that crashed, or is a file's name: escape anything that could
/// move the cursor or restyle the terminal.
fn clean(text: &str) -> String {
    let mut cleaned = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            cleaned.extend(c.escape_default());
        } else {
            cleaned.push(c);
        }
    }
    cleaned
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_characters_are_escaped() {
        assert_eq!(
            clean("a\nb\u{1b}[31mc\u{9b}d é"),
            "a\\nb\\u{1b}[31mc\\u{9b}d é"
        );
    }
}
