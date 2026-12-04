//! `.sym` files generated from the fixtures `bugsplat-debugid` reads ids from.
//!
//! The `MODULE` lines are the ones `node-dump-syms` 3.0.13, which `symbol-upload --dumpSyms`
//! runs, wrote for the same files on an arm64 Mac, except where a test says otherwise.
//!
//! `fixtures/leaf` is a universal (x86_64 and arm64) dylib and its dSYM, made from `leaf.c`
//! with Apple clang 21:
//!
//! ```sh
//! clang -arch arm64 -arch x86_64 -g -O0 -fdebug-prefix-map=$PWD=/src -c leaf.c -o leaf.o
//! clang -arch arm64 -arch x86_64 -dynamiclib -install_name @rpath/libleaf.dylib leaf.o -o libleaf.dylib
//! dsymutil libleaf.dylib -o libleaf.dylib.dSYM
//! strip -S libleaf.dylib
//! ```

use std::fs;
use std::path::{Path, PathBuf};

use bugsplat_dumpsyms::{Companions, Error, Symbols, read, read_with};

const HOCKEY: &str = "macho-uuid/bugsplat-ios.app/Frameworks/bugsplat.framework/HockeySDKResources.bundle/Contents/MacOS/HockeySDKResources";

const LEAF_X86_64: &str = "7A4159AE89593DCBB5514D7E9FDDE4290";
const LEAF_ARM64: &str = "9E24E711D31434FE9B1F1E2989FD309C0";
/// The x86_64 slice's `LC_UUID`, 7A4159AE-8959-3DCB-B551-4D7E9FDDE429.
const LEAF_X86_64_UUID: [u8; 16] = [
    0x7a, 0x41, 0x59, 0xae, 0x89, 0x59, 0x3d, 0xcb, 0xb5, 0x51, 0x4d, 0x7e, 0x9f, 0xdd, 0xe4, 0x29,
];

fn fixture(relative: &str) -> PathBuf {
    let mut path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("bugsplat-debugid")
        .join("tests")
        .join("fixtures");
    path.extend(relative.split('/'));
    path
}

fn leaf(relative: &str) -> PathBuf {
    let mut path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("leaf");
    path.extend(relative.split('/'));
    path
}

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Copies the leaf dylib's DWARF file into `<dsym>/Contents/Resources/DWARF/<name>`.
fn leaf_dsym(dsym: &Path, name: &str) -> PathBuf {
    let dwarf = dsym.join("Contents").join("Resources").join("DWARF");
    fs::create_dir_all(&dwarf).unwrap();
    let file = dwarf.join(name);
    fs::copy(
        leaf("libleaf.dylib.dSYM/Contents/Resources/DWARF/libleaf.dylib"),
        &file,
    )
    .unwrap();
    file
}

/// Copies the leaf dylib to `to`, creating its folder.
fn leaf_binary(to: &Path) -> PathBuf {
    fs::create_dir_all(to.parent().unwrap()).unwrap();
    fs::copy(leaf("libleaf.dylib"), to).unwrap();
    to.to_path_buf()
}

/// `(arch, FUNC records, STACK records, PUBLIC records)` of each architecture.
fn counts(all: &[Symbols]) -> Vec<(String, usize, usize, usize)> {
    all.iter()
        .map(|symbols| {
            let text = sym_text(symbols);
            (
                symbols.module.arch.clone(),
                records(&text, "FUNC "),
                records(&text, "STACK "),
                records(&text, "PUBLIC "),
            )
        })
        .collect()
}

fn complete() -> Vec<(String, usize, usize, usize)> {
    vec![
        ("x86_64".to_string(), 2, 1, 0),
        ("arm64".to_string(), 2, 2, 0),
    ]
}

fn sym_text(symbols: &Symbols) -> String {
    let mut out = Vec::new();
    symbols.write(&mut out).unwrap();
    String::from_utf8(out).unwrap()
}

fn module_lines(all: &[Symbols]) -> Vec<String> {
    all.iter()
        .map(|symbols| sym_text(symbols).lines().next().unwrap().to_string())
        .collect()
}

fn records(text: &str, kind: &str) -> usize {
    text.lines().filter(|line| line.starts_with(kind)).count()
}

