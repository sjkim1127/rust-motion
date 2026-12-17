//! Frame-independent timeline evaluation for LIR scenes.
//!
//! `evaluate_frame(lir, frame)` is a pure function: it never mutates the LIR or any process-wide
//! state. Evaluating frames in any order, repeatedly, or concurrently therefore produces identical
//! [`Frame`] values. Keyframe times are integer composition frames; no wall-clock time is read.

use crate::error::{Diagnostic, ErrorCode};
use crate::hir::{Color, Easing, Fill, Geometry, Keyframe, KeyframeValue, Stroke, Transform};
use crate::lir::{Command, Lir, TrackTarget};

/// A 2D affine matrix in the column-vector convention used by the v1 specification:
/// `x' = a*x + c*y + tx`, `y' = b*x + d*y + ty`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Affine2D {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub d: f32,
    pub tx: f32,
    pub ty: f32,
}

impl Default for Affine2D {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Affine2D {
    pub const IDENTITY: Self = Self {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: 0.0,
    };

    /// Local matrix for a component transform:
    /// `T(origin) * T(translate) * R(rotate) * S(scale) * T(-origin)`.
    pub fn from_transform(transform: &Transform) -> Self {
        let radians = f64::from(transform.rotate).to_radians();
        let (sin, cos) = radians.sin_cos();
        let a = (cos * f64::from(transform.scale_x)) as f32;
        let b = (sin * f64::from(transform.scale_x)) as f32;
        let c = (-sin * f64::from(transform.scale_y)) as f32;
        let d = (cos * f64::from(transform.scale_y)) as f32;
        let origin_x = f64::from(transform.origin_x);
        let origin_y = f64::from(transform.origin_y);
        let tx = (origin_x + f64::from(transform.translate_x)
            - (f64::from(a) * origin_x + f64::from(c) * origin_y)) as f32;
        let ty = (origin_y + f64::from(transform.translate_y)
            - (f64::from(b) * origin_x + f64::from(d) * origin_y)) as f32;
        Self { a, b, c, d, tx, ty }
    }

    /// Matrix product `self * other`: `other` is applied first, then `self`.
    pub fn concat(self, other: Self) -> Self {
        Self {
            a: self.a * other.a + self.c * other.b,
            b: self.b * other.a + self.d * other.b,
            c: self.a * other.c + self.c * other.d,
            d: self.b * other.c + self.d * other.d,
            tx: self.a * other.tx + self.c * other.ty + self.tx,
            ty: self.b * other.tx + self.d * other.ty + self.ty,
        }
    }

    /// Apply this matrix to a point.
    pub fn transform_point(self, x: f32, y: f32) -> (f32, f32) {
        (
            self.a * x + self.c * y + self.tx,
            self.b * x + self.d * y + self.ty,
        )
    }
}

/// One resolved paint+geometry draw produced for a frame, with its world matrix and combined
/// opacity already applied from all enclosing layer scopes.
#[derive(Clone, Debug, PartialEq)]
pub struct DrawOp {
    pub geometry: Geometry,
    pub fill: Option<Fill>,
    pub stroke: Option<Stroke>,
    pub transform: Affine2D,
    pub opacity: f32,
}

/// Resolved draws for one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub background: Color,
    pub frame: u32,
    pub draws: Vec<DrawOp>,
}

impl Frame {
    /// Number of resolved draw operations in this frame.
    pub fn draw_count(&self) -> usize {
        self.draws.len()
    }
}

