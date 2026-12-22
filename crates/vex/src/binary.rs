//! Versioned VEX v1 binary container encoder, decoder and structural validator.
//!
//! Layout (all integers little-endian):
//!
//! - 64-byte header: magic `VEXB`, major/minor version, flags, section count, header size,
//!   reserved word, total file size and a SHA-256 checksum over bytes `64..file_size`;
//! - 12 fixed 32-byte section entries in canonical order;
//! - section payloads aligned to 16 bytes with zero padding.
//!
//! Encoding is deterministic and validates the LIR first. Decoding verifies the checksum, rejects
//! malformed ranges/records and runs [`crate::validate::validate_lir`] before returning a value, so
//! callers can trust decoded LIR indices without rechecking them.

use crate::error::{Diagnostic, ErrorCode};
use crate::hir::{
    CircleGeometry, Color, Easing, EllipseGeometry, Fill, FillRule, FrameRate, Geometry, Keyframe,
    KeyframeValue, LineCap, LineJoin, PathCommand, PathGeometry, RectGeometry, Stroke, Transform,
};
use crate::limits::{
    MAX_BINARY_BYTES, MAX_COMMANDS, MAX_DASH_VALUES, MAX_ID_LEN, MAX_KEYFRAMES, MAX_LAYERS,
    MAX_NODES, MAX_PATH_COMMANDS, MAX_SOURCE_BYTES, MAX_TRACKS,
};
use crate::lir::{Command, Layer, Lir, LirTrack, TrackTarget};
use crate::validate::validate_lir;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;

/// Binary file magic.
pub const MAGIC: [u8; 4] = *b"VEXB";
/// Supported major version.
pub const VERSION_MAJOR: u16 = 1;
/// Supported minor version.
pub const VERSION_MINOR: u16 = 0;
/// Fixed header size in bytes.
pub const HEADER_SIZE: usize = 64;
/// Fixed section table entry size in bytes.
pub const SECTION_TABLE_ENTRY_SIZE: usize = 32;
/// Every section payload starts at a multiple of this many bytes.
pub const SECTION_ALIGNMENT: usize = 16;
/// The canonical number of sections in a v1 file.
pub const SECTION_COUNT: usize = 13;
/// Size of the section table and the first possible payload offset.
pub const DATA_START: usize = HEADER_SIZE + SECTION_TABLE_ENTRY_SIZE * SECTION_COUNT;

/// Binary version record serialized in inspection reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BinaryVersion {
    pub major: u16,
    pub minor: u16,
}

/// One section description from the v1 section table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SectionInfo {
    pub kind: String,
    pub id: u32,
    pub offset: u64,
    pub size: u64,
    pub count: u32,
    pub record_size: u32,
    pub alignment: u32,
}

/// Validated container metadata returned by [`inspect`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerInfo {
    pub magic: String,
    pub version: BinaryVersion,
    pub flags: u32,
    pub header_bytes: u32,
    pub section_table_bytes: u32,
    pub file_bytes: u64,
    /// SHA-256 stored in the header, covering bytes from the end of the header to the file end.
    pub checksum_sha256: String,
    /// SHA-256 of the complete file.
    pub file_sha256: String,
    pub sections: Vec<SectionInfo>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
enum Kind {
    Scene = 1,
    StringData = 2,
    StringRefs = 3,
    Transforms = 4,
    Layers = 5,
    Geometries = 6,
    PathCommands = 7,
    Fills = 8,
    Strokes = 9,
    DashValues = 10,
    Commands = 11,
    Tracks = 12,
    Keyframes = 13,
}

impl Kind {
    const ALL: [Kind; SECTION_COUNT] = [
        Kind::Scene,
        Kind::StringData,
        Kind::StringRefs,
        Kind::Transforms,
        Kind::Layers,
        Kind::Geometries,
        Kind::PathCommands,
        Kind::Fills,
        Kind::Strokes,
        Kind::DashValues,
        Kind::Commands,
        Kind::Tracks,
        Kind::Keyframes,
    ];

    fn id(self) -> u32 {
        self as u32
    }

    fn name(self) -> &'static str {
        match self {
            Kind::Scene => "scene",
            Kind::StringData => "string_data",
            Kind::StringRefs => "string_refs",
            Kind::Transforms => "transforms",
            Kind::Layers => "layers",
            Kind::Geometries => "geometries",
            Kind::PathCommands => "path_commands",
            Kind::Fills => "fills",
            Kind::Strokes => "strokes",
            Kind::DashValues => "dash_values",
            Kind::Commands => "commands",
            Kind::Tracks => "tracks",
            Kind::Keyframes => "keyframes",
        }
    }

    fn record_size(self) -> u32 {
        match self {
            Kind::Scene => 32,
            Kind::StringData => 1,
            Kind::StringRefs => 8,
            Kind::Transforms => 32,
            Kind::Layers => 16,
            Kind::Geometries => 48,
            Kind::PathCommands => 32,
            Kind::Fills => 8,
            Kind::Strokes => 32,
            Kind::DashValues => 4,
            Kind::Commands => 16,
            Kind::Tracks => 16,
            Kind::Keyframes => 16,
        }
    }

    fn count_limit(self) -> usize {
        match self {
            Kind::Scene => 1,
            Kind::StringData => MAX_SOURCE_BYTES,
            Kind::StringRefs => MAX_LAYERS,
            Kind::Transforms => MAX_NODES,
            Kind::Layers => MAX_LAYERS,
            Kind::Geometries => MAX_NODES,
            Kind::PathCommands => MAX_PATH_COMMANDS,
            Kind::Fills => MAX_NODES,
            Kind::Strokes => MAX_NODES,
            Kind::DashValues => MAX_DASH_VALUES,
            Kind::Commands => MAX_COMMANDS,
            Kind::Tracks => MAX_TRACKS,
            Kind::Keyframes => MAX_KEYFRAMES,
        }
    }
}

struct SectionBuffer {
    kind: Kind,
    count: u32,
    bytes: Vec<u8>,
}

/// Encode a LIR scene into a canonical VEX v1 binary file.
///
/// The LIR is validated first. The encoder never emits NaN/Inf, non-zero reserved fields or
/// non-zero padding, and writes `-0.0` as `+0.0`, so identical LIR produces identical bytes.
pub fn encode(lir: &Lir) -> Result<Vec<u8>, Diagnostic> {
    let diagnostics = validate_lir(lir);
    if let Some(diagnostic) = diagnostics.into_iter().next() {
        return Err(diagnostic);
    }
    build_file(lir)
}

/// Decode and fully validate a VEX v1 binary file.
pub fn decode(bytes: &[u8]) -> Result<Lir, Diagnostic> {
    decode_with_info(bytes).map(|(_, lir)| lir)
}

/// Validate a binary file and return its container metadata.
pub fn inspect(bytes: &[u8]) -> Result<ContainerInfo, Diagnostic> {
    decode_with_info(bytes).map(|(info, _)| info)
}

