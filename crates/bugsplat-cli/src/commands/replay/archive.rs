//! Finds the replay and breadcrumb files in a crash report archive: a zip, or the
//! compressed container Unreal Engine's crash reporter uploads (`.uecrash`). Only those files are
//! kept, each read up to a size limit, and their names are only compared, never used as paths.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::Path;

use bugsplat_core::Error;
use flate2::read::{DeflateDecoder, GzDecoder, ZlibDecoder};

use super::bsr;

pub const BSR_NAME: &str = "bugsplat-replay.bsr";
pub const MANIFEST_NAME: &str = "bugsplat-replay.json";
pub const BSB_NAME: &str = "bugsplat-breadcrumbs.bsb";
pub const BREADCRUMBS_NDJSON_NAME: &str = "bugsplat-breadcrumbs.ndjson";

const MAX_MANIFEST: u64 = 1024 * 1024;
const MAX_SEGMENT: u64 = 64 * 1024 * 1024;
const MAX_SEGMENTS: usize = 8;
pub const MAX_BREADCRUMBS: u64 = 16 * 1024 * 1024;
const MAX_UECRASH_UNPACKED: u64 = 4 * 1024 * 1024 * 1024;

const UE5_MARKER: &[u8; 3] = b"CR1";
const UE_ENTRY_MARKER: u32 = 0x0401_0000;
const UE_NAME_LEN: usize = 260;
const UE_ENTRY_HEADER_LEN: usize = 4 + 4 + UE_NAME_LEN + 4;
const UE_CONTAINER_HEADER_LEN: usize = 4 + UE_NAME_LEN + 4 + UE_NAME_LEN + 8;

#[derive(Debug, Default)]
pub struct ReplayFiles {
    pub bsr: Option<Vec<u8>>,
    pub manifest: Option<Vec<u8>>,
    /// Keyed by lowercase file name.
    pub segments: HashMap<String, Vec<u8>>,
    pub legacy_frames: usize,
    /// The breadcrumb file's lowercase name and bytes.
    pub breadcrumbs: Option<(String, Vec<u8>)>,
}

enum Wanted {
    Bsr,
    Manifest,
    Segment,
    LegacyFrame,
    Breadcrumbs,
}

impl Wanted {
    fn of(name: &str) -> Option<Self> {
        let name = base_name(name).to_ascii_lowercase();
        if name == BSR_NAME {
            return Some(Self::Bsr);
        }
        if name == MANIFEST_NAME {
            return Some(Self::Manifest);
        }
        if name == BSB_NAME || name == BREADCRUMBS_NDJSON_NAME {
            return Some(Self::Breadcrumbs);
        }
        let numbered = |suffix: &str| {
            name.strip_prefix("bugsplat-replay-")
                .and_then(|rest| rest.strip_suffix(suffix))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        };
        if numbered(".rrweb.ndjson") {
            return Some(Self::Segment);
        }
        if numbered(".jpg") || numbered(".jpeg") {
            return Some(Self::LegacyFrame);
        }
        None
    }

