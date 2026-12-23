//! SVG path data, flattened into polylines.

use std::f64::consts::{FRAC_PI_4, TAU};
use svgtypes::{PathParser, PathSegment};

/// A point in path units.
pub(super) type P = [f64; 2];

/// Largest coordinate or radius accepted, in path units.
const MAX_COORDINATE: f64 = 1.0e9;
/// Largest distance of a curve from its chords, relative to the size of the whole path.
const FLATNESS: f64 = 2.5e-4;
/// Largest turn of a curve within one chord, so smooth shading sees a smooth curve.
const MAX_TURN: f64 = 8.0 * std::f64::consts::PI / 180.0;
/// Halvings of one curve, so a cusp cannot recurse without end.
const MAX_DEPTH: u32 = 16;

enum Segment {
    Line(P),
    Cubic(P, P, P),
    Arc(Arc),
}

impl Segment {
    fn end(&self) -> P {
        match *self {
            Self::Line(to) | Self::Cubic(_, _, to) => to,
            Self::Arc(arc) => arc.end,
        }
    }
}

/// An elliptical arc in centre form.
#[derive(Clone, Copy)]
struct Arc {
    centre: P,
    rx: f64,
    ry: f64,
    cos: f64,
    sin: f64,
    start: f64,
    sweep: f64,
    end: P,
}

impl Arc {
    fn point(&self, angle: f64) -> P {
        let (s, c) = angle.sin_cos();
        [
            self.centre[0] + self.rx * self.cos * c - self.ry * self.sin * s,
            self.centre[1] + self.rx * self.sin * c + self.ry * self.cos * s,
        ]
    }

    fn derivative(&self, angle: f64) -> P {
        let (s, c) = angle.sin_cos();
        [
            -self.rx * self.cos * s - self.ry * self.sin * c,
            -self.rx * self.sin * s + self.ry * self.cos * c,
        ]
    }
}

struct Subpath {
    start: P,
    segments: Vec<Segment>,
}

/// One polyline per subpath, in path units with y pointing up (SVG y points down). Every
/// polyline is closed: its last point connects back to its first.
///
/// `None` if the data is not valid SVG path data, a number is out of range, or the path
/// needs more than `max_points` points.
pub(super) fn flatten(data: &str, max_points: usize) -> Option<Vec<Vec<P>>> {
    let subpaths = parse(data, max_points)?;
    let size = size_of(&subpaths);
    if !(size > 0.0 && size.is_finite()) {
        return Some(Vec::new());
    }
    // Coarser retries keep huge curved paths within the point budget.
    (0..4).find_map(|coarser| {
        let mut flattener = Flattener {
            out: Vec::new(),
            tolerance: size * FLATNESS * f64::from(1u32 << (2 * coarser)),
            max_turn: MAX_TURN * f64::from(1u32 << coarser),
            budget: max_points,
        };
        flattener.path(&subpaths)
    })
}