/// `(debug id, module name)` as an upload reads them from the written file.
fn stored(symbols: &Symbols) -> (String, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = symbols.write_to(dir.path()).unwrap();
    assert_eq!(path, dir.path().join(&symbols.file_name));
    let object = bugsplat_debugid::read(&path).unwrap().remove(0);
    assert_eq!(object.kind, bugsplat_debugid::ObjectKind::BreakpadSym);
    (object.debug_id, object.module_name)
}

#[test]
fn elf() {
    let all = read(&fixture("elfy/hello.elf")).unwrap();
    assert_eq!(
        module_lines(&all),
        ["MODULE Linux x86_64 6F21FE85DDC71F4404C237310A56081F0 hello.elf"]
    );
    assert_eq!(all[0].file_name, "hello.elf.sym");
    assert_eq!(all[0].module.os, "Linux");
    assert_eq!(all[0].module.arch, "x86_64");
    assert_eq!(all[0].module.debug_id, "6F21FE85DDC71F4404C237310A56081F0");
    assert_eq!(all[0].module.name, "hello.elf");
    let text = sym_text(&all[0]);
    assert!(
        text.contains("INFO CODE_ID 85FE216FC7DD441F04C237310A56081FBF23C082\n"),
        "{text}"
    );
    assert_eq!(records(&text, "PUBLIC"), 14);
    assert_eq!(records(&text, "STACK"), 10);
    assert_eq!(
        stored(&all[0]),
        (
            "6F21FE85DDC71F4404C237310A56081F0".to_string(),
            "hello.elf".to_string()
        )
    );
}

#[test]
fn mach_o() {
    let all = read(&fixture("macho-uuid/bugsplat-ios.app/bugsplat-ios")).unwrap();
    assert_eq!(
        module_lines(&all),
        ["MODULE Mac arm64 59686D50E0A43FB9AD27BAADAD47E0BC0 bugsplat-ios"]
    );
    assert_eq!(all[0].file_name, "bugsplat-ios.sym");
    assert_eq!(
        stored(&all[0]),
        (
            "59686D50E0A43FB9AD27BAADAD47E0BC0".to_string(),
            "bugsplat-ios".to_string()
        )
    );
}

/// `node-dump-syms` converts only the architecture of the machine it runs on (the arm64 line
/// here is the one it wrote); every architecture has its own debug id, so each gets a file.
#[test]
fn a_universal_mach_o_file_yields_every_architecture() {
    let all = read(&fixture(HOCKEY)).unwrap();
    assert_eq!(
        module_lines(&all),
        [
            "MODULE Mac x86_64 39D9CB72DE663CA6B85BBFA04B60782E0 HockeySDKResources",
            "MODULE Mac arm64 7F2B35C3974533D1B991EC0DA93CC0850 HockeySDKResources",
        ]
    );
    assert!(
        all.iter()
            .all(|symbols| symbols.file_name == "HockeySDKResources.sym")
    );
}

/// `node-dump-syms` puts the bundle's name on the line, `bugsplat.app.dSYM`, which BugSplat
/// normalizes to `bugsplat`; here the line names the DWARF file, as an upload of the bundle
/// without `--dump-syms` does.
#[test]
fn dsym_bundle() {
    let bundle = fixture("macho-uuid/bugsplat.app.dSYM");
    let all = read(&bundle).unwrap();
    assert_eq!(
        module_lines(&all),
        ["MODULE Mac x86_64 AC15902FBA2E31C18B29DA51E889B3210 bugsplat"]
    );
    assert_eq!(all[0].file_name, "bugsplat.sym");
    assert_eq!(
        all[0].source,
        bundle
            .join("Contents")
            .join("Resources")
            .join("DWARF")
            .join("bugsplat")
    );
    let text = sym_text(&all[0]);
    assert_eq!(records(&text, "FUNC"), 7);
    assert_eq!(records(&text, "FILE"), 2);
    assert_eq!(
        stored(&all[0]),
        (
            "AC15902FBA2E31C18B29DA51E889B3210".to_string(),
            "bugsplat".to_string()
        )
    );

    let dwarf = read(&all[0].source).unwrap();
    assert_eq!(module_lines(&dwarf), module_lines(&all));
}

