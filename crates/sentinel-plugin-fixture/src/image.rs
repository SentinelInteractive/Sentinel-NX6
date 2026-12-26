use sentinel_pe::layout::{self, dir, dll_flags};

use crate::ImportCase;

pub(crate) const IMAGE_BASE: u64 = 0x1_8000_0000;
pub(crate) const IMAGE_SIZE: u32 = 0x4000;
pub(crate) const ENTRY_OFFSET: u32 = 0x1000;
pub(crate) const IAT_OFFSET: u32 = 0x2060;
pub(crate) const RELOCATED_POINTER_OFFSET: u32 = 0x20e0;
pub(crate) const IMPORT_DLL: &str = "sentinel_g2_fixture.dll";
pub(crate) const COOKIE: u64 = 0x4732_5359_4e54_4831;

// Every offset below belongs to this generated, asset-free image.
pub(crate) fn synthetic_pe(case: ImportCase) -> Vec<u8> {
    const NT: usize = 0x80;
    const OPTIONAL_SIZE: usize = 0xf0;
    const RAW_SIZE: u32 = 0x200;
    const IMPORTS: u32 = 0x2000;
    const INT: u32 = 0x2040;
    const NAME: u32 = 0x2080;
    const DLL_NAME: u32 = 0x20b0;
    const RELOCATIONS: u32 = 0x3000;

    let mut bytes = vec![0; 0x800];
    bytes[..2].copy_from_slice(b"MZ");
    put_u32(&mut bytes, layout::DOS_E_LFANEW, NT as u32);
    bytes[NT..NT + 4].copy_from_slice(b"PE\0\0");
    let file = NT + layout::NT_SIGNATURE_SIZE;
    put_u16(&mut bytes, file, sentinel_pe::MACHINE_AMD64);
    put_u16(&mut bytes, file + 2, 3);
    put_u16(&mut bytes, file + 16, OPTIONAL_SIZE as u16);
    put_u16(&mut bytes, file + layout::FILE_HEADER_CHARACTERISTICS, 0x22);

    let optional = file + layout::FILE_HEADER_SIZE;
    put_u16(&mut bytes, optional, 0x20b);
    bytes[optional + 2] = 14;
    put_u32(&mut bytes, optional + 4, RAW_SIZE);
    put_u32(&mut bytes, optional + 8, RAW_SIZE * 2);
    put_u32(
        &mut bytes,
        optional + layout::OPT_ADDRESS_OF_ENTRY_POINT,
        ENTRY_OFFSET,
    );
    put_u32(&mut bytes, optional + 20, ENTRY_OFFSET);
    put_u64(&mut bytes, optional + 24, IMAGE_BASE);
    put_u32(&mut bytes, optional + 32, 0x1000);
    put_u32(&mut bytes, optional + 36, RAW_SIZE);
    put_u16(&mut bytes, optional + 40, 6);
    put_u16(&mut bytes, optional + 48, 6);
    put_u32(&mut bytes, optional + 56, IMAGE_SIZE);
    put_u32(&mut bytes, optional + 60, RAW_SIZE);
    put_u16(&mut bytes, optional + 68, layout::subsystem::WINDOWS_CUI);
    put_u16(
        &mut bytes,
        optional + layout::OPT_DLL_CHARACTERISTICS,
        dll_flags::DYNAMIC_BASE | dll_flags::NX_COMPAT,
    );
    put_u64(&mut bytes, optional + 72, 0x10_0000);
    put_u64(&mut bytes, optional + 80, 0x1000);
    put_u64(&mut bytes, optional + 88, 0x10_0000);
    put_u64(&mut bytes, optional + 96, 0x1000);
    put_u32(
        &mut bytes,
        optional + layout::OPT_NUMBER_OF_RVA_AND_SIZES,
        16,
    );
    directory(&mut bytes, optional, dir::IMPORT, IMPORTS, 40);
    directory(&mut bytes, optional, dir::IAT, IAT_OFFSET, 16);
    directory(&mut bytes, optional, dir::BASERELOC, RELOCATIONS, 12);

    let sections = optional + OPTIONAL_SIZE;
    section(
        &mut bytes,
        sections,
        b".text",
        ENTRY_OFFSET,
        0x200,
        0x6000_0020,
    );
    section(
        &mut bytes,
        sections + 40,
        b".idata",
        IMPORTS,
        0x400,
        0xc000_0040,
    );
    section(
        &mut bytes,
        sections + 80,
        b".reloc",
        RELOCATIONS,
        0x600,
        0x4200_0040,
    );

    // Win64 stack alignment + shadow space, one call through the real IAT, return.
    let code = &mut bytes[0x200..0x20f];
    code.copy_from_slice(&[
        0x48, 0x83, 0xec, 0x28, 0xff, 0x15, 0, 0, 0, 0, 0x48, 0x83, 0xc4, 0x28, 0xc3,
    ]);
    let displacement = (IAT_OFFSET as i32 - (ENTRY_OFFSET as i32 + 10)).to_le_bytes();
    code[6..10].copy_from_slice(&displacement);

    put_u32(&mut bytes, 0x400, INT);
    put_u32(&mut bytes, 0x40c, DLL_NAME);
    put_u32(&mut bytes, 0x410, IAT_OFFSET);
    // The next 20 bytes remain the import descriptor terminator used by prepare().
    put_u64(&mut bytes, 0x440, NAME as u64);
    put_u64(&mut bytes, 0x460, NAME as u64);
    let symbol = match case {
        ImportCase::Supported => "fixture_cookie",
        ImportCase::Unresolved => "fixture_missing",
        ImportCase::WrongAnswer => "fixture_wrong_cookie",
    };
    put_bytes(&mut bytes, 0x482, symbol.as_bytes());
    put_bytes(&mut bytes, 0x4b0, IMPORT_DLL.as_bytes());
    put_u64(&mut bytes, 0x4e0, IMAGE_BASE + u64::from(ENTRY_OFFSET));
    put_u32(&mut bytes, 0x600, IMPORTS);
    put_u32(&mut bytes, 0x604, 12);
    put_u16(&mut bytes, 0x608, 0xa0e0);
    bytes
}

fn directory(bytes: &mut [u8], optional: usize, index: usize, offset: u32, size: u32) {
    let at = optional + layout::OPT_DATA_DIRECTORY + index * layout::DATA_DIRECTORY_SIZE;
    put_u32(bytes, at, offset);
    put_u32(bytes, at + 4, size);
}

fn section(bytes: &mut [u8], at: usize, name: &[u8], offset: u32, raw: u32, flags: u32) {
    put_bytes(bytes, at, name);
    put_u32(bytes, at + 8, 0x200);
    put_u32(bytes, at + 12, offset);
    put_u32(bytes, at + 16, 0x200);
    put_u32(bytes, at + 20, raw);
    put_u32(bytes, at + 36, flags);
}

fn put_bytes(bytes: &mut [u8], at: usize, value: &[u8]) {
    bytes[at..at + value.len()].copy_from_slice(value);
}

fn put_u16(bytes: &mut [u8], at: usize, value: u16) {
    put_bytes(bytes, at, &value.to_le_bytes());
}

fn put_u32(bytes: &mut [u8], at: usize, value: u32) {
    put_bytes(bytes, at, &value.to_le_bytes());
}

fn put_u64(bytes: &mut [u8], at: usize, value: u64) {
    put_bytes(bytes, at, &value.to_le_bytes());
}