fn build_file(lir: &Lir) -> Result<Vec<u8>, Diagnostic> {
    // String data and refs: one contiguous UTF-8 label per layer, in layer order.
    let mut string_data = Vec::new();
    let mut string_refs = Vec::with_capacity(lir.layers.len() * 8);
    for layer in &lir.layers {
        let label = layer.label.as_bytes();
        let offset = u32::try_from(string_data.len()).map_err(|_| {
            Diagnostic::new(
                ErrorCode::ValidateLimit,
                "string data exceeds the u32 offset range",
            )
        })?;
        let length = u32::try_from(label.len()).map_err(|_| {
            Diagnostic::new(
                ErrorCode::ValidateLimit,
                "layer label exceeds the u32 length range",
            )
        })?;
        string_data.extend_from_slice(label);
        push_u32(&mut string_refs, offset);
        push_u32(&mut string_refs, length);
    }

    let mut transforms = Vec::with_capacity(lir.transforms.len() * 32);
    for transform in &lir.transforms {
        write_transform(&mut transforms, transform);
    }

    let mut layers = Vec::with_capacity(lir.layers.len() * 16);
    for (index, layer) in lir.layers.iter().enumerate() {
        let label_ref = u32::try_from(index)
            .map_err(|_| Diagnostic::new(ErrorCode::ValidateLimit, "layer count exceeds u32"))?;
        push_u32(&mut layers, label_ref);
        push_u32(&mut layers, layer.transform);
        push_f32(&mut layers, layer.opacity);
        push_u32(&mut layers, 0);
    }

    let mut path_commands = Vec::new();
    let mut geometries = Vec::with_capacity(lir.geometries.len() * 48);
    for geometry in &lir.geometries {
        write_geometry(&mut geometries, geometry, &mut path_commands)?;
    }

    let mut fills = Vec::with_capacity(lir.fills.len() * 8);
    for fill in &lir.fills {
        fills.push(fill.color.r);
        fills.push(fill.color.g);
        fills.push(fill.color.b);
        fills.push(fill.color.a);
        fills.push(match fill.rule {
            FillRule::NonZero => 0,
            FillRule::EvenOdd => 1,
        });
        fills.extend_from_slice(&[0, 0, 0]);
    }

    let mut dashes = Vec::new();
    let mut strokes = Vec::with_capacity(lir.strokes.len() * 32);
    for stroke in &lir.strokes {
        let start = u32::try_from(dashes.len() / 4).map_err(|_| {
            Diagnostic::new(
                ErrorCode::ValidateLimit,
                "dash table exceeds u32 index range",
            )
        })?;
        let count = u32::try_from(stroke.dash.len()).map_err(|_| {
            Diagnostic::new(ErrorCode::ValidateLimit, "stroke dash length exceeds u32")
        })?;
        for value in &stroke.dash {
            push_f32(&mut dashes, *value);
        }
        strokes.push(stroke.color.r);
        strokes.push(stroke.color.g);
        strokes.push(stroke.color.b);
        strokes.push(stroke.color.a);
        strokes.push(line_cap_id(stroke.cap));
        strokes.push(line_join_id(stroke.join));
        strokes.extend_from_slice(&[0, 0]);
        push_f32(&mut strokes, stroke.width);
        push_f32(&mut strokes, stroke.miter_limit);
        push_u32(&mut strokes, start);
        push_u32(&mut strokes, count);
        push_f32(&mut strokes, stroke.dash_offset);
        push_u32(&mut strokes, 0);
    }

    let mut commands = Vec::with_capacity(lir.commands.len() * 16);
    for command in &lir.commands {
        match *command {
            Command::PushLayer { layer } => {
                push_u32(&mut commands, 1);
                push_u32(&mut commands, layer);
                push_u32(&mut commands, 0);
                push_u32(&mut commands, 0);
            }
            Command::Draw {
                geometry,
                fill,
                stroke,
            } => {
                push_u32(&mut commands, 2);
                push_u32(&mut commands, geometry);
                push_u32(&mut commands, fill.unwrap_or(u32::MAX));
                push_u32(&mut commands, stroke.unwrap_or(u32::MAX));
            }
            Command::PopLayer => {
                push_u32(&mut commands, 3);
                push_u32(&mut commands, 0);
                push_u32(&mut commands, 0);
                push_u32(&mut commands, 0);
            }
        }
    }

    let mut tracks = Vec::with_capacity(lir.tracks.len() * 16);
    let mut keyframes = Vec::new();
    for track in &lir.tracks {
        let start = u32::try_from(keyframes.len() / 16).map_err(|_| {
            Diagnostic::new(
                ErrorCode::ValidateLimit,
                "keyframe table exceeds u32 index range",
            )
        })?;
        let count = u32::try_from(track.keyframes.len()).map_err(|_| {
            Diagnostic::new(ErrorCode::ValidateLimit, "track keyframe count exceeds u32")
        })?;
        for keyframe in &track.keyframes {
            write_keyframe(&mut keyframes, track.target, keyframe)?;
        }
        push_u32(&mut tracks, track_target_kind(track.target));
        push_u32(&mut tracks, track.target.index());
        push_u32(&mut tracks, start);
        push_u32(&mut tracks, count);
    }

    let mut scene_record = Vec::with_capacity(32);
    push_u32(&mut scene_record, lir.width);
    push_u32(&mut scene_record, lir.height);
    push_u32(&mut scene_record, lir.fps.num);
    push_u32(&mut scene_record, lir.fps.den);
    push_u32(&mut scene_record, lir.duration_frames);
    push_u32(&mut scene_record, 0);
    scene_record.extend_from_slice(&[
        lir.background.r,
        lir.background.g,
        lir.background.b,
        lir.background.a,
        0,
        0,
        0,
        0,
    ]);

    let sections = vec![
        SectionBuffer {
            kind: Kind::Scene,
            count: 1,
            bytes: scene_record,
        },
        SectionBuffer {
            kind: Kind::StringData,
            count: u32_from_len(string_data.len())?,
            bytes: string_data,
        },
        SectionBuffer {
            kind: Kind::StringRefs,
            count: u32_from_len(lir.layers.len())?,
            bytes: string_refs,
        },
        SectionBuffer {
            kind: Kind::Transforms,
            count: u32_from_len(lir.transforms.len())?,
            bytes: transforms,
        },
        SectionBuffer {
            kind: Kind::Layers,
            count: u32_from_len(lir.layers.len())?,
            bytes: layers,
        },
        SectionBuffer {
            kind: Kind::Geometries,
            count: u32_from_len(lir.geometries.len())?,
            bytes: geometries,
        },
        SectionBuffer {
            kind: Kind::PathCommands,
            count: u32_from_len(path_commands.len() / 32)?,
            bytes: path_commands,
        },
        SectionBuffer {
            kind: Kind::Fills,
            count: u32_from_len(lir.fills.len())?,
            bytes: fills,
        },
        SectionBuffer {
            kind: Kind::Strokes,
            count: u32_from_len(lir.strokes.len())?,
            bytes: strokes,
        },
        SectionBuffer {
            kind: Kind::DashValues,
            count: u32_from_len(dashes.len() / 4)?,
            bytes: dashes,
        },
        SectionBuffer {
            kind: Kind::Commands,
            count: u32_from_len(lir.commands.len())?,
            bytes: commands,
        },
        SectionBuffer {
            kind: Kind::Tracks,
            count: u32_from_len(lir.tracks.len())?,
            bytes: tracks,
        },
        SectionBuffer {
            kind: Kind::Keyframes,
            count: u32_from_len(keyframes.len() / 16)?,
            bytes: keyframes,
        },
    ];

    let mut offsets = Vec::with_capacity(SECTION_COUNT);
    let mut cursor = align_up(DATA_START, SECTION_ALIGNMENT);
    for (index, section) in sections.iter().enumerate() {
        offsets.push(cursor);
        cursor = cursor.checked_add(section.bytes.len()).ok_or_else(|| {
            Diagnostic::new(ErrorCode::ValidateLimit, "binary size overflows usize")
        })?;
        if index + 1 < sections.len() {
            cursor = align_up(cursor, SECTION_ALIGNMENT);
        }
    }
    let file_size = cursor;
    if file_size > MAX_BINARY_BYTES {
        return Err(Diagnostic::new(
            ErrorCode::ValidateLimit,
            format!(
                "compiled binary is {file_size} bytes; the v1 limit is {MAX_BINARY_BYTES} bytes"
            ),
        ));
    }

    let mut file = Vec::with_capacity(file_size);
    file.extend_from_slice(&MAGIC);
    push_u16(&mut file, VERSION_MAJOR);
    push_u16(&mut file, VERSION_MINOR);
    push_u32(&mut file, 0); // flags
    push_u32(&mut file, SECTION_COUNT as u32);
    push_u32(&mut file, HEADER_SIZE as u32);
    push_u32(&mut file, 0); // reserved
    push_u64(&mut file, file_size as u64);
    file.extend_from_slice(&[0u8; 32]); // checksum placeholder
    debug_assert_eq!(file.len(), HEADER_SIZE);

    for (section, offset) in sections.iter().zip(&offsets) {
        push_u32(&mut file, section.kind.id());
        push_u32(&mut file, 0); // flags
        push_u64(&mut file, *offset as u64);
        push_u64(&mut file, section.bytes.len() as u64);
        push_u32(&mut file, section.count);
        push_u32(&mut file, 0); // reserved
    }
    debug_assert_eq!(file.len(), DATA_START);

    for (section, offset) in sections.iter().zip(&offsets) {
        let target = *offset;
        if file.len() < target {
            file.resize(target, 0);
        }
        debug_assert_eq!(file.len(), target);
        file.extend_from_slice(&section.bytes);
    }
    if file.len() < file_size {
        file.resize(file_size, 0);
    }
    debug_assert_eq!(file.len(), file_size);

    let checksum = Sha256::digest(&file[HEADER_SIZE..]);
    file[32..64].copy_from_slice(&checksum);

    Ok(file)
}

