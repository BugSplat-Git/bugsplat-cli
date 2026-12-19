//! Finds the replay and breadcrumb files in a crash report archive. Only those files are kept,
//! each read up to a size limit, and their names are only compared, never used as paths.

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use bugsplat_core::Error;

use super::bsr;
use crate::output;

pub const BSR_NAME: &str = "replay.bsr";
pub const BSB_NAME: &str = "breadcrumbs.bsb";

pub const MAX_BREADCRUMBS: u64 = 16 * 1024 * 1024;

#[derive(Debug, Default)]
pub struct ReplayFiles {
    pub bsr: Option<Vec<u8>>,
    /// The breadcrumb file's lowercase name and bytes.
    pub breadcrumbs: Option<(String, Vec<u8>)>,
}

enum Wanted {
    Bsr,
    Breadcrumbs,
}

impl Wanted {
    fn of(name: &str) -> Option<Self> {
        match base_name(name).to_ascii_lowercase().as_str() {
            BSR_NAME => Some(Self::Bsr),
            BSB_NAME => Some(Self::Breadcrumbs),
            _ => None,
        }
    }

    fn limit(&self) -> u64 {
        match self {
            Self::Bsr => bsr::MAX_FILE_SIZE,
            Self::Breadcrumbs => MAX_BREADCRUMBS,
        }
    }
}

/// Which command is reading the archive. Each reads only its own files, so a file the other
/// command needs can't make it fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Replay,
    /// The replay is read only for its last frame's time, so one too large to read is skipped.
    Breadcrumbs,
}

impl Purpose {
    fn needs(self, kind: &Wanted) -> bool {
        match self {
            Self::Replay => !matches!(kind, Wanted::Breadcrumbs),
            Self::Breadcrumbs => matches!(kind, Wanted::Breadcrumbs | Wanted::Bsr),
        }
    }

    fn requires(self, kind: &Wanted) -> bool {
        self == Self::Replay || matches!(kind, Wanted::Breadcrumbs)
    }
}

