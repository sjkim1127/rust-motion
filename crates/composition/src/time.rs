//! Zero-Drift Exact Media Time and SMPTE Drop-Frame Engine for Rust Motion.
//!
//! All time is modeled as an integer number of [`Tick`]s at [`TICKS_PER_SECOND`] = 254,016,000,000/s.
//! That universal tick rate divides evenly into every broadcast frame duration
//! (23.976, 24, 25, 29.97, 30, 48, 50, 59.94, 60, 119.88, 120 … fps) and every common audio
//! sample duration (8 kHz … 192 kHz, including the 44.1 kHz CD audio family) without remainder,
//! ensuring video frames, keyframes, transitions, and audio samples never drift out of sync over
//! arbitrarily long render runs.
//!
//! SMPTE Timecode (drop-frame and non-drop frame), film feet+frames (16mm, 35mm), and audio sample
//! counts are exact representations and displays of [`Tick`].

use serde::{Deserialize, Serialize};
use std::fmt;
use std::ops::{Add, AddAssign, Neg, Sub, SubAssign};

/// Universal tick frequency: 254,016,000,000 ticks per second.
///
/// Factors: 254_016_000_000 = 2^10 * 3^4 * 5^7 * 7^1.
/// Divides evenly:
/// - 24,000 / 1001 (23.976 fps) -> 10,594,584,000 ticks/frame
/// - 24 fps -> 10,584,000,000 ticks/frame
/// - 25 fps -> 10,160,640,000 ticks/frame
/// - 30,000 / 1001 (29.97 fps) -> 8,475,667,200 ticks/frame
/// - 30 fps -> 8,467,200,000 ticks/frame
/// - 48 fps -> 5,292,000,000 ticks/frame
/// - 50 fps -> 5,080,320,000 ticks/frame
/// - 60,000 / 1001 (59.94 fps) -> 4,237,833,600 ticks/frame
/// - 60 fps -> 4,233,600,000 ticks/frame
/// - 120,000 / 1001 (119.88 fps) -> 2,118,916,800 ticks/frame
/// - 120 fps -> 2,116,800,000 ticks/frame
/// - 44,100 Hz CD audio -> 5,760,000 ticks/sample
/// - 48,000 Hz broadcast audio -> 5,292,000 ticks/sample
/// - 96,000 Hz hi-res audio -> 2,646,000 ticks/sample
/// - 192,000 Hz studio audio -> 1,323,000 ticks/sample
pub const TICKS_PER_SECOND: i64 = 254_016_000_000;

/// A point or duration in time, in exact integer ticks.
///
/// Arithmetic saturates at `i64` storage boundaries; all representable results remain
/// exact with zero floating-point accumulated drift.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct Tick(pub i64);

impl Tick {
    pub const ZERO: Tick = Tick(0);
    pub const MAX: Tick = Tick(i64::MAX / 4);
    pub const MIN: Tick = Tick(i64::MIN / 4);

    /// Convert from fractional seconds (`f64`).
    pub fn from_seconds_f64(s: f64) -> Tick {
        Tick((s * TICKS_PER_SECOND as f64).round() as i64)
    }

    /// Express as fractional seconds (`f64`).
    pub fn seconds(self) -> f64 {
        self.0 as f64 / TICKS_PER_SECOND as f64
    }

    /// Exact conversion from a discrete count of `units` at `per_second` (e.g. audio samples at 48,000 Hz).
    pub fn from_units(units: i64, per_second: i64) -> Tick {
        if per_second == 0 {
            return Tick::ZERO;
        }
        Tick(clamp_i64(
            (units as i128 * TICKS_PER_SECOND as i128)
                .checked_div(per_second as i128)
                .unwrap_or(0),
        ))
    }

    /// Floor conversion to a count of discrete units at `per_second`.
    pub fn to_units_floor(self, per_second: i64) -> i64 {
        if per_second == 0 {
            return 0;
        }
        clamp_i64((self.0 as i128 * per_second as i128).div_euclid(TICKS_PER_SECOND as i128))
    }

