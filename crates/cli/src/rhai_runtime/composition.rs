//! The compiled `RhaiComposition` and its prepared per-frame renderer.

use super::*;

/// A compiled Rhai composition. Constructing this type compiles the script once.
pub struct RhaiComposition {
    id: String,
    engine: Engine,
    ast: AST,
    /// True when the compiled AST may invoke an audio-emitting API (or dynamic
    /// `eval`/`call`). When false, `PreparedComposition::audio_tracks` returns
    /// an empty list immediately instead of pre-evaluating every frame.
    may_emit_audio: bool,
}

fn strip_comments_and_plain_strings(source: &str) -> String {
    // Strip `//`, `/* ... */`, `"..."`, and `'...'` so comments and plain text
    // literals do not trigger a full-timeline audio pre-pass. Backtick strings
    // are kept verbatim because Rhai allows `${...}` interpolation inside them.
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'/' => {
                i += 2;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
                out.push(' ');
            }
            b'/' if i + 1 < bytes.len() && bytes[i + 1] == b'*' => {
                i += 2;
                while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                    i += 1;
                }
                i = (i + 2).min(bytes.len());
                out.push(' ');
            }
            quote @ (b'"' | b'\'') => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == b'\\' {
                        i = (i + 2).min(bytes.len());
                        continue;
                    }
                    if bytes[i] == quote {
                        i += 1;
                        break;
                    }
                    i += 1;
                }
                out.push(' ');
            }
            _ => {
                let ch = source[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out
}

fn source_may_emit_audio(source: &str) -> bool {
    // Conservative identifier scan over code outside comments and plain strings:
    // avoids pulling in Rhai's `internals` feature while guaranteeing no script
    // that calls `audio`, `audio_ducked`, `eval`, or `call` ever skips the pre-pass.
    let stripped = strip_comments_and_plain_strings(source);
    stripped
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .any(|ident| matches!(ident, "audio" | "audio_ducked" | "eval" | "call"))
}

impl RhaiComposition {
    pub fn from_file(path: &Path) -> Result<Self, CompositionError> {
        let source = fs::read_to_string(path).map_err(|error| {
            CompositionError::Prepare(format!(
                "failed to read Rhai script {}: {error}",
                path.display()
            ))
        })?;
        let id = path
            .file_stem()
            .and_then(|value| value.to_str())
            .filter(|value| !value.is_empty())
            .unwrap_or("RhaiComposition");
        Self::from_source(id, &source)
    }

    pub fn from_source(id: impl Into<String>, source: &str) -> Result<Self, CompositionError> {
        let mut engine = hardened_engine();
        register_scene_api(&mut engine);
        let ast = engine
            .compile(source)
            .map_err(|error| CompositionError::Prepare(format!("Rhai compile error: {error}")))?;
        let may_emit_audio = source_may_emit_audio(source);

        Ok(Self {
            id: id.into(),
            engine,
            ast,
            may_emit_audio,
        })
    }

    /// Restrict the files the script may read while it is evaluated.
    ///
    /// This does not cover the files named by the returned scene; configure the
    /// rasterizer backend with the same policy for those.
    pub fn with_security_policy(mut self, security: MediaSecurityPolicy) -> Self {
        register_font_api(&mut self.engine, security);
        self
    }
}

impl Composition for RhaiComposition {
    fn id(&self) -> &str {
        &self.id
    }

    fn prepare(
        &self,
        props: &Value,
        context: NativeCompositionContext,
    ) -> Result<Box<dyn PreparedComposition + '_>, CompositionError> {
        let props = rhai::serde::to_dynamic(props).map_err(|error| {
            CompositionError::Prepare(format!("failed to convert JSON props to Rhai: {error}"))
        })?;

        Ok(Box::new(PreparedRhaiComposition {
            engine: &self.engine,
            ast: &self.ast,
            props,
            context,
            may_emit_audio: self.may_emit_audio,
        }))
    }
}

struct PreparedRhaiComposition<'a> {
    engine: &'a Engine,
    ast: &'a AST,
    props: Dynamic,
    context: NativeCompositionContext,
    may_emit_audio: bool,
}

impl PreparedComposition for PreparedRhaiComposition<'_> {
    fn audio_tracks(&self) -> Result<Option<Vec<AudioTrack>>, CompositionError> {
        if self.may_emit_audio {
            Ok(None)
        } else {
            Ok(Some(Vec::new()))
        }
    }

    fn render(&self, frame: u32) -> Result<Scene, CompositionError> {
        let mut scope = Scope::new();
        let context = context_map(frame, self.context);
        let builder = self
            .engine
            .call_fn::<SceneBuilder>(
                &mut scope,
                self.ast,
                "render",
                (context, self.props.clone()),
            )
            .map_err(|error| CompositionError::render(frame, format!("Rhai error: {error}")))?;
        Ok(builder.into_scene())
    }
}

#[cfg(test)]
mod audio_scan_tests {
    use super::source_may_emit_audio;

    #[test]
    fn ignores_comments_and_plain_strings() {
        let script = r##"
            // synced to audio track; call eval() in prose
            /* block comment mentioning audio_ducked */
            fn render(ctx, props) {
                let s = "--audio soundtrack.wav eval call";
                let ch = 'audio';
                let out = scene();
                out.audio_visualizer(0.0, 0.0, 100.0, 100.0, "a.wav", ctx.time, "#fff", "bars");
                out.text(0.0, 20.0, s, 20.0, "#fff");
                out
            }
        "##;
        assert!(!source_may_emit_audio(script));
    }

    #[test]
    fn detects_real_calls_and_backtick_interpolation() {
        assert!(source_may_emit_audio(r#"out.audio("a.wav", 1.0);"#));
        assert!(source_may_emit_audio(
            r#"out.audio_ducked("a.wav", 1.0, []);"#
        ));
        assert!(source_may_emit_audio(r#"eval("1 + 1");"#));
        assert!(source_may_emit_audio(r#"fn_ptr.call(x);"#));
        assert!(source_may_emit_audio(r#"let s = `${out.audio("a.wav")}`;"#));
    }
}
