//! WebAssembly ids: the bytes of the module's `build_id` custom section, which `wasm-ld` writes
//! for `--build-id`, as lowercase hex and cut to 20 bytes like an ELF build id.

use object::read::ReadRef;

use crate::data::{Data, bytes};
use crate::hex_lower;

pub(crate) const MAGIC: &[u8] = b"\0asm";

const HEADER_LEN: u64 = 8;
const CUSTOM_SECTION: u8 = 0;
const SECTION_NAME: &[u8] = b"build_id";
const ID_LEN: u64 = 20;

/// The module's id, which is empty when it has no `build_id` section. Only section headers
/// and the id are read, so a large module costs a few small reads.
pub(crate) fn read(data: &Data) -> Result<String, String> {
    let truncated = || "a section runs past the end of the file".to_string();
    let len = data.len().map_err(|()| truncated())?;
    if len < HEADER_LEN {
        return Err("the module's header is cut short".to_string());
    }
    let mut offset = HEADER_LEN;
    while offset < len {
        let kind = bytes(data, offset, 1).ok_or_else(truncated)?[0];
        let (size, body) = leb_u32(data, offset + 1).ok_or_else(truncated)?;
        let end = body
            .checked_add(size)
            .filter(|end| *end <= len)
            .ok_or_else(truncated)?;
        if kind == CUSTOM_SECTION
            && let Some(id) = build_id(data, body, end)
        {
            return Ok(hex_lower(id));
        }
        offset = end;
    }
    Ok(String::new())
}

/// The id in the custom section spanning `start..end`, when the section is `build_id`. Its
/// body is the section's name and then the id, each a length followed by that many bytes.
fn build_id(data: &Data, start: u64, end: u64) -> Option<&[u8]> {
    let (name_len, name) = leb_u32(data, start)?;
    let name_end = name
        .checked_add(name_len)
        .filter(|name_end| *name_end <= end)?;
    // Checked before the name is read: another section's name can be as long as the section.
    if name_len != SECTION_NAME.len() as u64 || bytes(data, name, name_len)? != SECTION_NAME {
        return None;
    }
    let (id_len, id) = leb_u32(data, name_end)?;
    id.checked_add(id_len).filter(|id_end| *id_end <= end)?;
    bytes(data, id, id_len.min(ID_LEN))
}

/// An unsigned LEB128 `u32` at `offset`, and the offset of the byte after it.
fn leb_u32(data: &Data, offset: u64) -> Option<(u64, u64)> {
    let mut value = 0u64;
    for index in 0..5 {
        let byte = bytes(data, offset + index, 1)?[0];
        value |= u64::from(byte & 0x7f) << (7 * index);
        if byte & 0x80 == 0 {
            return Some((value, offset + index + 1));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    fn leb(mut value: usize) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let byte = (value & 0x7f) as u8;
            value >>= 7;
            if value == 0 {
                out.push(byte);
                return out;
            }
            out.push(byte | 0x80);
        }
    }

    fn section(kind: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![kind];
        out.extend(leb(body.len()));
        out.extend(body);
        out
    }

    fn custom(name: &str, payload: &[u8]) -> Vec<u8> {
        let mut body = leb(name.len());
        body.extend(name.as_bytes());
        body.extend(payload);
        section(CUSTOM_SECTION, &body)
    }

    fn build_id_section(id: &[u8]) -> Vec<u8> {
        let mut payload = leb(id.len());
        payload.extend(id);
        custom("build_id", &payload)
    }

    fn module(sections: &[Vec<u8>]) -> Vec<u8> {
        let mut out = b"\0asm\x01\0\0\0".to_vec();
        for section in sections {
            out.extend(section);
        }
        out
    }

    fn read_bytes(file: &[u8]) -> Result<String, String> {
        let mut temp = tempfile::tempfile().unwrap();
        temp.write_all(file).unwrap();
        read(&Data::new(temp))
    }

    const SHA1: [u8; 20] = [
        0xfc, 0x36, 0x55, 0xe8, 0x48, 0x74, 0x67, 0xcf, 0x92, 0x76, 0xac, 0x39, 0x0a, 0x4f, 0x4a,
        0xf2, 0x6d, 0x6e, 0x37, 0x32,
    ];

    #[test]
    fn reads_the_build_id_section_wherever_it_sits() {
        // A code section longer than 127 bytes, so its size takes two LEB128 bytes.
        let code = section(10, &[0; 300]);
        let file = module(&[
            section(1, &[0]),
            custom("producers", &[0]),
            code,
            build_id_section(&SHA1),
            custom("name", &[1, 2, 3]),
        ]);
        assert_eq!(
            read_bytes(&file).unwrap(),
            "fc3655e8487467cf9276ac390a4f4af26d6e3732"
        );
    }

    #[test]
    fn a_long_build_id_is_cut_to_20_bytes_and_a_short_one_kept() {
        let long: Vec<u8> = (0..32).collect();
        assert_eq!(
            read_bytes(&module(&[build_id_section(&long)])).unwrap(),
            "000102030405060708090a0b0c0d0e0f10111213"
        );
        assert_eq!(
            read_bytes(&module(&[build_id_section(&[0xab, 0xcd])])).unwrap(),
            "abcd"
        );
    }

    #[test]
    fn a_module_without_the_section_has_no_id() {
        let file = module(&[section(1, &[0]), custom("sourceMappingURL", b"\x03a.m")]);
        assert_eq!(read_bytes(&file).unwrap(), "");
        assert_eq!(read_bytes(&module(&[])).unwrap(), "");
    }

    #[test]
    fn an_id_that_runs_past_its_section_is_not_read() {
        let mut payload = leb(20);
        payload.extend([0xaa; 4]);
        let file = module(&[custom("build_id", &payload), section(1, &[0; 32])]);
        assert_eq!(read_bytes(&file).unwrap(), "");
    }

    #[test]
    fn a_truncated_module_is_an_error() {
        let mut file = module(&[section(10, &[0; 64])]);
        file.truncate(file.len() - 8);
        assert!(read_bytes(&file).is_err());
    }

    #[test]
    fn a_header_cut_short_is_an_error() {
        assert!(read_bytes(b"\0asm").is_err());
        assert!(read_bytes(b"\0asm\x01\0\0").is_err());
    }

    #[test]
    fn a_section_with_a_long_name_is_passed_over() {
        let long_name = "x".repeat(4096);
        let file = module(&[custom(&long_name, &[0]), build_id_section(&[0xab, 0xcd])]);
        assert_eq!(read_bytes(&file).unwrap(), "abcd");
    }
}