    /// Conversion from a rational timestamp `pts * num / den` seconds (container timebases).
    pub fn from_rational(pts: i64, num: i64, den: i64) -> Tick {
        if den == 0 {
            return Tick::ZERO;
        }
        let Some(t) = (pts as i128 * num as i128).checked_mul(TICKS_PER_SECOND as i128) else {
            return Tick(if (pts < 0) ^ (num < 0) ^ (den < 0) {
                i64::MIN
            } else {
                i64::MAX
            });
        };
        Tick(clamp_i64(t.div_euclid(den as i128)))
    }

    /// Inverse of [`Tick::from_rational`], floored to the timebase.
    pub fn to_rational_floor(self, num: i64, den: i64) -> i64 {
        clamp_i64(
            (self.0 as i128 * den as i128)
                .checked_div_euclid(num as i128 * TICKS_PER_SECOND as i128)
                .unwrap_or(0),
        )
    }

    /// Inverse of [`Tick::from_rational`], rounded to the nearest timebase unit (halves up).
    pub fn to_rational_round(self, num: i64, den: i64) -> i64 {
        let n = self.0 as i128 * den as i128;
        let unit = num as i128 * TICKS_PER_SECOND as i128;
        let (n, unit) = if unit < 0 { (-n, -unit) } else { (n, unit) };
        let (Some(q), Some(r)) = (n.checked_div_euclid(unit), n.checked_rem_euclid(unit)) else {
            return 0;
        };
        clamp_i64(if r * 2 >= unit { q + 1 } else { q })
    }

    pub fn abs(self) -> Tick {
        Tick(self.0.saturating_abs())
    }

    pub fn min(self, o: Tick) -> Tick {
        Tick(self.0.min(o.0))
    }

    pub fn max(self, o: Tick) -> Tick {
        Tick(self.0.max(o.0))
    }

    pub fn clamp(self, lo: Tick, hi: Tick) -> Tick {
        Tick(self.0.max(lo.0).min(hi.0))
    }

    /// Scale by a rational factor (`num / den`), with floor division.
    pub fn mul_ratio(self, num: i64, den: i64) -> Tick {
        Tick(clamp_i64(
            (self.0 as i128 * num as i128)
                .checked_div_euclid(den as i128)
                .unwrap_or(0),
        ))
    }
}

impl Add for Tick {
    type Output = Tick;
    fn add(self, o: Tick) -> Tick {
        Tick(self.0.saturating_add(o.0))
    }
}

impl Sub for Tick {
    type Output = Tick;
    fn sub(self, o: Tick) -> Tick {
        Tick(self.0.saturating_sub(o.0))
    }
}

impl Neg for Tick {
    type Output = Tick;
    fn neg(self) -> Tick {
        Tick(self.0.saturating_neg())
    }
}

impl AddAssign for Tick {
    fn add_assign(&mut self, o: Tick) {
        self.0 = self.0.saturating_add(o.0);
    }
}

impl SubAssign for Tick {
    fn sub_assign(&mut self, o: Tick) {
        self.0 = self.0.saturating_sub(o.0);
    }
}

/// A half-open time range `[start, start + duration)` measured in [`Tick`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TimeRange {
    pub start: Tick,
    pub duration: Tick,
}

impl TimeRange {
    pub fn new(start: Tick, duration: Tick) -> Self {
        Self { start, duration }
    }

    pub fn from_bounds(start: Tick, end: Tick) -> Self {
        Self {
            start,
            duration: end - start,
        }
    }

    pub fn end(&self) -> Tick {
        self.start + self.duration
    }

    pub fn contains(&self, t: Tick) -> bool {
        t >= self.start && t < self.end()
    }

    /// True when the two half-open ranges share at least one tick.
    ///
    /// Empty ranges (zero or negative duration) contain no ticks and therefore
    /// never overlap anything. This is exactly `self.intersect(o).is_some()`.
    pub fn overlaps(&self, o: &TimeRange) -> bool {
        !self.is_empty() && !o.is_empty() && self.start < o.end() && o.start < self.end()
    }

    pub fn intersect(&self, o: &TimeRange) -> Option<TimeRange> {
        let s = self.start.max(o.start);
        let e = self.end().min(o.end());
        (e > s).then(|| TimeRange::from_bounds(s, e))
    }

    pub fn is_empty(&self) -> bool {
        self.duration.0 <= 0
    }
}

/// A frame rate represented as an exact rational (`num / den` frames per second).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FrameRate {
    pub num: i64,
    pub den: i64,
}

