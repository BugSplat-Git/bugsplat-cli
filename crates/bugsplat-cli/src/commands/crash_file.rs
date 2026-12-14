//! The file each crash type takes: how to tell a wrong one before anything is sent, and
//! the name the file has to be stored under.

use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;

use bugsplat_core::Error;
use bugsplat_upload::{CrashFileType, Minidump};

const UNREAL_CONTEXT: &str = "CrashContext.runtime-xml";
const XML_REPORT: &str = "bsCrashReport.xml";
const DUMP_EXTENSIONS: [&str; 3] = [".dmp", ".netdmp", ".net64dmp"];

enum Format {
    Minidump,
    AppleCrashReport,
    Xml { root: &'static str },
}

fn format(kind: CrashFileType) -> Format {
    match kind {
        CrashFileType::Windows
        | CrashFileType::Crashpad
        | CrashFileType::DotNet
        | CrashFileType::Electron
        | CrashFileType::Unity
        | CrashFileType::Unreal => Format::Minidump,
        CrashFileType::MacOs | CrashFileType::Ios => Format::AppleCrashReport,
        CrashFileType::UnrealLinux => Format::Xml {
            root: "FGenericCrashContext",
        },
        CrashFileType::Java | CrashFileType::Xml => Format::Xml { root: "report" },
    }
}

pub fn takes_a_minidump(kind: CrashFileType) -> bool {
    matches!(format(kind), Format::Minidump)
}

/// What the file has to be, for an error message.
fn expects(kind: CrashFileType) -> &'static str {
    match kind {
        CrashFileType::Windows
        | CrashFileType::Crashpad
        | CrashFileType::DotNet
        | CrashFileType::Electron
        | CrashFileType::Unity
        | CrashFileType::Unreal => "a minidump",
        CrashFileType::MacOs | CrashFileType::Ios => {
            "a crash report in Apple's text format, with its threads and a Binary Images section"
        }
        CrashFileType::UnrealLinux => {
            "Unreal Engine's CrashContext.runtime-xml, an XML file whose root element is FGenericCrashContext"
        }
        CrashFileType::Java => {
            "the .jdmp file of the BugSplat Java SDK, an XML file whose root element is report"
        }
        CrashFileType::Xml => {
            "a report in BugSplat's XML format, an XML file whose root element is report"
        }
    }
}

pub fn check(path: &Path, kind: CrashFileType) -> bugsplat_core::Result<()> {
    let unreadable =
        |error: std::io::Error| Error::Other(format!("Can't read {}: {error}", path.display()));
    let matches = match format(kind) {
        Format::Minidump => {
            matches!(
                bugsplat_upload::minidump(path).map_err(unreadable)?,
                Minidump::Yes(_)
            )
        }
        Format::AppleCrashReport => File::open(path)
            .and_then(|file| is_apple_crash_report(BufReader::new(file)))
            .map_err(unreadable)?,
        Format::Xml { root } => xml_root(path).map_err(unreadable)?.as_deref() == Some(root),
    };
    if matches {
        return Ok(());
    }
    Err(Error::Other(format!(
        "{} is not {}, which --type {} takes.",
        path.display(),
        expects(kind),
        kind.name()
    )))
}

/// The name BugSplat needs the crash file of this type to have.
pub fn stored_name(kind: CrashFileType, name: &str) -> String {
    match kind {
        CrashFileType::UnrealLinux => UNREAL_CONTEXT.to_string(),
        CrashFileType::Xml => XML_REPORT.to_string(),
        _ if has_extension(name, extensions(kind)) => name.to_string(),
        _ => format!("{name}{}", extensions(kind)[0]),
    }
}

/// Whether an attachment with this name could be taken for the report's crash file.
pub fn is_reserved_name(kind: CrashFileType, name: &str) -> bool {
    match kind {
        CrashFileType::UnrealLinux => name.eq_ignore_ascii_case(UNREAL_CONTEXT),
        CrashFileType::Xml => {
            let name = name.to_lowercase();
            name.starts_with("bscrashreport") && name.ends_with(".xml")
        }
        _ if takes_a_minidump(kind) => has_extension(name, &DUMP_EXTENSIONS),
        _ => has_extension(name, extensions(kind)),
    }
}

fn extensions(kind: CrashFileType) -> &'static [&'static str] {
    match kind {
        CrashFileType::DotNet => &DUMP_EXTENSIONS,
        CrashFileType::MacOs | CrashFileType::Ios => &[".crashlog"],
        CrashFileType::Java => &[".jdmp"],
        _ => &[".dmp"],
    }
}

fn has_extension(name: &str, extensions: &[&str]) -> bool {
    let name = name.to_lowercase();
    extensions.iter().any(|extension| name.ends_with(extension))
}