/// Evaluate all tracks and the flat command stream at a composition frame.
///
/// Frames outside `0..duration_frames` are rejected with [`ErrorCode::FrameOutOfRange`].
pub fn evaluate_frame(lir: &Lir, frame: u32) -> Result<Frame, Diagnostic> {
    if frame >= lir.duration_frames {
        return Err(Diagnostic::new(
            ErrorCode::FrameOutOfRange,
            format!(
                "frame {frame} is outside the valid range 0..{}",
                lir.duration_frames
            ),
        )
        .with_hint("frame indices are zero-based and must be less than duration_frames"));
    }

    let mut transforms = lir.transforms.clone();
    let mut opacities: Vec<f32> = lir.layers.iter().map(|layer| layer.opacity).collect();
    let mut fills = lir.fills.clone();
    let mut strokes = lir.strokes.clone();

    for (track_index, track) in lir.tracks.iter().enumerate() {
        let value = eval_track(&track.keyframes, frame, track_index)?;
        match track.target {
            TrackTarget::LayerOpacity(index) => {
                let target = opacities.get_mut(index as usize).ok_or_else(|| {
                    invalid_lir(format!(
                        "track {track_index}: layer index {index} is out of range"
                    ))
                })?;
                *target = expect_scalar(&value, track_index, "opacity")?;
            }
            TrackTarget::TransformTranslateX(index) => {
                let target = transforms.get_mut(index as usize).ok_or_else(|| {
                    invalid_lir(format!(
                        "track {track_index}: transform index {index} is out of range"
                    ))
                })?;
                target.translate_x = expect_scalar(&value, track_index, "translate_x")?;
            }
            TrackTarget::TransformTranslateY(index) => {
                let target = transforms.get_mut(index as usize).ok_or_else(|| {
                    invalid_lir(format!(
                        "track {track_index}: transform index {index} is out of range"
                    ))
                })?;
                target.translate_y = expect_scalar(&value, track_index, "translate_y")?;
            }
            TrackTarget::TransformScaleX(index) => {
                let target = transforms.get_mut(index as usize).ok_or_else(|| {
                    invalid_lir(format!(
                        "track {track_index}: transform index {index} is out of range"
                    ))
                })?;
                target.scale_x = expect_scalar(&value, track_index, "scale_x")?;
            }
            TrackTarget::TransformScaleY(index) => {
                let target = transforms.get_mut(index as usize).ok_or_else(|| {
                    invalid_lir(format!(
                        "track {track_index}: transform index {index} is out of range"
                    ))
                })?;
                target.scale_y = expect_scalar(&value, track_index, "scale_y")?;
            }
            TrackTarget::TransformRotate(index) => {
                let target = transforms.get_mut(index as usize).ok_or_else(|| {
                    invalid_lir(format!(
                        "track {track_index}: transform index {index} is out of range"
                    ))
                })?;
                target.rotate = expect_scalar(&value, track_index, "rotate")?;
            }
            TrackTarget::FillColor(index) => {
                let target = fills.get_mut(index as usize).ok_or_else(|| {
                    invalid_lir(format!(
                        "track {track_index}: fill index {index} is out of range"
                    ))
                })?;
                target.color = expect_color(&value, track_index, "fill_color")?;
            }
            TrackTarget::StrokeColor(index) => {
                let target = strokes.get_mut(index as usize).ok_or_else(|| {
                    invalid_lir(format!(
                        "track {track_index}: stroke index {index} is out of range"
                    ))
                })?;
                target.color = expect_color(&value, track_index, "stroke_color")?;
            }
            TrackTarget::StrokeWidth(index) => {
                let target = strokes.get_mut(index as usize).ok_or_else(|| {
                    invalid_lir(format!(
                        "track {track_index}: stroke index {index} is out of range"
                    ))
                })?;
                target.width = expect_scalar(&value, track_index, "stroke_width")?;
            }
        }
    }

    let mut stack: Vec<(Affine2D, f32)> = Vec::new();
    let mut draws = Vec::new();
    for (command_index, command) in lir.commands.iter().enumerate() {
        match *command {
            Command::PushLayer { layer: layer_index } => {
                let layer = lir.layers.get(layer_index as usize).ok_or_else(|| {
                    invalid_lir(format!(
                        "command {command_index}: layer {layer_index} is out of range"
                    ))
                })?;
                let transform = transforms.get(layer.transform as usize).ok_or_else(|| {
                    invalid_lir(format!(
                        "layer '{}' references transform {} out of range",
                        layer.label, layer.transform
                    ))
                })?;
                let layer_opacity =
                    opacities
                        .get(layer_index as usize)
                        .copied()
                        .ok_or_else(|| {
                            invalid_lir(format!(
                            "command {command_index}: layer {layer_index} opacity is out of range"
                        ))
                        })?;
                let local = Affine2D::from_transform(transform);
                let (parent_matrix, parent_opacity) =
                    stack.last().copied().unwrap_or((Affine2D::IDENTITY, 1.0));
                stack.push((parent_matrix.concat(local), parent_opacity * layer_opacity));
            }
            Command::Draw {
                geometry,
                fill,
                stroke,
            } => {
                let (transform, opacity) = stack.last().copied().ok_or_else(|| {
                    invalid_lir(format!(
                        "command {command_index}: Draw appears outside a PushLayer scope"
                    ))
                })?;
                let geometry = lir.geometries.get(geometry as usize).ok_or_else(|| {
                    invalid_lir(format!(
                        "command {command_index}: geometry {geometry} is out of range"
                    ))
                })?;
                let fill = match fill {
                    Some(index) => Some(fills.get(index as usize).cloned().ok_or_else(|| {
                        invalid_lir(format!(
                            "command {command_index}: fill {index} is out of range"
                        ))
                    })?),
                    None => None,
                };
                let stroke = match stroke {
                    Some(index) => Some(strokes.get(index as usize).cloned().ok_or_else(|| {
                        invalid_lir(format!(
                            "command {command_index}: stroke {index} is out of range"
                        ))
                    })?),
                    None => None,
                };
                draws.push(DrawOp {
                    geometry: geometry.clone(),
                    fill,
                    stroke,
                    transform,
                    opacity,
                });
            }
            Command::PopLayer => {
                if stack.pop().is_none() {
                    return Err(invalid_lir(format!(
                        "command {command_index}: PopLayer has no matching PushLayer"
                    )));
                }
            }
        }
    }
    if !stack.is_empty() {
        return Err(invalid_lir(format!(
            "command stream ends with {} unclosed PushLayer scope(s)",
            stack.len()
        )));
    }

    Ok(Frame {
        width: lir.width,
        height: lir.height,
        background: lir.background,
        frame,
        draws,
    })
}

