//! Transactional live-editing session state for `rust-motion studio`.
//!
//! Every mutation validates the candidate [`Project`] before committing, records
//! an undo snapshot, and increments a monotonic `revision` counter so preview
//! caches and optimistic-concurrency clients never observe stale or partially
//! applied edits.
//!
//! A session only ever holds projects within [`MAX_DIMENSION`], [`MAX_PIXELS`] and
//! [`MAX_PROJECT_BYTES`], and its undo and redo histories are bounded by
//! [`MAX_HISTORY`] and [`MAX_HISTORY_BYTES`].

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use rust_motion_project::{Clip, Project, ProjectSettings, TimeEvent, Track};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Maximum number of undo snapshots retained in memory.
pub const MAX_HISTORY: usize = 100;

/// Undo and redo each keep at most this many bytes of project JSON.
pub const MAX_HISTORY_BYTES: usize = 32 << 20;

/// Largest project a session holds, measured as compact JSON.
pub const MAX_PROJECT_BYTES: usize = 8 << 20;

/// Largest width or height of a project.
pub const MAX_DIMENSION: u32 = 16_384;

/// Largest `width * height` of a project. 8K fits.
pub const MAX_PIXELS: u64 = 8192 * 8192;

/// Public snapshot of the live editing session returned by REST and WebSocket APIs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[non_exhaustive]
pub struct SessionSnapshot {
    pub revision: u64,
    pub dirty: bool,
    pub can_undo: bool,
    pub can_redo: bool,
    pub undo_depth: usize,
    pub redo_depth: usize,
    pub project_path: Option<String>,
    pub project: Project,
}

/// Errors produced when validating, applying, undoing, redoing, or saving edits.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SessionError {
    #[error("revision conflict: expected {expected}, current {current}")]
    RevisionConflict { expected: u64, current: u64 },
    #[error("invalid edit operation: {0}")]
    InvalidOp(String),
    #[error("project validation failed: {0}")]
    Validation(String),
    #[error("nothing to undo")]
    NothingToUndo,
    #[error("nothing to redo")]
    NothingToRedo,
    #[error("no project file path configured; start studio with --project <PATH>")]
    NoProjectPath,
    #[error("failed to save project: {0}")]
    SaveFailed(String),
    #[error(
        "{} changed on disk since it was loaded or saved; save with force to overwrite it",
        .0.display()
    )]
    FileChanged(PathBuf),
    #[error("limit exceeded: {0}")]
    LimitExceeded(String),
}

impl SessionError {
    /// Stable machine-readable error code for REST and WebSocket clients.
    pub fn code(&self) -> &'static str {
        match self {
            Self::RevisionConflict { .. } => "conflict",
            Self::InvalidOp(_) => "invalid_op",
            Self::Validation(_) => "validation_failed",
            Self::NothingToUndo => "nothing_to_undo",
            Self::NothingToRedo => "nothing_to_redo",
            Self::NoProjectPath => "no_project_path",
            Self::SaveFailed(_) => "save_failed",
            Self::FileChanged(_) => "file_changed",
            Self::LimitExceeded(_) => "limit_exceeded",
        }
    }
}

/// Partial update fields for [`ProjectSettings`]. An absent field keeps its value.
///
/// Build one from [`Default`] and assign the fields to change.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct SettingsPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scale: Option<f64>,
    /// `Some(None)`, which is `null` in JSON, removes the value.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub crf: Option<Option<u32>>,
    /// `Some(None)`, which is `null` in JSON, removes the value.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub preset: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame_step: Option<u32>,
}

/// Tell a field that is `null` from one that is absent.
fn present<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

/// Atomic edit operations accepted by the live editing REST and WebSocket APIs.
///
/// An operation with a field it does not have is an error.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
#[non_exhaustive]
pub enum EditOp {
    SetComposition {
        composition: String,
    },
    SetProps {
        props: Value,
    },
    PatchProps {
        patch: Value,
    },
    /// At least one setting is required.
    UpdateSettings(SettingsPatch),
    AddTrack {
        id: String,
    },
    RemoveTrack {
        track_id: String,
    },
    AddClip {
        track_id: String,
        clip: Clip,
    },
    /// At least one change is required.
    UpdateClip {
        track_id: String,
        clip_id: String,
        #[serde(default)]
        composition: Option<String>,
        #[serde(default)]
        start: Option<u32>,
        #[serde(default)]
        duration: Option<u32>,
        #[serde(default)]
        props: Option<Value>,
        #[serde(default)]
        props_patch: Option<Value>,
    },
    MoveClip {
        from_track_id: String,
        to_track_id: String,
        clip_id: String,
        start: u32,
    },
    RemoveClip {
        track_id: String,
        clip_id: String,
    },
    UpsertEvent {
        id: String,
        frame: u32,
    },
    RemoveEvent {
        id: String,
    },
    ReplaceProject {
        project: Project,
    },
}

