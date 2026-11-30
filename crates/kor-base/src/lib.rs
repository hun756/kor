#![forbid(unsafe_code)]
#![cfg_attr(test, allow(clippy::unwrap_used))]

//! Data-oriented primitives shared by every KOR compiler layer.
//!
//! The types in this crate deliberately avoid pointer chasing: arena elements
//! live in contiguous vectors and references between them are 32-bit indices.

use std::borrow::Borrow;
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::num::NonZeroU32;
use std::ops::{Index, IndexMut};
use std::sync::Arc;

use parking_lot::RwLock;
use rustc_hash::FxHashMap;
use serde::Serialize;

/// A 4-byte, type-safe arena index.
///
/// The one-based `NonZeroU32` representation makes `Option<Idx<T>>` niche-compatible,
/// so it also occupies exactly 4 bytes.
#[repr(transparent)]
pub struct Idx<T> {
    raw: NonZeroU32,
    _marker: PhantomData<fn() -> T>,
}

impl<T> Idx<T> {
    #[inline]
    pub fn from_usize(index: usize) -> Option<Self> {
        let one_based = u32::try_from(index.checked_add(1)?).ok()?;
        Some(Self {
            raw: NonZeroU32::new(one_based)?,
            _marker: PhantomData,
        })
    }

    #[inline]
    pub const fn into_usize(self) -> usize {
        (self.raw.get() - 1) as usize
    }

    #[inline]
    pub const fn raw_u32(self) -> u32 {
        self.raw.get() - 1
    }
}

impl<T> Copy for Idx<T> {}

impl<T> Clone for Idx<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> PartialEq for Idx<T> {
    fn eq(&self, other: &Self) -> bool {
        self.raw == other.raw
    }
}

impl<T> Eq for Idx<T> {}

impl<T> PartialOrd for Idx<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl<T> Ord for Idx<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.raw.cmp(&other.raw)
    }
}

impl<T> Hash for Idx<T> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.raw.hash(state);
    }
}

impl<T> fmt::Debug for Idx<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Idx({})", self.raw_u32())
    }
}

/// A contiguous, cache-friendly arena of `T` values addressed by [`Idx<T>`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Arena<T> {
    items: Vec<T>,
}

impl<T> Arena<T> {
    pub const fn new() -> Self {
        Self { items: Vec::new() }
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            items: Vec::with_capacity(capacity),
        }
    }

    #[inline]
    pub fn alloc(&mut self, value: T) -> Idx<T> {
        let index = Idx::from_usize(self.items.len())
            .unwrap_or_else(|| panic!("arena capacity exceeded u32::MAX - 1"));
        self.items.push(value);
        index
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    #[inline]
    pub fn get(&self, index: Idx<T>) -> Option<&T> {
        self.items.get(index.into_usize())
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = (Idx<T>, &T)> {
        self.items
            .iter()
            .enumerate()
            .filter_map(|(index, value)| Some((Idx::from_usize(index)?, value)))
    }
}

impl<T> Index<Idx<T>> for Arena<T> {
    type Output = T;

    #[inline]
    fn index(&self, index: Idx<T>) -> &Self::Output {
        &self.items[index.into_usize()]
    }
}

impl<T> IndexMut<Idx<T>> for Arena<T> {
    #[inline]
    fn index_mut(&mut self, index: Idx<T>) -> &mut Self::Output {
        &mut self.items[index.into_usize()]
    }
}

/// Stable identifier for a source file within a compilation session.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct FileId(pub u32);

/// A half-open byte range in a source file.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct TextSpan {
    pub start: u32,
    pub end: u32,
}

impl TextSpan {
    #[inline]
    pub const fn new(start: u32, end: u32) -> Self {
        Self { start, end }
    }

    #[inline]
    pub const fn len(self) -> u32 {
        self.end.saturating_sub(self.start)
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.start >= self.end
    }

    #[inline]
    pub const fn cover(self, other: Self) -> Self {
        Self {
            start: if self.start < other.start {
                self.start
            } else {
                other.start
            },
            end: if self.end > other.end {
                self.end
            } else {
                other.end
            },
        }
    }
}

/// A byte span paired with its source file.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct FileSpan {
    pub file: FileId,
    pub span: TextSpan,
}

/// Sparse line-start table used to render byte offsets as line/column pairs.
#[derive(Debug, Clone, Default)]
pub struct LineIndex {
    line_starts: Vec<u32>,
}