fn invalid_lir(message: impl Into<String>) -> Diagnostic {
    Diagnostic::new(ErrorCode::ValidateStructure, message)
}

fn expect_scalar(value: &KeyframeValue, track: usize, channel: &str) -> Result<f32, Diagnostic> {
    match value {
        KeyframeValue::Scalar(value) => Ok(*value),
        KeyframeValue::Color(_) => Err(invalid_lir(format!(
            "track {track}: channel {channel} expected a scalar keyframe value"
        ))),
    }
}

fn expect_color(value: &KeyframeValue, track: usize, channel: &str) -> Result<Color, Diagnostic> {
    match value {
        KeyframeValue::Color(color) => Ok(*color),
        KeyframeValue::Scalar(_) => Err(invalid_lir(format!(
            "track {track}: channel {channel} expected a colour keyframe value"
        ))),
    }
}

fn eval_track(
    keyframes: &[Keyframe],
    frame: u32,
    track: usize,
) -> Result<KeyframeValue, Diagnostic> {
    let Some(first) = keyframes.first() else {
        return Err(invalid_lir(format!("track {track} has no keyframes")));
    };
    if frame <= first.frame {
        return Ok(first.value.clone());
    }
    let Some(last) = keyframes.last() else {
        return Err(invalid_lir(format!("track {track} has no keyframes")));
    };
    if frame >= last.frame {
        return Ok(last.value.clone());
    }
    for pair in keyframes.windows(2) {
        let start = &pair[0];
        let end = &pair[1];
        if frame >= start.frame && frame < end.frame {
            if end.frame <= start.frame {
                return Err(invalid_lir(format!(
                    "track {track} has non-increasing keyframe frames"
                )));
            }
            let t = f64::from(frame - start.frame) / f64::from(end.frame - start.frame);
            let t = apply_easing(start.easing, t);
            return interpolate_value(&start.value, &end.value, t);
        }
    }
    Ok(last.value.clone())
}

fn apply_easing(easing: Easing, t: f64) -> f64 {
    match easing {
        Easing::Linear => t,
        Easing::EaseIn => t * t,
        Easing::EaseOut => t * (2.0 - t),
        Easing::EaseInOut => {
            if t < 0.5 {
                2.0 * t * t
            } else {
                1.0 - 2.0 * (1.0 - t) * (1.0 - t)
            }
        }
        Easing::Hold => 0.0,
    }
}

fn interpolate_value(
    start: &KeyframeValue,
    end: &KeyframeValue,
    t: f64,
) -> Result<KeyframeValue, Diagnostic> {
    match (start, end) {
        (KeyframeValue::Scalar(a), KeyframeValue::Scalar(b)) => Ok(KeyframeValue::Scalar(
            (f64::from(*a) + (f64::from(*b) - f64::from(*a)) * t) as f32,
        )),
        (KeyframeValue::Color(a), KeyframeValue::Color(b)) => {
            let lerp = |start: u8, end: u8| -> u8 {
                let value = f64::from(start) + (f64::from(end) - f64::from(start)) * t;
                value.round().clamp(0.0, 255.0) as u8
            };
            Ok(KeyframeValue::Color(Color::rgba(
                lerp(a.r, b.r),
                lerp(a.g, b.g),
                lerp(a.b, b.b),
                lerp(a.a, b.a),
            )))
        }
        _ => Err(invalid_lir(
            "animation track mixes scalar and colour keyframe values",
        )),
    }
}