fn is_apple_crash_report(mut reader: impl BufRead) -> std::io::Result<bool> {
    let mut threads = false;
    let mut images = false;
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? > 0 {
        let Ok(text) = std::str::from_utf8(&line) else {
            return Ok(false);
        };
        let text = text.trim_end();
        threads |= is_thread_header(text);
        images |= text == "Binary Images:";
        line.clear();
    }
    Ok(threads && images)
}

/// `Thread 0 Crashed:` or `Thread 1:`, with or without a label after the colon.
fn is_thread_header(line: &str) -> bool {
    line.strip_prefix("Thread ").is_some_and(|rest| {
        let after_number = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        after_number.len() < rest.len() && after_number.contains(':')
    })
}

/// The name of an XML file's root element, read from the start of the file, which is
/// UTF-8 or, with a byte order mark, UTF-16.
fn xml_root(path: &Path) -> std::io::Result<Option<String>> {
    let mut start = Vec::new();
    File::open(path)?.take(64 * 1024).read_to_end(&mut start)?;
    Ok(root_element(&decode(&start)))
}

fn decode(bytes: &[u8]) -> String {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| unit(*pair))
            .collect();
        String::from_utf16_lossy(&units)
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => utf16(rest, u16::from_be_bytes),
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => String::from_utf8_lossy(bytes).into_owned(),
    }
}

/// Where a `<!DOCTYPE ...>` ends: at the first `>` that is outside its quoted values, its
/// comments and its internal subset in `[...]`.
fn doctype_end(text: &str) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut in_subset = false;
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            quote @ (b'"' | b'\'') => at += 1 + text[at + 1..].find(char::from(quote))?,
            b'<' if text[at..].starts_with("<!--") => at += text[at..].find("-->")? + 2,
            b'<' if text[at..].starts_with("<?") => at += text[at..].find("?>")? + 1,
            b'[' => in_subset = true,
            b']' => in_subset = false,
            b'>' if !in_subset => return Some(at + 1),
            _ => {}
        }
        at += 1;
    }
    None
}

