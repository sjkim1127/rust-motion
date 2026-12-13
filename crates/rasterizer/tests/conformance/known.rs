//! Backend bugs the suite has found and that are not fixed yet.
//!
//! An entry keeps CI green without hiding the case: it is reported as `known`,
//! it fails if the difference grows past `limit`, and it fails once the backend
//! agrees with the reference again, so the entry has to be removed with the fix.

pub struct Known {
    pub backend: &'static str,
    pub name: &'static str,
    /// Largest accepted mean difference; for golden cases, largest channel difference.
    pub limit: f64,
    pub reason: &'static str,
}

// Unused while `KNOWN` is empty.
#[allow(dead_code)]
const fn known(
    backend: &'static str,
    name: &'static str,
    limit: f64,
    reason: &'static str,
) -> Known {
    Known {
        backend,
        name,
        limit,
        reason,
    }
}

/// Empty while every compared case matches; add an entry, with its reason,
/// when the suite finds a backend bug that is not fixed in the same change.
const KNOWN: &[Known] = &[];

pub fn find(backend: &str, name: &str) -> Option<&'static Known> {
    KNOWN
        .iter()
        .find(|k| k.backend == backend && k.name == name)
}

/// Entries for `backend` that no case looked up, for example after a rename.
pub fn unused<'a>(backend: &'a str, seen: &'a [String]) -> impl Iterator<Item = &'static str> + 'a {
    KNOWN
        .iter()
        .filter(move |k| k.backend == backend && !seen.iter().any(|s| s == k.name))
        .map(|k| k.name)
}