impl Default for FrameRate {
    fn default() -> Self {
        FrameRate::FPS_23_976
    }
}

impl FrameRate {
    pub const FPS_23_976: FrameRate = FrameRate {
        num: 24000,
        den: 1001,
    };
    pub const FPS_24: FrameRate = FrameRate { num: 24, den: 1 };
    pub const FPS_25: FrameRate = FrameRate { num: 25, den: 1 };
    pub const FPS_29_97: FrameRate = FrameRate {
        num: 30000,
        den: 1001,
    };
    pub const FPS_30: FrameRate = FrameRate { num: 30, den: 1 };
    pub const FPS_48: FrameRate = FrameRate { num: 48, den: 1 };
    pub const FPS_50: FrameRate = FrameRate { num: 50, den: 1 };
    pub const FPS_59_94: FrameRate = FrameRate {
        num: 60000,
        den: 1001,
    };
    pub const FPS_60: FrameRate = FrameRate { num: 60, den: 1 };
    pub const FPS_119_88: FrameRate = FrameRate {
        num: 120000,
        den: 1001,
    };
    pub const FPS_120: FrameRate = FrameRate { num: 120, den: 1 };

    /// Standard frame rates offered in professional NLE sequence settings.
    pub const COMMON: [FrameRate; 11] = [
        Self::FPS_23_976,
        Self::FPS_24,
        Self::FPS_25,
        Self::FPS_29_97,
        Self::FPS_30,
        Self::FPS_48,
        Self::FPS_50,
        Self::FPS_59_94,
        Self::FPS_60,
        Self::FPS_119_88,
        Self::FPS_120,
    ];

    /// Construct a simplified rational frame rate.
    pub fn new(num: i64, den: i64) -> Self {
        let g = i128::from(gcd(num.unsigned_abs(), den.unsigned_abs()).max(1));
        FrameRate {
            num: (i128::from(num) / g) as i64,
            den: (i128::from(den) / g) as i64,
        }
    }

    /// Match the closest standard broadcast rate for a floating-point FPS.
    pub fn from_f64(fps: f64) -> Self {
        for r in Self::COMMON {
            if (r.as_f64() - fps).abs() < 0.005 {
                return r;
            }
        }
        FrameRate::new((fps * 1000.0).round() as i64, 1000)
    }

    /// Ensure the frame rate is strictly positive, returning the default otherwise.
    pub fn sane(self) -> FrameRate {
        if self.num > 0 && self.den > 0 {
            self
        } else {
            FrameRate::default()
        }
    }

    pub fn as_f64(self) -> f64 {
        self.num as f64 / self.den as f64
    }

    /// Exact duration of one video frame in ticks.
    pub fn frame_duration(self) -> Tick {
        let r = self.sane();
        Tick(clamp_i64(
            (TICKS_PER_SECOND as i128 * r.den as i128) / r.num as i128,
        ))
    }

    /// Index of the frame containing `t` (floor), saturated to the `i64` frame range.
    pub fn frame_at(self, t: Tick) -> i64 {
        clamp_i64(frame_index(self.sane(), t))
    }

    /// Start tick of frame `f` using ceiling division so `frame_at(tick_of(f)) == f`
    /// holds monotonically for every representable frame boundary.
    pub fn tick_of(self, f: i64) -> Tick {
        Tick(clamp_i64(frame_boundary(self.sane(), i128::from(f))))
    }

    /// Snap `t` down to the start of its containing frame boundary.
    pub fn snap(self, t: Tick) -> Tick {
        let r = self.sane();
        Tick(clamp_i64(frame_boundary(r, frame_index(r, t))))
    }

    /// Snap `t` to the nearest frame boundary.
    pub fn snap_nearest(self, t: Tick) -> Tick {
        let r = self.sane();
        let f = frame_index(r, t);
        let a = frame_boundary(r, f);
        let b = frame_boundary(r, f.saturating_add(1));
        let t_val = i128::from(t.0);
        Tick(clamp_i64(if t_val - a <= b - t_val { a } else { b }))
    }

    /// Timecode base (nominal frames per timecode second): e.g. 30 for 29.97 fps, 24 for 23.976 fps.
    pub fn timecode_base(self) -> i64 {
        let r = self.sane();
        (r.num / r.den)
            .saturating_add(i64::from(r.num % r.den != 0))
            .max(1)
    }