impl LineIndex {
    pub fn new(text: &str) -> Self {
        let mut line_starts = vec![0];
        let bytes = text.as_bytes();
        let mut offset = 0;
        while offset < bytes.len() {
            match bytes[offset] {
                b'\r' if offset + 1 < bytes.len() && bytes[offset + 1] == b'\n' => {
                    line_starts.push(u32::try_from(offset + 2).unwrap_or(u32::MAX));
                    offset += 2;
                }
                b'\n' | b'\r' => {
                    line_starts.push(u32::try_from(offset + 1).unwrap_or(u32::MAX));
                    offset += 1;
                }
                _ => offset += 1,
            }
        }
        Self { line_starts }
    }

    /// Returns a zero-based line and a zero-based byte column.
    pub fn line_col(&self, offset: u32) -> (u32, u32) {
        let next_line = self.line_starts.partition_point(|start| *start <= offset);
        let line = next_line.saturating_sub(1);
        let line_start = self.line_starts[line];
        (line as u32, offset.saturating_sub(line_start))
    }
}

/// A 4-byte interned symbol identifier.
#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SymId(NonZeroU32);

#[derive(Debug, PartialEq, Eq, Hash)]
struct InternedKey(Arc<str>);

impl Borrow<str> for InternedKey {
    fn borrow(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Default)]
struct InternerInner {
    map: FxHashMap<InternedKey, SymId>,
    symbols: Vec<Arc<str>>,
}

/// A thread-safe string interner shared by queries and tooling.
#[derive(Debug, Default)]
pub struct Interner {
    inner: RwLock<InternerInner>,
}

impl Interner {
    pub fn intern(&self, text: &str) -> SymId {
        {
            let guard = self.inner.read();
            if let Some(id) = guard.map.get(text).copied() {
                return id;
            }
        }

        let mut guard = self.inner.write();
        if let Some(id) = guard.map.get(text).copied() {
            return id;
        }

        let raw = u32::try_from(guard.symbols.len() + 1)
            .ok()
            .and_then(NonZeroU32::new)
            .unwrap_or_else(|| panic!("interner exhausted u32 symbol ids"));
        let owned: Arc<str> = Arc::from(text);
        let id = SymId(raw);
        guard.symbols.push(Arc::clone(&owned));
        guard.map.insert(InternedKey(owned), id);
        id
    }

    pub fn resolve<R>(&self, id: SymId, f: impl FnOnce(&str) -> R) -> R {
        let guard = self.inner.read();
        let index = usize::try_from(id.0.get() - 1).unwrap_or(usize::MAX);
        f(&guard.symbols[index])
    }
}

/// Canonical 32-byte BLAKE3 content digest.
#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContentHash([u8; 32]);

impl ContentHash {
    pub fn of_bytes(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "blake3:")?;
        for byte in &self.0[..6] {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in &self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idx_is_niche_compatible() {
        assert_eq!(std::mem::size_of::<Option<Idx<u64>>>(), 4);
    }

    #[test]
    fn idx_does_not_require_copy_element_types() {
        fn assert_copy<T: Copy>() {}
        assert_copy::<Idx<String>>();
    }

    #[test]
    fn arena_round_trips() {
        let mut arena = Arena::default();
        let first = arena.alloc(10u32);
        let second = arena.alloc(20u32);
        assert_eq!(arena[first], 10);
        assert_eq!(arena.get(first), Some(&10));
        arena[second] = 21;
        assert_eq!(
            arena.iter().map(|(_, value)| *value).collect::<Vec<_>>(),
            vec![10, 21]
        );
        assert_eq!(first.raw_u32(), 0);
        assert_eq!(second.into_usize(), 1);
    }

    #[test]
    fn interner_is_stable_under_concurrency() {
        let interner = Interner::default();
        let ids = std::thread::scope(|scope| {
            let handles = (0..8)
                .map(|_| scope.spawn(|| interner.intern("symbol")))
                .collect::<Vec<_>>();
            handles
                .into_iter()
                .map(|handle| handle.join().unwrap())
                .collect::<Vec<_>>()
        });
        assert!(ids.iter().all(|id| *id == ids[0]));
        interner.resolve(ids[0], |text| assert_eq!(text, "symbol"));
    }

    #[test]
    fn line_index_handles_crlf_and_utf8() {
        let index = LineIndex::new("a\r\nλ\n");
        assert_eq!(index.line_col(0), (0, 0));
        assert_eq!(index.line_col(3), (1, 0));
        assert_eq!(index.line_col(5), (1, 2));
        assert_eq!(index.line_col(6), (2, 0));
    }

    #[test]
    fn content_hash_is_deterministic() {
        let first = ContentHash::of_bytes(b"kor");
        let second = ContentHash::of_bytes(b"kor");
        assert_eq!(first, second);
        assert_eq!(first.as_bytes().len(), 32);
        assert_eq!(first.to_string().len(), 64);
    }
}
