//! CPU-side packed text coverage atlas shared by native and future GPU paths.

use std::collections::HashMap;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AtlasEntry {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
    pub baseline: u32,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub(crate) struct TextAtlasSnapshot {
    pub width: u32,
    pub height: u32,
    pub generation: u64,
    pub dirty: Option<AtlasRect>,
    /// Shared with the atlas until its next insert, so taking a snapshot every
    /// frame does not copy the whole atlas.
    pub pixels: Arc<Vec<u8>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct AtlasRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug)]
pub(crate) struct TextAtlas {
    width: u32,
    height: u32,
    pixels: Arc<Vec<u8>>,
    cursor_x: u32,
    cursor_y: u32,
    row_height: u32,
    entries: HashMap<String, AtlasEntry>,
    generation: u64,
    dirty: Option<AtlasRect>,
    max_entries: usize,
    /// Set when an insert failed because the packing area was full. A full
    /// atlas never frees space on its own, so consumers use this to decide
    /// when to reset it between frames.
    exhausted: bool,
    /// Largest width and height [`TextAtlas::grow_if_exhausted`] may reach.
    /// Only the GPU path grows the atlas.
    #[cfg_attr(not(feature = "gpu"), allow(dead_code))]
    max_dimension: u32,
}

impl TextAtlas {
    pub(crate) fn new(width: u32, height: u32) -> Self {
        Self::with_max_entries(width, height, 4096)
    }

    pub(crate) fn with_max_entries(width: u32, height: u32, max_entries: usize) -> Self {
        assert!(width > 0 && height > 0);
        assert!(max_entries > 0);
        Self {
            width,
            height,
            pixels: Arc::new(vec![0; (width * height) as usize]),
            cursor_x: 0,
            cursor_y: 0,
            row_height: 0,
            entries: HashMap::new(),
            generation: 0,
            dirty: None,
            max_entries,
            exhausted: false,
            max_dimension: width.max(height),
        }
    }

    /// Allow [`TextAtlas::grow_if_exhausted`] to enlarge the atlas up to
    /// `max_dimension` pixels on a side.
    #[cfg(feature = "gpu")]
    pub(crate) fn set_max_dimension(&mut self, max_dimension: u32) {
        self.max_dimension = max_dimension.max(self.width).max(self.height);
    }

    /// Double the atlas, up to the maximum dimension, if an insert ran out of
    /// space. Use it when a single frame needs more room than the atlas has,
    /// which a reset cannot fix. The atlas starts empty at the new size and
    /// entries handed out before are invalidated, so call this only between
    /// frames. Returns whether the atlas grew.
    #[cfg(feature = "gpu")]
    pub(crate) fn grow_if_exhausted(&mut self) -> bool {
        if !self.exhausted
            || (self.width >= self.max_dimension && self.height >= self.max_dimension)
        {
            return false;
        }
        self.width = self.width.saturating_mul(2).min(self.max_dimension);
        self.height = self.height.saturating_mul(2).min(self.max_dimension);
        self.pixels = Arc::new(vec![0; (self.width * self.height) as usize]);
        self.clear();
        true
    }

    pub(crate) fn insert(
        &mut self,
        key: String,
        coverage: &[u8],
        glyph_width: u32,
        glyph_height: u32,
        baseline: u32,
    ) -> Option<AtlasEntry> {
        if let Some(entry) = self.entries.get(&key).copied() {
            return Some(entry);
        }
        if self.entries.len() >= self.max_entries {
            self.clear();
        }
        if glyph_width == 0
            || glyph_height == 0
            || coverage.len() != (glyph_width * glyph_height) as usize
        {
            return None;
        }
        if glyph_width > self.width || glyph_height > self.height {
            // A larger atlas holds it, so ask for one.
            self.exhausted |=
                glyph_width <= self.max_dimension && glyph_height <= self.max_dimension;
            return None;
        }
        if self.cursor_x + glyph_width > self.width {
            self.cursor_x = 0;
            self.cursor_y = self.cursor_y.saturating_add(self.row_height);
            self.row_height = 0;
        }
        if self.cursor_y + glyph_height > self.height {
            self.exhausted = true;
            return None;
        }
        let entry = AtlasEntry {
            x: self.cursor_x,
            y: self.cursor_y,
            width: glyph_width,
            height: glyph_height,
            baseline,
        };
        // Copies only while a snapshot of the previous pixels is still alive.
        let pixels = Arc::make_mut(&mut self.pixels);
        for row in 0..glyph_height {
            let source =
                &coverage[(row * glyph_width) as usize..((row + 1) * glyph_width) as usize];
            let target_start = ((entry.y + row) * self.width + entry.x) as usize;
            pixels[target_start..target_start + glyph_width as usize].copy_from_slice(source);
        }
        self.cursor_x = self.cursor_x.saturating_add(glyph_width);
        self.row_height = self.row_height.max(glyph_height);
        self.entries.insert(key, entry);
        let rect = AtlasRect {
            x: entry.x,
            y: entry.y,
            width: entry.width,
            height: entry.height,
        };
        self.dirty = Some(match self.dirty {
            Some(previous) => AtlasRect {
                x: previous.x.min(rect.x),
                y: previous.y.min(rect.y),
                width: (previous.x + previous.width).max(rect.x + rect.width)
                    - previous.x.min(rect.x),
                height: (previous.y + previous.height).max(rect.y + rect.height)
                    - previous.y.min(rect.y),
            },
            None => rect,
        });
        self.generation = self.generation.wrapping_add(1);
        Some(entry)
    }

