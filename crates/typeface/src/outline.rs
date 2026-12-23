//! Strokes to TrueType contours.
//!
//! Every stroke becomes its own contour with the same direction, and strokes may overlap. The
//! non-zero winding rule, which TrueType uses, fills their union.

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Point {
    pub x: i16,
    pub y: i16,
    /// On the curve; otherwise the control point of a quadratic curve.
    pub on_curve: bool,
}

pub(crate) type Vec2 = (f64, f64);

/// A cubic Bézier curve.
pub(crate) type Cubic = [Vec2; 4];

#[derive(Debug, Clone, Default)]
pub(crate) struct Outline {
    pub contours: Vec<Vec<Point>>,
}

/// Quadratic curves that approximate one cubic edge of a stroke.
const QUADS_PER_CUBIC: usize = 5;
/// cos 45°.
const DIAGONAL: f64 = std::f64::consts::FRAC_1_SQRT_2;
/// tan 22.5°: control points of the eight quadratic curves that make an ellipse.
const OCTANT: f64 = 0.414_213_562_373_095_1;

fn point((x, y): Vec2, on_curve: bool) -> Point {
    // Glyph coordinates stay within a few em, far inside the i16 range.
    Point {
        x: x.round() as i16,
        y: y.round() as i16,
        on_curve,
    }
}

impl Outline {
    /// Add a contour in the given direction. TrueType fills clockwise contours (y grows
    /// upwards); a counter-clockwise contour inside one is a hole.
    fn push(&mut self, mut contour: Vec<Point>, clockwise: bool) {
        contour.dedup();
        if contour.len() > 1 && contour.first() == contour.last() {
            contour.pop();
        }
        let area = doubled_area(&contour);
        if area == 0 {
            return;
        }
        if (area < 0) != clockwise {
            contour.reverse();
        }
        self.contours.push(contour);
    }

    pub fn append(&mut self, other: Outline) {
        self.contours.extend(other.contours);
    }

    /// Move every point. A mapping that mirrors the outline keeps it filled.
    pub fn map(&self, place: impl Fn(f64, f64) -> Vec2) -> Self {
        let mut out = Self::default();
        for contour in &self.contours {
            let filled = doubled_area(contour) < 0;
            let moved = contour
                .iter()
                .map(|p| point(place(f64::from(p.x), f64::from(p.y)), p.on_curve))
                .collect();
            out.push(moved, filled);
        }
        out
    }

    /// Left, bottom, right and top of all points, or `None` for an empty outline.
    pub fn bounds(&self) -> Option<[f64; 4]> {
        let points = || self.contours.iter().flatten();
        let (xs, ys) = (|| points().map(|p| p.x), || points().map(|p| p.y));
        Some([xs().min()?, ys().min()?, xs().max()?, ys().max()?].map(f64::from))
    }

    /// Move the outline sideways so that its middle is at `x`.
    pub fn centre(&mut self, x: f64) {
        let xs = || self.contours.iter().flatten().map(|p| p.x);
        let (Some(min), Some(max)) = (xs().min(), xs().max()) else {
            return;
        };
        let shift = (x - (f64::from(min) + f64::from(max)) / 2.0).round() as i16;
        for p in self.contours.iter_mut().flatten() {
            p.x += shift;
        }
    }

    pub fn rect(&mut self, x0: f64, y0: f64, x1: f64, y1: f64) {
        self.polygon(&[(x0, y0), (x0, y1), (x1, y1), (x1, y0)], true);
    }

    pub fn polygon(&mut self, points: &[Vec2], filled: bool) {
        let contour = points.iter().map(|&p| point(p, true)).collect();
        self.push(contour, filled);
    }

    pub fn ellipse(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, filled: bool) {
        let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        let (rx, ry) = ((x1 - x0) / 2.0, (y1 - y0) / 2.0);
        // The first quadrant, then the same points mirrored around the ellipse.
        let quadrant = [
            (1.0, 0.0, true),
            (1.0, OCTANT, false),
            (DIAGONAL, DIAGONAL, true),
            (OCTANT, 1.0, false),
        ];
        let mut contour = Vec::with_capacity(16);
        for turn in 0..4 {
            for &(x, y, on_curve) in &quadrant {
                let (x, y) = match turn {
                    0 => (x, y),
                    1 => (-y, x),
                    2 => (-x, -y),
                    _ => (y, -x),
                };
                contour.push(point((cx + x * rx, cy + y * ry), on_curve));
            }
        }
        self.push(contour, filled);
    }