    fn limit(&self) -> u64 {
        match self {
            Self::Bsr => bsr::MAX_FILE_SIZE,
            Self::Manifest => MAX_MANIFEST,
            Self::Segment => MAX_SEGMENT,
            Self::LegacyFrame => 0,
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
    UeCrash,
}

pub fn sniff(path: &Path) -> io::Result<Kind> {
    let mut start = [0u8; 8];
    let mut file = File::open(path)?;
    let read = read_up_to(&mut file, &mut start)?;
    let start = &start[..read];
    Ok(if super::bsr::is_bsr(start) {
        Kind::Bsr
    } else if start.starts_with(b"PK\x03\x04") || start.starts_with(b"PK\x05\x06") {
        Kind::Zip
    } else {
        Kind::UeCrash
    })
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
        Kind::UeCrash => read_uecrash(BufReader::new(File::open(path)?), purpose),
    }
}

fn read_zip(path: &Path, purpose: Purpose) -> Result<ReplayFiles, Error> {
    let not_a_zip = |error: zip::result::ZipError| {
        Error::Other(format!("{} is not a readable zip: {error}", path.display()))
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
        if matches!(kind, Wanted::LegacyFrame) {
            files.legacy_frames += 1;
            continue;
        }
        if !files.wants(&kind, &name) {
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
    fn wants(&self, kind: &Wanted, name: &str) -> bool {
        match kind {
            Wanted::Bsr => self.bsr.is_none(),
            Wanted::Manifest => self.manifest.is_none(),
            Wanted::Segment => {
                self.segments.len() < MAX_SEGMENTS && !self.segments.contains_key(name)
            }
            Wanted::LegacyFrame => true,
            Wanted::Breadcrumbs => self.breadcrumbs.is_none(),
        }
    }

    fn keep(&mut self, kind: Wanted, name: String, bytes: Vec<u8>) {
        match kind {
            Wanted::Bsr => self.bsr = Some(bytes),
            Wanted::Manifest => self.manifest = Some(bytes),
            Wanted::Segment => {
                self.segments.insert(name, bytes);
            }
            Wanted::LegacyFrame => self.legacy_frames += 1,
            Wanted::Breadcrumbs => self.breadcrumbs = Some((name, bytes)),
        }
    }
}

fn read_uecrash<R: Read + Seek>(mut input: R, purpose: Purpose) -> Result<ReplayFiles, Error> {
    let mut magic = [0u8; 2];
    let read = read_up_to(&mut input, &mut magic)?;
    input.seek(SeekFrom::Start(0))?;
    if read < 2 {
        return Err(unreadable());
    }
    let decoder: Box<dyn Read> = match magic {
        [0x1f, 0x8b] => Box::new(GzDecoder::new(input)),
        [cmf, flg] if cmf & 0x0f == 8 && (u16::from(cmf) * 256 + u16::from(flg)) % 31 == 0 => {
            Box::new(ZlibDecoder::new(input))
        }
        _ => Box::new(DeflateDecoder::new(input)),
    };
    read_ue_container(decoder.take(MAX_UECRASH_UNPACKED), purpose)
}

fn read_ue_container(mut input: impl Read, purpose: Purpose) -> Result<ReplayFiles, Error> {
    let mut header = vec![0u8; UE_CONTAINER_HEADER_LEN];
    let read = read_up_to(&mut input, &mut header[..UE5_MARKER.len()]).map_err(|_| unreadable())?;
    if read < UE5_MARKER.len() {
        return Err(unreadable());
    }
    let rest = if &header[..3] == UE5_MARKER {
        &mut header[..]
    } else {
        &mut header[UE5_MARKER.len()..]
    };
    input.read_exact(rest).map_err(|_| unreadable())?;

    let mut files = ReplayFiles::default();
    let mut entry = [0u8; UE_ENTRY_HEADER_LEN];
    loop {
        if read_up_to(&mut input, &mut entry)? < UE_ENTRY_HEADER_LEN {
            break;
        }
        if u32::from_be_bytes(entry[4..8].try_into().unwrap()) != UE_ENTRY_MARKER {
            break;
        }
        let name_field = &entry[8..8 + UE_NAME_LEN];
        let end = name_field
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(UE_NAME_LEN);
        let name = String::from_utf8_lossy(&name_field[..end]);
        let name = base_name(&name).to_ascii_lowercase();
        let size = u64::from(u32::from_le_bytes(
            entry[8 + UE_NAME_LEN..].try_into().unwrap(),
        ));
        let mut body = (&mut input).take(size);
        match Wanted::of(&name).filter(|kind| purpose.needs(kind) && files.wants(kind, &name)) {
            Some(Wanted::LegacyFrame) => {
                files.legacy_frames += 1;
                io::copy(&mut body, &mut io::sink())?;
            }
            Some(kind) => {
                let bytes = match read_limited(&mut body, kind.limit(), &name) {
                    Ok(bytes) => bytes,
                    // A body that can't be read past is the end of what can be collected, not an error.
                    Err(_) if !purpose.requires(&kind) => {
                        if io::copy(&mut body, &mut io::sink()).is_err() || body.limit() > 0 {
                            break;
                        }
                        continue;
                    }
                    Err(error) => return Err(error),
                };
                if bytes.len() as u64 != size {
                    break;
                }
                files.keep(kind, name, bytes);
                continue;
            }
            None => {
                io::copy(&mut body, &mut io::sink())?;
            }
        }
        if body.limit() > 0 {
            break;
        }
    }
    Ok(files)
}

fn unreadable() -> Error {
    Error::Other(
        "The file is not a crash report archive the CLI can read: not a zip, a .uecrash, a bugsplat-replay.bsr or a breadcrumb file.".to_string(),
    )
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
pub(crate) mod tests {
    use std::io::{Cursor, Write};

    use flate2::Compression;
    use flate2::write::{GzEncoder, ZlibEncoder};

    use super::*;

    pub(crate) fn ue_container(entries: &[(&str, &[u8])], ue5: bool) -> Vec<u8> {
        let mut out = Vec::new();
        if ue5 {
            out.extend_from_slice(UE5_MARKER);
        }
        out.extend(std::iter::repeat_n(0u8, UE_CONTAINER_HEADER_LEN));
        for (index, (name, data)) in entries.iter().enumerate() {
            out.extend_from_slice(&(index as u32 + 1).to_le_bytes());
            out.extend_from_slice(&UE_ENTRY_MARKER.to_be_bytes());
            let mut field = [0u8; UE_NAME_LEN];
            field[..name.len()].copy_from_slice(name.as_bytes());
            out.extend_from_slice(&field);
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(data);
        }
        out
    }

    pub(crate) fn zlib(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn uecrash(compressed: Vec<u8>) -> ReplayFiles {
        read_uecrash(Cursor::new(compressed), Purpose::Replay).unwrap()
    }

    fn breadcrumbs_uecrash(compressed: Vec<u8>) -> ReplayFiles {
        read_uecrash(Cursor::new(compressed), Purpose::Breadcrumbs).unwrap()
    }

    #[test]
    fn a_uecrash_yields_its_replay_files_by_base_name() {
        let container = ue_container(
            &[
                ("CrashContext.runtime-xml", b"<xml/>"),
                ("C:\\Saved\\Crashes\\bugsplat-replay.bsr", b"BSREPLAY..."),
                ("UEMinidump.dmp", &[7u8; 5000]),
            ],
            true,
        );
        let files = uecrash(zlib(&container));
        assert_eq!(files.bsr.as_deref(), Some(&b"BSREPLAY..."[..]));
    }

    #[test]
    fn a_uecrash_yields_its_breadcrumbs() {
        let container = ue_container(
            &[
                ("UEMinidump.dmp", &[7u8; 50]),
                (
                    "C:\\Saved\\Crashes\\Bugsplat-Breadcrumbs.bsb",
                    b"BSCRUMBS...",
                ),
                ("bugsplat-breadcrumbs.ndjson", b"{}"),
            ],
            true,
        );
        let files = breadcrumbs_uecrash(zlib(&container));
        assert_eq!(
            files.breadcrumbs,
            Some((
                "bugsplat-breadcrumbs.bsb".to_string(),
                b"BSCRUMBS...".to_vec()
            ))
        );
    }

    #[test]
    fn a_uecrash_can_be_gzip_or_raw_deflate_and_without_the_ue5_marker() {
        let container = ue_container(&[("bugsplat-replay.bsr", b"x")], false);
        let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
        gzip.write_all(&container).unwrap();
        assert!(uecrash(gzip.finish().unwrap()).bsr.is_some());

        let mut raw = flate2::write::DeflateEncoder::new(Vec::new(), Compression::default());
        raw.write_all(&container).unwrap();
        assert!(uecrash(raw.finish().unwrap()).bsr.is_some());
    }

    #[test]
    fn a_truncated_uecrash_keeps_the_complete_entries() {
        let mut container = ue_container(
            &[("bugsplat-replay.bsr", b"whole"), ("big.dmp", &[1u8; 100])],
            true,
        );
        container.truncate(container.len() - 50);
        assert_eq!(
            uecrash(zlib(&container)).bsr.as_deref(),
            Some(&b"whole"[..])
        );
    }

    #[test]
    fn garbage_is_not_a_uecrash() {
        assert!(read_uecrash(Cursor::new(b"hello world".to_vec()), Purpose::Replay).is_err());
        assert!(read_uecrash(Cursor::new(b"h".to_vec()), Purpose::Replay).is_err());
    }

    #[test]
    fn replay_ignores_an_oversized_breadcrumb_file() {
        let crumbs = vec![0u8; MAX_BREADCRUMBS as usize + 1];
        let container = ue_container(
            &[
                ("bugsplat-breadcrumbs.bsb", &crumbs),
                ("bugsplat-replay.bsr", b"BSREPLAY..."),
            ],
            true,
        );
        let files = uecrash(zlib(&container));
        assert_eq!(files.bsr.as_deref(), Some(&b"BSREPLAY..."[..]));
        assert!(files.breadcrumbs.is_none());
        assert!(read_uecrash(Cursor::new(zlib(&container)), Purpose::Breadcrumbs).is_err());
    }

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

    #[test]
    fn breadcrumbs_survive_a_replay_that_cannot_be_decompressed() {
        let replay = vec![7u8; bsr::MAX_FILE_SIZE as usize + 1];
        let container = ue_container(
            &[
                ("bugsplat-breadcrumbs.bsb", b"BSCRUMBS..."),
                ("bugsplat-replay.bsr", &replay),
            ],
            true,
        );
        let mut compressed = zlib(&container);
        let checksum = compressed.len() - 4;
        compressed[checksum..].copy_from_slice(&[0, 0, 0, 0]);
        let files = breadcrumbs_uecrash(compressed);
        assert!(files.bsr.is_none());
        assert_eq!(
            files.breadcrumbs.map(|(_, bytes)| bytes),
            Some(b"BSCRUMBS...".to_vec())
        );
    }

    #[test]
    fn breadcrumbs_skip_an_oversized_replay() {
        let replay = vec![0u8; bsr::MAX_FILE_SIZE as usize + 1];
        let container = ue_container(
            &[
                ("bugsplat-replay.bsr", &replay),
                ("bugsplat-breadcrumbs.bsb", b"BSCRUMBS..."),
            ],
            true,
        );
        let files = breadcrumbs_uecrash(zlib(&container));
        assert!(files.bsr.is_none());
        assert_eq!(
            files.breadcrumbs.map(|(_, bytes)| bytes),
            Some(b"BSCRUMBS...".to_vec())
        );
    }

    #[test]
    fn names_are_matched_on_their_base_name_only() {
        assert!(matches!(
            Wanted::of("../../bugsplat-replay.bsr"),
            Some(Wanted::Bsr)
        ));
        assert!(matches!(
            Wanted::of("Bugsplat-Replay-12.rrweb.ndjson"),
            Some(Wanted::Segment)
        ));
        assert!(matches!(
            Wanted::of("bugsplat-replay-03.jpg"),
            Some(Wanted::LegacyFrame)
        ));
        assert!(Wanted::of("bugsplat-replay-.rrweb.ndjson").is_none());
        assert!(Wanted::of("bugsplat-replay.bsr.txt").is_none());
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