fn root_element(text: &str) -> Option<String> {
    let mut rest = text.trim_start();
    loop {
        let skipped = if rest.starts_with("<?") {
            rest.find("?>").map(|end| end + 2)
        } else if rest.starts_with("<!--") {
            rest.find("-->").map(|end| end + 3)
        } else if rest.starts_with("<!") {
            doctype_end(rest)
        } else {
            break;
        };
        rest = rest[skipped?..].trim_start();
    }
    let name: String = rest
        .strip_prefix('<')?
        .chars()
        .take_while(|c| !c.is_whitespace() && !matches!(c, '>' | '/'))
        .collect();
    (!name.is_empty()).then_some(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CRASH_REPORT: &str = "Incident Identifier: 84053325\nProcess: MyApp [8227]\n\n\
        Thread 0 Crashed:\n0   MyApp   0x000000010d4d0d7f 0x10d4cf000 + 7551\n\n\
        Thread 1:\n0   libsystem_kernel.dylib   0x00007fff 0x7fff + 1\n\n\
        Binary Images:\n       0x10d4cf000 -        0x10d4d2fff +MyApp x86_64  <uuid> /MyApp\n";

    #[test]
    fn an_apple_crash_report_has_threads_and_binary_images() {
        let is_report = |bytes: &[u8]| is_apple_crash_report(bytes).unwrap();
        assert!(is_report(CRASH_REPORT.as_bytes()));
        assert!(is_report(CRASH_REPORT.replace('\n', "\r\n").as_bytes()));
        assert!(is_report(
            b"Thread 0 Crashed:: Dispatch queue: com.apple.main-thread\n\
              Thread 1:: com.apple.NSEventThread\n\nBinary Images:\n"
        ));
        for wrong in [
            "Error: boom\n    at main (app.js:1:1)\n",
            "Thread 0 Crashed:\n0   MyApp   0x1 0x1 + 1\n",
            "Binary Images:\n0x1 - 0x2 MyApp\n",
            "Thread safety matters:\nBinary Images:\n",
            "Thread 12 was running\nBinary Images:\n",
        ] {
            assert!(!is_report(wrong.as_bytes()), "{wrong}");
        }
        let mut binary = b"plcrash\x01\xff\xfe\n".to_vec();
        binary.extend_from_slice(CRASH_REPORT.as_bytes());
        assert!(!is_report(&binary));
    }

    #[test]
    fn the_root_element_is_read_past_the_declaration_and_comments() {
        for (text, root) in [
            ("<report>\n <process>", Some("report")),
            (
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<FGenericCrashContext>",
                Some("FGenericCrashContext"),
            ),
            (
                "<?xml version=\"1.0\"?><!-- made by hand --><!DOCTYPE report><report id=\"1\">",
                Some("report"),
            ),
            (
                "<!DOCTYPE report [\n  <!ELEMENT report ANY>\n]>\n<report>",
                Some("report"),
            ),
            (
                "<!DOCTYPE report [<!ENTITY message \"unexpected ]>\">]><report><process/></report>",
                Some("report"),
            ),
            (
                "<!DOCTYPE report [<!-- it's > here --><?note ]> ?><!ENTITY a 'b>'>]>\n<report>",
                Some("report"),
            ),
            (
                "<!DOCTYPE report SYSTEM \"report>.dtd\"><report>",
                Some("report"),
            ),
            ("<!DOCTYPE report [ <!ELEMENT report ANY>", None),
            ("<!DOCTYPE report [<!ENTITY a \"]><report>", None),
            ("<report/>", Some("report")),
            ("Error: boom", None),
            ("<?xml version=\"1.0\"", None),
            ("", None),
        ] {
            assert_eq!(root_element(text).as_deref(), root, "{text}");
        }
    }

    #[test]
    fn xml_is_read_as_utf8_or_utf16() {
        let text = "<?xml version=\"1.0\"?>\n<FGenericCrashContext>";
        let utf16 = |unit: fn(u16) -> [u8; 2], bom: [u8; 2]| {
            let mut bytes = bom.to_vec();
            bytes.extend(text.encode_utf16().flat_map(unit));
            bytes
        };
        let mut with_bom = vec![0xef, 0xbb, 0xbf];
        with_bom.extend_from_slice(text.as_bytes());
        for bytes in [
            text.as_bytes().to_vec(),
            with_bom,
            utf16(u16::to_le_bytes, [0xff, 0xfe]),
            utf16(u16::to_be_bytes, [0xfe, 0xff]),
        ] {
            assert_eq!(
                root_element(&decode(&bytes)).as_deref(),
                Some("FGenericCrashContext")
            );
        }
    }

    #[test]
    fn the_crash_file_is_stored_under_the_name_its_type_needs() {
        for (kind, name, stored) in [
            (CrashFileType::Windows, "crash.dmp", "crash.dmp"),
            (CrashFileType::Windows, "CRASH.DMP", "CRASH.DMP"),
            (CrashFileType::Windows, "app.mdmp", "app.mdmp.dmp"),
            (CrashFileType::Windows, "app.netdmp", "app.netdmp.dmp"),
            (CrashFileType::DotNet, "app.netdmp", "app.netdmp"),
            (CrashFileType::DotNet, "app.net64dmp", "app.net64dmp"),
            (CrashFileType::DotNet, "minidump", "minidump.dmp"),
            (CrashFileType::Electron, "a1b2.dmp", "a1b2.dmp"),
            (CrashFileType::Unity, "crash.dmp", "crash.dmp"),
            (CrashFileType::Unreal, "UEMinidump.dmp", "UEMinidump.dmp"),
            (
                CrashFileType::UnrealLinux,
                "context.xml",
                "CrashContext.runtime-xml",
            ),
            (CrashFileType::MacOs, "MyApp.crash", "MyApp.crash.crashlog"),
            (CrashFileType::Ios, "crash.crashlog", "crash.crashlog"),
            (CrashFileType::Java, "stack.jdmp", "stack.jdmp"),
            (CrashFileType::Java, "stack.xml", "stack.xml.jdmp"),
            (CrashFileType::Xml, "report.xml", "bsCrashReport.xml"),
        ] {
            assert_eq!(stored_name(kind, name), stored, "{kind:?} {name}");
            assert!(is_reserved_name(kind, stored), "{kind:?} {stored}");
        }
    }

    #[test]
    fn other_files_of_a_report_keep_their_names() {
        for (kind, name) in [
            (CrashFileType::Windows, "app.log"),
            (CrashFileType::Unreal, "CrashContext.runtime-xml"),
            (CrashFileType::Unreal, "MyGame.log"),
            (CrashFileType::UnrealLinux, "Diagnostics.txt"),
            (CrashFileType::UnrealLinux, "MyGame.log"),
            (CrashFileType::Unity, "Player.log"),
            (CrashFileType::MacOs, "app.log"),
            (CrashFileType::MacOs, "other.dmp"),
            (CrashFileType::UnrealLinux, "other.netdmp"),
            (CrashFileType::Java, "user.xml"),
            (CrashFileType::Xml, "notes.xml"),
        ] {
            assert!(!is_reserved_name(kind, name), "{kind:?} {name}");
        }
        for (kind, name) in [
            (CrashFileType::Xml, "bsCrashReport-2.xml"),
            (CrashFileType::UnrealLinux, "crashcontext.runtime-xml"),
            (CrashFileType::Windows, "other.netdmp"),
            (CrashFileType::Unreal, "other.net64dmp"),
            (CrashFileType::Electron, "OTHER.DMP"),
        ] {
            assert!(is_reserved_name(kind, name), "{kind:?} {name}");
        }
    }
}