    /// An elliptical ring that touches the given bounds from the inside.
    pub fn ring(&mut self, x0: f64, y0: f64, x1: f64, y1: f64, stem: f64, bar: f64) {
        self.ellipse(x0, y0, x1, y1, true);
        if x1 - x0 > 2.0 * stem && y1 - y0 > 2.0 * bar {
            self.ellipse(x0 + stem, y0 + bar, x1 - stem, y1 - bar, false);
        }
    }

    /// A stroke along a smooth curve with flat ends. It is `stem` wide where the curve runs
    /// vertically and `bar` thick where it runs horizontally.
    pub fn curve(&mut self, curve: &Cubic, stem: f64, bar: f64) {
        self.smooth(&[*curve], stem, bar);
    }

    /// A stroke along curves that continue each other without a corner.
    pub fn smooth(&mut self, curves: &[Cubic], stem: f64, bar: f64) {
        let mut samples: Vec<(Vec2, Vec2, Vec2)> = Vec::new();
        for (i, curve) in curves.iter().enumerate() {
            // The last point of a curve is the first one of the next.
            let first = usize::from(i > 0);
            samples.extend((first..=QUADS_PER_CUBIC).map(|i| {
                let t = i as f64 / QUADS_PER_CUBIC as f64;
                let (position, tangent) = (cubic_point(curve, t), cubic_tangent(curve, t));
                (position, tangent, stroke_offset(tangent, stem, bar))
            }));
        }
        let edge = |side: f64| -> Vec<Point> {
            let place = |(p, _, n): &(Vec2, Vec2, Vec2)| (p.0 + side * n.0, p.1 + side * n.1);
            let mut points = vec![point(place(&samples[0]), true)];
            for pair in samples.windows(2) {
                let (start, end) = (place(&pair[0]), place(&pair[1]));
                if let Some(control) = tangent_crossing(start, pair[0].1, end, pair[1].1) {
                    points.push(point(control, false));
                }
                points.push(point(end, true));
            }
            points
        };
        let mut contour = edge(1.0);
        contour.extend(edge(-1.0).into_iter().rev());
        self.push(contour, true);
    }

    /// A stroke along straight lines with flat ends and mitred corners.
    pub fn polyline(&mut self, points: &[Vec2], stem: f64, bar: f64) {
        let directions: Vec<Vec2> = points
            .windows(2)
            .map(|pair| (pair[1].0 - pair[0].0, pair[1].1 - pair[0].1))
            .collect();
        let edge = |side: f64| -> Vec<Point> {
            (0..points.len())
                .map(|i| {
                    let before = directions[i.saturating_sub(1)];
                    let after = directions[i.min(directions.len() - 1)];
                    let place = |direction| {
                        let n = stroke_offset(direction, stem, bar);
                        (points[i].0 + side * n.0, points[i].1 + side * n.1)
                    };
                    let (a, b) = (place(before), place(after));
                    point(line_crossing(a, before, b, after).unwrap_or(a), true)
                })
                .collect()
        };
        let mut contour = edge(1.0);
        contour.extend(edge(-1.0).into_iter().rev());
        self.push(contour, true);
    }
}

/// Twice the area of a contour, negative when it runs clockwise.
fn doubled_area(contour: &[Point]) -> i64 {
    (0..contour.len())
        .map(|i| {
            let (a, b) = (contour[i], contour[(i + 1) % contour.len()]);
            i64::from(a.x) * i64::from(b.y) - i64::from(b.x) * i64::from(a.y)
        })
        .sum()
}

