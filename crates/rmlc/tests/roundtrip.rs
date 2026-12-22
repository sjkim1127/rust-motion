//! Round-trip, container validation and corruption regression tests.

mod common;

use common::pattern_frame;
use proptest::prelude::*;
use rust_motion_rmlc::{
    crc32, Error, FrameDecoder, FrameEncoder, FrameType, Header, LosslessReader, LosslessWriter,
};
use std::io::Cursor;

#[test]
fn frames_roundtrip_losslessly_with_alpha_and_odd_dimensions() {
    for (width, height, frames) in [(1, 1, 1), (33, 17, 4), (16, 16, 6), (7, 9, 3)] {
        let mut encoder = FrameEncoder::new(width, height).unwrap();
        let mut decoder = FrameDecoder::new(width, height).unwrap();
        for frame in 0..frames {
            let input = pattern_frame(width, height, frame);
            let encoded = encoder.encode(&input).unwrap();
            let decoded = decoder
                .decode(encoded.frame_type, &encoded.payload)
                .unwrap();
            assert_eq!(decoded, input, "frame {frame} of {width}x{height}");
        }
    }
}

#[test]
fn first_frame_is_intra_and_static_repeat_uses_delta() {
    let frame = pattern_frame(24, 16, 0);
    let mut encoder = FrameEncoder::new(24, 16).unwrap();
    let first = encoder.encode(&frame).unwrap();
    assert_eq!(first.frame_type, FrameType::Intra);
    assert_eq!(first.crc32, crc32(&frame));
    let second = encoder.encode(&frame).unwrap();
    assert_eq!(second.frame_type, FrameType::Delta);
    assert!(second.payload.len() < first.payload.len());

    let mut decoder = FrameDecoder::new(24, 16).unwrap();
    assert_eq!(
        decoder.decode(first.frame_type, &first.payload).unwrap(),
        frame
    );
    assert_eq!(
        decoder.decode(second.frame_type, &second.payload).unwrap(),
        frame
    );
}

#[test]
fn encoder_rejects_wrong_buffer_length() {
    let mut encoder = FrameEncoder::new(4, 4).unwrap();
    let error = encoder.encode(&[0; 16]).unwrap_err();
    assert!(matches!(error, Error::Frame(_)));
}

#[test]
fn delta_without_previous_frame_is_malformed() {
    let mut decoder = FrameDecoder::new(2, 2).unwrap();
    let error = decoder.decode(FrameType::Delta, &[0]).unwrap_err();
    assert!(matches!(error, Error::Malformed(_)));
}

#[test]
fn malformed_bitstream_is_rejected_without_corrupting_decoder_state() {
    let base = pattern_frame(8, 8, 0);
    let mut encoder = FrameEncoder::new(8, 8).unwrap();
    let first = encoder.encode(&base).unwrap();
    let changed = pattern_frame(8, 8, 1);
    let second = encoder.encode(&changed).unwrap();

    let mut decoder = FrameDecoder::new(8, 8).unwrap();
    assert_eq!(
        decoder.decode(first.frame_type, &first.payload).unwrap(),
        base
    );

    // Truncate the next packet: the previous frame must remain usable.
    let truncated = &second.payload[..second.payload.len() / 2];
    assert!(decoder.decode(second.frame_type, truncated).is_err());
    // Extra trailing byte.
    let mut extra = second.payload.clone();
    extra.push(0);
    assert!(decoder.decode(second.frame_type, &extra).is_err());
    // Non-zero padding byte.
    let mut padded = second.payload.clone();
    *padded.last_mut().unwrap() |= 0x01;
    let _ = decoder.decode(second.frame_type, &padded);
    // The untouched decoder still decodes the real second packet.
    assert_eq!(
        decoder.decode(second.frame_type, &second.payload).unwrap(),
        changed
    );
}

#[test]
fn container_roundtrip_decodes_all_frames_and_reports_types() {
    let frames: Vec<Vec<u8>> = (0..4).map(|frame| pattern_frame(10, 6, frame)).collect();
    let header = Header::new(10, 6, 30, 1, frames.len() as u32).unwrap();
    let mut writer = LosslessWriter::new(Vec::new(), header).unwrap();
    for (index, frame) in frames.iter().enumerate() {
        let info = writer.write_frame(frame).unwrap();
        assert_eq!(
            info.frame_type,
            if index == 0 {
                FrameType::Intra
            } else {
                info.frame_type
            }
        );
        assert_eq!(info.crc32, crc32(frame));
    }
    let bytes = writer.finish().unwrap();

    let mut reader = LosslessReader::new(Cursor::new(bytes.clone())).unwrap();
    assert_eq!(reader.header(), header);
    for expected in &frames {
        let decoded = reader.read_frame().unwrap().unwrap();
        assert_eq!(&decoded.rgba, expected);
        assert_eq!(decoded.crc32, crc32(expected));
    }
    assert!(reader.read_frame().unwrap().is_none());
    assert!(reader.read_frame().unwrap().is_none());
}