/// Earlier states of a project, oldest first, bounded by count and size.
#[derive(Debug, Default)]
struct History {
    entries: VecDeque<(Project, usize)>,
    bytes: usize,
}

impl History {
    fn push(&mut self, project: Project, bytes: usize) {
        self.entries.push_back((project, bytes));
        self.bytes += bytes;
        while self.entries.len() > MAX_HISTORY || self.bytes > MAX_HISTORY_BYTES {
            let Some((_, oldest)) = self.entries.pop_front() else {
                break;
            };
            self.bytes -= oldest;
        }
    }

    fn pop(&mut self) -> Option<(Project, usize)> {
        let entry = self.entries.pop_back()?;
        self.bytes -= entry.1;
        Some(entry)
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.bytes = 0;
    }

    fn len(&self) -> usize {
        self.entries.len()
    }
}

/// Stateful, validated editing session with undo/redo and atomic save support.
#[derive(Debug)]
pub struct EditSession {
    project: Project,
    /// Size of `project` as compact JSON.
    project_bytes: usize,
    project_path: Option<PathBuf>,
    /// The project file as this session last read or wrote it; `None` if it did not exist.
    on_disk: Option<Vec<u8>>,
    revision: u64,
    dirty: bool,
    undo_history: History,
    redo_history: History,
}

impl EditSession {
    /// Create a session from an explicit [`Project`] and optional save target.
    ///
    /// Whatever the target holds now is what the first save expects to find there.
    pub fn new(project: Project, project_path: Option<PathBuf>) -> Result<Self, SessionError> {
        let on_disk = project_path
            .as_deref()
            .and_then(|path| std::fs::read(path).ok());
        Self::with_file(project, project_path, on_disk)
    }

    fn with_file(
        project: Project,
        project_path: Option<PathBuf>,
        on_disk: Option<Vec<u8>>,
    ) -> Result<Self, SessionError> {
        project
            .validate()
            .map_err(|err| SessionError::Validation(err.to_string()))?;
        let project_bytes = check_limits(&project)?;
        Ok(Self {
            project,
            project_bytes,
            project_path,
            on_disk,
            revision: 0,
            dirty: false,
            undo_history: History::default(),
            redo_history: History::default(),
        })
    }

    /// Load a session from `--project <PATH>`, or create a default blank project.
    pub fn open(project_path: Option<&Path>) -> anyhow::Result<Self> {
        let Some(path) = project_path else {
            return Ok(Self::new(default_project(), None)?);
        };
        // Read once, so that the parsed project and the remembered bytes agree.
        let source = std::fs::read_to_string(path).map_err(|err| load_failed(path, &err))?;
        Self::from_source(path, source)
    }

    /// Load a session from `source`, the contents of the project file at `path`.
    pub(super) fn from_source(path: &Path, source: String) -> anyhow::Result<Self> {
        let project = Project::from_json_str(&source).map_err(|err| load_failed(path, &err))?;
        Self::with_file(project, Some(path.to_path_buf()), Some(source.into_bytes()))
            .map_err(|err| load_failed(path, &err))
    }

    pub fn project(&self) -> &Project {
        &self.project
    }

