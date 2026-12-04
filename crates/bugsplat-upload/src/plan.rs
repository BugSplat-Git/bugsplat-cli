use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use bugsplat_debugid::{DebugInfo, ObjectKind, Slice, sym_file_name_for_module};
use serde::Serialize;

use crate::find::has_extension;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Route {
    /// Gzipped and stored by debug id through `/symsrv`.
    SymbolServer,
    /// Zipped and stored with the application version through `/api/v2/versions`.
    Versions,
    Skip,
}

/// One upload: a file, or one architecture of a fat Mach-O file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolFile {
    pub path: PathBuf,
    /// The file name BugSplat stores (`symFileName`).
    pub name: String,
    pub module_name: String,
    /// Empty when the file has none.
    pub debug_id: String,
    pub arch: Option<String>,
    pub slice: Option<Slice>,
    /// Bytes before compression.
    pub size: u64,
    pub route: Route,
    pub skip_reason: Option<String>,
}

/// Decides how each path is uploaded. `reader` is `bugsplat_debugid::read`, or a fake in tests.
///
/// A file with a debug id goes to the symbol server, one upload per architecture. So does a
/// WebAssembly name map or source map, under the build id of the `.wasm` beside it. Without an
/// id, source maps, `.sym` files, Unity `LineNumberMappings*.json`, WebAssembly name maps and
/// `.zip` files go through the versions endpoint, and anything else is skipped.
pub fn plan<R>(paths: &[PathBuf], reader: R) -> Vec<SymbolFile>
where
    R: Fn(&Path) -> bugsplat_debugid::Result<Vec<DebugInfo>>,
{
    let mut files = Vec::new();
    let mut seen = HashSet::new();

    for path in paths {
        let is_zip = crate::compress::is_zip(path);
        let (infos, read_error) = if is_zip {
            (Vec::new(), None)
        } else {
            match reader(path) {
                Ok(infos) => (infos, None),
                Err(bugsplat_debugid::Error::Unsupported(_)) => (Vec::new(), None),
                Err(error) => (Vec::new(), Some(error.to_string())),
            }
        };

        if infos.iter().any(|info| !info.debug_id.is_empty()) {
            for info in infos {
                // A glob like `**/*` matches a dSYM bundle and the DWARF file inside it.
                let key = (
                    info.path.clone(),
                    info.slice.map(|slice| slice.offset),
                    info.debug_id.clone(),
                );
                if seen.insert(key) {
                    files.push(with_debug_info(info));
                }
            }
            continue;
        }

        if !seen.insert((path.clone(), None, String::new())) {
            continue;
        }
        let file_name = file_name(path);
        let legacy = path.is_file()
            && (is_zip
                || has_extension(path, "map")
                || has_extension(path, "sym")
                || is_unity_line_number_mappings(&file_name)
                || is_wasm_name_map(&file_name));
        if legacy
            && !is_zip
            && let Some(module) = wasm_module(path, &file_name, &reader)
        {
            files.push(SymbolFile {
                path: path.clone(),
                name: file_name,
                module_name: module.module_name,
                debug_id: module.debug_id,
                arch: None,
                slice: None,
                size: file_size(path),
                route: Route::SymbolServer,
                skip_reason: None,
            });
            continue;
        }
        let module_name = infos
            .first()
            .map(|info| info.module_name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| file_name.clone());
        files.push(SymbolFile {
            path: path.clone(),
            name: if legacy && !is_zip {
                format!("{file_name}.zip")
            } else {
                file_name
            },
            module_name,
            debug_id: String::new(),
            arch: None,
            slice: None,
            size: file_size(path),
            route: if legacy { Route::Versions } else { Route::Skip },
            skip_reason: (!legacy)
                .then(|| read_error.unwrap_or_else(|| "it has no debug id".to_string())),
        });
    }

    one_per_destination(files)
}