    #[allow(dead_code)]
    pub(crate) fn entry(&self, key: &str) -> Option<AtlasEntry> {
        self.entries.get(key).copied()
    }

    /// Clear the atlas if an earlier insert ran out of space. Returns whether a
    /// reset happened. Entries handed out before the reset are invalidated, so
    /// call this only between frames.
    #[cfg(feature = "gpu")]
    pub(crate) fn reset_if_exhausted(&mut self) -> bool {
        if !self.exhausted {
            return false;
        }
        self.clear();
        true
    }

    pub(crate) fn clear(&mut self) {
        self.exhausted = false;
        match Arc::get_mut(&mut self.pixels) {
            Some(pixels) => pixels.fill(0),
            None => self.pixels = Arc::new(vec![0; (self.width * self.height) as usize]),
        }
        self.cursor_x = 0;
        self.cursor_y = 0;
        self.row_height = 0;
        self.entries.clear();
        self.dirty = Some(AtlasRect {
            x: 0,
            y: 0,
            width: self.width,
            height: self.height,
        });
        self.generation = self.generation.wrapping_add(1);
    }

    #[allow(dead_code)]
    pub(crate) fn snapshot(&self) -> TextAtlasSnapshot {
        TextAtlasSnapshot {
            width: self.width,
            height: self.height,
            generation: self.generation,
            dirty: self.dirty,
            pixels: Arc::clone(&self.pixels),
        }
    }

    /// Take a snapshot for an incremental consumer and clear the pending
    /// upload region. The atlas pixels and entries remain intact; only the
    /// change region is acknowledged by the consumer.
    pub(crate) fn take_snapshot(&mut self) -> TextAtlasSnapshot {
        let snapshot = self.snapshot();
        self.dirty = None;
        snapshot
    }