    pub fn project_path(&self) -> Option<&Path> {
        self.project_path.as_deref()
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn dirty(&self) -> bool {
        self.dirty
    }

    pub fn snapshot(&self) -> SessionSnapshot {
        SessionSnapshot {
            revision: self.revision,
            dirty: self.dirty,
            can_undo: self.undo_history.len() > 0,
            can_redo: self.redo_history.len() > 0,
            undo_depth: self.undo_history.len(),
            redo_depth: self.redo_history.len(),
            project_path: self.project_path.as_ref().map(|p| p.display().to_string()),
            project: self.project.clone(),
        }
    }

    fn check_revision(&self, expected: Option<u64>) -> Result<(), SessionError> {
        if let Some(expected) = expected {
            if expected != self.revision {
                return Err(SessionError::RevisionConflict {
                    expected,
                    current: self.revision,
                });
            }
        }
        Ok(())
    }

    /// Apply a batch of edit operations atomically.
    ///
    /// Either every operation succeeds and the resulting [`Project`] passes
    /// validation and the size limits, or no state is modified and an error is
    /// returned.
    pub fn apply_batch(
        &mut self,
        ops: Vec<EditOp>,
        expected_revision: Option<u64>,
    ) -> Result<SessionSnapshot, SessionError> {
        self.check_revision(expected_revision)?;
        if ops.is_empty() {
            return Err(SessionError::InvalidOp(
                "ops array must contain at least one operation".into(),
            ));
        }

        let mut candidate = self.project.clone();
        for op in ops {
            apply_op(&mut candidate, op)?;
        }
        candidate
            .validate()
            .map_err(|err| SessionError::Validation(err.to_string()))?;
        let bytes = check_limits(&candidate)?;

        let previous = std::mem::replace(&mut self.project, candidate);
        let previous_bytes = std::mem::replace(&mut self.project_bytes, bytes);
        self.undo_history.push(previous, previous_bytes);
        self.redo_history.clear();
        self.revision = self.revision.saturating_add(1);
        self.dirty = true;
        Ok(self.snapshot())
    }

    pub fn undo(
        &mut self,
        expected_revision: Option<u64>,
    ) -> Result<SessionSnapshot, SessionError> {
        self.check_revision(expected_revision)?;
        let Some((previous, bytes)) = self.undo_history.pop() else {
            return Err(SessionError::NothingToUndo);
        };
        let current = std::mem::replace(&mut self.project, previous);
        let current_bytes = std::mem::replace(&mut self.project_bytes, bytes);
        self.redo_history.push(current, current_bytes);
        self.revision = self.revision.saturating_add(1);
        self.dirty = true;
        Ok(self.snapshot())
    }

    pub fn redo(
        &mut self,
        expected_revision: Option<u64>,
    ) -> Result<SessionSnapshot, SessionError> {
        self.check_revision(expected_revision)?;
        let Some((next, bytes)) = self.redo_history.pop() else {
            return Err(SessionError::NothingToRedo);
        };
        let current = std::mem::replace(&mut self.project, next);
        let current_bytes = std::mem::replace(&mut self.project_bytes, bytes);
        self.undo_history.push(current, current_bytes);
        self.revision = self.revision.saturating_add(1);
        self.dirty = true;
        Ok(self.snapshot())
    }

    /// Atomically persist the current project to the configured `--project` path.
    ///
    /// Refused with [`SessionError::FileChanged`] when the file no longer holds
    /// what this session last read or wrote, unless `force` is set. The check is
    /// made just before the write; nothing locks the file. A symlink is followed,
    /// so that its target is replaced and the link stays.
    pub fn save(
        &mut self,
        expected_revision: Option<u64>,
        force: bool,
    ) -> Result<(PathBuf, u64), SessionError> {
        self.check_revision(expected_revision)?;
        let Some(path) = self.project_path.clone() else {
            return Err(SessionError::NoProjectPath);
        };
        let failed = |err: &dyn std::fmt::Display| SessionError::SaveFailed(err.to_string());
        let target = follow_links(&path)?;
        if !force {
            let found = match std::fs::read(&target) {
                Ok(bytes) => Some(bytes),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
                Err(err) => return Err(failed(&err)),
            };
            if found != self.on_disk {
                return Err(SessionError::FileChanged(path));
            }
        }
        // The bytes `Project::save` writes, by which the next save knows the file.
        let written = serde_json::to_vec_pretty(&self.project).map_err(|err| failed(&err))?;
        self.project.save(&target).map_err(|err| failed(&err))?;
        self.on_disk = Some(written);
        self.dirty = false;
        Ok((path, self.revision))
    }
}

fn load_failed(path: &Path, err: &dyn std::fmt::Display) -> anyhow::Error {
    anyhow::anyhow!("failed to load project {}: {err}", path.display())
}

/// The file that a chain of symlinks starting at `path` ends at.
fn follow_links(path: &Path) -> Result<PathBuf, SessionError> {
    let mut target = path.to_path_buf();
    for _ in 0..40 {
        // Fails for anything that is not a link, including a file that does not exist.
        let Ok(next) = std::fs::read_link(&target) else {
            return Ok(target);
        };
        target = match target.parent() {
            Some(parent) => parent.join(next),
            None => next,
        };
    }
    Err(SessionError::SaveFailed(format!(
        "too many symlinks at {}",
        path.display()
    )))
}

/// Counts the bytes written to it.
struct ByteCount(usize);

impl std::io::Write for ByteCount {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Check the size limits of a session and return the length of the project as compact JSON.
fn check_limits(project: &Project) -> Result<usize, SessionError> {
    let (width, height) = (project.settings.width, project.settings.height);
    if width > MAX_DIMENSION
        || height > MAX_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_PIXELS
    {
        return Err(SessionError::LimitExceeded(format!(
            "{width}x{height} is larger than the studio previews: at most {MAX_DIMENSION} on a \
             side and {MAX_PIXELS} pixels"
        )));
    }
    let mut length = ByteCount(0);
    serde_json::to_writer(&mut length, project)
        .map_err(|err| SessionError::Validation(err.to_string()))?;
    if length.0 > MAX_PROJECT_BYTES {
        return Err(SessionError::LimitExceeded(format!(
            "the project is {} bytes of JSON; the studio holds at most {MAX_PROJECT_BYTES}",
            length.0
        )));
    }
    Ok(length.0)
}

pub fn default_project() -> Project {
    Project {
        version: 1,
        composition: "HelloWorld".into(),
        settings: ProjectSettings {
            width: 1280,
            height: 720,
            fps: 30.0,
            duration: 150,
            scale: 1.0,
            crf: None,
            preset: None,
            concurrency: None,
            frame_step: 1,
            frame_start: None,
            frame_end: None,
            backend: rust_motion_project::BackendKind::Native,
            browser_image_format: None,
            browser_jpeg_quality: None,
            browser_frame_timeout_ms: None,
            browser_transport: None,
            browser_transport_retries: None,
        },
        props: serde_json::json!({}),
        assets: Vec::new(),
        tracks: Vec::new(),
        events: Vec::new(),
        voice_over_asset_id: None,
    }
}

/// Apply an RFC 7396 JSON Merge Patch to `target`.
fn json_merge_patch(target: &mut Value, patch: Value) {
    match patch {
        Value::Object(patch_map) => {
            if !target.is_object() {
                *target = Value::Object(serde_json::Map::new());
            }
            let target_map = target.as_object_mut().expect("target converted to object");
            for (key, value) in patch_map {
                if value.is_null() {
                    target_map.remove(&key);
                } else {
                    json_merge_patch(target_map.entry(key).or_insert(Value::Null), value);
                }
            }
        }
        other => {
            *target = other;
        }
    }
}

fn apply_op(project: &mut Project, op: EditOp) -> Result<(), SessionError> {
    match op {
        EditOp::SetComposition { composition } => {
            project.composition = composition;
        }
        EditOp::SetProps { props } => {
            project.props = props;
        }
        EditOp::PatchProps { patch } => {
            json_merge_patch(&mut project.props, patch);
        }
        EditOp::UpdateSettings(patch) => {
            if patch == SettingsPatch::default() {
                return Err(SessionError::InvalidOp(
                    "update_settings needs at least one setting".into(),
                ));
            }
            if let Some(width) = patch.width {
                project.settings.width = width;
            }
            if let Some(height) = patch.height {
                project.settings.height = height;
            }
            if let Some(fps) = patch.fps {
                project.settings.fps = fps;
            }
            if let Some(duration) = patch.duration {
                project.settings.duration = duration;
            }
            if let Some(scale) = patch.scale {
                project.settings.scale = scale;
            }
            if let Some(crf) = patch.crf {
                project.settings.crf = crf;
            }
            if let Some(preset) = patch.preset {
                project.settings.preset = preset;
            }
            if let Some(frame_step) = patch.frame_step {
                project.settings.frame_step = frame_step;
            }
        }
        EditOp::AddTrack { id } => {
            if id.trim().is_empty() {
                return Err(SessionError::InvalidOp("track id cannot be empty".into()));
            }
            if project.tracks.iter().any(|track| track.id == id) {
                return Err(SessionError::InvalidOp(format!(
                    "track '{id}' already exists"
                )));
            }
            project.tracks.push(Track {
                id,
                clips: Vec::new(),
            });
        }
        EditOp::RemoveTrack { track_id } => {
            let Some(pos) = project.tracks.iter().position(|t| t.id == track_id) else {
                return Err(SessionError::InvalidOp(format!(
                    "track '{track_id}' not found"
                )));
            };
            project.tracks.remove(pos);
        }
        EditOp::AddClip { track_id, clip } => {
            let track = find_track_mut(project, &track_id)?;
            if track.clips.iter().any(|existing| existing.id == clip.id) {
                return Err(SessionError::InvalidOp(format!(
                    "clip '{}' already exists in track '{track_id}'",
                    clip.id
                )));
            }
            track.clips.push(clip);
        }
        EditOp::UpdateClip {
            track_id,
            clip_id,
            composition,
            start,
            duration,
            props,
            props_patch,
        } => {
            if composition.is_none()
                && start.is_none()
                && duration.is_none()
                && props.is_none()
                && props_patch.is_none()
            {
                return Err(SessionError::InvalidOp(
                    "update_clip needs at least one change".into(),
                ));
            }
            let clip = find_clip_mut(project, &track_id, &clip_id)?;
            if let Some(composition) = composition {
                clip.composition = composition;
            }
            if let Some(start) = start {
                clip.start = start;
            }
            if let Some(duration) = duration {
                clip.duration = duration;
            }
            if let Some(props) = props {
                clip.props = props;
            }
            if let Some(patch) = props_patch {
                json_merge_patch(&mut clip.props, patch);
            }
        }
        EditOp::MoveClip {
            from_track_id,
            to_track_id,
            clip_id,
            start,
        } => {
            if from_track_id == to_track_id {
                let clip = find_clip_mut(project, &from_track_id, &clip_id)?;
                clip.start = start;
            } else {
                let src = find_track_mut(project, &from_track_id)?;
                let Some(idx) = src.clips.iter().position(|c| c.id == clip_id) else {
                    return Err(SessionError::InvalidOp(format!(
                        "clip '{clip_id}' not found in track '{from_track_id}'"
                    )));
                };
                let mut clip = src.clips.remove(idx);
                clip.start = start;
                let dst = find_track_mut(project, &to_track_id)?;
                if dst.clips.iter().any(|c| c.id == clip.id) {
                    return Err(SessionError::InvalidOp(format!(
                        "clip '{}' already exists in track '{to_track_id}'",
                        clip.id
                    )));
                }
                dst.clips.push(clip);
            }
        }
        EditOp::RemoveClip { track_id, clip_id } => {
            let track = find_track_mut(project, &track_id)?;
            let Some(pos) = track.clips.iter().position(|c| c.id == clip_id) else {
                return Err(SessionError::InvalidOp(format!(
                    "clip '{clip_id}' not found in track '{track_id}'"
                )));
            };
            track.clips.remove(pos);
        }
        EditOp::UpsertEvent { id, frame } => {
            if let Some(existing) = project.events.iter_mut().find(|ev| ev.id == id) {
                existing.frame = frame;
            } else {
                project.events.push(TimeEvent { id, frame });
            }
        }
        EditOp::RemoveEvent { id } => {
            let Some(pos) = project.events.iter().position(|ev| ev.id == id) else {
                return Err(SessionError::InvalidOp(format!("event '{id}' not found")));
            };
            project.events.remove(pos);
        }
        EditOp::ReplaceProject { project: next } => {
            *project = next;
        }
    }
    Ok(())
}

fn find_track_mut<'a>(
    project: &'a mut Project,
    track_id: &str,
) -> Result<&'a mut Track, SessionError> {
    project
        .tracks
        .iter_mut()
        .find(|track| track.id == track_id)
        .ok_or_else(|| SessionError::InvalidOp(format!("track '{track_id}' not found")))
}