#[test]
fn pe_is_named_after_the_pdb_in_its_debug_directory() {
    let all = read(&fixture("pdb-guid/bssndrpt.exe")).unwrap();
    assert_eq!(
        module_lines(&all),
        ["MODULE windows x86 1B2C11749B0541AF95DA13C6186D83F41 BsSndRpt.pdb"]
    );
    assert_eq!(all[0].file_name, "BsSndRpt.sym");
    let text = sym_text(&all[0]);
    assert!(
        text.contains("INFO CODE_ID 64FB82D565000 bssndrpt.exe\n"),
        "{text}"
    );
    assert_eq!(
        stored(&all[0]),
        (
            "1B2C11749B0541AF95DA13C6186D83F41".to_string(),
            "BsSndRpt.pdb".to_string()
        )
    );

    let dll = read(&fixture("pdb-guid/bugsplat.dll")).unwrap();
    assert_eq!(
        module_lines(&dll),
        ["MODULE windows x86 E546B55B6D214E86871B40AC35CD0D461 BugSplat.pdb"]
    );
    assert_eq!(dll[0].file_name, "BugSplat.sym");
}

#[test]
fn pdb_takes_the_code_id_and_unwind_data_from_the_binary_next_to_it() {
    let all = read(&fixture("pdb-guid/bugsplat.pdb")).unwrap();
    assert_eq!(
        module_lines(&all),
        ["MODULE windows x86 E546B55B6D214E86871B40AC35CD0D461 bugsplat.pdb"]
    );
    assert_eq!(all[0].file_name, "bugsplat.sym");
    let text = sym_text(&all[0]);
    assert!(
        text.contains("INFO CODE_ID 64FB82ED7A000 bugsplat.dll\n"),
        "{}",
        &text[..200]
    );
    assert_eq!(records(&text, "FUNC"), 4134);
    assert_eq!(records(&text, "PUBLIC"), 180);
    assert_eq!(records(&text, "STACK"), 6973);
    assert_eq!(
        stored(&all[0]),
        (
            "E546B55B6D214E86871B40AC35CD0D461".to_string(),
            "bugsplat.pdb".to_string()
        )
    );
}

#[test]
fn pe_is_combined_with_the_pdb_next_to_it() {
    let dir = tempfile::tempdir().unwrap();
    let dll = dir.path().join("bugsplat.dll");
    fs::copy(fixture("pdb-guid/bugsplat.dll"), &dll).unwrap();

    let alone = sym_text(&read(&dll).unwrap()[0]);
    assert_eq!(records(&alone, "FUNC"), 0);

    // Named as the debug directory spells it, which matters where file names are case sensitive.
    fs::copy(
        fixture("pdb-guid/bugsplat.pdb"),
        dir.path().join("BugSplat.pdb"),
    )
    .unwrap();
    let all = read(&dll).unwrap();
    assert_eq!(
        module_lines(&all),
        ["MODULE windows x86 E546B55B6D214E86871B40AC35CD0D461 BugSplat.pdb"]
    );
    let combined = sym_text(&all[0]);
    assert_eq!(records(&combined, "FUNC"), 4134);
    assert_eq!(records(&combined, "STACK"), 6973);
}

