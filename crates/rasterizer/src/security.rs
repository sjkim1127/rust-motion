//! Security sandbox policy for media asset loading.

use crate::backend::RasterError;
use std::collections::VecDeque;
use std::path::{Component, Path, PathBuf, Prefix};
use thiserror::Error;

/// The most links followed along one path, as on Linux.
const MAX_LINKS: usize = 40;

/// A folder that a path from an untrusted document or request may not leave, such as the folder
/// of a scene file or the media root of a server.
///
/// A path is judged by its text first. A relative path that leaves the folder is refused without
/// anything on disk being looked up for it. An absolute path that is not under the folder by its
/// text is looked up only to learn whether it names something inside by another name, and is
/// otherwise refused in the same words whether or not anything is there. A path that stays inside
/// by its text is resolved, and refused if a link leads it out. `.` and `..` are worked out from
/// the text, so `..` never steps back from the far end of a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaRoot {
    canonical: PathBuf,
    /// The folder as the caller wrote it, made absolute, with its links left in.
    spelled: PathBuf,
}

/// Why [`MediaRoot::resolve`] refused a path.
#[derive(Debug, Error)]
pub enum MediaRootError {
    /// The path leaves the folder, by its text or through a link. It says nothing about where the
    /// path leads, so that a refusal tells nothing about the files outside.
    #[error("the path leads outside the folder")]
    Outside,
    /// The path stays inside but cannot be resolved, for example because nothing is there.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl MediaRoot {
    /// The folder `folder`, which must exist.
    ///
    /// # Errors
    ///
    /// The folder cannot be resolved.
    pub fn new(folder: impl AsRef<Path>) -> std::io::Result<Self> {
        let folder = folder.as_ref();
        Ok(Self {
            canonical: folder.canonicalize()?,
            spelled: lexically_normal(&std::path::absolute(folder)?),
        })
    }

    /// The canonical location of the folder.
    pub fn path(&self) -> &Path {
        &self.canonical
    }

    /// The canonical location of what `path` names, inside the folder.
    ///
    /// `path` is relative to the folder, or absolute and naming something inside it, however the
    /// folder is written there.
    ///
    /// # Errors
    ///
    /// The path leaves the folder, or cannot be resolved.
    pub fn resolve(&self, path: &str) -> Result<PathBuf, MediaRootError> {
        let path = Path::new(path);
        if holds_a_path_in_a_name(path) {
            return Err(MediaRootError::Outside);
        }
        let Some(below) = self.below(path) else {
            return self.by_another_name(path).ok_or(MediaRootError::Outside);
        };
        // What was judged is what is looked up: no `..` is left to walk on disk.
        match self.canonical.join(&below).canonicalize() {
            Ok(found) if found.starts_with(&self.canonical) => Ok(found),
            Ok(_) => Err(MediaRootError::Outside),
            Err(_) if self.links_lead_out(&below) => Err(MediaRootError::Outside),
            Err(error) => Err(error.into()),
        }
    }

    /// `path` relative to the folder, judged by its text alone; `None` when it leaves the folder.
    fn below(&self, path: &Path) -> Option<PathBuf> {
        if path.is_absolute() {
            let normal = lexically_normal(path);
            return normal
                .strip_prefix(&self.spelled)
                .or_else(|_| normal.strip_prefix(&self.canonical))
                .ok()
                .map(Path::to_path_buf);
        }
        let mut below = PathBuf::new();
        for component in path.components() {
            match component {
                Component::Normal(name) => below.push(name),
                Component::CurDir => {}
                // Nothing left to step back from: this climbs out of the folder.
                Component::ParentDir if !below.pop() => return None,
                Component::ParentDir => {}
                Component::Prefix(_) | Component::RootDir => return None,
            }
        }
        Some(below)
    }

    /// What `path`, an absolute one that is not under the folder by its text, names inside the
    /// folder all the same: through a link, as `/tmp` is on macOS, or with other letter case.
    /// `None` for anything else, there or not, so that the refusal tells nothing about the files
    /// outside.
    fn by_another_name(&self, path: &Path) -> Option<PathBuf> {
        if !path.is_absolute() {
            return None;
        }
        let normal = lexically_normal(path);
        // Only on the folder's own volume: on Windows, looking up a path on another host sends
        // that host the user's credentials.
        if !on_one_volume(&normal, &self.spelled) && !on_one_volume(&normal, &self.canonical) {
            return None;
        }
        let found = normal.canonicalize().ok()?;
        found.starts_with(&self.canonical).then_some(found)
    }

