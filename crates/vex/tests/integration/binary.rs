use rust_motion_vex::binary::{
    decode, encode, inspect, ContainerInfo, DATA_START, HEADER_SIZE, MAGIC, SECTION_ALIGNMENT,
    SECTION_COUNT, SECTION_TABLE_ENTRY_SIZE, VERSION_MAJOR, VERSION_MINOR,
};
use rust_motion_vex::error::ErrorCode;
use rust_motion_vex::{compile_scene, dsl};
use sha2::{Digest, Sha256};

const FIXTURE: &str = include_str!("../fixtures/logo.vext");

fn fixture_lir() -> rust_motion_vex::Lir {
    let scene = dsl::parse(FIXTURE).expect("fixture parses");
    compile_scene(&scene).expect("fixture compiles")
}

fn fixture_bytes() -> Vec<u8> {
    encode(&fixture_lir()).expect("fixture encodes")
}

fn resign(bytes: &mut [u8]) {
    let digest = Sha256::digest(&bytes[HEADER_SIZE..]);
    bytes[32..64].copy_from_slice(&digest);
}

fn section_index(info: &ContainerInfo, kind: &str) -> usize {
    info.sections
        .iter()
        .position(|section| section.kind == kind)
        .unwrap_or_else(|| panic!("section {kind} exists"))
}

fn section_table_entry(index: usize) -> usize {
    HEADER_SIZE + index * SECTION_TABLE_ENTRY_SIZE
}

fn write_u32(bytes: &mut [u8], offset: usize, value: u32) {
    bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

#[test]
fn encode_decode_roundtrip_is_deterministic_and_canonical() {
    let lir = fixture_lir();
    let bytes = encode(&lir).expect("encodes");
    assert_eq!(bytes, encode(&lir).expect("encodes again"));

    let decoded = decode(&bytes).expect("decodes");
    assert_eq!(decoded, lir);
    assert_eq!(encode(&decoded).expect("re-encodes"), bytes);

    let other = fixtured_bytes_for_other_scene();
    assert_ne!(bytes, other);
}

fn fixtured_bytes_for_other_scene() -> Vec<u8> {
    let scene = dsl::parse("scene 10x10 { background #000000; }").expect("parses");
    let lir = compile_scene(&scene).expect("compiles");
    encode(&lir).expect("encodes")
}

#[test]
fn container_header_sections_and_hashes_match_the_specification() {
    let bytes = fixture_bytes();
    assert_eq!(&bytes[0..4], &MAGIC);
    assert_eq!(u16::from_le_bytes([bytes[4], bytes[5]]), VERSION_MAJOR);
    assert_eq!(u16::from_le_bytes([bytes[6], bytes[7]]), VERSION_MINOR);
    assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 0);
    assert_eq!(
        u32::from_le_bytes(bytes[12..16].try_into().unwrap()),
        SECTION_COUNT as u32
    );
    assert_eq!(
        u32::from_le_bytes(bytes[16..20].try_into().unwrap()),
        HEADER_SIZE as u32
    );
    assert_eq!(
        u64::from_le_bytes(bytes[24..32].try_into().unwrap()),
        bytes.len() as u64
    );

    let header_checksum = Sha256::digest(&bytes[HEADER_SIZE..]);
    assert_eq!(&bytes[32..64], header_checksum.as_slice());
    let file_checksum = Sha256::digest(&bytes);

    let info = inspect(&bytes).expect("inspects");
    assert_eq!(info.magic, "VEXB");
    assert_eq!(info.version.major, VERSION_MAJOR);
    assert_eq!(info.version.minor, VERSION_MINOR);
    assert_eq!(info.flags, 0);
    assert_eq!(info.header_bytes, 64);
    assert_eq!(info.section_table_bytes, 416);
    assert_eq!(info.file_bytes, bytes.len() as u64);
    assert_eq!(info.file_sha256, hex(&file_checksum));
    assert_eq!(info.checksum_sha256, hex(&header_checksum));
    assert_eq!(info.sections.len(), SECTION_COUNT);
    assert_eq!(
        info.sections
            .iter()
            .map(|s| s.kind.as_str())
            .collect::<Vec<_>>(),
        vec![
            "scene",
            "string_data",
            "string_refs",
            "transforms",
            "layers",
            "geometries",
            "path_commands",
            "fills",
            "strokes",
            "dash_values",
            "commands",
            "tracks",
            "keyframes",
        ]
    );
    assert_eq!(info.sections[0].offset, DATA_START as u64);
    let mut previous_end = DATA_START as u64;
    for (index, section) in info.sections.iter().enumerate() {
        assert_eq!(section.id, index as u32 + 1);
        assert_eq!(section.offset % SECTION_ALIGNMENT as u64, 0);
        assert_eq!(section.alignment, SECTION_ALIGNMENT as u32);
        assert!(section.offset >= previous_end);
        assert_eq!(
            section.size,
            u64::from(section.count) * u64::from(section.record_size)
        );
        previous_end = section.offset + section.size;
    }
    assert_eq!(previous_end, bytes.len() as u64);

    let scene_section = &info.sections[0];
    assert_eq!(scene_section.count, 1);
    assert_eq!(scene_section.record_size, 32);
}

