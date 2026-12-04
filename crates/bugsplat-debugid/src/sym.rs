//! Breakpad `.sym` ids and module names as `symbol-upload`'s `getSymFileInfo` produces them.

use crate::data::{Data, bytes_up_to};

/// A `MODULE` line is a few hundred bytes at most; a file with no newline this far in is
/// not a `.sym` file, and reading on would pull the whole file in.
const MAX_FIRST_LINE: u64 = 64 * 1024;

pub(crate) struct Module {
    pub id: String,
    pub name: String,
    pub os: Option<String>,
    pub arch: Option<String>,
}

pub(crate) fn read(data: &Data) -> Option<Module> {
    let line = first_line(data);
    let (id, name) = parse_first_line(&line)?;
    // MODULE <os> <arch> <id> <name>, maybe after a byte order mark
    let mut fields = line.trim_start_matches('\u{feff}').split_whitespace();
    let (os, arch) = if fields.next() == Some("MODULE") {
        (fields.next(), fields.next())
    } else {
        (None, None)
    };
    Some(Module {
        id: id.to_string(),
        name: normalize_sym_module_name(name),
        os: os.map(str::to_string),
        arch: arch.map(str::to_string),
    })
}

fn first_line(data: &Data) -> String {
    let mut line = Vec::new();
    while (line.len() as u64) < MAX_FIRST_LINE {
        let chunk = bytes_up_to(data, line.len() as u64, 4096);
        if chunk.is_empty() {
            break;
        }
        if let Some(newline) = chunk.iter().position(|b| *b == b'\n') {
            line.extend_from_slice(&chunk[..newline]);
            break;
        }
        line.extend_from_slice(chunk);
    }
    String::from_utf8_lossy(&line).into_owned()
}

/// The first match of symbol-upload's `/([0-9a-fA-F]{33,34})\s+(.*)$/gm` in `line`: a run of
/// 33 or 34 hex digits that ends at whitespace, then the rest of the line. The id keeps its
/// case.
fn parse_first_line(line: &str) -> Option<(&str, &str)> {
    for (start, _) in line.char_indices() {
        let rest = &line[start..];
        let hex_digits = rest
            .bytes()
            .take(34)
            .take_while(u8::is_ascii_hexdigit)
            .count();
        if hex_digits < 33 {
            continue;
        }
        let (id, after) = rest.split_at(hex_digits);
        if !after.starts_with(is_js_whitespace) {
            continue;
        }
        let name = after.trim_start_matches(is_js_whitespace);
        let end = name.find(is_js_line_terminator).unwrap_or(name.len());
        return Some((id, &name[..end]));
    }
    None
}