    /// Whether the links along `below`, a path relative to the folder, lead out of it. Only links
    /// inside the folder are read: nothing past the first step out is looked at.
    ///
    /// This decides only what a failure is called, so that a link to outside the folder is
    /// reported alike whether or not anything is at its end.
    fn links_lead_out(&self, below: &Path) -> bool {
        fn parts(path: &Path) -> impl DoubleEndedIterator<Item = PathBuf> + '_ {
            path.components()
                .map(|component| PathBuf::from(component.as_os_str()))
        }
        let mut at = self.canonical.clone();
        let mut rest: VecDeque<PathBuf> = parts(below).collect();
        let mut links = 0;
        while let Some(part) = rest.pop_front() {
            match part.components().next() {
                Some(Component::Normal(name)) => {
                    at.push(name);
                    // Nothing can be reached past a part that cannot be looked up.
                    let Ok(found) = std::fs::symlink_metadata(&at) else {
                        return false;
                    };
                    if !found.is_symlink() {
                        continue;
                    }
                    let Ok(target) = std::fs::read_link(&at) else {
                        return false;
                    };
                    links += 1;
                    if links > MAX_LINKS {
                        return false;
                    }
                    at.pop();
                    let target = if target.is_absolute() {
                        let Some(inside) = self.below(&target) else {
                            return true;
                        };
                        at.clone_from(&self.canonical);
                        inside
                    } else {
                        target
                    };
                    for part in parts(&target).rev() {
                        rest.push_front(part);
                    }
                }
                Some(Component::ParentDir) => {
                    at.pop();
                    if !at.starts_with(&self.canonical) {
                        return true;
                    }
                }
                Some(Component::CurDir) | None => {}
                Some(Component::Prefix(_) | Component::RootDir) => return true,
            }
        }
        false
    }
}

/// Whether a name in `path` is not one name once it is put after a folder, so that what would be
/// looked up is not what was judged. On Windows the `C:x` in `sub/C:x` names a place on a drive,
/// and pushing it replaces all that stood before it. A verbatim path, where `/` separates nothing,
/// can hide the same inside a name; no file is called that. No name on Unix is either.
fn holds_a_path_in_a_name(path: &Path) -> bool {
    path.components().any(|component| match component {
        Component::Normal(name) => {
            name.as_encoded_bytes().contains(&b'/')
                || matches!(
                    Path::new(name).components().next(),
                    Some(Component::Prefix(_))
                )
        }
        _ => false,
    })
}

/// Whether two absolute paths start on the same volume, judged by their text.
fn on_one_volume(one: &Path, other: &Path) -> bool {
    match (one.components().next(), other.components().next()) {
        (Some(Component::Prefix(one)), Some(Component::Prefix(other))) => {
            same_volume(one.kind(), other.kind())
        }
        (one, other) => one == other,
    }
}

/// Whether two Windows path prefixes name one volume. `canonicalize` answers `\\?\C:` for `C:`
/// and `\\?\UNC\server\share` for `\\server\share`, so how a prefix is written does not count,
/// and neither does the case of a drive, server or share name.
fn same_volume(one: Prefix<'_>, other: Prefix<'_>) -> bool {
    use Prefix::{Disk, VerbatimDisk, VerbatimUNC, UNC};
    match (one, other) {
        (Disk(one) | VerbatimDisk(one), Disk(other) | VerbatimDisk(other)) => {
            one.eq_ignore_ascii_case(&other)
        }
        (
            UNC(server, share) | VerbatimUNC(server, share),
            UNC(other_server, other_share) | VerbatimUNC(other_server, other_share),
        ) => server.eq_ignore_ascii_case(other_server) && share.eq_ignore_ascii_case(other_share),
        _ => one == other,
    }
}

/// `path` without its `.` and `..` components, worked out from the text alone.
fn lexically_normal(path: &Path) -> PathBuf {
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normal.pop();
            }
            other => normal.push(other),
        }
    }
    normal
}

/// Media security sandbox policy controlling file access for video, audio, image, and Lottie assets.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum MediaSecurityPolicy {
    /// Allow access to any local file or file:// URI that exists and can be resolved.
    #[default]
    Permissive,
    /// Strictly restrict media file access to designated root directories.
    Sandboxed {
        /// Canonicalized root paths permitted for file access.
        allowed_roots: Vec<PathBuf>,
    },
}

impl MediaSecurityPolicy {
    /// Create a permissive policy allowing any valid local path.
    pub fn permissive() -> Self {
        Self::Permissive
    }