fn u32_from_len(len: usize) -> Result<u32, Diagnostic> {
    u32::try_from(len).map_err(|_| Diagnostic::new(ErrorCode::ValidateLimit, "count exceeds u32"))
}

fn write_transform(bytes: &mut Vec<u8>, transform: &Transform) {
    push_f32(bytes, transform.translate_x);
    push_f32(bytes, transform.translate_y);
    push_f32(bytes, transform.scale_x);
    push_f32(bytes, transform.scale_y);
    push_f32(bytes, transform.rotate);
    push_f32(bytes, transform.origin_x);
    push_f32(bytes, transform.origin_y);
    push_u32(bytes, 0);
}

fn write_geometry(
    bytes: &mut Vec<u8>,
    geometry: &Geometry,
    path_commands: &mut Vec<u8>,
) -> Result<(), Diagnostic> {
    let (tag, path_start, path_count, coords): (u32, u32, u32, [f32; 8]) = match geometry {
        Geometry::Rect(rect) => (
            1,
            0,
            0,
            [
                rect.x,
                rect.y,
                rect.width,
                rect.height,
                rect.corner_radii[0],
                rect.corner_radii[1],
                rect.corner_radii[2],
                rect.corner_radii[3],
            ],
        ),
        Geometry::Circle(circle) => (
            2,
            0,
            0,
            [circle.cx, circle.cy, circle.radius, 0.0, 0.0, 0.0, 0.0, 0.0],
        ),
        Geometry::Ellipse(ellipse) => (
            3,
            0,
            0,
            [
                ellipse.cx, ellipse.cy, ellipse.rx, ellipse.ry, 0.0, 0.0, 0.0, 0.0,
            ],
        ),
        Geometry::Path(path) => {
            let start = u32::try_from(path_commands.len() / 32).map_err(|_| {
                Diagnostic::new(ErrorCode::ValidateLimit, "path command table exceeds u32")
            })?;
            let count = u32::try_from(path.commands.len()).map_err(|_| {
                Diagnostic::new(ErrorCode::ValidateLimit, "path command count exceeds u32")
            })?;
            for command in &path.commands {
                write_path_command(path_commands, *command);
            }
            (4, start, count, [0.0; 8])
        }
    };
    push_u32(bytes, tag);
    push_u32(bytes, path_start);
    push_u32(bytes, path_count);
    push_u32(bytes, 0);
    for value in coords {
        push_f32(bytes, value);
    }
    Ok(())
}

fn write_path_command(bytes: &mut Vec<u8>, command: PathCommand) {
    let (tag, coords) = match command {
        PathCommand::Move { x, y } => (1u32, [x, y, 0.0, 0.0, 0.0, 0.0]),
        PathCommand::Line { x, y } => (2, [x, y, 0.0, 0.0, 0.0, 0.0]),
        PathCommand::Quad { cx, cy, x, y } => (3, [cx, cy, x, y, 0.0, 0.0]),
        PathCommand::Cubic {
            c1x,
            c1y,
            c2x,
            c2y,
            x,
            y,
        } => (4, [c1x, c1y, c2x, c2y, x, y]),
        PathCommand::Close => (5, [0.0; 6]),
    };
    push_u32(bytes, tag);
    push_u32(bytes, 0);
    for value in coords {
        push_f32(bytes, value);
    }
}

fn write_keyframe(
    bytes: &mut Vec<u8>,
    target: TrackTarget,
    keyframe: &Keyframe,
) -> Result<(), Diagnostic> {
    push_u32(bytes, keyframe.frame);
    push_u32(bytes, easing_id(keyframe.easing));
    match (target.is_color(), &keyframe.value) {
        (true, KeyframeValue::Color(color)) => {
            bytes.extend_from_slice(&[color.r, color.g, color.b, color.a]);
        }
        (false, KeyframeValue::Scalar(value)) => {
            push_f32(bytes, *value);
        }
        _ => {
            return Err(Diagnostic::new(
                ErrorCode::ValidateAnimation,
                format!(
                    "keyframe value type does not match target {}",
                    target.kind_name()
                ),
            ));
        }
    }
    push_u32(bytes, 0);
    Ok(())
}

fn line_cap_id(cap: LineCap) -> u8 {
    match cap {
        LineCap::Butt => 0,
        LineCap::Round => 1,
        LineCap::Square => 2,
    }
}