/// Files that are stored under the same module, debug id and name would overwrite each other on
/// the symbol server or in a local copy: a `.sym` file is named after its module, so `full.sym`
/// and `public.sym` dumped from one binary land on the same name. Keep the larger, which has the
/// most symbols, as `symbols dump` does for the `.sym` files it generates.
fn one_per_destination(files: Vec<SymbolFile>) -> Vec<SymbolFile> {
    let mut kept: Vec<SymbolFile> = Vec::new();
    let mut positions: HashMap<(String, String, String), usize> = HashMap::new();
    for file in files {
        if file.route != Route::SymbolServer {
            kept.push(file);
            continue;
        }
        let key = (
            file.debug_id.to_lowercase(),
            file.module_name.clone(),
            file.name.clone(),
        );
        match positions.entry(key) {
            Entry::Occupied(position) => {
                let other = &mut kept[*position.get()];
                if file.size > other.size {
                    *other = file;
                }
            }
            Entry::Vacant(position) => {
                position.insert(kept.len());
                kept.push(file);
            }
        }
    }
    kept
}

fn with_debug_info(info: DebugInfo) -> SymbolFile {
    let has_id = !info.debug_id.is_empty();
    // Stack walkers look a .sym file up by its module's name, not by what the file is called:
    // a dump_syms output named addon.sym is stored as addon.node.sym for module addon.node.
    let name = if info.kind == ObjectKind::BreakpadSym && !info.module_name.is_empty() {
        sym_file_name_for_module(&info.module_name)
    } else {
        file_name(&info.path)
    };
    SymbolFile {
        name,
        size: info
            .slice
            .map_or_else(|| file_size(&info.path), |slice| slice.size),
        route: if has_id {
            Route::SymbolServer
        } else {
            Route::Skip
        },
        skip_reason: (!has_id).then(|| "it has no debug id".to_string()),
        path: info.path,
        module_name: info.module_name,
        debug_id: info.debug_id,
        arch: info.arch,
        slice: info.slice,
    }
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path)
        .ok()
        .filter(|metadata| metadata.is_file())
        .map_or(0, |metadata| metadata.len())
}

/// `LineNumberMappings.json` or `LineNumberMappings-<word>.json`, as Unity IL2CPP writes them.
fn is_unity_line_number_mappings(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    let Some(middle) = lower
        .strip_prefix("linenumbermappings")
        .and_then(|rest| rest.strip_suffix(".json"))
    else {
        return false;
    };
    match middle.strip_prefix('-') {
        Some(word) => {
            !word.is_empty() && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        }
        None => middle.is_empty(),
    }
}

const WASM_NAME_MAP_SUFFIXES: [&str; 3] = [".symbols.json", ".js.symbols", ".symbols"];
const WASM_SOURCE_MAP_SUFFIX: &str = ".wasm.map";
const UNITY_WEBGL_LINE_NUMBER_MAPPINGS: &str = "LineNumberMappings-webgl.json";

/// A WebAssembly function-index name map: `<name>.symbols.json` as Unity WebGL writes it, or
/// `<name>.js.symbols` or `<name>.symbols` from Emscripten's `--emit-symbol-map`. BugSplat pairs
/// it with a `.wasm` by `<name>`, so it is stored under the name it has.
fn is_wasm_name_map(file_name: &str) -> bool {
    WASM_NAME_MAP_SUFFIXES
        .iter()
        .any(|suffix| strip_suffix_ignore_case(file_name, suffix).is_some())
}

/// `file_name` without `suffix`, when it ends with it in any case and has more before it.
fn strip_suffix_ignore_case<'a>(file_name: &'a str, suffix: &str) -> Option<&'a str> {
    let cut = file_name.len().checked_sub(suffix.len())?;
    (cut > 0 && file_name.is_char_boundary(cut) && file_name[cut..].eq_ignore_ascii_case(suffix))
        .then(|| &file_name[..cut])
}

