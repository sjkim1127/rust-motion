//! What `--project` names: a project to edit, or a 3D scene document to show.
//!
//! The contents decide, not the file name: a top-level key that only one of the two has. Deeper
//! than that, a project is checked here and now, and a scene document each time it is drawn.

use std::collections::BTreeMap;
use std::fmt::Display;
use std::path::{Path, PathBuf};

use anyhow::{anyhow, bail};
use serde::de::IgnoredAny;

use super::session::EditSession;

/// The top-level keys that a project has and a scene document does not.
const PROJECT_KEYS: [&str; 7] = [
    "composition",
    "settings",
    "props",
    "assets",
    "tracks",
    "events",
    "voice_over_asset_id",
];

/// Those that a scene document has and a project does not. Both have `version`.
const SCENE_KEYS: [&str; 5] = ["viewport", "background", "camera", "lights", "nodes"];

/// The two kinds of file the studio opens.
#[derive(Debug, PartialEq, Eq)]
enum Kind {
    Project,
    Scene,
}

/// Which of the two `text` holds.
fn kind_of(text: &str) -> anyhow::Result<Kind> {
    let keys: BTreeMap<String, IgnoredAny> =
        serde_json::from_str(text).map_err(|err| anyhow!("not a JSON object: {err}"))?;
    let has = |some: &[&str]| some.iter().any(|key| keys.contains_key(*key));
    match (has(&PROJECT_KEYS), has(&SCENE_KEYS)) {
        (true, false) => Ok(Kind::Project),
        (false, true) => Ok(Kind::Scene),
        (true, true) => bail!("it has keys of both a project and a 3D scene document"),
        (false, false) => bail!(
            "it is neither a project (with \"composition\" and \"settings\") nor a 3D scene \
             document (with \"nodes\")"
        ),
    }
}

/// What the studio serves, settled when it starts.
pub(super) enum Source {
    /// A project to edit, or without `--project` a default one that cannot be saved.
    Project(Box<EditSession>),
    /// A 3D scene document to follow.
    Scene(PathBuf),
}

impl Source {
    /// Open what `--project` names.
    ///
    /// A file that is missing, cannot be read, is not a JSON object or cannot be told apart is an
    /// error, and so is an invalid project. A scene document only has to be recognizable: what
    /// is wrong inside it is shown on the page, which follows the file.
    pub(super) fn open(path: Option<&Path>) -> anyhow::Result<Self> {
        let Some(path) = path else {
            return Ok(Self::Project(Box::new(EditSession::open(None)?)));
        };
        let failed = |err: &dyn Display| anyhow!("cannot open {}: {err}", path.display());
        // Reading a FIFO need never end.
        if !std::fs::metadata(path)
            .map_err(|err| failed(&err))?
            .is_file()
        {
            return Err(failed(&"it is not a file"));
        }
        let text = std::fs::read_to_string(path).map_err(|err| failed(&err))?;
        match kind_of(&text).map_err(|err| failed(&err))? {
            Kind::Project => Ok(Self::Project(Box::new(EditSession::from_source(
                path, text,
            )?))),
            Kind::Scene => Ok(Self::Scene(path.to_path_buf())),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{kind_of, Kind, PROJECT_KEYS, SCENE_KEYS};
    use rust_motion_project::Project;
    use rust_motion_rasterizer::scene3d::document::Scene3DDocument;
    use serde::de::{Deserialize, Deserializer, Error as _, Visitor};
    use std::collections::BTreeSet;

    #[test]
    fn scene_files_are_json_files() {
        assert_eq!(kind_of(r#"{ "nodes": [] }"#).unwrap(), Kind::Scene);
        assert_eq!(
            kind_of(r#"{ "version": 1, "viewport": { "width": 160, "height": 90 } }"#).unwrap(),
            Kind::Scene
        );
        let project = serde_json::to_string(&super::super::session::default_project()).unwrap();
        assert_eq!(kind_of(&project).unwrap(), Kind::Project);
        for text in ["", "{ \"nodes\": [", "[]", "let scene = #{};"] {
            assert!(kind_of(text).is_err(), "{text:?}");
        }
    }

    /// The top-level keys that `T` reads, without the `version` both kinds have. The names come
    /// from the type, so a field that is left out of a written file when empty counts too.
    fn keys_of<'de, T: Deserialize<'de>>() -> BTreeSet<&'static str> {
        /// Takes the field names a struct hands to its deserializer, and reads nothing.
        struct Names<'a>(&'a mut &'static [&'static str]);

        impl<'de> Deserializer<'de> for Names<'_> {
            type Error = serde::de::value::Error;

            fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Self::Error> {
                Err(Self::Error::custom("not a struct with named fields"))
            }

            fn deserialize_struct<V: Visitor<'de>>(
                self,
                _: &'static str,
                fields: &'static [&'static str],
                _: V,
            ) -> Result<V::Value, Self::Error> {
                *self.0 = fields;
                Err(Self::Error::custom("only the names are wanted"))
            }

            serde::forward_to_deserialize_any! {
                bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes
                byte_buf option unit unit_struct newtype_struct seq tuple tuple_struct map enum
                identifier ignored_any
            }
        }

        let mut fields: &[&str] = &[];
        // Always an error: there is nothing to read.
        let _ = T::deserialize(Names(&mut fields));
        fields
            .iter()
            .copied()
            .filter(|key| *key != "version")
            .collect()
    }

    /// A field added to either type has to be added to its list, or a file that has no other key
    /// of its kind would not be recognized.
    #[test]
    fn every_key_of_both_documents_is_listed() {
        assert_eq!(keys_of::<Project>(), PROJECT_KEYS.into_iter().collect());
        assert_eq!(
            keys_of::<Scene3DDocument>(),
            SCENE_KEYS.into_iter().collect()
        );
    }
}