fn find_clip_mut<'a>(
    project: &'a mut Project,
    track_id: &str,
    clip_id: &str,
) -> Result<&'a mut Clip, SessionError> {
    let track = find_track_mut(project, track_id)?;
    track
        .clips
        .iter_mut()
        .find(|clip| clip.id == clip_id)
        .ok_or_else(|| {
            SessionError::InvalidOp(format!("clip '{clip_id}' not found in track '{track_id}'"))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_clip(id: &str, start: u32, duration: u32) -> Clip {
        Clip {
            id: id.into(),
            composition: "HelloWorld".into(),
            start,
            duration,
            props: serde_json::json!({ "title": "Hi", "color": "#fff" }),
        }
    }

    #[test]
    fn apply_batch_tracks_revision_undo_and_redo() {
        let mut session = EditSession::new(default_project(), None).unwrap();
        assert_eq!(session.revision(), 0);
        assert!(!session.dirty());

        let snap = session
            .apply_batch(
                vec![
                    EditOp::AddTrack { id: "v1".into() },
                    EditOp::AddClip {
                        track_id: "v1".into(),
                        clip: sample_clip("c1", 0, 60),
                    },
                    EditOp::UpdateClip {
                        track_id: "v1".into(),
                        clip_id: "c1".into(),
                        composition: None,
                        start: Some(10),
                        duration: None,
                        props: None,
                        props_patch: Some(serde_json::json!({ "title": "Updated", "color": null })),
                    },
                ],
                Some(0),
            )
            .unwrap();

        assert_eq!(snap.revision, 1);
        assert!(snap.dirty);
        assert!(snap.can_undo);
        assert!(!snap.can_redo);
        assert_eq!(snap.project.tracks[0].clips[0].start, 10);
        assert_eq!(
            snap.project.tracks[0].clips[0].props,
            serde_json::json!({ "title": "Updated" })
        );

        let undone = session.undo(Some(1)).unwrap();
        assert_eq!(undone.revision, 2);
        assert!(undone.project.tracks.is_empty());
        assert!(!undone.can_undo);
        assert!(undone.can_redo);

        let redone = session.redo(Some(2)).unwrap();
        assert_eq!(redone.revision, 3);
        assert_eq!(redone.project.tracks[0].clips.len(), 1);
    }

    #[test]
    fn invalid_batch_rolls_back_atomically() {
        let mut session = EditSession::new(default_project(), None).unwrap();
        let err = session
            .apply_batch(
                vec![
                    EditOp::AddTrack { id: "v1".into() },
                    EditOp::UpdateSettings(SettingsPatch {
                        duration: Some(0),
                        ..Default::default()
                    }),
                ],
                None,
            )
            .unwrap_err();
        assert_eq!(err.code(), "validation_failed");
        assert_eq!(session.revision(), 0);
        assert!(session.project().tracks.is_empty());
        assert!(!session.dirty());
    }

    #[test]
    fn expected_revision_rejects_stale_writes() {
        let mut session = EditSession::new(default_project(), None).unwrap();
        session
            .apply_batch(vec![EditOp::AddTrack { id: "v1".into() }], Some(0))
            .unwrap();
        let err = session
            .apply_batch(vec![EditOp::AddTrack { id: "v2".into() }], Some(0))
            .unwrap_err();
        assert_eq!(err.code(), "conflict");
        assert_eq!(session.project().tracks.len(), 1);
    }

    #[test]
    fn move_clip_across_tracks_and_upsert_events() {
        let mut session = EditSession::new(default_project(), None).unwrap();
        session
            .apply_batch(
                vec![
                    EditOp::AddTrack { id: "v1".into() },
                    EditOp::AddTrack { id: "v2".into() },
                    EditOp::AddClip {
                        track_id: "v1".into(),
                        clip: sample_clip("c1", 0, 30),
                    },
                    EditOp::MoveClip {
                        from_track_id: "v1".into(),
                        to_track_id: "v2".into(),
                        clip_id: "c1".into(),
                        start: 45,
                    },
                    EditOp::UpsertEvent {
                        id: "drop".into(),
                        frame: 60,
                    },
                ],
                None,
            )
            .unwrap();
        assert!(session.project().tracks[0].clips.is_empty());
        assert_eq!(session.project().tracks[1].clips[0].start, 45);
        assert_eq!(session.project().events.len(), 1);
        assert_eq!(session.project().events[0].frame, 60);
    }

    #[test]
    fn save_round_trips_and_requires_configured_path() {
        let mut ephemeral = EditSession::new(default_project(), None).unwrap();
        assert_eq!(
            ephemeral.save(None, false).unwrap_err().code(),
            "no_project_path"
        );

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("demo.rust_motion.json");
        let mut session = EditSession::new(default_project(), Some(path.clone())).unwrap();
        session
            .apply_batch(
                vec![EditOp::PatchProps {
                    patch: serde_json::json!({ "title": "Saved!" }),
                }],
                None,
            )
            .unwrap();
        assert!(session.dirty());
        let (saved_path, rev) = session.save(None, false).unwrap();
        assert_eq!(saved_path, path);
        assert_eq!(rev, 1);
        assert!(!session.dirty());

        let reloaded = Project::load(&path).unwrap();
        assert_eq!(reloaded.props, serde_json::json!({ "title": "Saved!" }));
    }
}
