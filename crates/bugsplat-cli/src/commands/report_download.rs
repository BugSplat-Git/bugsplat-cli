//! `reports download`: save the archive an app uploaded with a crash report. `reports replay`
//! and `reports breadcrumbs` fetch their archive through [`fetch`] too.

use std::fs::{self, File};
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use bugsplat_core::Error;
use clap::Args as ClapArgs;
use serde::Serialize;
use serde_json::Value;
use tempfile::NamedTempFile;

use super::replay::archive;
use super::tool::{self, ToolArguments};
use crate::context::Context;
use crate::output;

const MAX_ARCHIVE: u64 = 4 * 1024 * 1024 * 1024;

#[derive(Debug, ClapArgs)]
#[command(after_help = "\
Examples:
  bugsplat reports download 42                  write crash-42.zip
  bugsplat reports download 42 -o report.zip

The archive can contain personal data, for example in logs and screenshots.")]
pub struct Args {
    /// Crash id, from `reports list` or `groups get`
    pub id: u64,
    /// The zip to write [default: crash-<ID>.zip]
    #[arg(short, long, value_name = "PATH")]
    pub output: Option<PathBuf>,
    /// Replace the zip if it exists
    #[arg(long)]
    pub force: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Summary<'a> {
    output: &'a Path,
    size_bytes: u64,
}

pub async fn run(args: Args, ctx: &Context) -> anyhow::Result<()> {
    let id = args.id;
    let output = args
        .output
        .unwrap_or_else(|| PathBuf::from(format!("crash-{id}.zip")));
    if output.is_dir() {
        return Err(Error::Usage(format!(
            "{} is a folder; --output names the zip to write.",
            output::clean_path(&output)
        ))
        .into());
    }
    // Unlike `exists`, this also sees a link whose target is gone.
    if output.symlink_metadata().is_ok() && !args.force {
        return Err(output::already_exists(&output, "exists").into());
    }

    let file = fetch(ctx, id, Some(output::parent(&output)), None).await?;
    if zip::ZipArchive::new(BufReader::new(File::open(file.path())?)).is_err() {
        return Err(Error::Other(format!(
            "The crash archive of crash {id} is damaged or not a zip. Nothing was saved."
        ))
        .into());
    }
    let size_bytes = file.as_file().metadata()?.len();
    output::persist(file, &output, args.force)?;

    if ctx.config.is_json() {
        return output::print_json(&Summary {
            output: &output,
            size_bytes,
        });
    }
    output::print_text(&output::clean_path(&output))
}

/// Not `Debug`: the URL is signed, so whoever has it can download the archive.
struct Link {
    url: url::Url,
    size: u64,
}

/// Downloads the crash archive to a temporary file, in `folder` if given. A link can expire
/// or fail, so a download that fails is tried once more with a new one. `wanted` is what the
/// caller looks for in the archive, for the message when there is none.
pub(crate) async fn fetch(
    ctx: &Context,
    id: u64,
    folder: Option<&Path>,
    wanted: Option<&str>,
) -> anyhow::Result<NamedTempFile> {
    let first = link(ctx, id, wanted).await?;
    if !ctx.config.quiet {
        eprintln!(
            "Downloading the crash archive of crash {id} ({})",
            size_text(first.size)
        );
    }
    let result = match transfer(first, folder).await {
        Err(error @ (Error::Http(_) | Error::Api { .. })) => {
            if !ctx.config.quiet {
                eprintln!("The download failed ({error}). Trying once more with a new link.");
            }
            transfer(link(ctx, id, wanted).await?, folder).await
        }
        result => result,
    };
    result.map_err(|error| {
        Error::Other(format!("Downloading the crash archive failed: {error}")).into()
    })
}

async fn link(ctx: &Context, id: u64, wanted: Option<&str>) -> anyhow::Result<Link> {
    let report = tool::call_for_json(
        ctx,
        "get-report",
        ToolArguments::for_database(ctx).set("id", id),
    )
    .await?;
    let Some(archive) = report.get("crashArchive").filter(|a| !a.is_null()) else {
        let so = wanted.map_or(String::new(), |what| format!(", so it has no {what}"));
        return Err(Error::Other(format!("Crash {id} has no crash archive{so}.")).into());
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
    if archive::is_uecrash_name(url.path()) {
        return Err(archive::unprocessed().into());
    }
    let size = archive
        .get("sizeKb")
        .and_then(Value::as_f64)
        .map_or(0, |kb| (kb * 1024.0) as u64);
    Ok(Link { url, size })
}

/// The link is signed, so the request goes without the bearer token and errors leave out the
/// URL. `Error::Http` and `Error::Api` are failures a new link may get past.
async fn transfer(link: Link, folder: Option<&Path>) -> Result<NamedTempFile, Error> {
    let mut response = bugsplat_core::http_client()?
        .get(link.url)
        .timeout(bugsplat_core::REQUEST_TIMEOUT + Duration::from_secs(link.size / (16 * 1024)))
        .send()
        .await
        .map_err(reqwest::Error::without_url)?;
    let status = response.status();
    if !status.is_success() {
        return Err(Error::api(status.as_u16(), format!("HTTP {status}")));
    }
    let mut file = match folder {
        Some(folder) => {
            fs::create_dir_all(folder)?;
            NamedTempFile::new_in(folder)?
        }
        None => NamedTempFile::new()?,
    };
    let mut written = 0u64;
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(reqwest::Error::without_url)?
    {
        written += chunk.len() as u64;
        if written > MAX_ARCHIVE {
            return Err(Error::Other("it is larger than 4 GiB".to_string()));
        }
        file.write_all(&chunk)?;
    }
    file.flush()?;
    Ok(file)
}

fn size_text(bytes: u64) -> String {
    if bytes < 1024 * 1024 {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_in_kb_below_one_mb() {
        assert_eq!(size_text(0), "0 KB");
        assert_eq!(size_text(1025), "2 KB");
        assert_eq!(size_text(1536 * 1024), "1.5 MB");
    }
}