#[test]
fn header_errors_are_structured() {
    let bytes = fixture_bytes();

    let error = decode(&bytes[..10]).expect_err("short header");
    assert_eq!(error.code, ErrorCode::BinaryTruncated);

    let mut bad = bytes.clone();
    bad[0] = b'X';
    assert_eq!(decode(&bad).unwrap_err().code, ErrorCode::BinaryMagic);

    let mut bad = bytes.clone();
    write_u32(&mut bad, 4, 2); // major 2, minor unchanged bit pattern in one u32
    bad[4] = 2;
    bad[5] = 0;
    assert_eq!(decode(&bad).unwrap_err().code, ErrorCode::BinaryVersion);

    let mut bad = bytes.clone();
    write_u32(&mut bad, 8, 1);
    assert_eq!(decode(&bad).unwrap_err().code, ErrorCode::BinaryFlags);

    let mut bad = bytes.clone();
    write_u32(&mut bad, 12, SECTION_COUNT as u32 - 1);
    assert_eq!(decode(&bad).unwrap_err().code, ErrorCode::BinarySection);

    let mut bad = bytes.clone();
    write_u32(&mut bad, 20, 1);
    assert_eq!(
        decode(&bad).unwrap_err().code,
        ErrorCode::BinaryReservedValue
    );

    let mut bad = bytes.clone();
    write_u64(&mut bad, 24, bytes.len() as u64 + 1);
    assert_eq!(decode(&bad).unwrap_err().code, ErrorCode::BinaryTruncated);

    let mut bad = bytes.clone();
    bad.push(0);
    assert_eq!(
        decode(&bad).unwrap_err().code,
        ErrorCode::BinaryTrailingBytes
    );

    let mut bad = bytes.clone();
    let last = bad.len() - 1;
    bad[last] ^= 0x01;
    assert_eq!(decode(&bad).unwrap_err().code, ErrorCode::BinaryChecksum);
}

#[test]
fn section_table_errors_are_structured() {
    let bytes = fixture_bytes();
    let info = inspect(&bytes).expect("inspect");
    let commands_index = section_index(&info, "commands");
    let commands_entry = section_table_entry(commands_index);

    let mut bad = bytes.clone();
    write_u32(&mut bad, commands_entry, 99);
    resign(&mut bad);
    assert_eq!(decode(&bad).unwrap_err().code, ErrorCode::BinarySection);

    let mut bad = bytes.clone();
    write_u32(&mut bad, commands_entry + 4, 1);
    resign(&mut bad);
    assert_eq!(decode(&bad).unwrap_err().code, ErrorCode::BinaryFlags);

    let mut bad = bytes.clone();
    let offset = info.sections[commands_index].offset;
    write_u64(&mut bad, commands_entry + 8, offset + 1);
    resign(&mut bad);
    assert_eq!(decode(&bad).unwrap_err().code, ErrorCode::BinaryAlignment);

    let mut bad = bytes.clone();
    let size = info.sections[commands_index].size;
    write_u64(&mut bad, commands_entry + 16, size - 16);
    resign(&mut bad);
    assert_eq!(decode(&bad).unwrap_err().code, ErrorCode::BinarySection);

    let mut bad = bytes.clone();
    write_u32(&mut bad, commands_entry + 28, 7);
    resign(&mut bad);
    assert_eq!(
        decode(&bad).unwrap_err().code,
        ErrorCode::BinaryReservedValue
    );

    // Mutate the first padding byte between two sections, if the fixture has an alignment gap.
    if let Some(padding_offset) = info.sections.windows(2).find_map(|pair| {
        let end = pair[0].offset + pair[0].size;
        if pair[1].offset > end {
            Some(end as usize)
        } else {
            None
        }
    }) {
        let mut bad = bytes.clone();
        bad[padding_offset] = 1;
        resign(&mut bad);
        assert_eq!(
            decode(&bad).unwrap_err().code,
            ErrorCode::BinaryReservedValue
        );
    }
}

#[test]
fn payload_record_errors_are_structured() {
    let bytes = fixture_bytes();
    let info = inspect(&bytes).expect("inspect");

    let commands = &info.sections[section_index(&info, "commands")];
    let mut bad = bytes.clone();
    write_u32(&mut bad, commands.offset as usize, 99);
    resign(&mut bad);
    assert_eq!(decode(&bad).unwrap_err().code, ErrorCode::BinaryRange);

    let string_data = &info.sections[section_index(&info, "string_data")];
    let mut bad = bytes.clone();
    bad[string_data.offset as usize] = 0xff;
    resign(&mut bad);
    assert_eq!(decode(&bad).unwrap_err().code, ErrorCode::BinaryUtf8);

    let scene = &info.sections[section_index(&info, "scene")];
    let mut bad = bytes.clone();
    write_u32(&mut bad, scene.offset as usize, 0); // width = 0
    resign(&mut bad);
    assert_eq!(decode(&bad).unwrap_err().code, ErrorCode::BinaryRange);

    let geometry = &info.sections[section_index(&info, "geometries")];
    let mut bad = bytes.clone();
    write_u32(&mut bad, geometry.offset as usize, 77);
    resign(&mut bad);
    assert_eq!(decode(&bad).unwrap_err().code, ErrorCode::BinaryRange);
}

#[test]
fn encoding_rejects_invalid_lir() {
    let mut lir = fixture_lir();
    lir.layers[0].opacity = f32::NAN;
    let error = encode(&lir).expect_err("NaN opacity is invalid");
    assert_eq!(error.code, ErrorCode::ValidateNumber);
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