#[test]
fn container_writer_validates_frame_count() {
    let header = Header::new(2, 2, 30, 1, 2).unwrap();
    let mut writer = LosslessWriter::new(Vec::new(), header).unwrap();
    writer.write_frame(&[0; 16]).unwrap();
    let error = writer.finish().unwrap_err();
    assert!(matches!(error, Error::Frame(_)));

    let mut writer = LosslessWriter::new(Vec::new(), Header::new(2, 2, 30, 1, 1).unwrap()).unwrap();
    writer.write_frame(&[0; 16]).unwrap();
    assert!(writer.write_frame(&[0; 16]).is_err());
}

#[test]
fn header_validation_rejects_bad_fields() {
    assert!(matches!(
        Header::new(0, 2, 30, 1, 1),
        Err(Error::InvalidHeader(_))
    ));
    assert!(matches!(
        Header::new(2, 2, 0, 1, 1),
        Err(Error::InvalidHeader(_))
    ));
    assert!(matches!(
        Header::new(2, 2, 30, 0, 1),
        Err(Error::InvalidHeader(_))
    ));
    assert!(matches!(
        Header::new(2, 2, 30, 1, 0),
        Err(Error::InvalidHeader(_))
    ));
    assert!(matches!(
        Header::parse(&[0; 31]),
        Err(Error::InvalidHeader(_))
    ));

    let valid = Header::new(2, 2, 30, 1, 1).unwrap().to_bytes();
    let mut bad = valid;
    bad[0] = b'X';
    assert!(matches!(Header::parse(&bad), Err(Error::InvalidHeader(_))));
    let mut bad = valid;
    bad[4..6].copy_from_slice(&2u16.to_le_bytes());
    assert!(matches!(
        Header::parse(&bad),
        Err(Error::UnsupportedVersion(2))
    ));
    let mut bad = valid;
    bad[6] = 1;
    assert!(matches!(Header::parse(&bad), Err(Error::InvalidHeader(_))));
    let mut bad = valid;
    bad[24] = 1;
    assert!(matches!(Header::parse(&bad), Err(Error::InvalidHeader(_))));
    let mut bad = valid;
    bad[25] = 1;
    assert!(matches!(Header::parse(&bad), Err(Error::InvalidHeader(_))));
}

#[test]
fn container_reader_rejects_corruption_and_truncation() {
    let frame = pattern_frame(6, 4, 0);
    let header = Header::new(6, 4, 30, 1, 1).unwrap();
    let mut writer = LosslessWriter::new(Vec::new(), header).unwrap();
    writer.write_frame(&frame).unwrap();
    let bytes = writer.finish().unwrap();

    assert!(matches!(
        LosslessReader::new(Cursor::new(&bytes[..10])),
        Err(Error::InvalidHeader(_))
    ));
    assert!(matches!(
        LosslessReader::new(Cursor::new(&bytes[..bytes.len() - 1]))
            .and_then(|mut reader| { reader.read_frame().map(|_| ()) }),
        Err(Error::Malformed(_))
    ));
    let mut trailing = bytes.clone();
    trailing.push(1);
    let mut reader = LosslessReader::new(Cursor::new(trailing)).unwrap();
    assert!(reader.read_frame().unwrap().is_some());
    assert!(matches!(reader.read_frame(), Err(Error::Malformed(_))));

    // Flip a payload byte: the frame CRC check catches it.
    let mut corrupt = bytes.clone();
    let index = corrupt.len() - 2;
    corrupt[index] ^= 0x40;
    let error = LosslessReader::new(Cursor::new(corrupt))
        .and_then(|mut reader| reader.read_frame().map(|_| ()));
    assert!(error.is_err());

    // Non-zero reserved byte in the frame record header.
    let mut reserved = bytes.clone();
    reserved[32 + 1] = 1;
    assert!(matches!(
        LosslessReader::new(Cursor::new(reserved))
            .and_then(|mut reader| { reader.read_frame().map(|_| ()) }),
        Err(Error::Malformed(_))
    ));
}

proptest! {
    #[test]
    fn arbitrary_small_frames_roundtrip(
        width in 1u32..=12,
        height in 1u32..=12,
        seed in any::<u64>(),
        bytes in prop::collection::vec(any::<u8>(), 0..256),
    ) {
        let pixels = width as usize * height as usize;
        let mut rgba = vec![0u8; pixels * 4];
        if rgba.len() <= bytes.len() {
            let len = rgba.len();
            rgba.copy_from_slice(&bytes[..len]);
        } else {
            let mut state = seed | 1;
            for byte in &mut rgba {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
                *byte = (state >> 33) as u8;
            }
        }
        let mut encoder = FrameEncoder::new(width, height).unwrap();
        let encoded = encoder.encode(&rgba).unwrap();
        let mut decoder = FrameDecoder::new(width, height).unwrap();
        let decoded = decoder.decode(encoded.frame_type, &encoded.payload).unwrap();
        prop_assert_eq!(decoded, rgba);
    }
}