fn parse(data: &str, max_segments: usize) -> Option<Vec<Subpath>> {
    let mut subpaths: Vec<Subpath> = Vec::new();
    let mut open = false;
    let (mut current, mut start) = ([0.0; 2], [0.0; 2]);
    // Control points of the previous segment, for the smooth curve commands.
    let (mut cubic_control, mut quadratic_control) = (None::<P>, None::<P>);
    let mut count = 0usize;
    for segment in PathParser::from(data) {
        let segment = match segment {
            Ok(segment) => segment,
            Err(error) => {
                tracing::warn!(%error, "malformed SVG path data; nothing is extruded");
                return None;
            }
        };
        let origin = current;
        let at = |abs: bool, x: f64, y: f64| {
            in_range(if abs {
                [x, y]
            } else {
                [origin[0] + x, origin[1] + y]
            })
        };
        let reflected = |control: Option<P>| match control {
            Some(c) => in_range([2.0 * origin[0] - c[0], 2.0 * origin[1] - c[1]]),
            None => Some(origin),
        };
        let (mut next_cubic, mut next_quadratic) = (None, None);
        let drawn = match segment {
            PathSegment::MoveTo { abs, x, y } => {
                current = at(abs, x, y)?;
                start = current;
                open = false;
                None
            }
            PathSegment::ClosePath { .. } => {
                current = start;
                open = false;
                None
            }
            PathSegment::LineTo { abs, x, y } => Some(Segment::Line(at(abs, x, y)?)),
            PathSegment::HorizontalLineTo { abs, x } => {
                let x = if abs { x } else { origin[0] + x };
                Some(Segment::Line(in_range([x, origin[1]])?))
            }
            PathSegment::VerticalLineTo { abs, y } => {
                let y = if abs { y } else { origin[1] + y };
                Some(Segment::Line(in_range([origin[0], y])?))
            }
            PathSegment::CurveTo {
                abs,
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => {
                let (c1, c2, to) = (at(abs, x1, y1)?, at(abs, x2, y2)?, at(abs, x, y)?);
                next_cubic = Some(c2);
                Some(Segment::Cubic(c1, c2, to))
            }
            PathSegment::SmoothCurveTo { abs, x2, y2, x, y } => {
                let c1 = reflected(cubic_control)?;
                let (c2, to) = (at(abs, x2, y2)?, at(abs, x, y)?);
                next_cubic = Some(c2);
                Some(Segment::Cubic(c1, c2, to))
            }
            PathSegment::Quadratic { abs, x1, y1, x, y } => {
                let (control, to) = (at(abs, x1, y1)?, at(abs, x, y)?);
                next_quadratic = Some(control);
                Some(quadratic(origin, control, to))
            }
            PathSegment::SmoothQuadratic { abs, x, y } => {
                let control = reflected(quadratic_control)?;
                let to = at(abs, x, y)?;
                next_quadratic = Some(control);
                Some(quadratic(origin, control, to))
            }
            PathSegment::EllipticalArc {
                abs,
                rx,
                ry,
                x_axis_rotation,
                large_arc,
                sweep,
                x,
                y,
            } => {
                let to = at(abs, x, y)?;
                let radii = in_range([rx.abs(), ry.abs()])?;
                arc(origin, radii, x_axis_rotation, large_arc, sweep, to)
            }
        };
        cubic_control = next_cubic;
        quadratic_control = next_quadratic;
        if let Some(segment) = drawn {
            current = segment.end();
            if !open {
                subpaths.push(Subpath {
                    start: origin,
                    segments: Vec::new(),
                });
                open = true;
            }
            subpaths.last_mut()?.segments.push(segment);
            count += 1;
            if count > max_segments {
                tracing::warn!(count, "SVG path has too many segments to extrude");
                return None;
            }
        }
    }
    Some(subpaths)
}

fn in_range(p: P) -> Option<P> {
    p.iter()
        .all(|v| v.is_finite() && v.abs() <= MAX_COORDINATE)
        .then_some(p)
}

/// The cubic with the shape of a quadratic Bézier.
fn quadratic(from: P, control: P, to: P) -> Segment {
    let c1 = lerp(from, control, 2.0 / 3.0);
    let c2 = lerp(to, control, 2.0 / 3.0);
    Segment::Cubic(c1, c2, to)
}

/// The arc of the SVG `A` command (SVG 1.1, appendix F.6), or `None` when it draws nothing.
fn arc(
    from: P,
    [mut rx, mut ry]: P,
    rotation_deg: f64,
    large_arc: bool,
    sweep: bool,
    to: P,
) -> Option<Segment> {
    if from == to {
        return None;
    }
    if rx == 0.0 || ry == 0.0 {
        return Some(Segment::Line(to));
    }
    let (sin, cos) = (rotation_deg % 360.0).to_radians().sin_cos();
    let half = [(from[0] - to[0]) * 0.5, (from[1] - to[1]) * 0.5];
    let x1 = cos * half[0] + sin * half[1];
    let y1 = -sin * half[0] + cos * half[1];
    let lambda = (x1 / rx).powi(2) + (y1 / ry).powi(2);
    if lambda > 1.0 {
        let grow = lambda.sqrt();
        rx *= grow;
        ry *= grow;
    }
    let numerator = (rx * ry).powi(2) - (rx * y1).powi(2) - (ry * x1).powi(2);
    let denominator = (rx * y1).powi(2) + (ry * x1).powi(2);
    let side = if large_arc == sweep { -1.0 } else { 1.0 };
    let factor = side * (numerator.max(0.0) / denominator).sqrt();
    let cx = factor * rx * y1 / ry;
    let cy = -factor * ry * x1 / rx;
    let centre = [
        cos * cx - sin * cy + (from[0] + to[0]) * 0.5,
        sin * cx + cos * cy + (from[1] + to[1]) * 0.5,
    ];
    let u = [(x1 - cx) / rx, (y1 - cy) / ry];
    let v = [(-x1 - cx) / rx, (-y1 - cy) / ry];
    let start = u[1].atan2(u[0]);
    let mut turn = (u[0] * v[1] - u[1] * v[0]).atan2(u[0] * v[0] + u[1] * v[1]);
    if !sweep && turn > 0.0 {
        turn -= TAU;
    } else if sweep && turn < 0.0 {
        turn += TAU;
    }
    let finite = [centre[0], centre[1], rx, ry, start, turn]
        .iter()
        .all(|v| v.is_finite());
    Some(if finite {
        Segment::Arc(Arc {
            centre,
            rx,
            ry,
            cos,
            sin,
            start,
            sweep: turn,
            end: to,
        })
    } else {
        Segment::Line(to)
    })
}

/// The longer side of the bounding box of the path, control points included.
fn size_of(subpaths: &[Subpath]) -> f64 {
    let mut min = [f64::INFINITY; 2];
    let mut max = [f64::NEG_INFINITY; 2];
    let mut add = |p: P| {
        for axis in 0..2 {
            min[axis] = min[axis].min(p[axis]);
            max[axis] = max[axis].max(p[axis]);
        }
    };
    for subpath in subpaths {
        add(subpath.start);
        for segment in &subpath.segments {
            match segment {
                Segment::Line(_) => {}
                Segment::Cubic(c1, c2, _) => {
                    add(*c1);
                    add(*c2);
                }
                Segment::Arc(arc) => {
                    for step in 1..16 {
                        add(arc.point(arc.start + arc.sweep * f64::from(step) / 16.0));
                    }
                }
            }
            add(segment.end());
        }
    }
    (max[0] - min[0]).max(max[1] - min[1])
}

struct Flattener {
    out: Vec<P>,
    tolerance: f64,
    max_turn: f64,
    budget: usize,
}

impl Flattener {
    /// All subpaths, or `None` if they need more points than the budget.
    fn path(&mut self, subpaths: &[Subpath]) -> Option<Vec<Vec<P>>> {
        let mut polylines = Vec::with_capacity(subpaths.len());
        let mut total = 0usize;
        for subpath in subpaths {
            self.out.clear();
            self.out.push(subpath.start);
            let mut from = subpath.start;
            for segment in &subpath.segments {
                match *segment {
                    Segment::Line(to) => self.out.push(to),
                    Segment::Cubic(c1, c2, to) => self.cubic([from, c1, c2, to], 0),
                    Segment::Arc(arc) => self.arc(&arc, from),
                }
                from = segment.end();
                if total + self.out.len() > self.budget {
                    return None;
                }
            }
            total += self.out.len();
            polylines.push(self.out.iter().map(|&[x, y]| [x, -y]).collect());
        }
        Some(polylines)
    }

    fn cubic(&mut self, p: [P; 4], depth: u32) {
        if self.out.len() > self.budget {
            return;
        }
        if depth >= MAX_DEPTH || self.is_flat(p) {
            self.out.push(p[3]);
            return;
        }
        // De Casteljau at one half, which mirrors exactly when the curve is reversed.
        let ab = lerp(p[0], p[1], 0.5);
        let bc = lerp(p[1], p[2], 0.5);
        let cd = lerp(p[2], p[3], 0.5);
        let abc = lerp(ab, bc, 0.5);
        let bcd = lerp(bc, cd, 0.5);
        let mid = lerp(abc, bcd, 0.5);
        self.cubic([p[0], ab, abc, mid], depth + 1);
        self.cubic([mid, bcd, cd, p[3]], depth + 1);
    }

    fn is_flat(&self, [a, b, c, d]: [P; 4]) -> bool {
        let edges = [sub(b, a), sub(c, b), sub(d, c)];
        let length: f64 = edges.iter().map(|e| e[0].hypot(e[1])).sum();
        // Too small to matter at any turn.
        if length <= self.tolerance * 0.25 {
            return true;
        }
        if distance_to_chord(b, a, d) > self.tolerance
            || distance_to_chord(c, a, d) > self.tolerance
        {
            return false;
        }
        let mut turn = 0.0;
        let mut previous: Option<P> = None;
        for edge in edges {
            if edge[0].hypot(edge[1]) <= length * 1.0e-9 {
                continue;
            }
            if let Some(before) = previous {
                turn += angle_between(before, edge);
            }
            previous = Some(edge);
        }
        turn <= self.max_turn
    }

    fn arc(&mut self, arc: &Arc, from: P) {
        let pieces = (arc.sweep.abs() / FRAC_PI_4).ceil().clamp(1.0, 8.0) as u32;
        let mut previous = (arc.start, from);
        for piece in 1..=pieces {
            let angle = arc.start + arc.sweep * f64::from(piece) / f64::from(pieces);
            // The end point is the one in the path data, not a rounded one.
            let point = if piece == pieces {
                arc.end
            } else {
                arc.point(angle)
            };
            self.arc_piece(arc, previous, (angle, point), 0);
            previous = (angle, point);
        }
    }

    fn arc_piece(&mut self, arc: &Arc, from: (f64, P), to: (f64, P), depth: u32) {
        if self.out.len() > self.budget {
            return;
        }
        let angle = (from.0 + to.0) * 0.5;
        let mid = (angle, arc.point(angle));
        let chord = sub(to.1, from.1);
        let small = chord[0].hypot(chord[1]) <= self.tolerance * 0.25;
        let flat = distance_to_chord(mid.1, from.1, to.1) <= self.tolerance
            && angle_between(arc.derivative(from.0), arc.derivative(to.0)) <= self.max_turn;
        if depth >= MAX_DEPTH || small || flat {
            self.out.push(to.1);
            return;
        }
        self.arc_piece(arc, from, mid, depth + 1);
        self.arc_piece(arc, mid, to, depth + 1);
    }
}

fn sub(a: P, b: P) -> P {
    [a[0] - b[0], a[1] - b[1]]
}

fn lerp(a: P, b: P, t: f64) -> P {
    if t == 0.5 {
        // Symmetric in `a` and `b`.
        [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5]
    } else {
        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
    }
}

fn angle_between(a: P, b: P) -> f64 {
    (a[0] * b[1] - a[1] * b[0])
        .abs()
        .atan2(a[0] * b[0] + a[1] * b[1])
}

/// Distance of `p` from the segment `a b`.
fn distance_to_chord(p: P, a: P, b: P) -> f64 {
    let (chord, offset) = (sub(b, a), sub(p, a));
    let squared = chord[0] * chord[0] + chord[1] * chord[1];
    let t = if squared > 0.0 {
        ((offset[0] * chord[0] + offset[1] * chord[1]) / squared).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (offset[0] - chord[0] * t).hypot(offset[1] - chord[1] * t)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_circle_of_two_arcs_stays_on_the_circle_and_turns_gently() {
        let polylines = flatten(
            "M 100 0 A 100 100 0 0 1 -100 0 A 100 100 0 0 1 100 0 Z",
            4096,
        )
        .expect("valid path");
        let circle = &polylines[0];
        assert!(circle.len() > 40, "{}", circle.len());
        for p in circle {
            assert!((p[0].hypot(p[1]) - 100.0).abs() < 1.0e-9, "{p:?}");
        }
        for w in circle.windows(3) {
            let turn = angle_between(sub(w[1], w[0]), sub(w[2], w[1]));
            assert!(turn <= MAX_TURN, "{turn}");
        }
    }

    #[test]
    fn a_reversed_curve_gives_the_same_points() {
        let forward = flatten("M 0 0 C 30 80 70 -40 100 20", 4096).expect("valid path");
        let backward = flatten("M 100 20 C 70 -40 30 80 0 0", 4096).expect("valid path");
        let reversed: Vec<P> = backward[0].iter().rev().copied().collect();
        assert_eq!(forward[0], reversed);
    }

    #[test]
    fn relative_smooth_and_short_commands_follow_the_grammar() {
        let polylines =
            flatten("m10 10h20v20h-20z l5 5 M0 0q10 0 10 10t10 10", 4096).expect("valid path");
        assert_eq!(polylines.len(), 3);
        // y is flipped; a command after `z` starts at the start of the closed subpath.
        assert_eq!(
            polylines[0],
            [[10.0, -10.0], [30.0, -10.0], [30.0, -30.0], [10.0, -30.0]]
        );
        assert_eq!(polylines[1], [[10.0, -10.0], [15.0, -15.0]]);
        assert_eq!(*polylines[2].last().expect("points"), [20.0, -20.0]);
    }

    #[test]
    fn invalid_data_is_rejected() {
        for data in [
            "L 0 0",
            "M 0 0 L 1",
            "M NaN 0 L 1 1",
            "M 0 0 L 1e400 0",
            "M0 0 L2e9 0",
        ] {
            assert!(flatten(data, 4096).is_none(), "{data}");
        }
        assert!(flatten("", 4096).expect("empty").is_empty());
    }

    #[test]
    fn the_point_budget_coarsens_before_giving_up() {
        let mut data = String::from("M 0 0");
        for i in 0..200 {
            let x = f64::from(i) * 5.0;
            data += &format!(" C {x} 50 {} -50 {} 0", x + 5.0, x + 5.0);
        }
        let fine = flatten(&data, 1 << 20).expect("large budget");
        let coarse = flatten(&data, 2000).expect("coarsened");
        assert!(coarse[0].len() <= 2000 && coarse[0].len() < fine[0].len());
        assert!(flatten(&data, 100).is_none());
    }
}