#[test]
fn a_pe_and_pdb_in_different_folders_pair_up_when_converted_together() {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("bin");
    let pdbs = dir.path().join("pdbs");
    fs::create_dir_all(&bin).unwrap();
    fs::create_dir_all(&pdbs).unwrap();
    let dll = bin.join("bugsplat.dll");
    let pdb = pdbs.join("bugsplat.pdb");
    fs::copy(fixture("pdb-guid/bugsplat.dll"), &dll).unwrap();
    fs::copy(fixture("pdb-guid/bugsplat.pdb"), &pdb).unwrap();
    // Same names, another build: never paired.
    let other = dir.path().join("other");
    fs::create_dir_all(&other).unwrap();
    fs::copy(fixture("pdb-guid/bssndrpt.exe"), other.join("bugsplat.dll")).unwrap();
    fs::copy(fixture("pdb-guid/bssndrpt.exe"), other.join("bugsplat.exe")).unwrap();

    assert_eq!(records(&sym_text(&read(&dll).unwrap()[0]), "FUNC"), 0);
    assert!(!sym_text(&read(&pdb).unwrap()[0]).contains("INFO CODE_ID"));

    let companions = Companions::new(&[
        other.join("bugsplat.dll"),
        other.join("bugsplat.exe"),
        dll.clone(),
        pdb.clone(),
    ]);
    let from_dll = read_with(&dll, &companions).unwrap();
    assert_eq!(
        module_lines(&from_dll),
        ["MODULE windows x86 E546B55B6D214E86871B40AC35CD0D461 BugSplat.pdb"]
    );
    let text = sym_text(&from_dll[0]);
    assert_eq!(records(&text, "FUNC"), 4134);
    assert_eq!(records(&text, "STACK"), 6973);

    let from_pdb = read_with(&pdb, &companions).unwrap();
    let text = sym_text(&from_pdb[0]);
    assert!(
        text.contains("INFO CODE_ID 64FB82ED7A000 bugsplat.dll\n"),
        "{}",
        &text[..200]
    );
    assert_eq!(records(&text, "FUNC"), 4134);
}

#[test]
fn a_pdb_or_binary_from_another_build_is_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("bssndrpt.exe");
    fs::copy(fixture("pdb-guid/bssndrpt.exe"), &exe).unwrap();
    let pdb = dir.path().join("BsSndRpt.pdb");
    fs::copy(fixture("pdb-guid/bugsplat.pdb"), &pdb).unwrap();

    assert_eq!(
        module_lines(&read(&exe).unwrap()),
        ["MODULE windows x86 1B2C11749B0541AF95DA13C6186D83F41 BsSndRpt.pdb"]
    );

    let lone_pdb = dir.path().join("bssndrpt.pdb");
    fs::rename(&pdb, &lone_pdb).unwrap();
    let text = sym_text(&read(&lone_pdb).unwrap()[0]);
    assert!(
        text.starts_with("MODULE windows x86 E546B55B6D214E86871B40AC35CD0D461 bssndrpt.pdb\n"),
        "{}",
        &text[..200]
    );
    assert!(!text.contains("INFO CODE_ID"), "{}", &text[..200]);
}

#[test]
fn files_dump_syms_cannot_convert_are_unsupported() {
    for relative in [
        "symbol-upload/portable.pdb",
        "pdb-guid/testapp.pdb",
        "symbol-upload/android.sym",
        "symbol-upload/corrupt.exe",
        "macho-uuid/corrupt.app/Contents/Resources/DWARF/corrupt",
        "macho-uuid/bugsplat-ios.app",
        "macho-uuid",
    ] {
        let path = fixture(relative);
        assert!(
            matches!(read(&path), Err(Error::Unsupported(unsupported)) if unsupported == path),
            "{relative}"
        );
    }
    assert!(matches!(
        read(&fixture("no-such-file")),
        Err(Error::Io { .. })
    ));
}

#[test]
fn a_binary_named_like_its_sym_file_is_not_replaced() {
    // A PE's .sym file is named after its PDB, BsSndRpt.pdb, so this binary would be replaced.
    let dir = tempfile::tempdir().unwrap();
    let binary = dir.path().join("BsSndRpt.sym");
    fs::copy(fixture("pdb-guid/bssndrpt.exe"), &binary).unwrap();
    let all = read(&binary).unwrap();
    assert_eq!(all[0].file_name, "BsSndRpt.sym");

    assert!(matches!(
        all[0].write_to(dir.path()),
        Err(Error::Failed { path, .. }) if path == binary
    ));
    assert_eq!(
        fs::read(&binary).unwrap(),
        fs::read(fixture("pdb-guid/bssndrpt.exe")).unwrap()
    );

    let written = all[0].write_to(&dir.path().join("syms")).unwrap();
    assert!(
        fs::read_to_string(written)
            .unwrap()
            .starts_with("MODULE windows x86 ")
    );
}