    /// Create a sandboxed policy restricting media access to the specified directories.
    ///
    /// Paths that do not exist or cannot be canonicalized at creation time are ignored.
    pub fn sandboxed(roots: impl IntoIterator<Item = impl AsRef<Path>>) -> Self {
        let allowed_roots = roots
            .into_iter()
            .filter_map(|r| r.as_ref().canonicalize().ok())
            .collect();
        Self::Sandboxed { allowed_roots }
    }

    /// Add an allowed root directory to the sandbox policy.
    pub fn with_allowed_root(mut self, root: impl AsRef<Path>) -> Self {
        if let Ok(canonical) = root.as_ref().canonicalize() {
            match &mut self {
                Self::Permissive => {
                    self = Self::Sandboxed {
                        allowed_roots: vec![canonical],
                    };
                }
                Self::Sandboxed { allowed_roots } => {
                    if !allowed_roots.contains(&canonical) {
                        allowed_roots.push(canonical);
                    }
                }
            }
        }
        self
    }

    /// Validate and canonicalize a source path or `file://` URI.
    ///
    /// Returns the canonical `PathBuf` if permitted, or returns a `RasterError` if:
    /// - The source path is empty
    /// - It is a remote URL (http/https/data)
    /// - It does not exist on disk
    /// - It violates sandbox constraints (outside all allowed roots)
    pub fn validate_path(&self, src: &str) -> Result<PathBuf, RasterError> {
        let trimmed = src.trim();
        if trimmed.is_empty() {
            return Err(RasterError::MediaAsset {
                path: src.to_string(),
                reason: "source path is empty".into(),
            });
        }

        let raw_path = if let Some(path) = trimmed.strip_prefix("file://") {
            path
        } else if trimmed.contains("://") || trimmed.starts_with("data:") {
            return Err(RasterError::MediaAsset {
                path: src.to_string(),
                reason: "only local paths and file:// URIs are supported".into(),
            });
        } else {
            trimmed
        };

        let canonical =
            Path::new(raw_path)
                .canonicalize()
                .map_err(|err| RasterError::MediaAsset {
                    path: src.to_string(),
                    reason: err.to_string(),
                })?;

        match self {
            Self::Permissive => Ok(canonical),
            Self::Sandboxed { allowed_roots } => {
                let is_allowed = allowed_roots.iter().any(|root| canonical.starts_with(root));
                if is_allowed {
                    Ok(canonical)
                } else {
                    Err(RasterError::SecurityViolation {
                        path: src.to_string(),
                        reason: format!(
                            "path '{}' is outside allowed sandbox roots: {:?}",
                            canonical.display(),
                            allowed_roots
                        ),
                    })
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder `root` with a file `inside`, beside a folder `outside` with a file `secret`.
    fn rooted() -> (tempfile::TempDir, MediaRoot) {
        let base = tempfile::tempdir().unwrap();
        for folder in ["root/sub", "outside"] {
            std::fs::create_dir_all(base.path().join(folder)).unwrap();
        }
        std::fs::write(base.path().join("root/inside"), "i").unwrap();
        std::fs::write(base.path().join("outside/secret"), "s").unwrap();
        let root = MediaRoot::new(base.path().join("root")).unwrap();
        (base, root)
    }

    fn is_outside(root: &MediaRoot, path: &str) -> bool {
        matches!(root.resolve(path), Err(MediaRootError::Outside))
    }

    #[test]
    fn a_media_root_takes_paths_that_stay_inside() {
        let (base, root) = rooted();
        let inside = root.path().join("inside");
        for path in ["inside", "./inside", "sub/../inside"] {
            assert_eq!(root.resolve(path).unwrap(), inside, "{path}");
        }
        // Absolute, as given and with links resolved.
        for folder in [base.path().join("root"), root.path().to_path_buf()] {
            let path = folder.join("sub/../inside");
            assert_eq!(root.resolve(path.to_str().unwrap()).unwrap(), inside);
        }
        let missing = root.resolve("sub/missing");
        assert!(matches!(missing, Err(MediaRootError::Io(_))), "{missing:?}");
    }

    #[test]
    fn a_media_root_judges_a_path_that_leaves_it_by_its_text() {
        let (base, root) = rooted();
        let outside = base.path().join("outside");
        for name in ["secret", "absent"] {
            assert!(is_outside(&root, &format!("../outside/{name}")));
            assert!(is_outside(&root, &format!("sub/../../outside/{name}")));
            assert!(is_outside(&root, outside.join(name).to_str().unwrap()));
        }
        // Even one that would come back.
        assert!(is_outside(&root, "../root/inside"));
    }

    #[test]
    fn a_media_root_works_out_dot_dot_from_the_text() {
        let (base, root) = rooted();
        let inside = root.path().join("inside");
        // Followed on disk, these would succeed only if the folder before `..` exists, and so
        // tell whether something outside is there.
        for name in ["outside", "nowhere"] {
            let path = base.path().join(name).join("../root/inside");
            assert_eq!(root.resolve(path.to_str().unwrap()).unwrap(), inside);
            let path = format!("{name}/../inside");
            assert_eq!(root.resolve(&path).unwrap(), inside, "{path}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_media_root_does_not_tell_what_is_at_the_end_of_a_link_out() {
        use std::os::unix::fs::symlink;
        let (base, root) = rooted();
        let folder = base.path().join("root");
        symlink(base.path().join("outside"), folder.join("away")).unwrap();
        symlink("../../outside/absent", folder.join("sub/dangling")).unwrap();
        symlink("away/absent", folder.join("chain")).unwrap();
        for path in ["away/secret", "away/absent", "sub/dangling", "chain"] {
            assert!(is_outside(&root, path), "{path}");
        }
        // Links that stay inside are followed, and a loop is an ordinary failure.
        symlink("inside", folder.join("alias")).unwrap();
        symlink(root.path().join("inside"), folder.join("sub/absolute")).unwrap();
        symlink("loop", folder.join("loop")).unwrap();
        for path in ["alias", "sub/absolute"] {
            assert_eq!(root.resolve(path).unwrap(), root.path().join("inside"));
        }
        let looped = root.resolve("loop");
        assert!(matches!(looped, Err(MediaRootError::Io(_))), "{looped:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_media_root_takes_an_absolute_path_that_reaches_it_by_another_name() {
        use std::os::unix::fs::symlink;
        let (base, root) = rooted();
        let inside = root.path().join("inside");
        // As `/tmp` reaches `/private/tmp` on macOS.
        let alias = base.path().join("alias");
        symlink(base.path().join("root"), &alias).unwrap();
        for name in ["inside", "sub/../inside"] {
            let path = alias.join(name);
            assert_eq!(root.resolve(path.to_str().unwrap()).unwrap(), inside);
        }
        // Another case of the letters, where the file system takes it.
        let shouted = base.path().join("ROOT/inside");
        if shouted.exists() {
            assert_eq!(root.resolve(shouted.to_str().unwrap()).unwrap(), inside);
        }
        // Whatever else is true of such a path, the answer is the same.
        symlink(
            base.path().join("outside/secret"),
            base.path().join("root/away"),
        )
        .unwrap();
        for name in ["absent", "away", "../outside/secret", "../outside/absent"] {
            let path = alias.join(name);
            assert!(is_outside(&root, path.to_str().unwrap()), "{name}");
        }
    }

    #[test]
    fn a_volume_is_the_same_however_its_prefix_is_written() {
        use std::ffi::OsStr;
        use Prefix::{DeviceNS, Disk, Verbatim, VerbatimDisk, VerbatimUNC, UNC};
        let [server, share, shouted_server, shouted_share, other] =
            ["server", "share", "SERVER", "SHARE", "other"].map(OsStr::new);
        let drive = [Disk(b'C'), VerbatimDisk(b'C'), Disk(b'c')];
        let remote = [
            UNC(server, share),
            VerbatimUNC(server, share),
            UNC(shouted_server, shouted_share),
        ];
        let elsewhere = [
            Disk(b'D'),
            VerbatimDisk(b'D'),
            UNC(other, share),
            VerbatimUNC(other, share),
            UNC(server, other),
            VerbatimUNC(server, other),
            Verbatim(server),
            DeviceNS(server),
        ];
        for same in [drive, remote] {
            for one in same {
                for other in same {
                    assert!(same_volume(one, other), "{one:?} {other:?}");
                }
                for other in elsewhere {
                    assert!(!same_volume(one, other), "{one:?} {other:?}");
                    assert!(!same_volume(other, one), "{other:?} {one:?}");
                }
            }
        }
        for one in drive {
            for other in remote {
                assert!(!same_volume(one, other), "{one:?} {other:?}");
                assert!(!same_volume(other, one), "{other:?} {one:?}");
            }
        }
        // The rest name only themselves.
        for prefix in [Verbatim(server), DeviceNS(server)] {
            assert!(same_volume(prefix, prefix), "{prefix:?}");
        }
        assert!(!same_volume(Verbatim(server), DeviceNS(server)));
    }

    /// The prefix of `path`, which on Windows every absolute path has.
    #[cfg(windows)]
    fn prefix(path: &Path) -> Prefix<'_> {
        match path.components().next() {
            Some(Component::Prefix(prefix)) => prefix.kind(),
            _ => panic!("no prefix: {}", path.display()),
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_media_root_given_canonically_takes_a_plain_path_inside_it() {
        let (base, root) = rooted();
        // `canonicalize` answers with `\\?\C:`; a caller writes `C:`.
        let given = MediaRoot::new(root.path()).unwrap();
        let plain = base.path().join("root").join("inside");
        assert!(matches!(prefix(&given.spelled), Prefix::VerbatimDisk(_)));
        assert!(matches!(prefix(&plain), Prefix::Disk(_)));
        let found = given.resolve(plain.to_str().unwrap()).unwrap();
        assert_eq!(found, root.path().join("inside"));
    }

    #[cfg(windows)]
    #[test]
    fn a_media_root_refuses_a_name_that_reads_as_a_place_on_a_drive() {
        // The folder the tests run in, so that a path left relative to its drive lands inside it.
        let folder = std::path::absolute(env!("CARGO_MANIFEST_DIR")).unwrap();
        let root = MediaRoot::new(&folder).unwrap();
        let Prefix::VerbatimDisk(drive) = prefix(root.path()) else {
            panic!("not on a drive: {}", root.path().display());
        };
        let drive = drive as char;
        assert!(root.resolve("Cargo.toml").is_ok());
        for path in [
            format!("src/{drive}:Cargo.toml"),
            format!(r"{}\src\{drive}:Cargo.toml", folder.display()),
            // In a verbatim path `/` separates nothing, so the drive hides inside one name.
            format!("{}/{drive}:Cargo.toml", root.path().display()),
        ] {
            assert!(is_outside(&root, &path), "{path}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_media_root_refuses_a_path_on_another_volume() {
        let (_base, root) = rooted();
        let Prefix::VerbatimDisk(drive) = prefix(root.path()) else {
            panic!("not on a drive: {}", root.path().display());
        };
        let other = if drive == b'Q' { 'R' } else { 'Q' };
        for path in [
            format!(r"{other}:\root\inside"),
            format!(r"\\?\{other}:\root\inside"),
            r"\\localhost\share\root\inside".to_string(),
            r"\\?\UNC\localhost\share\root\inside".to_string(),
        ] {
            assert!(is_outside(&root, &path), "{path}");
        }
    }

    #[test]
    fn test_rejects_empty_and_remote_sources() {
        let policy = MediaSecurityPolicy::permissive();
        assert!(policy.validate_path("").is_err());
        assert!(policy.validate_path("   ").is_err());
        assert!(policy
            .validate_path("https://example.com/video.mp4")
            .is_err());
        assert!(policy
            .validate_path("data:image/png;base64,iVBORw0KGgoAAAANSUhEUg==")
            .is_err());
    }

    #[test]
    fn test_permissive_allows_existing_files() {
        let policy = MediaSecurityPolicy::permissive();
        let cargo_toml = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let validated = policy.validate_path(cargo_toml.to_str().unwrap()).unwrap();
        assert_eq!(validated, cargo_toml.canonicalize().unwrap());

        let file_uri = format!("file://{}", cargo_toml.display());
        let validated_uri = policy.validate_path(&file_uri).unwrap();
        assert_eq!(validated_uri, cargo_toml.canonicalize().unwrap());
    }

    #[test]
    fn test_sandboxed_allows_files_inside_root() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let policy = MediaSecurityPolicy::sandboxed([manifest_dir]);
        let cargo_toml = manifest_dir.join("Cargo.toml");
        let validated = policy.validate_path(cargo_toml.to_str().unwrap()).unwrap();
        assert_eq!(validated, cargo_toml.canonicalize().unwrap());
    }

    #[test]
    fn test_sandboxed_blocks_traversal_outside_root() {
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let policy = MediaSecurityPolicy::sandboxed([&src_dir]);

        // Cargo.toml is in the parent directory of src/
        let cargo_toml = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
        let result = policy.validate_path(cargo_toml.to_str().unwrap());
        assert!(result.is_err());
        match result.unwrap_err() {
            RasterError::SecurityViolation { path, reason } => {
                assert!(path.contains("Cargo.toml"));
                assert!(reason.contains("outside allowed sandbox roots"));
            }
            other => panic!("expected SecurityViolation, got {other:?}"),
        }

        // Relative path traversal attack: src/../Cargo.toml
        let traversal = src_dir.join("../Cargo.toml");
        let result_trav = policy.validate_path(traversal.to_str().unwrap());
        assert!(result_trav.is_err());
    }
}
