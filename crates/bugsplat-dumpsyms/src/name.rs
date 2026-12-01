//! `.sym` file names. Stack walkers look a module's symbols up as
//! `<debug file>/<debug id>/<leaf>`, where the leaf is the debug file with a trailing `.pdb`
//! replaced by `.sym`, or with `.sym` appended to any other name: Breakpad's
//! `SimpleSymbolSupplier` and rust-minidump's `breakpad_sym_lookup`, which BugSplat's
//! processor runs. The debug file is the name on the `.sym` file's `MODULE` line.

use bugsplat_debugid::normalize_sym_module_name;

/// The name of the `.sym` file generated from `input_file_name`, whose `MODULE` line names
/// `module_name`. The input's name is only used when the line names no module.
pub fn sym_file_name(input_file_name: &str, module_name: &str) -> String {
    let module = normalize_sym_module_name(leaf(module_name));
    let name = if module.is_empty() {
        normalize_sym_module_name(leaf(input_file_name))
    } else {
        module
    };
    match strip_suffix_ignore_case(&name, ".pdb").filter(|stem| !stem.is_empty()) {
        Some(stem) => format!("{stem}.sym"),
        None => format!("{name}.sym"),
    }
}

/// The last component of a path. A drive letter counts as a separator: on Windows `C:app.sym`
/// would be written outside the output folder.
fn leaf(name: &str) -> &str {
    name.rsplit(['/', '\\', ':']).next().unwrap_or(name)
}

fn strip_suffix_ignore_case<'a>(name: &'a str, suffix: &str) -> Option<&'a str> {
    let cut = name.len().checked_sub(suffix.len())?;
    (name.is_char_boundary(cut) && name[cut..].eq_ignore_ascii_case(suffix)).then(|| &name[..cut])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_a_file_after_its_module() {
        for (input, module, expected) in [
            // The name dump_syms writes, with `.sym` appended.
            ("addon.node", "addon.node", "addon.node.sym"),
            ("hello.elf", "hello.elf", "hello.elf.sym"),
            ("liba.so", "liba.so", "liba.so.sym"),
            ("libfoo.so.1.2.3", "libfoo.so.1", "libfoo.so.1.sym"),
            (
                "Electron Framework",
                "Electron Framework",
                "Electron Framework.sym",
            ),
            ("bugsplat", "bugsplat", "bugsplat.sym"),
            // A PDB names the file, without `.pdb`, and can differ from the binary's name.
            ("addon.node", "addon.pdb", "addon.sym"),
            ("my-app.exe", "my_app.pdb", "my_app.sym"),
            ("bssndrpt.exe", "BsSndRpt.pdb", "BsSndRpt.sym"),
            ("bugsplat.dll", "BugSplat.PDB", "BugSplat.sym"),
            ("electron.exe", "electron.exe.pdb", "electron.exe.sym"),
            ("app.exe", "C:\\build\\app.pdb", "app.sym"),
            ("app.exe", "C:app.pdb", "app.sym"),
            // A Windows binary without a PDB keeps its own name.
            ("crasher.exe", "crasher.exe", "crasher.exe.sym"),
            // Lines that name a separate debug file get the binary's name.
            ("App.app.dSYM", "App.app.dSYM", "App.sym"),
            ("liba.dylib.dSYM", "liba.dylib.dSYM", "liba.dylib.sym"),
            ("linux.so.2.debug", "linux.so.2.debug", "linux.so.2.sym"),
            // No module on the line: the input's name, by the same rules.
            ("liba.so.0", "", "liba.so.0.sym"),
            ("windows.pdb", "", "windows.sym"),
            ("Electron.app.dSYM", "", "Electron.sym"),
        ] {
            assert_eq!(sym_file_name(input, module), expected, "{input} / {module}");
        }
    }

    #[test]
    fn a_bare_pdb_extension_is_not_stripped_to_nothing() {
        assert_eq!(sym_file_name("x", ".pdb"), ".pdb.sym");
    }
}