    /// Whether this is an NTSC rate with denominator 1001.
    pub fn is_ntsc(self) -> bool {
        self.den == 1001
    }

    /// Whether drop-frame counting applies (29.97, 59.94, 119.88).
    pub fn supports_drop_frame(self) -> bool {
        self.is_ntsc() && self.timecode_base() % 30 == 0
    }

    pub fn label(self) -> String {
        if self.den == 1 {
            format!("{}", self.num)
        } else {
            let v = self.as_f64();
            let s = format!("{v:.3}");
            let s = s.trim_end_matches('0').trim_end_matches('.');
            s.to_string()
        }
    }
}

impl fmt::Display for FrameRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} fps", self.label())
    }
}

fn clamp_i64(value: i128) -> i64 {
    value.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

fn frame_index(rate: FrameRate, t: Tick) -> i128 {
    (i128::from(t.0) * i128::from(rate.num))
        .div_euclid(i128::from(TICKS_PER_SECOND) * i128::from(rate.den))
}

fn frame_boundary(rate: FrameRate, frame: i128) -> i128 {
    let Some(n) = frame
        .checked_mul(i128::from(TICKS_PER_SECOND))
        .and_then(|n| n.checked_mul(i128::from(rate.den)))
    else {
        return if frame < 0 { i128::MIN } else { i128::MAX };
    };
    let d = i128::from(rate.num);
    n.div_euclid(d) + i128::from(n.rem_euclid(d) != 0)
}

fn gcd(mut a: u64, mut b: u64) -> u64 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

/// How time is displayed (SMPTE Timecode, Feet+Frames 16mm/35mm, Frames, Audio Samples, Seconds).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TimeDisplay {
    #[default]
    Timecode,
    Frames,
    Feet16,
    Feet35,
    AudioSamples,
    Seconds,
}

impl TimeDisplay {
    pub const ALL: [TimeDisplay; 6] = [
        TimeDisplay::Timecode,
        TimeDisplay::Feet35,
        TimeDisplay::Feet16,
        TimeDisplay::Frames,
        TimeDisplay::AudioSamples,
        TimeDisplay::Seconds,
    ];

    pub fn label(self) -> &'static str {
        match self {
            TimeDisplay::Timecode => "Timecode",
            TimeDisplay::Frames => "Frames",
            TimeDisplay::Feet16 => "Feet + Frames 16mm",
            TimeDisplay::Feet35 => "Feet + Frames 35mm",
            TimeDisplay::AudioSamples => "Audio Samples",
            TimeDisplay::Seconds => "Seconds",
        }
    }
}

/// Drop-frame parameters: (frames dropped per minute, nominal base).
fn df_params(rate: FrameRate) -> (i64, i64) {
    let base = rate.timecode_base();
    (base / 15, base) // 30 -> 2, 60 -> 4, 120 -> 8
}

/// Convert a frame count to SMPTE fields `(negative, hours, minutes, seconds, frames)`.
pub fn frames_to_fields(
    frame: i64,
    rate: FrameRate,
    drop_frame: bool,
) -> (bool, i64, i64, i64, i64) {
    let neg = frame < 0;
    let mut n = i128::from(frame).abs();
    let (drop, base) = df_params(rate);
    let (drop, base) = (i128::from(drop), i128::from(base));
    if drop_frame && rate.supports_drop_frame() {
        let per_min = base * 60 - drop;
        let per_10 = per_min * 10 + drop;
        let d = n / per_10;
        let m = n % per_10;
        n = n.saturating_add(drop * 9 * d);
        if m > drop {
            n = n.saturating_add(drop * ((m - drop) / per_min));
        }
    }
    let f = n % base;
    let s = (n / base) % 60;
    let mi = (n / (base * 60)) % 60;
    let h = n / (base * 3600);
    (neg, clamp_i64(h), clamp_i64(mi), clamp_i64(s), clamp_i64(f))
}

/// Convert SMPTE fields back to an exact frame count.
pub fn fields_to_frames(h: i64, m: i64, s: i64, f: i64, rate: FrameRate, drop_frame: bool) -> i64 {
    let (drop, base) = df_params(rate);
    let seconds = i128::from(h) * 3600 + i128::from(m) * 60 + i128::from(s);
    let mut n = seconds
        .saturating_mul(i128::from(base))
        .saturating_add(i128::from(f));
    if drop_frame && rate.supports_drop_frame() {
        let total_min = i128::from(h) * 60 + i128::from(m);
        n = n.saturating_sub(i128::from(drop) * (total_min - total_min / 10));
    }
    clamp_i64(n)
}