    #[allow(dead_code)]
    pub(crate) fn sample(&self, entry: AtlasEntry) -> Vec<u8> {
        let mut output = vec![0; (entry.width * entry.height) as usize];
        for row in 0..entry.height {
            let source_start = ((entry.y + row) * self.width + entry.x) as usize;
            let target_start = (row * entry.width) as usize;
            output[target_start..target_start + entry.width as usize]
                .copy_from_slice(&self.pixels[source_start..source_start + entry.width as usize]);
        }
        output
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packs_entries_and_preserves_pixels() {
        let mut atlas = TextAtlas::new(4, 4);
        let first = atlas.insert("a".into(), &[1, 2, 3, 4], 2, 2, 1).unwrap();
        let second = atlas.insert("b".into(), &[5, 6], 2, 1, 0).unwrap();
        assert_eq!(
            first,
            AtlasEntry {
                x: 0,
                y: 0,
                width: 2,
                height: 2,
                baseline: 1
            }
        );
        assert_eq!(second.x, 2);
        assert_eq!(atlas.sample(first), vec![1, 2, 3, 4]);
        assert_eq!(atlas.sample(second), vec![5, 6]);
        assert_eq!(atlas.entry("a"), Some(first));
    }

    #[test]
    fn rejects_invalid_or_overflowing_entries() {
        let mut atlas = TextAtlas::new(2, 2);
        assert!(atlas.insert("bad".into(), &[1], 2, 2, 0).is_none());
        assert!(atlas.insert("a".into(), &[1, 2, 3, 4], 2, 2, 0).is_some());
        assert!(atlas.insert("b".into(), &[1], 1, 1, 0).is_none());
    }

    #[test]
    fn snapshot_is_stable_and_clear_resets_storage() {
        let mut atlas = TextAtlas::new(4, 2);
        atlas.insert("text".into(), &[9, 8], 2, 1, 1).unwrap();
        let snapshot = atlas.snapshot();
        assert_eq!((snapshot.width, snapshot.height), (4, 2));
        assert_eq!(&snapshot.pixels[..2], &[9, 8]);

        atlas.clear();
        assert!(atlas.entry("text").is_none());
        assert!(atlas.snapshot().pixels.iter().all(|pixel| *pixel == 0));
        assert_eq!(&snapshot.pixels[..2], &[9, 8]);
    }

    #[test]
    fn capacity_reset_evicts_old_entries_and_marks_full_atlas_dirty() {
        let mut atlas = TextAtlas::with_max_entries(4, 2, 1);
        atlas.insert("old".into(), &[1], 1, 1, 0).unwrap();
        let before = atlas.snapshot().generation;
        atlas.insert("new".into(), &[2], 1, 1, 0).unwrap();
        let snapshot = atlas.snapshot();
        assert!(snapshot.generation > before);
        assert!(atlas.entry("old").is_none());
        assert!(atlas.entry("new").is_some());
        assert_eq!(
            snapshot.dirty,
            Some(AtlasRect {
                x: 0,
                y: 0,
                width: 4,
                height: 2
            })
        );
    }

    #[test]
    fn snapshots_share_pixels_until_the_next_insert() {
        let mut atlas = TextAtlas::new(4, 2);
        atlas.insert("a".into(), &[7], 1, 1, 0).unwrap();
        let first = atlas.take_snapshot();
        let second = atlas.take_snapshot();
        assert!(Arc::ptr_eq(&first.pixels, &second.pixels));

        atlas.insert("b".into(), &[5], 1, 1, 0).unwrap();
        let third = atlas.snapshot();
        assert_eq!(&first.pixels[..2], &[7, 0]);
        assert_eq!(&third.pixels[..2], &[7, 5]);
    }

    #[cfg(feature = "gpu")]
    #[test]
    fn grows_only_when_exhausted_and_up_to_the_maximum() {
        let mut atlas = TextAtlas::new(2, 2);
        atlas.set_max_dimension(4);
        assert!(!atlas.grow_if_exhausted());
        atlas.insert("a".into(), &[1, 2, 3, 4], 2, 2, 0).unwrap();
        assert!(atlas.insert("b".into(), &[1, 2, 3, 4], 2, 2, 0).is_none());

        assert!(atlas.grow_if_exhausted());
        assert!(atlas.entry("a").is_none());
        let snapshot = atlas.snapshot();
        assert_eq!((snapshot.width, snapshot.height), (4, 4));
        assert_eq!(snapshot.pixels.len(), 16);
        assert_eq!(
            snapshot.dirty,
            Some(AtlasRect {
                x: 0,
                y: 0,
                width: 4,
                height: 4
            })
        );
        for key in ["a", "b", "c", "d"] {
            assert!(atlas.insert(key.into(), &[9, 9, 9, 9], 2, 2, 0).is_some());
        }
        assert!(atlas.insert("e".into(), &[9, 9, 9, 9], 2, 2, 0).is_none());
        assert!(!atlas.grow_if_exhausted(), "already at the maximum");
    }

    #[test]
    fn take_snapshot_acknowledges_only_the_pending_dirty_region() {
        let mut atlas = TextAtlas::new(16, 4);
        atlas.insert("a".into(), &[1, 2], 2, 1, 0).unwrap();
        let first = atlas.take_snapshot();
        assert!(first.dirty.is_some());
        assert_eq!(atlas.snapshot().dirty, None);

        atlas.insert("b".into(), &[3, 4], 2, 1, 0).unwrap();
        let second = atlas.take_snapshot();
        assert_eq!(
            second.dirty,
            Some(AtlasRect {
                x: 2,
                y: 0,
                width: 2,
                height: 1
            })
        );
        assert_eq!(atlas.snapshot().dirty, None);
    }
}