fn line_join_id(join: LineJoin) -> u8 {
    match join {
        LineJoin::Miter => 0,
        LineJoin::Round => 1,
        LineJoin::Bevel => 2,
    }
}

fn easing_id(easing: Easing) -> u32 {
    match easing {
        Easing::Linear => 0,
        Easing::EaseIn => 1,
        Easing::EaseOut => 2,
        Easing::EaseInOut => 3,
        Easing::Hold => 4,
    }
}

fn track_target_kind(target: TrackTarget) -> u32 {
    match target {
        TrackTarget::LayerOpacity(_) => 1,
        TrackTarget::TransformTranslateX(_) => 2,
        TrackTarget::TransformTranslateY(_) => 3,
        TrackTarget::TransformScaleX(_) => 4,
        TrackTarget::TransformScaleY(_) => 5,
        TrackTarget::TransformRotate(_) => 6,
        TrackTarget::FillColor(_) => 7,
        TrackTarget::StrokeColor(_) => 8,
        TrackTarget::StrokeWidth(_) => 9,
    }
}

fn target_from_kind(kind: u32, index: u32) -> Option<TrackTarget> {
    Some(match kind {
        1 => TrackTarget::LayerOpacity(index),
        2 => TrackTarget::TransformTranslateX(index),
        3 => TrackTarget::TransformTranslateY(index),
        4 => TrackTarget::TransformScaleX(index),
        5 => TrackTarget::TransformScaleY(index),
        6 => TrackTarget::TransformRotate(index),
        7 => TrackTarget::FillColor(index),
        8 => TrackTarget::StrokeColor(index),
        9 => TrackTarget::StrokeWidth(index),
        _ => return None,
    })
}

fn easing_from_id(id: u32) -> Option<Easing> {
    Some(match id {
        0 => Easing::Linear,
        1 => Easing::EaseIn,
        2 => Easing::EaseOut,
        3 => Easing::EaseInOut,
        4 => Easing::Hold,
        _ => return None,
    })
}

fn push_u16(bytes: &mut Vec<u8>, value: u16) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn push_u32(bytes: &mut Vec<u8>, value: u32) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn push_u64(bytes: &mut Vec<u8>, value: u64) {
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn push_f32(bytes: &mut Vec<u8>, value: f32) {
    let value = if value == 0.0 { 0.0 } else { value };
    bytes.extend_from_slice(&value.to_le_bytes());
}

fn align_up(value: usize, alignment: usize) -> usize {
    let remainder = value % alignment;
    if remainder == 0 {
        value
    } else {
        value + (alignment - remainder)
    }
}

fn binary_error(code: ErrorCode, message: impl Into<String>, hint: Option<&str>) -> Diagnostic {
    let mut diagnostic = Diagnostic::new(code, message);
    if let Some(hint) = hint {
        diagnostic = diagnostic.with_hint(hint);
    }
    diagnostic
}

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut out, byte| {
            let _ = write!(out, "{byte:02x}");
            out
        })
}

struct Reader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], Diagnostic> {
        let end = self.pos.checked_add(len).ok_or_else(|| {
            binary_error(
                ErrorCode::BinaryTruncated,
                "record length overflows the address space",
                None,
            )
        })?;
        let slice = self.bytes.get(self.pos..end).ok_or_else(|| {
            binary_error(
                ErrorCode::BinaryTruncated,
                "record payload ends before the declared size",
                Some("the section table size and count must match the file layout"),
            )
        })?;
        self.pos = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, Diagnostic> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, Diagnostic> {
        let bytes = self.take(2)?;
        let mut array = [0u8; 2];
        array.copy_from_slice(bytes);
        Ok(u16::from_le_bytes(array))
    }

    fn u32(&mut self) -> Result<u32, Diagnostic> {
        let bytes = self.take(4)?;
        let mut array = [0u8; 4];
        array.copy_from_slice(bytes);
        Ok(u32::from_le_bytes(array))
    }

    fn u64(&mut self) -> Result<u64, Diagnostic> {
        let bytes = self.take(8)?;
        let mut array = [0u8; 8];
        array.copy_from_slice(bytes);
        Ok(u64::from_le_bytes(array))
    }

    fn f32(&mut self) -> Result<f32, Diagnostic> {
        let bytes = self.take(4)?;
        let mut array = [0u8; 4];
        array.copy_from_slice(bytes);
        Ok(f32::from_le_bytes(array))
    }

    fn finish(&self, what: &str) -> Result<(), Diagnostic> {
        if self.pos == self.bytes.len() {
            Ok(())
        } else {
            Err(binary_error(
                ErrorCode::BinarySection,
                format!(
                    "{what}: {} trailing byte(s) in a fixed-size section payload",
                    self.bytes.len().saturating_sub(self.pos)
                ),
                None,
            ))
        }
    }
}

fn require_zero(value: u64, field: &str) -> Result<(), Diagnostic> {
    if value == 0 {
        Ok(())
    } else {
        Err(binary_error(
            ErrorCode::BinaryReservedValue,
            format!("{field} must be zero in v1, found {value}"),
            Some("v1 reserves this field for future versions; encoders write zero"),
        ))
    }
}

/// Take `count` records from what is left of a v1 limit.
///
/// Records may reference overlapping ranges of a shared table, so the total that decoding copies
/// must be checked before copying; the size of the table itself does not bound it.
fn take_from_limit(remaining: &mut usize, count: usize, what: &str) -> Result<(), Diagnostic> {
    *remaining = remaining.checked_sub(count).ok_or_else(|| {
        binary_error(
            ErrorCode::ValidateLimit,
            format!("records reference more {what} than the v1 limit"),
            None,
        )
    })?;
    Ok(())
}

fn payload_at<'a>(payloads: &[&'a [u8]], index: usize) -> Result<&'a [u8], Diagnostic> {
    payloads.get(index).copied().ok_or_else(|| {
        binary_error(
            ErrorCode::BinarySection,
            "section table is missing a required section",
            None,
        )
    })
}

fn count_at(infos: &[SectionInfo], index: usize) -> usize {
    infos
        .get(index)
        .map(|info| info.count as usize)
        .unwrap_or(0)
}

