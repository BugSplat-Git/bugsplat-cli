//! Comparing debug ids across the forms one module's id takes in different files.
//! See https://github.com/BugSplat-Git/bugsplat-cli/issues/36

use debugid::DebugId;

use crate::normalize_id;

/// What a debug id is compared by.
///
/// One module's id is written differently depending on where it is read: a Mach-O file
/// gives its 32-digit UUID, while its `.sym` file, its minidump record and BugSplat add a
/// Breakpad age of `0`; a PDB id leaves an age of `0` out. An id of 32 to 40 hex digits is
/// read as a GUID and an age, so those forms compare equal and different ages stay
/// different. Any other id, such as a PE id or a short ELF build id, compares as the
/// uppercase digits without dashes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct IdKey(Repr);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Repr {
    Guid(DebugId),
    Other(String),
}

impl IdKey {
    pub fn new(id: &str) -> Self {
        let normalized = normalize_id(id);
        // debugid reads 9 to 16 digits as a PDB 2.0 timestamp and age, and ignores digits
        // past the 40th; either would make PE ids or long ELF ids that differ compare equal.
        if (32..=40).contains(&normalized.len())
            && let Ok(id) = normalized.parse()
        {
            return Self(Repr::Guid(id));
        }
        Self(Repr::Other(normalized))
    }

    /// The key of the Breakpad id that a `.sym` file, a minidump and BugSplat give the ELF
    /// file whose id, as [`read`](crate::read) returns it, is `elf_id`. Breakpad reads the
    /// first 16 bytes of the build id, padded with zeros, as a little-endian GUID and adds
    /// an age of `0`; [`read`](crate::read) keeps up to 20 bytes in file order.
    ///
    /// `None` when `elf_id` is empty or not whole bytes of hex.
    pub fn of_elf_in_breakpad(elf_id: &str) -> Option<Self> {
        let digits = normalize_id(elf_id);
        if digits.is_empty()
            || !digits.len().is_multiple_of(2)
            || !digits.bytes().all(|digit| digit.is_ascii_hexdigit())
        {
            return None;
        }
        let mut guid = [0u8; 16];
        for (byte, pair) in guid.iter_mut().zip(digits.as_bytes().chunks(2)) {
            *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
        }
        DebugId::from_guid_age(&guid, 0)
            .ok()
            .map(|id| Self(Repr::Guid(id)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const UUID: &str = "f34251388089343d901f6ff445714770";

    fn same(a: &str, b: &str) -> bool {
        IdKey::new(a) == IdKey::new(b)
    }

    #[test]
    fn a_uuid_matches_its_breakpad_id_with_an_age_of_zero() {
        for id in [
            "F34251388089343D901F6FF4457147700",
            "F34251388089343D901F6FF445714770",
            "F3425138-8089-343D-901F-6FF445714770",
            "f3425138-8089-343d-901f-6ff445714770-0",
            " F34251388089343D901F6FF44571477000000000 ",
        ] {
            assert!(same(id, UUID), "{id}");
        }
    }

    #[test]
    fn an_age_other_than_zero_only_matches_that_age() {
        let pdb = "E546B55B6D214E86871B40AC35CD0D461";
        assert!(same(pdb, "e546b55b-6d21-4e86-871b-40ac35cd0d46-1"));
        assert!(same(pdb, "E546B55B6D214E86871B40AC35CD0D4601"));
        assert!(!same(pdb, "E546B55B6D214E86871B40AC35CD0D46"));
        assert!(!same(pdb, "E546B55B6D214E86871B40AC35CD0D462"));
        assert!(same(
            "9DD7CE5C705C45B09BEE297B84B5B9881c",
            "9DD7CE5C705C45B09BEE297B84B5B9881C"
        ));
    }

    #[test]
    fn ids_that_are_not_guid_shaped_compare_as_strings() {
        // A PE id: debugid would read it as a PDB 2.0 id and drop the leading zeros.
        assert!(same("5F3A1B2C1A000", "5f3a1b2c1a000"));
        assert!(!same("5F3A1B2C1A000", "5F3A1B2C01A000"));
        // ELF build ids longer than 40 digits: debugid would ignore the tail.
        let long = "005F5F676D6F6E5F73746172745F5F006C6962632E736F2E36";
        assert!(same(long, &long.to_lowercase()));
        assert!(!same(long, &format!("{}00", &long[..48])));
        assert!(!same(&long[..40], long));
        assert!(same("", " "));
        assert!(!same("AAAA", "AAAA0"));
    }

    #[test]
    fn an_elf_id_is_unchanged_by_the_comparison() {
        let elf = "85fe216fc7dd441f04c237310a56081fbf23c082";
        assert!(same(elf, &elf.to_uppercase()));
        assert!(!same(elf, "85fe216fc7dd441f04c237310a56081fbf23c083"));
        assert!(!same(elf, "85fe216fc7dd441f04c237310a56081f"));
    }

    #[test]
    fn an_elf_id_in_breakpad_form_swaps_the_guid_fields() {
        // hello.elf as elfy reads it, and the MODULE line dump_syms writes for it.
        let key = IdKey::of_elf_in_breakpad("85fe216fc7dd441f04c237310a56081fbf23c082");
        assert_eq!(key, Some(IdKey::new("6F21FE85DDC71F4404C237310A56081F0")));
        // android.sym's INFO CODE_ID line and its MODULE line.
        let key = IdKey::of_elf_in_breakpad("A777AE836B797DDFCE8CE3564B3B5D6565A0AB08");
        assert_eq!(key, Some(IdKey::new("83AE77A7796BDF7DCE8CE3564B3B5D650")));
    }

    #[test]
    fn a_short_elf_id_is_padded_with_zeros() {
        let key = IdKey::of_elf_in_breakpad("0102030405060708");
        assert_eq!(key, Some(IdKey::new("04030201060508070000000000000000")));
    }

    #[test]
    fn an_elf_id_that_is_not_whole_bytes_of_hex_has_no_breakpad_form() {
        for id in ["", "abc", "zz", "0102030405060708090a0b0c0d0e0f1g"] {
            assert_eq!(IdKey::of_elf_in_breakpad(id), None, "{id}");
        }
    }
}
