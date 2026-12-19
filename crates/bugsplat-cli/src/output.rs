//! Printing, prompting and file-saving helpers shared by the commands.
#![allow(dead_code)]

use std::io::{ErrorKind, IsTerminal, Write};
use std::path::Path;

use bugsplat_core::Error;
use serde::Serialize;
use tempfile::NamedTempFile;

pub fn print_json<T: Serialize + ?Sized>(value: &T) -> anyhow::Result<()> {
    print_text(&serde_json::to_string_pretty(value)?)
}

pub fn print_text(text: &str) -> anyhow::Result<()> {
    let mut stdout = std::io::stdout().lock();
    let newline = if text.ends_with('\n') { "" } else { "\n" };
    match write!(stdout, "{text}{newline}").and_then(|()| stdout.flush()) {
        // `bugsplat reports list | head` closes the pipe early; that is not a failure.
        Err(error) if error.kind() == ErrorKind::BrokenPipe => Ok(()),
        other => Ok(other?),
    }
}

/// Asks before a change that can't be undone from the CLI. `assume_yes` is the command's
/// `--yes` flag. Without a terminal there is nobody to ask, so `--yes` is required.
pub fn confirm(prompt: &str, assume_yes: bool) -> bugsplat_core::Result<bool> {
    if assume_yes {
        return Ok(true);
    }
    if !std::io::stdin().is_terminal() {
        return Err(Error::Usage(format!(
            "{prompt} Pass --yes to confirm when not running in a terminal."
        )));
    }
    eprint!("{prompt} [y/N] ");
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}

pub fn stdout_is_terminal() -> bool {
    std::io::stdout().is_terminal()
}

/// The text comes from the app that crashed, or is a file's name: escape anything that could
/// move the cursor or restyle the terminal.
pub fn clean(text: &str) -> String {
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

/// A path as a person sees it, in a message or as the text result. `--json` keeps the path as it is.
pub fn clean_path(path: &Path) -> String {
    clean(&path.display().to_string())
}

/// The folder `path` is in, `.` for a bare file name.
pub fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

pub fn already_exists(output: &Path, what: &str) -> Error {
    Error::Usage(format!(
        "{} already {what}. Pass --force to replace it, or --output to write somewhere else.",
        clean_path(output)
    ))
}

/// Renames a finished temporary file to `path`, so the file appears whole, `--force` replaces
/// a link at `path` instead of writing through it, and without `--force` the rename fails if
/// another run created `path` since the command checked.
pub fn persist(file: NamedTempFile, path: &Path, force: bool) -> anyhow::Result<()> {
    if force {
        file.persist(path)?;
    } else {
        file.persist_noclobber(path).map_err(|error| {
            if error.error.kind() == ErrorKind::AlreadyExists {
                anyhow::Error::from(already_exists(path, "exists"))
            } else {
                error.error.into()
            }
        })?;
    }
    Ok(())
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