/// The module whose build id a WebAssembly symbol file is stored under: the `<name>.wasm`
/// beside `<name>.symbols.json`, `<name>.js.symbols`, `<name>.symbols` or `<name>.wasm.map`,
/// or the only `.wasm` beside Unity's `LineNumberMappings-webgl.json`. `None` when there is
/// no such file or it has no build id; a build id is what tells two builds of one version
/// apart, so without it the file is stored with the version.
fn wasm_module<R>(path: &Path, file_name: &str, reader: &R) -> Option<DebugInfo>
where
    R: Fn(&Path) -> bugsplat_debugid::Result<Vec<DebugInfo>>,
{
    let wasm = if file_name.eq_ignore_ascii_case(UNITY_WEBGL_LINE_NUMBER_MAPPINGS) {
        only_wasm_beside(path)?
    } else {
        let base = WASM_NAME_MAP_SUFFIXES
            .iter()
            .chain([&WASM_SOURCE_MAP_SUFFIX])
            .find_map(|suffix| strip_suffix_ignore_case(file_name, suffix))?;
        path.with_file_name(format!("{base}.wasm"))
    };
    if !wasm.is_file() {
        return None;
    }
    reader(&wasm)
        .ok()?
        .into_iter()
        .find(|info| info.kind == ObjectKind::Wasm && !info.debug_id.is_empty())
}