#[test]
fn a_bundle_yields_every_dwarf_file_in_it() {
    let dir = tempfile::tempdir().unwrap();
    let dwarf = dir
        .path()
        .join("Two.dSYM")
        .join("Contents")
        .join("Resources")
        .join("DWARF");
    fs::create_dir_all(&dwarf).unwrap();
    fs::copy(
        fixture("macho-uuid/bugsplat.app.dSYM/Contents/Resources/DWARF/bugsplat"),
        dwarf.join("bugsplat"),
    )
    .unwrap();
    fs::copy(fixture(HOCKEY), dwarf.join("Hockey")).unwrap();
    fs::write(dwarf.join(".DS_Store"), b"not an object").unwrap();
    fs::write(dwarf.join("notes.txt"), b"not an object either").unwrap();

    let all = read(&dir.path().join("Two.dSYM")).unwrap();
    let names: Vec<_> = all
        .iter()
        .map(|symbols| (symbols.file_name.as_str(), symbols.module.arch.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("Hockey.sym", "x86_64"),
            ("Hockey.sym", "arm64"),
            ("bugsplat.sym", "x86_64"),
        ]
    );
}

#[test]
fn a_dsym_is_combined_with_its_binary_architecture_by_architecture() {
    let dsym = read(&leaf("libleaf.dylib.dSYM")).unwrap();
    assert_eq!(
        module_lines(&dsym),
        [
            format!("MODULE Mac x86_64 {LEAF_X86_64} libleaf.dylib"),
            format!("MODULE Mac arm64 {LEAF_ARM64} libleaf.dylib"),
        ]
    );
    assert_eq!(counts(&dsym), complete());
    for symbols in &dsym {
        assert_eq!(symbols.file_name, "libleaf.dylib.sym");
        assert_eq!(
            symbols.source,
            leaf("libleaf.dylib.dSYM/Contents/Resources/DWARF/libleaf.dylib")
        );
        assert_eq!(symbols.companion, Some(leaf("libleaf.dylib")));
    }
    let text = sym_text(&dsym[1]);
    assert!(text.contains("\nFILE 0 /src/leaf.c\n"), "{text}");
    assert!(text.contains("\nFUNC 2d8 18 0 leaf\n"), "{text}");
    assert!(text.contains("\nSTACK CFI INIT 2d8 18 "), "{text}");
    assert!(!text.contains("FUNC m "), "{text}");

    let binary = read(&leaf("libleaf.dylib")).unwrap();
    assert_eq!(counts(&binary), complete());
    for (from_binary, from_dsym) in binary.iter().zip(&dsym) {
        assert_eq!(
            from_binary.companion,
            Some(leaf(
                "libleaf.dylib.dSYM/Contents/Resources/DWARF/libleaf.dylib"
            ))
        );
        assert_eq!(sym_text(from_binary), sym_text(from_dsym));
    }
}

#[test]
fn a_dsym_or_binary_without_the_other_half_is_dumped_alone() {
    let dir = tempfile::tempdir().unwrap();
    let dsym = dir.path().join("dsyms").join("libleaf.dylib.dSYM");
    copy_dir(&leaf("libleaf.dylib.dSYM"), &dsym);
    let binary = leaf_binary(&dir.path().join("bin").join("libleaf.dylib"));

    let alone = read(&dsym).unwrap();
    assert_eq!(
        counts(&alone),
        [
            ("x86_64".to_string(), 2, 0, 0),
            ("arm64".to_string(), 2, 0, 0)
        ]
    );
    assert!(alone.iter().all(|symbols| symbols.companion.is_none()));
    let alone = read(&binary).unwrap();
    assert_eq!(
        counts(&alone),
        [
            ("x86_64".to_string(), 0, 1, 2),
            ("arm64".to_string(), 0, 2, 2)
        ]
    );
    assert!(alone.iter().all(|symbols| symbols.companion.is_none()));

    let companions = Companions::new(&[binary.clone(), dsym.clone()]);
    let from_dsym = read_with(&dsym, &companions).unwrap();
    assert_eq!(counts(&from_dsym), complete());
    assert!(
        from_dsym
            .iter()
            .all(|symbols| symbols.companion.as_ref() == Some(&binary))
    );
    let from_binary = read_with(&binary, &companions).unwrap();
    assert_eq!(counts(&from_binary), complete());
    let dwarf = dsym
        .join("Contents")
        .join("Resources")
        .join("DWARF")
        .join("libleaf.dylib");
    assert!(
        from_binary
            .iter()
            .all(|symbols| symbols.companion.as_ref() == Some(&dwarf))
    );
    // The DWARF file selected on its own, as a glob into the bundle selects it.
    let companions = Companions::new(&[binary.clone(), dwarf.clone()]);
    assert_eq!(
        counts(&read_with(&binary, &companions).unwrap()),
        complete()
    );
    assert_eq!(counts(&read_with(&dwarf, &companions).unwrap()), complete());
}