/// Vector from the centre line of a stroke to its left edge.
fn stroke_offset((dx, dy): Vec2, stem: f64, bar: f64) -> Vec2 {
    // Measure the angle in a space stretched so that both thicknesses are equal.
    let dy = dy * stem / bar;
    let length = (dx * dx + dy * dy).sqrt();
    if length == 0.0 {
        return (0.0, 0.0);
    }
    (-dy / length * stem / 2.0, dx / length * bar / 2.0)
}

fn cubic_point([a, b, c, d]: &Cubic, t: f64) -> Vec2 {
    let u = 1.0 - t;
    let (wa, wb, wc, wd) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
    (
        wa * a.0 + wb * b.0 + wc * c.0 + wd * d.0,
        wa * a.1 + wb * b.1 + wc * c.1 + wd * d.1,
    )
}

fn cubic_tangent([a, b, c, d]: &Cubic, t: f64) -> Vec2 {
    let u = 1.0 - t;
    let (wa, wb, wc) = (u * u, 2.0 * u * t, t * t);
    (
        wa * (b.0 - a.0) + wb * (c.0 - b.0) + wc * (d.0 - c.0),
        wa * (b.1 - a.1) + wb * (c.1 - b.1) + wc * (d.1 - c.1),
    )
}

/// Where two lines cross, or `None` when they are nearly parallel.
fn line_crossing(p: Vec2, d: Vec2, q: Vec2, e: Vec2) -> Option<Vec2> {
    let cross = d.0 * e.1 - d.1 * e.0;
    let scale = ((d.0 * d.0 + d.1 * d.1) * (e.0 * e.0 + e.1 * e.1)).sqrt();
    if cross.abs() <= scale * 1e-3 {
        return None;
    }
    let s = ((q.0 - p.0) * e.1 - (q.1 - p.1) * e.0) / cross;
    Some((p.0 + s * d.0, p.1 + s * d.1))
}

/// Control point of the quadratic curve from `p` to `q` with the given end tangents, or `None`
/// when a straight line is close enough.
fn tangent_crossing(p: Vec2, d: Vec2, q: Vec2, e: Vec2) -> Option<Vec2> {
    let control = line_crossing(p, d, q, e)?;
    let ahead = (control.0 - p.0) * d.0 + (control.1 - p.1) * d.1;
    let behind = (q.0 - control.0) * e.0 + (q.1 - control.1) * e.1;
    (ahead > 0.0 && behind > 0.0).then_some(control)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filled_shapes_are_clockwise_and_holes_are_not() {
        let mut outline = Outline::default();
        outline.rect(0.0, 0.0, 10.0, 20.0);
        outline.rect(10.0, 20.0, 0.0, 0.0);
        outline.curve(
            &[(0.0, 0.0), (0.0, 50.0), (50.0, 100.0), (100.0, 100.0)],
            20.0,
            10.0,
        );
        outline.polyline(&[(0.0, 50.0), (40.0, 0.0), (100.0, 100.0)], 20.0, 20.0);
        assert!(outline.contours.iter().all(|c| doubled_area(c) < 0));

        let mut ring = Outline::default();
        ring.ring(0.0, 0.0, 100.0, 100.0, 20.0, 10.0);
        assert_eq!(ring.contours.len(), 2);
        assert!(doubled_area(&ring.contours[0]) < 0);
        assert!(doubled_area(&ring.contours[1]) > 0);
    }

    #[test]
    fn strokes_keep_their_thickness_in_both_directions() {
        for (end, width, height) in [((0.0, 100.0), 80, 100), ((100.0, 0.0), 100, 60)] {
            let mut outline = Outline::default();
            outline.polyline(&[(0.0, 0.0), end], 80.0, 60.0);
            let xs = outline.contours[0].iter().map(|p| p.x);
            let ys = outline.contours[0].iter().map(|p| p.y);
            assert_eq!(xs.clone().max().unwrap() - xs.min().unwrap(), width);
            assert_eq!(ys.clone().max().unwrap() - ys.min().unwrap(), height);
        }
    }

    #[test]
    fn a_ring_without_room_for_a_hole_is_solid() {
        let mut outline = Outline::default();
        outline.ring(0.0, 0.0, 30.0, 100.0, 20.0, 10.0);
        assert_eq!(outline.contours.len(), 1);
    }
}