fn only_wasm_beside(path: &Path) -> Option<PathBuf> {
    let mut modules = std::fs::read_dir(path.parent()?)
        .ok()?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|sibling| has_extension(sibling, "wasm") && sibling.is_file());
    let only = modules.next()?;
    modules.next().is_none().then_some(only)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use bugsplat_debugid::{Error, ObjectKind};

    use super::*;

    fn unsupported(path: &Path) -> bugsplat_debugid::Result<Vec<DebugInfo>> {
        Err(Error::Unsupported(path.to_path_buf()))
    }

    fn info(path: &Path, module_name: &str, debug_id: &str) -> DebugInfo {
        DebugInfo {
            path: path.to_path_buf(),
            module_name: module_name.to_string(),
            debug_id: debug_id.to_string(),
            kind: ObjectKind::Pdb,
            os: None,
            arch: None,
            slice: None,
        }
    }

    fn write(dir: &Path, name: &str, contents: &[u8]) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, contents).unwrap();
        path
    }

    #[test]
    fn a_file_with_a_debug_id_goes_to_the_symbol_server() {
        let dir = tempfile::tempdir().unwrap();
        let pdb = write(dir.path(), "app.pdb", b"12345");
        let files = plan(std::slice::from_ref(&pdb), |path| {
            Ok(vec![info(path, "app.pdb", "ABC1")])
        });
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].route, Route::SymbolServer);
        assert_eq!(files[0].name, "app.pdb");
        assert_eq!(files[0].module_name, "app.pdb");
        assert_eq!(files[0].debug_id, "ABC1");
        assert_eq!(files[0].size, 5);
    }

    #[test]
    fn a_sym_file_is_stored_under_the_name_its_module_calls_for() {
        let dir = tempfile::tempdir().unwrap();
        let paths = [
            write(dir.path(), "addon.sym", b"MODULE"),
            write(dir.path(), "BsSndRpt.sym", b"MODULE"),
            write(dir.path(), "renamed.sym", b"MODULE"),
        ];
        let files = plan(&paths, |path| {
            let module = match file_name(path).as_str() {
                "addon.sym" => "addon.node",
                "BsSndRpt.sym" => "BsSndRpt.pdb",
                _ => "libfoo.so.1",
            };
            Ok(vec![DebugInfo {
                kind: ObjectKind::BreakpadSym,
                ..info(path, module, "ABC1")
            }])
        });
        let names: Vec<_> = files
            .iter()
            .map(|file| (file.module_name.as_str(), file.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [
                ("addon.node", "addon.node.sym"),
                ("BsSndRpt.pdb", "BsSndRpt.sym"),
                ("libfoo.so.1", "libfoo.so.1.sym"),
            ]
        );
    }

    #[test]
    fn sym_files_that_land_on_one_name_are_uploaded_once_keeping_the_larger() {
        let dir = tempfile::tempdir().unwrap();
        let paths = [
            write(dir.path(), "public.sym", b"MODULE"),
            write(dir.path(), "full.sym", b"MODULE with every FUNC record"),
            write(dir.path(), "other.sym", b"MODULE"),
        ];
        let files = plan(&paths, |path| {
            let debug_id = if file_name(path) == "other.sym" {
                "DEF2"
            } else {
                "ABC1"
            };
            Ok(vec![DebugInfo {
                kind: ObjectKind::BreakpadSym,
                ..info(path, "addon.node", debug_id)
            }])
        });
        let kept: Vec<_> = files
            .iter()
            .map(|file| {
                (
                    file_name(&file.path),
                    file.name.as_str(),
                    file.debug_id.as_str(),
                )
            })
            .collect();
        assert_eq!(
            kept,
            [
                ("full.sym".to_string(), "addon.node.sym", "ABC1"),
                ("other.sym".to_string(), "addon.node.sym", "DEF2"),
            ]
        );
    }

    #[test]
    fn files_the_reader_rejects_use_the_versions_endpoint_when_they_are_a_legacy_kind() {
        let dir = tempfile::tempdir().unwrap();
        let paths = [
            write(dir.path(), "main.js.map", b"{}"),
            write(dir.path(), "UnrealGame.sym", b"MODULE"),
            write(dir.path(), "LineNumberMappings.json", b"{}"),
            write(dir.path(), "LineNumberMappings-arm64.json", b"{}"),
            write(dir.path(), "game.wasm.map", b"{}"),
            write(dir.path(), "game.symbols.json", b"{}"),
            write(dir.path(), "game.js.symbols", b"0:main"),
            write(dir.path(), "Game.SYMBOLS", b"0:main"),
            write(dir.path(), "symbols.zip", b"PK"),
        ];
        let files = plan(&paths, unsupported);
        let summary: Vec<_> = files
            .iter()
            .map(|file| (file.name.as_str(), file.route))
            .collect();
        assert_eq!(
            summary,
            [
                ("main.js.map.zip", Route::Versions),
                ("UnrealGame.sym.zip", Route::Versions),
                ("LineNumberMappings.json.zip", Route::Versions),
                ("LineNumberMappings-arm64.json.zip", Route::Versions),
                ("game.wasm.map.zip", Route::Versions),
                ("game.symbols.json.zip", Route::Versions),
                ("game.js.symbols.zip", Route::Versions),
                ("Game.SYMBOLS.zip", Route::Versions),
                ("symbols.zip", Route::Versions),
            ]
        );
        assert_eq!(files[0].module_name, "main.js.map");
        assert!(files.iter().all(|file| file.debug_id.is_empty()));
    }

    /// Reads `game.wasm` and `other.wasm` as modules with a build id, and `stripped.wasm` as
    /// one without.
    fn wasm_reader(path: &Path) -> bugsplat_debugid::Result<Vec<DebugInfo>> {
        let name = file_name(path);
        let id = match name.as_str() {
            "game.wasm" => "fc3655e8487467cf9276ac390a4f4af26d6e3732",
            "other.wasm" => "00112233445566778899aabbccddeeff00112233",
            "stripped.wasm" => "",
            _ => return unsupported(path),
        };
        Ok(vec![DebugInfo {
            kind: ObjectKind::Wasm,
            ..info(path, &name, id)
        }])
    }

    fn routes(files: &[SymbolFile]) -> Vec<(&str, Route, &str, &str)> {
        files
            .iter()
            .map(|file| {
                (
                    file.name.as_str(),
                    file.route,
                    file.module_name.as_str(),
                    file.debug_id.as_str(),
                )
            })
            .collect()
    }

    #[test]
    fn wasm_symbol_files_are_stored_under_the_build_id_of_the_wasm_beside_them() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "game.wasm", b"\0asm");
        fs::create_dir(dir.path().join("archived.wasm")).unwrap();
        let paths = [
            write(dir.path(), "game.symbols.json", b"{}"),
            write(dir.path(), "game.js.symbols", b"0:main"),
            write(dir.path(), "game.symbols", b"0:main"),
            write(dir.path(), "game.wasm.map", b"{}"),
            write(dir.path(), "LineNumberMappings-webgl.json", b"{}"),
        ];
        let files = plan(&paths, wasm_reader);
        let id = "fc3655e8487467cf9276ac390a4f4af26d6e3732";
        assert_eq!(
            routes(&files),
            [
                ("game.symbols.json", Route::SymbolServer, "game.wasm", id),
                ("game.js.symbols", Route::SymbolServer, "game.wasm", id),
                ("game.symbols", Route::SymbolServer, "game.wasm", id),
                ("game.wasm.map", Route::SymbolServer, "game.wasm", id),
                (
                    "LineNumberMappings-webgl.json",
                    Route::SymbolServer,
                    "game.wasm",
                    id
                ),
            ]
        );
        assert!(files.iter().all(|file| file.skip_reason.is_none()));
        assert_eq!(files[0].size, 2);
    }

    #[test]
    fn a_wasm_selected_with_its_symbol_files_is_uploaded_too() {
        let dir = tempfile::tempdir().unwrap();
        let paths = [
            write(dir.path(), "game.wasm", b"\0asm"),
            write(dir.path(), "game.symbols.json", b"{}"),
        ];
        let files = plan(&paths, wasm_reader);
        let id = "fc3655e8487467cf9276ac390a4f4af26d6e3732";
        assert_eq!(
            routes(&files),
            [
                ("game.wasm", Route::SymbolServer, "game.wasm", id),
                ("game.symbols.json", Route::SymbolServer, "game.wasm", id),
            ]
        );
    }

    #[test]
    fn wasm_symbol_files_without_a_build_id_to_go_by_are_stored_with_the_version() {
        let dir = tempfile::tempdir().unwrap();
        let no_id = dir.path().join("no-id");
        let no_wasm = dir.path().join("no-wasm");
        let two_wasms = dir.path().join("two-wasms");
        for folder in [&no_id, &no_wasm, &two_wasms] {
            fs::create_dir_all(folder).unwrap();
        }
        write(&no_id, "stripped.wasm", b"\0asm");
        write(&no_wasm, "other.wasm", b"\0asm");
        write(&two_wasms, "game.wasm", b"\0asm");
        write(&two_wasms, "other.wasm", b"\0asm");
        let paths = [
            write(&no_id, "stripped.symbols.json", b"{}"),
            write(&no_id, "LineNumberMappings-webgl.json", b"{}"),
            write(&no_wasm, "game.wasm.map", b"{}"),
            write(&two_wasms, "LineNumberMappings-webgl.json", b"{}"),
            write(&two_wasms, "LineNumberMappings.json", b"{}"),
        ];
        let files = plan(&paths, wasm_reader);
        assert_eq!(
            routes(&files),
            [
                (
                    "stripped.symbols.json.zip",
                    Route::Versions,
                    "stripped.symbols.json",
                    ""
                ),
                (
                    "LineNumberMappings-webgl.json.zip",
                    Route::Versions,
                    "LineNumberMappings-webgl.json",
                    ""
                ),
                ("game.wasm.map.zip", Route::Versions, "game.wasm.map", ""),
                (
                    "LineNumberMappings-webgl.json.zip",
                    Route::Versions,
                    "LineNumberMappings-webgl.json",
                    ""
                ),
                (
                    "LineNumberMappings.json.zip",
                    Route::Versions,
                    "LineNumberMappings.json",
                    ""
                ),
            ]
        );
    }

    #[test]
    fn a_javascript_source_map_beside_a_wasm_is_still_stored_with_the_version() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "game.wasm", b"\0asm");
        let map = write(dir.path(), "game.js.map", b"{}");
        let files = plan(std::slice::from_ref(&map), wasm_reader);
        assert_eq!(
            routes(&files),
            [("game.js.map.zip", Route::Versions, "game.js.map", "")]
        );
    }

    #[test]
    fn anything_else_without_a_debug_id_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let paths = [
            write(dir.path(), "readme.txt", b"hi"),
            write(dir.path(), "LineNumberMappings-.json", b"{}"),
            write(dir.path(), "LineNumberMappingsX.json", b"{}"),
            write(dir.path(), "symbols.json", b"{}"),
            write(dir.path(), ".symbols", b"0:main"),
            write(dir.path(), "stripped.dll", b"MZ"),
        ];
        let files = plan(&paths, |path| {
            if path.ends_with("stripped.dll") {
                Ok(vec![info(path, "stripped.dll", "")])
            } else {
                unsupported(path)
            }
        });
        assert_eq!(files.len(), 6);
        for file in &files {
            assert_eq!(file.route, Route::Skip, "{}", file.name);
            assert_eq!(file.skip_reason.as_deref(), Some("it has no debug id"));
        }
    }

    #[test]
    fn a_reader_failure_is_the_skip_reason() {
        let dir = tempfile::tempdir().unwrap();
        let pdb = write(dir.path(), "broken.pdb", b"x");
        let files = plan(std::slice::from_ref(&pdb), |path| {
            Err(Error::Malformed {
                path: path.to_path_buf(),
                reason: "truncated header".to_string(),
            })
        });
        assert_eq!(files[0].route, Route::Skip);
        assert!(
            files[0]
                .skip_reason
                .as_deref()
                .unwrap()
                .contains("truncated header")
        );
    }

    #[test]
    fn a_sym_file_with_a_debug_id_goes_to_the_symbol_server_under_its_module_name() {
        let dir = tempfile::tempdir().unwrap();
        let sym = write(dir.path(), "app.sym", b"MODULE windows x86_64 ABC app.pdb");
        let files = plan(std::slice::from_ref(&sym), |path| {
            Ok(vec![info(path, "app.pdb", "ABC1")])
        });
        assert_eq!(files[0].route, Route::SymbolServer);
        assert_eq!(files[0].name, "app.sym");
        assert_eq!(files[0].module_name, "app.pdb");
    }

    #[test]
    fn a_zip_never_asks_the_reader() {
        let dir = tempfile::tempdir().unwrap();
        let zip = write(dir.path(), "symbols.ZIP", b"PK");
        let files = plan(std::slice::from_ref(&zip), |_| {
            panic!("the reader was called for a zip")
        });
        assert_eq!(files[0].route, Route::Versions);
        assert_eq!(files[0].name, "symbols.ZIP");
    }

    #[test]
    fn each_slice_of_a_fat_file_is_its_own_upload_and_duplicates_collapse() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("App.app.dSYM");
        let dwarf_dir = bundle.join("Contents/Resources/DWARF");
        fs::create_dir_all(&dwarf_dir).unwrap();
        let dwarf = write(&dwarf_dir, "App", &[0u8; 64]);

        let slices = |_: &Path| {
            Ok(vec![
                DebugInfo {
                    arch: Some("x86_64".to_string()),
                    slice: Some(Slice {
                        offset: 8,
                        size: 16,
                    }),
                    kind: ObjectKind::MachO,
                    os: None,
                    ..info(&dwarf, "App", "AAAA")
                },
                DebugInfo {
                    arch: Some("arm64".to_string()),
                    slice: Some(Slice {
                        offset: 32,
                        size: 24,
                    }),
                    kind: ObjectKind::MachO,
                    os: None,
                    ..info(&dwarf, "App", "BBBB")
                },
            ])
        };
        let files = plan(&[bundle, dwarf.clone()], slices);
        let summary: Vec<_> = files
            .iter()
            .map(|file| (file.debug_id.as_str(), file.size, file.name.as_str()))
            .collect();
        assert_eq!(summary, [("AAAA", 16, "App"), ("BBBB", 24, "App")]);
        assert!(files.iter().all(|file| file.path == dwarf));
    }

    #[test]
    fn a_bundle_the_reader_rejects_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("Empty.dSYM");
        fs::create_dir_all(&bundle).unwrap();
        let files = plan(&[bundle], unsupported);
        assert_eq!(files[0].route, Route::Skip);
    }
}