pub fn base_name(name: &str) -> &str {
    name.rsplit(['/', '\\']).next().unwrap_or(name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Bsr,
    Zip,
}

/// `None` when the file is neither a replay nor a zip.
pub fn sniff(path: &Path) -> io::Result<Option<Kind>> {
    let mut start = [0u8; 8];
    let mut file = File::open(path)?;
    let read = read_up_to(&mut file, &mut start)?;
    let start = &start[..read];
    Ok(if bsr::is_bsr(start) {
        Some(Kind::Bsr)
    } else if start.starts_with(b"PK\x03\x04") || start.starts_with(b"PK\x05\x06") {
        Some(Kind::Zip)
    } else {
        None
    })
}

/// Unreal's crash reporter uploads a `.uecrash`, which BugSplat rebuilds as a zip when it
/// processes the report.
pub fn is_uecrash_name(name: &str) -> bool {
    name.to_ascii_lowercase().ends_with(".uecrash")
}

pub fn unprocessed() -> Error {
    Error::Other(
        "BugSplat has not processed this crash report yet, so its archive is still the .uecrash Unreal uploaded. Try again shortly.".to_string(),
    )
}

pub fn unreadable() -> Error {
    Error::Other(format!(
        "The file is not a crash report archive the CLI can read: not a zip, a {BSR_NAME} or a {BSB_NAME}."
    ))
}

/// The files `purpose` needs from the archive at `path`.
pub fn read(path: &Path, kind: Kind, purpose: Purpose) -> Result<ReplayFiles, Error> {
    match kind {
        Kind::Bsr => Ok(ReplayFiles {
            bsr: Some(read_limited(
                File::open(path)?,
                bsr::MAX_FILE_SIZE,
                BSR_NAME,
            )?),
            ..ReplayFiles::default()
        }),
        Kind::Zip => read_zip(path, purpose),
    }
}

fn read_zip(path: &Path, purpose: Purpose) -> Result<ReplayFiles, Error> {
    let not_a_zip = |error: zip::result::ZipError| {
        Error::Other(format!(
            "{} is not a readable zip: {error}",
            output::clean_path(path)
        ))
    };
    let mut archive = zip::ZipArchive::new(BufReader::new(File::open(path)?)).map_err(not_a_zip)?;
    let mut wanted: Vec<(usize, usize, String, Wanted)> = Vec::new();
    for index in 0..archive.len() {
        let Some(Ok(name)) = archive.name_for_index(index) else {
            continue;
        };
        if name.ends_with('/') {
            continue;
        }
        if let Some(kind) = Wanted::of(&name).filter(|kind| purpose.needs(kind)) {
            let depth = name.matches(['/', '\\']).count();
            wanted.push((depth, index, base_name(&name).to_ascii_lowercase(), kind));
        }
    }
    // The report's own files are at the top; a nested copy is only a fallback.
    wanted.sort_by_key(|(depth, index, _, _)| (*depth, *index));

    let mut files = ReplayFiles::default();
    for (_, index, name, kind) in wanted {
        if !files.wants(&kind) {
            continue;
        }
        let read = archive
            .by_index(index)
            .map_err(not_a_zip)
            .and_then(|entry| read_limited(entry, kind.limit(), &name));
        match read {
            Ok(bytes) => files.keep(kind, name, bytes),
            Err(_) if !purpose.requires(&kind) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(files)
}

impl ReplayFiles {
    fn wants(&self, kind: &Wanted) -> bool {
        match kind {
            Wanted::Bsr => self.bsr.is_none(),
            Wanted::Breadcrumbs => self.breadcrumbs.is_none(),
        }
    }

    fn keep(&mut self, kind: Wanted, name: String, bytes: Vec<u8>) {
        match kind {
            Wanted::Bsr => self.bsr = Some(bytes),
            Wanted::Breadcrumbs => self.breadcrumbs = Some((name, bytes)),
        }
    }
}

fn read_limited(input: impl Read, limit: u64, name: &str) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    input.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(Error::Other(format!(
            "{name} is larger than {} MiB, more than the format allows.",
            limit / (1024 * 1024)
        )));
    }
    Ok(bytes)
}

fn read_up_to(input: &mut impl Read, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match input.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Write};

    use super::*;

    /// A zip whose `unreadable` entry uses a compression method the reader doesn't support.
    fn zip_with_unreadable(unreadable: &str, readable: &str) -> tempfile::NamedTempFile {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let stored = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        writer.start_file(unreadable, stored).unwrap();
        writer.write_all(b"BSREPLAY...").unwrap();
        writer.start_file(readable, stored).unwrap();
        writer.write_all(b"BSCRUMBS...").unwrap();
        let mut bytes = writer.finish().unwrap().into_inner();
        // Bzip2 (12) in the first local header and in its central directory entry.
        bytes[8] = 12;
        let central = bytes
            .windows(4)
            .position(|window| window == b"PK\x01\x02")
            .unwrap();
        bytes[central + 10] = 12;
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&bytes).unwrap();
        file
    }

    #[test]
    fn breadcrumbs_skip_a_replay_the_zip_cannot_open() {
        let file = zip_with_unreadable(BSR_NAME, BSB_NAME);
        let files = read(file.path(), Kind::Zip, Purpose::Breadcrumbs).unwrap();
        assert!(files.bsr.is_none());
        assert_eq!(
            files.breadcrumbs.map(|(_, bytes)| bytes),
            Some(b"BSCRUMBS...".to_vec())
        );
        assert!(read(file.path(), Kind::Zip, Purpose::Replay).is_err());
    }

    fn zip_of(entries: &[(&str, &[u8])]) -> tempfile::NamedTempFile {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let deflated = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .large_file(true);
        for (name, data) in entries {
            writer.start_file(*name, deflated).unwrap();
            writer.write_all(data).unwrap();
        }
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(&writer.finish().unwrap().into_inner())
            .unwrap();
        file
    }

    #[test]
    fn replay_ignores_an_oversized_breadcrumb_file() {
        let crumbs = vec![0u8; MAX_BREADCRUMBS as usize + 1];
        let file = zip_of(&[(BSB_NAME, &crumbs), (BSR_NAME, b"BSREPLAY...")]);
        let files = read(file.path(), Kind::Zip, Purpose::Replay).unwrap();
        assert_eq!(files.bsr.as_deref(), Some(&b"BSREPLAY..."[..]));
        assert!(files.breadcrumbs.is_none());
        assert!(read(file.path(), Kind::Zip, Purpose::Breadcrumbs).is_err());
    }

    #[test]
    fn breadcrumbs_skip_an_oversized_replay() {
        let replay = vec![0u8; bsr::MAX_FILE_SIZE as usize + 1];
        let file = zip_of(&[(BSR_NAME, &replay), (BSB_NAME, b"BSCRUMBS...")]);
        let files = read(file.path(), Kind::Zip, Purpose::Breadcrumbs).unwrap();
        assert!(files.bsr.is_none());
        assert_eq!(
            files.breadcrumbs.map(|(_, bytes)| bytes),
            Some(b"BSCRUMBS...".to_vec())
        );
    }

    #[test]
    fn only_a_replay_or_a_zip_is_sniffed() {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        file.write_all(b"\x78\x9c compressed").unwrap();
        assert_eq!(sniff(file.path()).unwrap(), None);
        let zip = zip_of(&[(BSR_NAME, b"x")]);
        assert_eq!(sniff(zip.path()).unwrap(), Some(Kind::Zip));
        assert!(is_uecrash_name("https://host/a/b/Crash.UECRASH"));
        assert!(!is_uecrash_name("crash.zip"));
    }

    #[test]
    fn names_are_matched_on_their_base_name_only() {
        assert!(matches!(Wanted::of("../../replay.bsr"), Some(Wanted::Bsr)));
        assert!(matches!(
            Wanted::of("C:\\Saved\\Crashes\\Breadcrumbs.bsb"),
            Some(Wanted::Breadcrumbs)
        ));
        assert!(Wanted::of("replay.bsr.txt").is_none());
    }

    #[test]
    fn the_bsr_limit_fits_the_largest_ring_the_reader_accepts() {
        let largest = 120 * 1024 * 1024 + 4096;
        assert!(Wanted::Bsr.limit() >= largest);
    }

    #[test]
    fn an_oversized_entry_is_refused() {
        let error = read_limited(Cursor::new(vec![0u8; 11]), 10, "x").unwrap_err();
        assert!(error.to_string().contains("larger than"), "{error}");
        assert_eq!(
            read_limited(Cursor::new(vec![0u8; 10]), 10, "x")
                .unwrap()
                .len(),
            10
        );
    }
}
