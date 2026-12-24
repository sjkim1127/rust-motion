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

fn source_may_emit_audio(source: &str) -> bool {
    // Conservative identifier scan over the source: avoids pulling in Rhai's
    // `internals` feature while guaranteeing no script that mentions `audio`,
    // `audio_ducked`, `eval`, or `call` ever skips the audio pre-pass.
    source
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