fn is_js_whitespace(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

fn is_js_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// The module name BugSplat stores a `.sym` file under, given the name on its `MODULE` line.
///
/// Stack walkers look a module's symbols up as `<debug file>/<debug id>/<debug file>.sym`
/// (Breakpad's `SimpleSymbolSupplier`, rust-minidump's `breakpad_sym_lookup`), and dump_syms
/// writes that debug file on the `MODULE` line: the PDB on Windows, otherwise the binary's
/// `DT_SONAME`, dylib install name or file name. So the name is kept as it is (`addon.node`,
/// `libfoo.so.1`, `my_app.pdb`), except for lines that name a separate debug file instead of
/// the binary: a trailing `.debug` is dropped (`libfoo.so.2.debug`), and so is a trailing `.dSYM`
/// with the `.app` or `.framework` before it (node-dump-syms writes `App.app.dSYM` for `App`).
pub fn normalize_sym_module_name(name: &str) -> String {
    // Stack walkers use the last component of a path-bearing debug file (`C:\build\app.pdb`), as
    // rust-minidump's `leafname` does. A drive letter counts as a separator.
    let mut name = name.rsplit(['/', '\\', ':']).next().unwrap_or(name);
    let mut bundle = false;
    loop {
        if let Some(stem) = strip_suffix_ignore_case(name, ".debug") {
            name = stem;
        } else if let Some(stem) = strip_suffix_ignore_case(name, ".dsym") {
            name = stem;
            bundle = true;
        } else {
            break;
        }
    }
    if bundle {
        for extension in [".app", ".framework"] {
            if let Some(stem) = strip_suffix_ignore_case(name, extension) {
                name = stem;
                break;
            }
        }
    }
    // The name becomes a folder in --local-path and on the symbol server; it must not climb out.
    if name == "." || name == ".." {
        return String::new();
    }
    name.to_string()
}

/// The name of the `.sym` file stack walkers look for under `<module>/<debug id>/`, given the
/// module name as `normalize_sym_module_name` returns it: a trailing `.pdb` is replaced by
/// `.sym` (`my_app.pdb` → `my_app.sym`), and any other name gets `.sym` appended
/// (`addon.node` → `addon.node.sym`).
pub fn sym_file_name_for_module(module_name: &str) -> String {
    match strip_suffix_ignore_case(module_name, ".pdb").filter(|stem| !stem.is_empty()) {
        Some(stem) => format!("{stem}.sym"),
        None => format!("{module_name}.sym"),
    }
}

fn strip_suffix_ignore_case<'a>(name: &'a str, suffix: &str) -> Option<&'a str> {
    let cut = name.len().checked_sub(suffix.len())?;
    (name.is_char_boundary(cut) && name[cut..].eq_ignore_ascii_case(suffix)).then(|| &name[..cut])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_module_names() {
        for (name, expected) in [
            // Kept as dump_syms writes them: the name the minidump gives the module.
            ("addon.node", "addon.node"),
            ("hello.elf", "hello.elf"),
            ("crasher.exe", "crasher.exe"),
            ("liba.so", "liba.so"),
            ("liba.so.0", "liba.so.0"),
            ("libc++_shared.so", "libc++_shared.so"),
            ("my.sound.dll", "my.sound.dll"),
            ("windows.pdb", "windows.pdb"),
            ("WINDOWS.PDB", "WINDOWS.PDB"),
            ("Electron Helper (GPU)", "Electron Helper (GPU)"),
            ("Electron Framework", "Electron Framework"),
            // Separate debug files are named after the binary.
            ("liba.dylib.dSYM", "liba.dylib"),
            ("Electron.app.dSYM", "Electron"),
            ("Foo.framework.dSYM", "Foo"),
            ("linux.so.2.debug", "linux.so.2"),
            ("linux.debug", "linux"),
            ("x.Debug", "x"),
            ("a.app.DSYM.debug", "a"),
            ("", ""),
            ("é.dSYM", "é"),
            ("C:\\build\\app.pdb", "app.pdb"),
            ("/home/ci/out/libfoo.so.1", "libfoo.so.1"),
            ("C:app.pdb", "app.pdb"),
            ("..", ""),
            (".", ""),
            ("../..", ""),
        ] {
            assert_eq!(normalize_sym_module_name(name), expected, "{name}");
        }
    }

    #[test]
    fn names_sym_files_after_their_module() {
        for (module, expected) in [
            ("addon.node", "addon.node.sym"),
            ("libfoo.so.1", "libfoo.so.1.sym"),
            ("Electron Framework", "Electron Framework.sym"),
            ("my_app.pdb", "my_app.sym"),
            ("BugSplat.PDB", "BugSplat.sym"),
            ("electron.exe.pdb", "electron.exe.sym"),
            (".pdb", ".pdb.sym"),
        ] {
            assert_eq!(sym_file_name_for_module(module), expected, "{module}");
        }
    }

    #[test]
    fn parses_33_and_34_digit_ids() {
        assert_eq!(
            parse_first_line(
                "MODULE Linux arm64 83AE77A7796BDF7DCE8CE3564B3B5D650 libc++_shared.so"
            ),
            Some(("83AE77A7796BDF7DCE8CE3564B3B5D650", "libc++_shared.so"))
        );
        assert_eq!(
            parse_first_line("MODULE windows x86 9DD7CE5C705C45B09BEE297B84B5B9881c windows.pdb\r"),
            Some(("9DD7CE5C705C45B09BEE297B84B5B9881c", "windows.pdb"))
        );
    }

    #[test]
    fn keeps_spaces_in_the_module_name() {
        assert_eq!(
            parse_first_line(
                "MODULE mac arm64 4C4C445055553144A10453F91A3BB4950 Electron Helper (GPU)"
            ),
            Some(("4C4C445055553144A10453F91A3BB4950", "Electron Helper (GPU)"))
        );
    }

    #[test]
    fn the_name_starts_after_the_whitespace_and_runs_to_the_line_end() {
        assert_eq!(
            parse_first_line(
                "MODULE Linux x86_64 83AE77A7796BDF7DCE8CE3564B3B5D650 \t  two  words "
            ),
            Some(("83AE77A7796BDF7DCE8CE3564B3B5D650", "two  words "))
        );
    }

    #[test]
    fn matches_what_the_regex_matches() {
        assert_eq!(parse_first_line("MODULE Linux arm64 0 a"), None);
        assert_eq!(
            parse_first_line("MODULE Linux arm64 83AE77A7796BDF7DCE8CE3564B3B5D65 a"),
            None
        );
        assert_eq!(
            parse_first_line("MODULE Linux arm64 83AE77A7796BDF7DCE8CE3564B3B5D650"),
            None
        );
        // A longer run of digits matches at its last 34, as the unanchored regex does.
        assert_eq!(
            parse_first_line("MODULE Linux arm64 FFFF83AE77A7796BDF7DCE8CE3564B3B5D6500 a"),
            Some(("83AE77A7796BDF7DCE8CE3564B3B5D6500", "a"))
        );
    }
}