/// A binary whose x86_64 slice has another UUID: that slice comes from another build.
#[test]
fn a_binary_from_another_build_is_not_combined() {
    let dir = tempfile::tempdir().unwrap();
    let dsym = dir.path().join("libleaf.dylib.dSYM");
    copy_dir(&leaf("libleaf.dylib.dSYM"), &dsym);
    let mut bytes = fs::read(leaf("libleaf.dylib")).unwrap();
    let at = bytes
        .windows(16)
        .position(|window| window == LEAF_X86_64_UUID)
        .unwrap();
    bytes[at] ^= 0xff;
    fs::write(dir.path().join("libleaf.dylib"), bytes).unwrap();

    let from_dsym = read(&dsym).unwrap();
    assert_eq!(
        counts(&from_dsym),
        [
            ("x86_64".to_string(), 2, 0, 0),
            ("arm64".to_string(), 2, 2, 0)
        ]
    );
    assert_eq!(from_dsym[0].module.debug_id, LEAF_X86_64);
    assert_eq!(from_dsym[0].companion, None);
    assert_eq!(
        from_dsym[1].companion,
        Some(dir.path().join("libleaf.dylib"))
    );

    let from_binary = read(&dir.path().join("libleaf.dylib")).unwrap();
    assert_ne!(from_binary[0].module.debug_id, LEAF_X86_64);
    assert_eq!(
        counts(&from_binary),
        [
            ("x86_64".to_string(), 0, 1, 2),
            ("arm64".to_string(), 2, 2, 0)
        ]
    );
}

#[test]
fn a_dsym_finds_the_binary_inside_an_app_or_framework_bundle() {
    for binary in [
        "Leaf.app/Contents/MacOS/Leaf",
        "Leaf.app/Leaf",
        "Leaf.framework/Leaf",
        "Leaf.framework/Versions/A/Leaf",
        "Leaf",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let bundle = binary.split('/').next().unwrap();
        let binary = leaf_binary(&dir.path().join(binary));
        let dwarf = leaf_dsym(&dir.path().join(format!("{bundle}.dSYM")), "Leaf");

        let from_dsym = read(&dir.path().join(format!("{bundle}.dSYM"))).unwrap();
        assert_eq!(counts(&from_dsym), complete(), "{}", binary.display());
        assert_eq!(from_dsym[0].companion, Some(binary.clone()));

        let from_binary = read(&binary).unwrap();
        assert_eq!(counts(&from_binary), complete(), "{}", binary.display());
        assert_eq!(from_binary[0].companion, Some(dwarf));
    }
}

/// A binary and an `.app.dSYM` selected from different folders pair up from either side,
/// though the bundle is not named after the binary.
#[test]
fn a_binary_finds_a_selected_dsym_bundle_with_another_name() {
    let dir = tempfile::tempdir().unwrap();
    let binary = leaf_binary(&dir.path().join("bin").join("Leaf"));
    let bundle = dir.path().join("symbols").join("Leaf.app.dSYM");
    let dwarf = leaf_dsym(&bundle, "Leaf");

    assert!(read(&binary).unwrap()[0].companion.is_none());

    let companions = Companions::new(&[binary.clone(), bundle.clone()]);
    let from_binary = read_with(&binary, &companions).unwrap();
    assert_eq!(counts(&from_binary), complete());
    assert!(
        from_binary
            .iter()
            .all(|symbols| symbols.companion.as_ref() == Some(&dwarf))
    );
    let from_dsym = read_with(&bundle, &companions).unwrap();
    assert_eq!(counts(&from_dsym), complete());
    assert!(
        from_dsym
            .iter()
            .all(|symbols| symbols.companion.as_ref() == Some(&binary))
    );
}