fn decode_with_info(bytes: &[u8]) -> Result<(ContainerInfo, Lir), Diagnostic> {
    if bytes.len() > MAX_BINARY_BYTES {
        return Err(Diagnostic::new(
            ErrorCode::ValidateLimit,
            format!(
                "binary is {} bytes; the v1 limit is {MAX_BINARY_BYTES} bytes",
                bytes.len()
            ),
        ));
    }
    if bytes.len() < HEADER_SIZE {
        return Err(binary_error(
            ErrorCode::BinaryTruncated,
            format!(
                "binary has {} bytes; the v1 header requires {HEADER_SIZE} bytes",
                bytes.len()
            ),
            Some("a complete file starts with the 64-byte VEXB header"),
        ));
    }
    if bytes.get(0..4) != Some(MAGIC.as_slice()) {
        return Err(binary_error(
            ErrorCode::BinaryMagic,
            "missing VEXB magic at byte offset 0",
            Some("the header starts with the ASCII bytes VEXB"),
        ));
    }
    let header_tail = bytes
        .get(4..HEADER_SIZE)
        .ok_or_else(|| binary_error(ErrorCode::BinaryTruncated, "truncated VEX header", None))?;
    let mut header = Reader::new(header_tail);
    let major = header.u16()?;
    let minor = header.u16()?;
    let flags = header.u32()?;
    let section_count = header.u32()?;
    let header_size = header.u32()?;
    let reserved = header.u32()?;
    let file_size = header.u64()?;
    let stored_checksum = header.take(32)?;
    header.finish("header")?;

    if flags != 0 {
        return Err(binary_error(
            ErrorCode::BinaryFlags,
            format!("unsupported header flags 0x{flags:08x}"),
            Some("v1 requires flags to be zero"),
        ));
    }
    if major != VERSION_MAJOR || minor != VERSION_MINOR {
        return Err(binary_error(
            ErrorCode::BinaryVersion,
            format!(
                "unsupported VEX binary version {major}.{minor}; this build reads {VERSION_MAJOR}.{VERSION_MINOR}"
            ),
            Some("recompile the source with this Rust Motion version"),
        ));
    }
    if section_count as usize != SECTION_COUNT {
        return Err(binary_error(
            ErrorCode::BinarySection,
            format!(
                "header declares {section_count} sections; VEX v1 requires exactly {SECTION_COUNT}"
            ),
            Some("v1 files contain the twelve fixed sections listed in the specification"),
        ));
    }
    if header_size as usize != HEADER_SIZE {
        return Err(binary_error(
            ErrorCode::BinarySection,
            format!("header_size is {header_size}; VEX v1 requires {HEADER_SIZE}"),
            None,
        ));
    }
    if reserved != 0 {
        return Err(binary_error(
            ErrorCode::BinaryReservedValue,
            format!("header reserved field must be zero, found {reserved}"),
            None,
        ));
    }
    let actual_len = bytes.len() as u64;
    if file_size > actual_len {
        return Err(binary_error(
            ErrorCode::BinaryTruncated,
            format!("header declares {file_size} bytes but the input has only {actual_len} bytes"),
            None,
        ));
    }
    if file_size < actual_len {
        return Err(binary_error(
            ErrorCode::BinaryTrailingBytes,
            format!(
                "header declares {file_size} bytes but the input has {actual_len} bytes ({} trailing bytes)",
                actual_len - file_size
            ),
            Some("v1 files must not contain trailing data"),
        ));
    }
    if bytes.len() < DATA_START {
        return Err(binary_error(
            ErrorCode::BinaryTruncated,
            format!(
                "file has {} bytes; the header and section table require {DATA_START} bytes",
                bytes.len()
            ),
            None,
        ));
    }
    let computed_checksum = Sha256::digest(&bytes[HEADER_SIZE..]);
    if stored_checksum != computed_checksum.as_slice() {
        return Err(binary_error(
            ErrorCode::BinaryChecksum,
            "SHA-256 header checksum does not match the section table and payload bytes",
            Some("the file is corrupted or was modified without recompiling"),
        ));
    }

    let table_bytes = bytes
        .get(HEADER_SIZE..DATA_START)
        .ok_or_else(|| binary_error(ErrorCode::BinaryTruncated, "truncated section table", None))?;
    let mut table = Reader::new(table_bytes);
    let mut infos = Vec::with_capacity(SECTION_COUNT);
    let mut payloads: Vec<&[u8]> = Vec::with_capacity(SECTION_COUNT);
    let mut previous_end = DATA_START;
    for expected in Kind::ALL {
        let kind_id = table.u32()?;
        if kind_id != expected.id() {
            return Err(binary_error(
                ErrorCode::BinarySection,
                format!(
                    "section {} has kind id {kind_id}; expected {} ({}) in canonical order",
                    infos.len(),
                    expected.id(),
                    expected.name()
                ),
                Some("section entries are ordered by the fixed v1 kind ids 1..12"),
            ));
        }
        let section_flags = table.u32()?;
        if section_flags != 0 {
            return Err(binary_error(
                ErrorCode::BinaryFlags,
                format!(
                    "section {} (flags 0x{section_flags:08x}) has unsupported flags",
                    expected.name()
                ),
                None,
            ));
        }
        let offset = table.u64()?;
        let size = table.u64()?;
        let count = table.u32()?;
        let reserved = table.u32()?;
        if reserved != 0 {
            return Err(binary_error(
                ErrorCode::BinaryReservedValue,
                format!(
                    "section {} entry reserved field must be zero, found {reserved}",
                    expected.name()
                ),
                None,
            ));
        }
        if offset % SECTION_ALIGNMENT as u64 != 0 {
            return Err(binary_error(
                ErrorCode::BinaryAlignment,
                format!(
                    "section {} offset {offset} is not aligned to {SECTION_ALIGNMENT} bytes",
                    expected.name()
                ),
                Some("every section payload starts at a 16-byte boundary"),
            ));
        }
        if offset < DATA_START as u64 {
            return Err(binary_error(
                ErrorCode::BinarySection,
                format!(
                    "section {} offset {offset} overlaps the header and section table",
                    expected.name()
                ),
                None,
            ));
        }
        if offset < previous_end as u64 {
            return Err(binary_error(
                ErrorCode::BinarySection,
                format!(
                    "section {} offset {offset} overlaps the previous section ending at {previous_end}",
                    expected.name()
                ),
                None,
            ));
        }
        let offset_usize = usize::try_from(offset).map_err(|_| {
            binary_error(
                ErrorCode::BinaryRange,
                "section offset does not fit in this platform's address space",
                None,
            )
        })?;
        if offset_usize > previous_end {
            let gap = bytes.get(previous_end..offset_usize).ok_or_else(|| {
                binary_error(
                    ErrorCode::BinaryTruncated,
                    "truncated section padding",
                    None,
                )
            })?;
            if gap.iter().any(|byte| *byte != 0) {
                return Err(binary_error(
                    ErrorCode::BinaryReservedValue,
                    format!(
                        "padding before section {} at offset {offset} is not zeroed",
                        expected.name()
                    ),
                    Some("encoders write zero bytes in alignment padding"),
                ));
            }
        }
        let expected_size = u64::from(count)
            .checked_mul(u64::from(expected.record_size()))
            .ok_or_else(|| {
                binary_error(ErrorCode::BinarySection, "section size overflows u64", None)
            })?;
        if size != expected_size {
            return Err(binary_error(
                ErrorCode::BinarySection,
                format!(
                    "section {} has size {size} for {count} records of {} bytes; expected {expected_size}",
                    expected.name(),
                    expected.record_size()
                ),
                Some("count * record_size must equal the section size for fixed-record sections"),
            ));
        }
        if count as usize > expected.count_limit() {
            return Err(binary_error(
                ErrorCode::BinaryRange,
                format!(
                    "section {} count {count} exceeds the v1 limit {}",
                    expected.name(),
                    expected.count_limit()
                ),
                None,
            ));
        }
        let end = offset.checked_add(size).ok_or_else(|| {
            binary_error(ErrorCode::BinaryRange, "section range overflows u64", None)
        })?;
        if end > actual_len {
            return Err(binary_error(
                ErrorCode::BinaryTruncated,
                format!(
                    "section {} ends at byte {end}, past the {actual_len}-byte file",
                    expected.name()
                ),
                None,
            ));
        }
        let end_usize = usize::try_from(end).map_err(|_| {
            binary_error(
                ErrorCode::BinaryRange,
                "section end does not fit in this platform's address space",
                None,
            )
        })?;
        let payload = bytes.get(offset_usize..end_usize).ok_or_else(|| {
            binary_error(
                ErrorCode::BinaryTruncated,
                format!("section {} payload is truncated", expected.name()),
                None,
            )
        })?;
        payloads.push(payload);
        infos.push(SectionInfo {
            kind: expected.name().to_owned(),
            id: kind_id,
            offset,
            size,
            count,
            record_size: expected.record_size(),
            alignment: SECTION_ALIGNMENT as u32,
        });
        previous_end = end_usize;
    }
    table.finish("section table")?;
    if previous_end != bytes.len() {
        return Err(binary_error(
            ErrorCode::BinaryTrailingBytes,
            format!(
                "{} trailing byte(s) after the last section",
                bytes.len().saturating_sub(previous_end)
            ),
            Some("the last section must end at the declared file size"),
        ));
    }

    // String table.
    let string_data = payload_at(&payloads, 1)?;
    if std::str::from_utf8(string_data).is_err() {
        return Err(binary_error(
            ErrorCode::BinaryUtf8,
            "string_data section is not valid UTF-8",
            None,
        ));
    }
    let mut refs_reader = Reader::new(payload_at(&payloads, 2)?);
    let mut strings = Vec::with_capacity(count_at(&infos, 2));
    for index in 0..count_at(&infos, 2) {
        let offset = refs_reader.u32()? as usize;
        let length = refs_reader.u32()? as usize;
        let end = offset.checked_add(length).ok_or_else(|| {
            binary_error(
                ErrorCode::BinaryRange,
                format!("string ref {index} range overflows"),
                None,
            )
        })?;
        let slice = string_data.get(offset..end).ok_or_else(|| {
            binary_error(
                ErrorCode::BinaryRange,
                format!("string ref {index} points outside the string_data section"),
                None,
            )
        })?;
        if length > MAX_ID_LEN {
            return Err(binary_error(
                ErrorCode::ValidateLimit,
                format!("string ref {index} is {length} bytes; the v1 limit is {MAX_ID_LEN} bytes"),
                None,
            ));
        }
        let text = std::str::from_utf8(slice).map_err(|_| {
            binary_error(
                ErrorCode::BinaryUtf8,
                format!("string ref {index} is not valid UTF-8"),
                None,
            )
        })?;
        strings.push(text.to_owned());
    }
    refs_reader.finish("string_refs")?;

    // Path commands.
    let mut path_reader = Reader::new(payload_at(&payloads, 6)?);
    let mut path_commands = Vec::with_capacity(count_at(&infos, 6));
    for index in 0..count_at(&infos, 6) {
        let tag = path_reader.u32()?;
        let reserved = path_reader.u32()?;
        require_zero(
            u64::from(reserved),
            &format!("path command {index} reserved field"),
        )?;
        let mut coords = [0f32; 6];
        for slot in &mut coords {
            *slot = path_reader.f32()?;
        }
        let [a, b, c, d, e, f] = coords;
        let command = match tag {
            1 => PathCommand::Move { x: a, y: b },
            2 => PathCommand::Line { x: a, y: b },
            3 => PathCommand::Quad {
                cx: a,
                cy: b,
                x: c,
                y: d,
            },
            4 => PathCommand::Cubic {
                c1x: a,
                c1y: b,
                c2x: c,
                c2y: d,
                x: e,
                y: f,
            },
            5 => PathCommand::Close,
            _ => {
                return Err(binary_error(
                    ErrorCode::BinaryRange,
                    format!("path command {index} has unknown tag {tag}"),
                    Some("valid path tags are 1=move, 2=line, 3=quad, 4=cubic, 5=close"),
                ));
            }
        };
        path_commands.push(command);
    }
    path_reader.finish("path_commands")?;

    // Dash values.
    let mut dash_reader = Reader::new(payload_at(&payloads, 9)?);
    let mut dash_values = Vec::with_capacity(count_at(&infos, 9));
    for _ in 0..count_at(&infos, 9) {
        dash_values.push(dash_reader.f32()?);
    }
    dash_reader.finish("dash_values")?;

    // Transforms.
    let mut transform_reader = Reader::new(payload_at(&payloads, 3)?);
    let mut transforms = Vec::with_capacity(count_at(&infos, 3));
    for index in 0..count_at(&infos, 3) {
        let translate_x = transform_reader.f32()?;
        let translate_y = transform_reader.f32()?;
        let scale_x = transform_reader.f32()?;
        let scale_y = transform_reader.f32()?;
        let rotate = transform_reader.f32()?;
        let origin_x = transform_reader.f32()?;
        let origin_y = transform_reader.f32()?;
        let reserved = transform_reader.u32()?;
        require_zero(
            u64::from(reserved),
            &format!("transform {index} reserved field"),
        )?;
        transforms.push(Transform {
            translate_x,
            translate_y,
            scale_x,
            scale_y,
            rotate,
            origin_x,
            origin_y,
        });
    }
    transform_reader.finish("transforms")?;

    // Layers.
    let mut layer_reader = Reader::new(payload_at(&payloads, 4)?);
    let mut layers = Vec::with_capacity(count_at(&infos, 4));
    for index in 0..count_at(&infos, 4) {
        let label_ref = layer_reader.u32()? as usize;
        let transform = layer_reader.u32()?;
        let opacity = layer_reader.f32()?;
        let reserved = layer_reader.u32()?;
        require_zero(
            u64::from(reserved),
            &format!("layer {index} reserved field"),
        )?;
        let label = strings.get(label_ref).cloned().ok_or_else(|| {
            binary_error(
                ErrorCode::BinaryRange,
                format!(
                    "layer {index} label_ref {label_ref} is outside the {} string refs",
                    strings.len()
                ),
                None,
            )
        })?;
        if transform as usize >= transforms.len() {
            return Err(binary_error(
                ErrorCode::BinaryRange,
                format!(
                    "layer {index} transform {transform} is outside the {} transform records",
                    transforms.len()
                ),
                None,
            ));
        }
        layers.push(Layer {
            label,
            transform,
            opacity,
        });
    }
    layer_reader.finish("layers")?;

    // Geometries.
    let mut geometry_reader = Reader::new(payload_at(&payloads, 5)?);
    let mut geometries = Vec::with_capacity(count_at(&infos, 5));
    let mut path_command_limit = MAX_PATH_COMMANDS;
    for index in 0..count_at(&infos, 5) {
        let tag = geometry_reader.u32()?;
        let path_start = geometry_reader.u32()? as usize;
        let path_count = geometry_reader.u32()? as usize;
        let reserved = geometry_reader.u32()?;
        require_zero(
            u64::from(reserved),
            &format!("geometry {index} reserved field"),
        )?;
        let mut coords = [0f32; 8];
        for slot in &mut coords {
            *slot = geometry_reader.f32()?;
        }
        let [a, b, c, d, e, f, g, h] = coords;
        let geometry = match tag {
            1 => {
                if path_start != 0 || path_count != 0 {
                    return Err(binary_error(
                        ErrorCode::BinaryReservedValue,
                        format!("rect geometry {index} must have path_start=0 and path_count=0"),
                        None,
                    ));
                }
                Geometry::Rect(RectGeometry {
                    x: a,
                    y: b,
                    width: c,
                    height: d,
                    corner_radii: [e, f, g, h],
                })
            }
            2 => {
                if path_start != 0 || path_count != 0 {
                    return Err(binary_error(
                        ErrorCode::BinaryReservedValue,
                        format!("circle geometry {index} must have path_start=0 and path_count=0"),
                        None,
                    ));
                }
                Geometry::Circle(CircleGeometry {
                    cx: a,
                    cy: b,
                    radius: c,
                })
            }
            3 => {
                if path_start != 0 || path_count != 0 {
                    return Err(binary_error(
                        ErrorCode::BinaryReservedValue,
                        format!("ellipse geometry {index} must have path_start=0 and path_count=0"),
                        None,
                    ));
                }
                Geometry::Ellipse(EllipseGeometry {
                    cx: a,
                    cy: b,
                    rx: c,
                    ry: d,
                })
            }
            4 => {
                let end = path_start.checked_add(path_count).ok_or_else(|| {
                    binary_error(
                        ErrorCode::BinaryRange,
                        format!("path geometry {index} command range overflows"),
                        None,
                    )
                })?;
                let commands = path_commands.get(path_start..end).ok_or_else(|| {
                    binary_error(
                        ErrorCode::BinaryRange,
                        format!(
                            "path geometry {index} commands {path_start}..{end} are outside the {} path commands",
                            path_commands.len()
                        ),
                        None,
                    )
                })?;
                take_from_limit(&mut path_command_limit, path_count, "path commands")?;
                Geometry::Path(PathGeometry {
                    commands: commands.to_vec(),
                })
            }
            _ => {
                return Err(binary_error(
                    ErrorCode::BinaryRange,
                    format!("geometry {index} has unknown tag {tag}"),
                    Some("valid geometry tags are 1=rect, 2=circle, 3=ellipse, 4=path"),
                ));
            }
        };
        geometries.push(geometry);
    }
    geometry_reader.finish("geometries")?;

    // Fills.
    let mut fill_reader = Reader::new(payload_at(&payloads, 7)?);
    let mut fills = Vec::with_capacity(count_at(&infos, 7));
    for index in 0..count_at(&infos, 7) {
        let r = fill_reader.u8()?;
        let g = fill_reader.u8()?;
        let b = fill_reader.u8()?;
        let a = fill_reader.u8()?;
        let rule = fill_reader.u8()?;
        let padding = fill_reader.take(3)?;
        if padding.iter().any(|byte| *byte != 0) {
            return Err(binary_error(
                ErrorCode::BinaryReservedValue,
                format!("fill {index} padding bytes must be zero"),
                None,
            ));
        }
        let rule = match rule {
            0 => FillRule::NonZero,
            1 => FillRule::EvenOdd,
            other => {
                return Err(binary_error(
                    ErrorCode::BinaryRange,
                    format!("fill {index} has unknown rule id {other}"),
                    Some("valid fill rule ids are 0=nonzero, 1=evenodd"),
                ));
            }
        };
        fills.push(Fill {
            color: Color::rgba(r, g, b, a),
            rule,
        });
    }
    fill_reader.finish("fills")?;

    // Strokes.
    let mut stroke_reader = Reader::new(payload_at(&payloads, 8)?);
    let mut strokes = Vec::with_capacity(count_at(&infos, 8));
    let mut dash_limit = MAX_DASH_VALUES;
    for index in 0..count_at(&infos, 8) {
        let r = stroke_reader.u8()?;
        let g = stroke_reader.u8()?;
        let b = stroke_reader.u8()?;
        let a = stroke_reader.u8()?;
        let cap_id = stroke_reader.u8()?;
        let join_id = stroke_reader.u8()?;
        let pad = stroke_reader.take(2)?;
        if pad.iter().any(|byte| *byte != 0) {
            return Err(binary_error(
                ErrorCode::BinaryReservedValue,
                format!("stroke {index} padding bytes must be zero"),
                None,
            ));
        }
        let cap = match cap_id {
            0 => LineCap::Butt,
            1 => LineCap::Round,
            2 => LineCap::Square,
            other => {
                return Err(binary_error(
                    ErrorCode::BinaryRange,
                    format!("stroke {index} has unknown cap id {other}"),
                    None,
                ));
            }
        };
        let join = match join_id {
            0 => LineJoin::Miter,
            1 => LineJoin::Round,
            2 => LineJoin::Bevel,
            other => {
                return Err(binary_error(
                    ErrorCode::BinaryRange,
                    format!("stroke {index} has unknown join id {other}"),
                    None,
                ));
            }
        };
        let width = stroke_reader.f32()?;
        let miter_limit = stroke_reader.f32()?;
        let dash_start = stroke_reader.u32()? as usize;
        let dash_count = stroke_reader.u32()? as usize;
        let dash_offset = stroke_reader.f32()?;
        let reserved = stroke_reader.u32()?;
        require_zero(
            u64::from(reserved),
            &format!("stroke {index} reserved field"),
        )?;
        let dash_end = dash_start.checked_add(dash_count).ok_or_else(|| {
            binary_error(
                ErrorCode::BinaryRange,
                format!("stroke {index} dash range overflows"),
                None,
            )
        })?;
        let dash = dash_values
            .get(dash_start..dash_end)
            .ok_or_else(|| {
                binary_error(
                    ErrorCode::BinaryRange,
                    format!(
                        "stroke {index} dash range {dash_start}..{dash_end} is outside the {} dash values",
                        dash_values.len()
                    ),
                    None,
                )
            })?;
        take_from_limit(&mut dash_limit, dash_count, "dash values")?;
        strokes.push(Stroke {
            color: Color::rgba(r, g, b, a),
            width,
            cap,
            join,
            miter_limit,
            dash: dash.to_vec(),
            dash_offset,
        });
    }
    stroke_reader.finish("strokes")?;

    // Commands.
    let mut command_reader = Reader::new(payload_at(&payloads, 10)?);
    let mut commands = Vec::with_capacity(count_at(&infos, 10));
    for index in 0..count_at(&infos, 10) {
        let op = command_reader.u32()?;
        let a = command_reader.u32()?;
        let b = command_reader.u32()?;
        let c = command_reader.u32()?;
        let command = match op {
            1 => {
                if b != 0 || c != 0 {
                    return Err(binary_error(
                        ErrorCode::BinaryReservedValue,
                        format!("PushLayer command {index} has non-zero unused fields"),
                        None,
                    ));
                }
                if a as usize >= layers.len() {
                    return Err(binary_error(
                        ErrorCode::BinaryRange,
                        format!(
                            "PushLayer command {index} references layer {a} but only {} layers exist",
                            layers.len()
                        ),
                        None,
                    ));
                }
                Command::PushLayer { layer: a }
            }
            2 => {
                if a as usize >= geometries.len() {
                    return Err(binary_error(
                        ErrorCode::BinaryRange,
                        format!(
                            "Draw command {index} references geometry {a} but only {} geometries exist",
                            geometries.len()
                        ),
                        None,
                    ));
                }
                let fill = if b == u32::MAX {
                    None
                } else {
                    if b as usize >= fills.len() {
                        return Err(binary_error(
                            ErrorCode::BinaryRange,
                            format!(
                                "Draw command {index} references fill {b} but only {} fills exist",
                                fills.len()
                            ),
                            None,
                        ));
                    }
                    Some(b)
                };
                let stroke = if c == u32::MAX {
                    None
                } else {
                    if c as usize >= strokes.len() {
                        return Err(binary_error(
                            ErrorCode::BinaryRange,
                            format!(
                                "Draw command {index} references stroke {c} but only {} strokes exist",
                                strokes.len()
                            ),
                            None,
                        ));
                    }
                    Some(c)
                };
                Command::Draw {
                    geometry: a,
                    fill,
                    stroke,
                }
            }
            3 => {
                if a != 0 || b != 0 || c != 0 {
                    return Err(binary_error(
                        ErrorCode::BinaryReservedValue,
                        format!("PopLayer command {index} has non-zero unused fields"),
                        None,
                    ));
                }
                Command::PopLayer
            }
            other => {
                return Err(binary_error(
                    ErrorCode::BinaryRange,
                    format!("command {index} has unknown opcode {other}"),
                    Some("valid command opcodes are 1=push_layer, 2=draw, 3=pop_layer"),
                ));
            }
        };
        commands.push(command);
    }
    command_reader.finish("commands")?;

    // Raw keyframes.
    struct RawKeyframe {
        frame: u32,
        easing: Easing,
        value: [u8; 4],
    }
    let mut keyframe_reader = Reader::new(payload_at(&payloads, 12)?);
    let mut raw_keyframes = Vec::with_capacity(count_at(&infos, 12));
    for index in 0..count_at(&infos, 12) {
        let frame = keyframe_reader.u32()?;
        let easing_id = keyframe_reader.u32()?;
        let easing = easing_from_id(easing_id).ok_or_else(|| {
            binary_error(
                ErrorCode::BinaryRange,
                format!("keyframe {index} has unknown easing id {easing_id}"),
                Some("valid easing ids are 0..4"),
            )
        })?;
        let value_slice = keyframe_reader.take(4)?;
        let mut value = [0u8; 4];
        value.copy_from_slice(value_slice);
        let reserved = keyframe_reader.u32()?;
        require_zero(
            u64::from(reserved),
            &format!("keyframe {index} reserved field"),
        )?;
        raw_keyframes.push(RawKeyframe {
            frame,
            easing,
            value,
        });
    }
    keyframe_reader.finish("keyframes")?;

    // Tracks.
    let mut track_reader = Reader::new(payload_at(&payloads, 11)?);
    let mut tracks = Vec::with_capacity(count_at(&infos, 11));
    let mut keyframe_limit = MAX_KEYFRAMES;
    for index in 0..count_at(&infos, 11) {
        let kind = track_reader.u32()?;
        let target_index = track_reader.u32()?;
        let start = track_reader.u32()? as usize;
        let count = track_reader.u32()? as usize;
        let target = target_from_kind(kind, target_index).ok_or_else(|| {
            binary_error(
                ErrorCode::BinaryRange,
                format!("track {index} has unknown target kind id {kind}"),
                Some("valid target kind ids are 1..9"),
            )
        })?;
        let end = start.checked_add(count).ok_or_else(|| {
            binary_error(
                ErrorCode::BinaryRange,
                format!("track {index} keyframe range overflows"),
                None,
            )
        })?;
        let raw_slice = raw_keyframes.get(start..end).ok_or_else(|| {
            binary_error(
                ErrorCode::BinaryRange,
                format!(
                    "track {index} keyframe range {start}..{end} is outside the {} keyframe records",
                    raw_keyframes.len()
                ),
                None,
            )
        })?;
        take_from_limit(&mut keyframe_limit, count, "keyframes")?;
        let mut keyframes = Vec::with_capacity(count);
        for raw in raw_slice {
            let value = if target.is_color() {
                KeyframeValue::Color(Color::rgba(
                    raw.value[0],
                    raw.value[1],
                    raw.value[2],
                    raw.value[3],
                ))
            } else {
                KeyframeValue::Scalar(f32::from_le_bytes(raw.value))
            };
            keyframes.push(Keyframe {
                frame: raw.frame,
                value,
                easing: raw.easing,
            });
        }
        tracks.push(LirTrack { target, keyframes });
    }
    track_reader.finish("tracks")?;

    if count_at(&infos, 0) != 1 {
        return Err(binary_error(
            ErrorCode::BinarySection,
            format!(
                "scene section must contain exactly 1 record, found {}",
                count_at(&infos, 0)
            ),
            None,
        ));
    }
    let mut scene_reader = Reader::new(payload_at(&payloads, 0)?);
    let width = scene_reader.u32()?;
    let height = scene_reader.u32()?;
    let fps_num = scene_reader.u32()?;
    let fps_den = scene_reader.u32()?;
    let duration_frames = scene_reader.u32()?;
    let scene_reserved = scene_reader.u32()?;
    require_zero(u64::from(scene_reserved), "scene record reserved field")?;
    let background = Color::rgba(
        scene_reader.u8()?,
        scene_reader.u8()?,
        scene_reader.u8()?,
        scene_reader.u8()?,
    );
    let scene_padding = scene_reader.take(4)?;
    if scene_padding.iter().any(|byte| *byte != 0) {
        return Err(binary_error(
            ErrorCode::BinaryReservedValue,
            "scene record padding bytes must be zero",
            None,
        ));
    }
    scene_reader.finish("scene")?;

    let lir = Lir {
        width,
        height,
        fps: FrameRate::new(fps_num, fps_den),
        duration_frames,
        background,
        transforms,
        layers,
        geometries,
        fills,
        strokes,
        commands,
        tracks,
    };
    if let Some(diagnostic) = validate_lir(&lir).into_iter().next() {
        let original_code = diagnostic.code;
        let original_message = diagnostic.message;
        return Err(Diagnostic::new(
            ErrorCode::BinaryRange,
            format!("decoded LIR failed validation: {original_message}"),
        )
        .with_hint(format!("{original_code}: {original_message}")));
    }

    let info = ContainerInfo {
        magic: "VEXB".to_owned(),
        version: BinaryVersion { major, minor },
        flags,
        header_bytes: HEADER_SIZE as u32,
        section_table_bytes: (SECTION_TABLE_ENTRY_SIZE * SECTION_COUNT) as u32,
        file_bytes: actual_len,
        checksum_sha256: hex(stored_checksum),
        file_sha256: hex(&Sha256::digest(bytes)),
        sections: infos,
    };
    Ok((info, lir))
}
