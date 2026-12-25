//! Transactional live-editing session state for `rust-motion studio`.
//!
//! Every mutation validates the candidate [`Project`] before committing, records
//! an undo snapshot (bounded to [`MAX_HISTORY`]), and increments a monotonic
//! `revision` counter so preview caches and optimistic-concurrency clients never
//! observe stale or partially applied edits.

use std::path::{Path, PathBuf};

use rust_motion_project::{Clip, Project, ProjectSettings, TimeEvent, Track};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

/// Maximum number of undo snapshots retained in memory.
pub const MAX_HISTORY: usize = 100;

/// Public snapshot of the live editing session returned by REST and WebSocket APIs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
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
        }
    }
}

/// Partial update fields for [`ProjectSettings`].
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SettingsPatch {
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub duration: Option<u32>,
    pub scale: Option<f64>,
    pub crf: Option<Option<u32>>,
    pub preset: Option<Option<String>>,
    pub frame_step: Option<u32>,
}

/// Atomic edit operations accepted by the live editing REST and WebSocket APIs.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "op", rename_all = "snake_case")]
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
    UpdateSettings {
        #[serde(flatten)]
        patch: SettingsPatch,
    },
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

/// Stateful, validated editing session with undo/redo and atomic save support.
#[derive(Debug)]
pub struct EditSession {
    project: Project,
    project_path: Option<PathBuf>,
    revision: u64,
    dirty: bool,
    undo_stack: Vec<Project>,
    redo_stack: Vec<Project>,
}

impl EditSession {
    /// Create a session from an explicit [`Project`] and optional save target.
    pub fn new(project: Project, project_path: Option<PathBuf>) -> Result<Self, SessionError> {
        project
            .validate()
            .map_err(|err| SessionError::Validation(err.to_string()))?;
        Ok(Self {
            project,
            project_path,
            revision: 0,
            dirty: false,
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
        })
    }

    /// Load a session from `--project <PATH>`, or create a default blank project.
    pub fn open(project_path: Option<&Path>) -> anyhow::Result<Self> {
        if let Some(path) = project_path {
            let project = Project::load(path).map_err(|err| {
                anyhow::anyhow!("failed to load project {}: {err}", path.display())
            })?;
            Ok(Self::new(project, Some(path.to_path_buf()))?)
        } else {
            Ok(Self::new(default_project(), None)?)
        }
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
            can_undo: !self.undo_stack.is_empty(),
            can_redo: !self.redo_stack.is_empty(),
            undo_depth: self.undo_stack.len(),
            redo_depth: self.redo_stack.len(),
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
    /// validation, or no state is modified and an error is returned.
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

        let previous = std::mem::replace(&mut self.project, candidate);
        push_history(&mut self.undo_stack, previous);
        self.redo_stack.clear();
        self.revision = self.revision.saturating_add(1);
        self.dirty = true;
        Ok(self.snapshot())
    }

    pub fn undo(
        &mut self,
        expected_revision: Option<u64>,
    ) -> Result<SessionSnapshot, SessionError> {
        self.check_revision(expected_revision)?;
        let Some(previous) = self.undo_stack.pop() else {
            return Err(SessionError::NothingToUndo);
        };
        let current = std::mem::replace(&mut self.project, previous);
        push_history(&mut self.redo_stack, current);
        self.revision = self.revision.saturating_add(1);
        self.dirty = true;
        Ok(self.snapshot())
    }

    pub fn redo(
        &mut self,
        expected_revision: Option<u64>,
    ) -> Result<SessionSnapshot, SessionError> {
        self.check_revision(expected_revision)?;
        let Some(next) = self.redo_stack.pop() else {
            return Err(SessionError::NothingToRedo);
        };
        let current = std::mem::replace(&mut self.project, next);
        push_history(&mut self.undo_stack, current);
        self.revision = self.revision.saturating_add(1);
        self.dirty = true;
        Ok(self.snapshot())
    }

    /// Atomically persist the current project to the configured `--project` path.
    pub fn save(&mut self) -> Result<(PathBuf, u64), SessionError> {
        let Some(path) = self.project_path.clone() else {
            return Err(SessionError::NoProjectPath);
        };
        self.project
            .save(&path)
            .map_err(|err| SessionError::SaveFailed(err.to_string()))?;
        self.dirty = false;
        Ok((path, self.revision))
    }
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

fn push_history(stack: &mut Vec<Project>, snapshot: Project) {
    if stack.len() >= MAX_HISTORY {
        stack.remove(0);
    }
    stack.push(snapshot);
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
        EditOp::UpdateSettings { patch } => {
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
                    EditOp::UpdateSettings {
                        patch: SettingsPatch {
                            duration: Some(0),
                            ..Default::default()
                        },
                    },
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
        assert_eq!(ephemeral.save().unwrap_err().code(), "no_project_path");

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
        let (saved_path, rev) = session.save().unwrap();
        assert_eq!(saved_path, path);
        assert_eq!(rev, 1);
        assert!(!session.dirty());

        let reloaded = Project::load(&path).unwrap();
        assert_eq!(reloaded.props, serde_json::json!({ "title": "Saved!" }));
    }
}
