//! What each built-in composition lets a caller set.

/// The type of a [`BuiltInProp`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PropKind {
    /// A string `#rrggbb` or `#rrggbbaa`.
    Color,
    /// A string that is not blank.
    Text,
}

/// A prop a built-in composition reads. A value it cannot use gives the default.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct BuiltInProp {
    pub name: &'static str,
    pub kind: PropKind,
    /// What is drawn when the prop is left out.
    pub default: &'static str,
}

const fn color(name: &'static str, default: &'static str) -> BuiltInProp {
    BuiltInProp {
        name,
        kind: PropKind::Color,
        default,
    }
}

const fn text(name: &'static str, default: &'static str) -> BuiltInProp {
    BuiltInProp {
        name,
        kind: PropKind::Text,
        default,
    }
}

const HELLO_WORLD: &[BuiltInProp] = &[
    text("title", "Hello Rust Motion"),
    text("subtitle", "Declarative programmatic video in Rust"),
    color("background_start", "#0f172a"),
    color("background_end", "#1e1b4b"),
    color("accent_color", "#6c63ff"),
];

const BAR_CHART_RACE: &[BuiltInProp] = &[
    text("title", "Programming Language Popularity"),
    color("bg", "#0d1117"),
];

const CODE_TERMINAL: &[BuiltInProp] = &[
    text("terminal_title", "rust-motion — bash — 80x24"),
    color("bg", "#0f111a"),
];

const PODCAST_WAVEFORM: &[BuiltInProp] = &[
    text("title", "THE RUST VIDEO ENGINE"),
    text("host", "Episode 42 • Hosted by Sarah & Alex"),
    text("duration_label", "45:00"),
    color("bg_top", "#0a0f1d"),
    color("bg_bottom", "#161e38"),
    color("accent", "#00f0ff"),
];

const KARAOKE_CAPTIONS: &[BuiltInProp] = &[
    text("tag", "#RUST #VIDEO #NATIVE"),
    color("bg_top", "#0b0d19"),
    color("bg_bottom", "#180f26"),
    color("active_color", "#ffe600"),
    color("inactive_color", "#ffffff"),
];

/// The props the built-in composition `id` reads; it ignores any other. Empty for one that
/// reads none, and for an ID that is not built in.
pub fn built_in_props(id: &str) -> &'static [BuiltInProp] {
    match id {
        "HelloWorld" => HELLO_WORLD,
        "BarChartRace" => BAR_CHART_RACE,
        "CodeTerminal" => CODE_TERMINAL,
        "PodcastWaveform" => PODCAST_WAVEFORM,
        "KaraokeCaptions" => KARAOKE_CAPTIONS,
        _ => &[],
    }
}