/// Format a frame count as SMPTE timecode string (`HH:MM:SS:FF`, or `HH;MM;SS;FF` for drop-frame).
pub fn format_timecode_frames(frame: i64, rate: FrameRate, drop_frame: bool) -> String {
    let df = drop_frame && rate.supports_drop_frame();
    let (neg, h, m, s, f) = frames_to_fields(frame, rate, df);
    let sep = if df { ';' } else { ':' };
    let fw = if rate.timecode_base() >= 100 { 3 } else { 2 };
    format!(
        "{}{h:02}{sep}{m:02}{sep}{s:02}{sep}{f:0fw$}",
        if neg { "-" } else { "" }
    )
}

/// Format a [`Tick`] according to the given display mode.
pub fn format_time(
    t: Tick,
    rate: FrameRate,
    drop_frame: bool,
    display: TimeDisplay,
    sample_rate: i64,
) -> String {
    let frame = rate.frame_at(t);
    match display {
        TimeDisplay::Timecode => format_timecode_frames(frame, rate, drop_frame),
        TimeDisplay::Frames => format!("{frame}"),
        TimeDisplay::Feet35 | TimeDisplay::Feet16 => {
            let per_ft = if display == TimeDisplay::Feet35 {
                16
            } else {
                40
            };
            let neg = frame < 0;
            let a = frame.unsigned_abs();
            format!(
                "{}{}+{:02}",
                if neg { "-" } else { "" },
                a / per_ft,
                a % per_ft
            )
        }
        TimeDisplay::AudioSamples => {
            let secs = t.0.div_euclid(TICKS_PER_SECOND);
            let rem = Tick(t.0.rem_euclid(TICKS_PER_SECOND)).to_units_floor(sample_rate);
            format!(
                "{:02}:{:02}:{:02}:{rem:05}",
                secs / 3600,
                (secs / 60) % 60,
                secs % 60
            )
        }
        TimeDisplay::Seconds => format!("{:.3}", t.seconds()),
    }
}

/// Error produced when parsing a timecode string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError(pub String);

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ParseError {}

/// Parse user-entered or interchange timecode into an exact frame count:
/// - Standard formats: `01:02:03:04`, `01;02;03;04`, `1.2.3.4` (delimiters `:;.,`)
/// - Bare digits are read right-aligned as `HHMMSSFF` (e.g. `1000` -> `00:00:10:00`)
/// - Leading `+`/`-` makes the value relative to `current` (`+15` = +15 frames, `-1.00` = -1s)
pub fn parse_timecode(
    input: &str,
    rate: FrameRate,
    drop_frame: bool,
    current: i64,
) -> Result<i64, ParseError> {
    let s = input.trim();
    if s.is_empty() {
        return Err(ParseError("empty timecode".into()));
    }
    let (rel, body) = match s.as_bytes()[0] {
        b'+' => (Some(1), &s[1..]),
        b'-' => (Some(-1), &s[1..]),
        _ => (None, s),
    };
    let parts: Vec<&str> = body.split([':', ';', '.', ',']).collect();
    let nums: Vec<i64> = if parts.len() == 1 {
        let digits = parts[0];
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(ParseError(format!("not a timecode: `{input}`")));
        }
        if rel.is_some() {
            vec![digits
                .parse()
                .map_err(|_| ParseError("number too large".into()))?]
        } else {
            let mut v = Vec::new();
            let b = digits.as_bytes();
            let mut end = b.len();
            while end > 0 {
                let start = end.saturating_sub(2);
                v.push(digits[start..end].parse::<i64>().unwrap_or(0));
                end = start;
            }
            v.reverse();
            v
        }
    } else {
        parts
            .iter()
            .map(|p| {
                if p.is_empty() {
                    Ok(0)
                } else {
                    p.parse::<i64>()
                        .map_err(|_| ParseError(format!("bad field `{p}`")))
                }
            })
            .collect::<Result<_, _>>()?
    };
    if nums.len() > 4 {
        return Err(ParseError("too many timecode fields".into()));
    }
    let mut f4 = [0i64; 4];
    let off = 4 - nums.len();
    f4[off..].copy_from_slice(&nums);
    let [h, m, sec, fr] = f4;
    let base = rate.timecode_base();
    let frames = if nums.len() == 1 && rel.is_some() {
        fr
    } else if drop_frame && rate.supports_drop_frame() && m < 60 && sec < 60 && fr < base {
        fields_to_frames(h, m, sec, fr, rate, true)
    } else {
        h.saturating_mul(3600)
            .saturating_add(m.saturating_mul(60))
            .saturating_add(sec)
            .saturating_mul(base)
            .saturating_add(fr)
    };
    Ok(match rel {
        Some(sign) => current.saturating_add(frames.saturating_mul(sign)),
        None => frames,
    })
}

/// Standard audio sample rates supported in sequence settings.
pub const SAMPLE_RATES: [i64; 6] = [32_000, 44_100, 48_000, 88_200, 96_000, 192_000];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ticks_per_second_exact_factorization() {
        for r in FrameRate::COMMON {
            let d = r.frame_duration();
            assert_eq!(
                d.0 as i128 * r.num as i128,
                TICKS_PER_SECOND as i128 * r.den as i128,
                "frame duration for rate {} must divide evenly",
                r
            );
        }
        for sr in SAMPLE_RATES
            .iter()
            .chain(&[8000, 11025, 16000, 22050, 176_400])
        {
            assert_eq!(
                TICKS_PER_SECOND % sr,
                0,
                "audio sample rate {} must divide evenly into TICKS_PER_SECOND",
                sr
            );
        }
    }

    #[test]
    fn test_drop_frame_known_smpte_values() {
        let r = FrameRate::FPS_29_97;
        assert_eq!(format_timecode_frames(0, r, true), "00;00;00;00");
        assert_eq!(format_timecode_frames(1799, r, true), "00;00;59;29");
        // Frame 1800 drops frames 0 and 1 -> label jumps to 00;01;00;02
        assert_eq!(format_timecode_frames(1800, r, true), "00;01;00;02");
        assert_eq!(format_timecode_frames(17982, r, true), "00;10;00;00");
        assert_eq!(format_timecode_frames(107892, r, true), "01;00;00;00");
        assert_eq!(format_timecode_frames(1800, r, false), "00:01:00:00");

        let r60 = FrameRate::FPS_59_94;
        assert_eq!(format_timecode_frames(3600, r60, true), "00;01;00;04");
    }

    #[test]
    fn test_timecode_parsing() {
        let r = FrameRate::FPS_25;
        assert_eq!(parse_timecode("00:00:10:00", r, false, 0).unwrap(), 250);
        assert_eq!(parse_timecode("1000", r, false, 0).unwrap(), 250);
        assert_eq!(parse_timecode("1.00", r, false, 0).unwrap(), 25);
        assert_eq!(parse_timecode("+15", r, false, 100).unwrap(), 115);
        assert_eq!(parse_timecode("-1.00", r, false, 100).unwrap(), 75);
        assert_eq!(
            parse_timecode("00;01;00;02", FrameRate::FPS_29_97, true, 0).unwrap(),
            1800
        );
        assert!(parse_timecode("invalid", r, false, 0).is_err());
    }

    #[test]
    fn test_time_display_modes() {
        let r = FrameRate::FPS_24;
        let t = r.tick_of(40);
        assert_eq!(format_time(t, r, false, TimeDisplay::Feet35, 48000), "2+08");
        assert_eq!(format_time(t, r, false, TimeDisplay::Feet16, 48000), "1+00");
        assert_eq!(format_time(t, r, false, TimeDisplay::Frames, 48000), "40");
        assert_eq!(
            format_time(
                Tick::from_units(48_001, 48_000),
                r,
                false,
                TimeDisplay::AudioSamples,
                48000
            ),
            "00:00:01:00001"
        );
        assert_eq!(
            format_time(r.tick_of(24), r, false, TimeDisplay::Seconds, 48000),
            "1.000"
        );
    }

    #[test]
    fn test_hostile_rates_and_boundaries() {
        let zero = FrameRate { num: 0, den: 0 };
        for r in [
            zero,
            FrameRate { num: 0, den: 1 },
            FrameRate { num: 25, den: 0 },
            FrameRate { num: -30, den: 1 },
            FrameRate::from_f64(0.0),
            FrameRate::from_f64(f64::NAN),
        ] {
            assert_eq!(r.tick_of(10), FrameRate::default().tick_of(10));
            assert_eq!(
                r.frame_at(Tick(TICKS_PER_SECOND)),
                FrameRate::default().frame_at(Tick(TICKS_PER_SECOND))
            );
            assert!(r.frame_duration() > Tick::ZERO);
            assert!(r.timecode_base() >= 1);
            let _ = r.snap_nearest(Tick(12345));
            let _ = format_time(
                Tick(TICKS_PER_SECOND),
                r,
                true,
                TimeDisplay::Timecode,
                48_000,
            );
        }

        assert_eq!(Tick::from_rational(100, 1, 0), Tick::ZERO);
        assert_eq!(Tick::from_units(100, 0), Tick::ZERO);
        assert_eq!(Tick(5).to_rational_floor(0, 1), 0);
        assert_eq!(Tick(5).to_rational_round(0, 1), 0);
        assert_eq!(Tick(5).mul_ratio(1, 0), Tick::ZERO);
        assert_eq!(Tick(5).clamp(Tick(10), Tick(0)), Tick(0));
    }

    #[test]
    fn test_exotic_frame_rate_roundtrip() {
        let rates: &[(FrameRate, &str)] = &[
            (FrameRate::from_f64(37.516), "37.516"),
            (FrameRate::from_f64(12.345), "12.345"),
            (FrameRate::from_f64(59.9401), "59.9401"),
        ];
        for &(r, name) in rates {
            for f in -1000i64..1000 {
                assert_eq!(
                    r.frame_at(r.tick_of(f)),
                    f,
                    "{name} roundtrip failure at frame {f}"
                );
            }
        }
    }

    #[test]
    fn test_time_range_operations() {
        let tr1 = TimeRange::new(Tick(0), Tick(100));
        let tr2 = TimeRange::new(Tick(50), Tick(100));
        assert!(tr1.overlaps(&tr2));
        assert_eq!(
            tr1.intersect(&tr2),
            Some(TimeRange::new(Tick(50), Tick(50)))
        );
        assert!(tr1.contains(Tick(0)));
        assert!(tr1.contains(Tick(99)));
        assert!(!tr1.contains(Tick(100)));
    }

    #[test]
    fn overlaps_ignores_empty_ranges() {
        let outer = TimeRange::new(Tick(0), Tick(10));
        let zero = TimeRange::new(Tick(5), Tick(0));
        let negative = TimeRange::new(Tick(5), Tick(-3));
        for empty in [zero, negative] {
            assert!(empty.is_empty());
            assert_eq!(outer.intersect(&empty), None);
            assert!(!outer.overlaps(&empty));
            assert!(!empty.overlaps(&outer));
            assert!(!empty.overlaps(&empty));
        }
    }

    #[test]
    fn overlaps_handles_adjacent_nested_and_partial_ranges() {
        let a = TimeRange::new(Tick(0), Tick(10));
        let adjacent = TimeRange::new(Tick(10), Tick(5));
        let nested = TimeRange::new(Tick(2), Tick(3));
        let partial = TimeRange::new(Tick(9), Tick(5));
        assert!(!a.overlaps(&adjacent) && !adjacent.overlaps(&a));
        assert!(a.overlaps(&nested) && nested.overlaps(&a));
        assert!(a.overlaps(&partial) && partial.overlaps(&a));
        assert!(a.overlaps(&a));
    }

    #[test]
    fn overlaps_matches_nonempty_intersection_exhaustively() {
        let values = [-4i64, -1, 0, 1, 3, 5, 8];
        for &s1 in &values {
            for &d1 in &values {
                for &s2 in &values {
                    for &d2 in &values {
                        let a = TimeRange::new(Tick(s1), Tick(d1));
                        let b = TimeRange::new(Tick(s2), Tick(d2));
                        assert_eq!(a.overlaps(&b), a.intersect(&b).is_some(), "{a:?} vs {b:?}");
                        assert_eq!(a.overlaps(&b), b.overlaps(&a), "{a:?} vs {b:?}");
                    }
                }
            }
        }
    }
}
