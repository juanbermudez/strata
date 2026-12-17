//! 64-row copy-on-write paged column storage with cached page digests.
//!
//! A column is a vector of optional `Arc` pages addressed by `entity index / 64`.
//! Cloning a column clones page pointers only, so a world snapshot costs
//! `O(pages)` reference-count bumps. The first write to a page in a tick keeps
//! the old page in an undo list and copies the page once (`Arc::make_mut`).
//! [`PagedColumn::commit`] then either restores the old pointer (content equal)
//! or refreshes the cached page digest, so `state_hash` folds cached digests.

use alloc::{
    format,
    string::{String, ToString},
    sync::Arc,
    vec::Vec,
};
use core::fmt::Debug;
use strata_core::{DetHasher, Quat, Vec3};

use crate::EntityId;

pub const PAGE_ROWS: usize = 64;

/// One field that differs between two rows of the same component.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldDelta {
    pub field: String,
    pub left: String,
    pub right: String,
}

/// Plain component data stored in a [`PagedColumn`].
pub trait Component: Clone + PartialEq + Default + Debug + Send + Sync + 'static {
    /// Stable lower-snake name used by diffs, queries and docs.
    const NAME: &'static str;
    /// Authored components appear in a scene document. Runtime ones never do.
    const AUTHORED: bool;
    /// Folds every field in declaration order.
    fn hash_into(&self, h: &mut DetHasher);
    /// Appends one entry per differing field.
    fn diff_fields(&self, other: &Self, out: &mut Vec<FieldDelta>);
    /// Name of the first non-finite float field, if any.
    fn first_nonfinite(&self) -> Option<&'static str>;
}

/// Hash, compare and finiteness helpers for component fields.
pub trait FieldValue: PartialEq + Debug {
    fn hash_field(&self, h: &mut DetHasher);
    fn all_finite(&self) -> bool {
        true
    }
}

macro_rules! int_field {
    ($($t:ty),*) => {$(
        impl FieldValue for $t {
            fn hash_field(&self, h: &mut DetHasher) { h.write_u64(*self as u64); }
        }
    )*};
}
int_field!(u8, u16, u32, u64, i32, i64);

impl FieldValue for bool {
    fn hash_field(&self, h: &mut DetHasher) {
        h.write_u64(*self as u64);
    }
}
impl FieldValue for f32 {
    fn hash_field(&self, h: &mut DetHasher) {
        h.write_f32(*self);
    }
    fn all_finite(&self) -> bool {
        self.is_finite()
    }
}
impl FieldValue for Vec3 {
    fn hash_field(&self, h: &mut DetHasher) {
        h.write_f32(self.x);
        h.write_f32(self.y);
        h.write_f32(self.z);
    }
    fn all_finite(&self) -> bool {
        self.is_finite()
    }
}
impl FieldValue for Quat {
    fn hash_field(&self, h: &mut DetHasher) {
        h.write_f32(self.x);
        h.write_f32(self.y);
        h.write_f32(self.z);
        h.write_f32(self.w);
    }
    fn all_finite(&self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite() && self.w.is_finite()
    }
}
impl FieldValue for String {
    fn hash_field(&self, h: &mut DetHasher) {
        hash_str(h, self);
    }
}
impl FieldValue for EntityId {
    fn hash_field(&self, h: &mut DetHasher) {
        h.write_u64(self.to_bits());
    }
}
impl<T: FieldValue> FieldValue for Option<T> {
    fn hash_field(&self, h: &mut DetHasher) {
        match self {
            None => h.write_u64(0),
            Some(v) => {
                h.write_u64(1);
                v.hash_field(h);
            }
        }
    }
    fn all_finite(&self) -> bool {
        self.as_ref().is_none_or(FieldValue::all_finite)
    }
}
impl<T: FieldValue> FieldValue for Vec<T> {
    fn hash_field(&self, h: &mut DetHasher) {
        h.write_u64(self.len() as u64);
        for v in self {
            v.hash_field(h);
        }
    }
    fn all_finite(&self) -> bool {
        self.iter().all(FieldValue::all_finite)
    }
}
impl<T: FieldValue, const N: usize> FieldValue for [T; N] {
    fn hash_field(&self, h: &mut DetHasher) {
        for v in self {
            v.hash_field(h);
        }
    }
    fn all_finite(&self) -> bool {
        self.iter().all(FieldValue::all_finite)
    }
}

/// Folds a string as its length followed by 8-byte little-endian chunks.
pub fn hash_str(h: &mut DetHasher, s: &str) {
    let bytes = s.as_bytes();
    h.write_u64(bytes.len() as u64);
    for chunk in bytes.chunks(8) {
        let mut word = [0u8; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        h.write_u64(u64::from_le_bytes(word));
    }
}

/// Stable 64-bit digest of a string.
pub fn str_digest(s: &str) -> u64 {
    let mut h = DetHasher::new();
    hash_str(&mut h, s);
    h.finish()
}

/// Implements [`Component`] for a struct whose fields all implement [`FieldValue`].
#[macro_export]
macro_rules! plain_component {
    ($ty:ty, $name:literal, authored = $authored:literal, [$($field:ident),* $(,)?]) => {
        impl $crate::Component for $ty {
            const NAME: &'static str = $name;
            const AUTHORED: bool = $authored;
            fn hash_into(&self, h: &mut ::strata_core::DetHasher) {
                $( $crate::FieldValue::hash_field(&self.$field, h); )*
            }
            fn diff_fields(&self, other: &Self, out: &mut ::alloc::vec::Vec<$crate::FieldDelta>) {
                $(
                    if self.$field != other.$field {
                        out.push($crate::FieldDelta {
                            field: ::alloc::string::String::from(stringify!($field)),
                            left: ::alloc::format!("{:?}", self.$field),
                            right: ::alloc::format!("{:?}", other.$field),
                        });
                    }
                )*
            }
            fn first_nonfinite(&self) -> Option<&'static str> {
                $( if !$crate::FieldValue::all_finite(&self.$field) { return Some(stringify!($field)); } )*
                None
            }
        }
    };
}

#[derive(Clone, Debug, PartialEq)]
pub struct Page<T> {
    occupied: u64,
    digest: u64,
    rows: [Option<T>; PAGE_ROWS],
}

impl<T: Component> Page<T> {
    fn empty() -> Self {
        Self {
            occupied: 0,
            digest: 0,
            rows: core::array::from_fn(|_| None),
        }
    }

    fn compute_digest(&self) -> u64 {
        let mut h = DetHasher::new();
        let mut bits = self.occupied;
        while bits != 0 {
            let row = bits.trailing_zeros() as usize;
            bits &= bits - 1;
            h.write_u64(row as u64);
            if let Some(value) = &self.rows[row] {
                value.hash_into(&mut h);
            }
        }
        h.finish()
    }

    fn same_rows(&self, other: &Self) -> bool {
        self.occupied == other.occupied && self.rows == other.rows
    }

    pub fn occupied(&self) -> u64 {
        self.occupied
    }

    /// Row `r` of the page (`r < PAGE_ROWS`).
    pub fn row(&self, r: usize) -> Option<&T> {
        self.rows.get(r).and_then(Option::as_ref)
    }

    pub fn digest(&self) -> u64 {
        self.digest
    }
}

/// Dense index-addressed column of one component type.
#[derive(Clone, Debug)]
pub struct PagedColumn<T> {
    pages: Vec<Option<Arc<Page<T>>>>,
    /// Pre-write page pointers for pages touched since the last commit.
    undo: Vec<(u32, Option<Arc<Page<T>>>)>,
    dirty: Vec<u64>,
    live: u32,
}

impl<T> Default for PagedColumn<T> {
    fn default() -> Self {
        Self {
            pages: Vec::new(),
            undo: Vec::new(),
            dirty: Vec::new(),
            live: 0,
        }
    }
}

/// Result of a column commit.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct CommitStats {
    /// Pages whose content changed and whose digest was refreshed.
    pub changed_pages: u32,
    /// Pages written but restored to their old pointer because nothing changed.
    pub restored_pages: u32,
}

impl<T: Component> PagedColumn<T> {
    pub fn new() -> Self {
        Self::default()
    }

    fn split(index: u32) -> (usize, usize) {
        ((index as usize) / PAGE_ROWS, (index as usize) % PAGE_ROWS)
    }

    pub fn get(&self, index: u32) -> Option<&T> {
        let (p, r) = Self::split(index);
        self.pages.get(p)?.as_ref()?.rows[r].as_ref()
    }

    pub fn contains(&self, index: u32) -> bool {
        self.get(index).is_some()
    }

    /// Live row count.
    pub fn len(&self) -> u32 {
        self.live
    }

    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Occupied mask of one page (0 for an unallocated page).
    pub fn page_mask(&self, page: usize) -> u64 {
        self.page(page).map_or(0, |p| p.occupied)
    }

    pub fn page(&self, page: usize) -> Option<&Arc<Page<T>>> {
        self.pages.get(page).and_then(Option::as_ref)
    }

    /// Rows in ascending entity index.
    pub fn iter(&self) -> impl Iterator<Item = (u32, &T)> + '_ {
        self.pages.iter().enumerate().flat_map(|(pi, page)| {
            page.iter().flat_map(move |page| {
                page.rows.iter().enumerate().filter_map(move |(ri, row)| {
                    row.as_ref().map(|v| ((pi * PAGE_ROWS + ri) as u32, v))
                })
            })
        })
    }

    /// True when no page awaits a commit.
    pub fn is_clean(&self) -> bool {
        self.undo.is_empty()
    }

    fn touch(&mut self, page: usize) -> &mut Page<T> {
        if self.pages.len() <= page {
            self.pages.resize(page + 1, None);
        }
        let word = page / 64;
        if self.dirty.len() <= word {
            self.dirty.resize(word + 1, 0);
        }
        let bit = 1u64 << (page % 64);
        if self.dirty[word] & bit == 0 {
            self.dirty[word] |= bit;
            self.undo.push((page as u32, self.pages[page].clone()));
        }
        let slot = &mut self.pages[page];
        Arc::make_mut(slot.get_or_insert_with(|| Arc::new(Page::empty())))
    }

    pub(crate) fn insert(&mut self, index: u32, value: T) -> Option<T> {
        let (p, r) = Self::split(index);
        let page = self.touch(p);
        let old = page.rows[r].replace(value);
        page.occupied |= 1u64 << r;
        if old.is_none() {
            self.live += 1;
        }
        old
    }

    pub(crate) fn get_mut(&mut self, index: u32) -> Option<&mut T> {
        if !self.contains(index) {
            return None;
        }
        let (p, r) = Self::split(index);
        self.touch(p).rows[r].as_mut()
    }

    pub(crate) fn remove(&mut self, index: u32) -> Option<T> {
        if !self.contains(index) {
            return None;
        }
        let (p, r) = Self::split(index);
        let page = self.touch(p);
        page.occupied &= !(1u64 << r);
        let old = page.rows[r].take();
        self.live -= 1;
        old
    }

    /// Refreshes digests of written pages, restores pointer equality for pages
    /// that ended the tick unchanged, and frees empty pages.
    pub(crate) fn commit(&mut self) -> CommitStats {
        let mut stats = CommitStats::default();
        for (page, old) in core::mem::take(&mut self.undo) {
            let p = page as usize;
            let unchanged = match (&self.pages[p], &old) {
                (Some(new), Some(old)) => new.same_rows(old),
                (Some(new), None) => new.occupied == 0,
                (None, None) => true,
                (None, Some(old)) => old.occupied == 0,
            };
            if unchanged {
                self.pages[p] = old;
                stats.restored_pages += 1;
                continue;
            }
            stats.changed_pages += 1;
            let empty = self.pages[p].as_ref().is_none_or(|pg| pg.occupied == 0);
            if empty {
                self.pages[p] = None;
            } else if let Some(arc) = self.pages[p].as_mut() {
                let pg = Arc::make_mut(arc);
                pg.digest = pg.compute_digest();
            }
        }
        self.dirty.iter_mut().for_each(|w| *w = 0);
        while matches!(self.pages.last(), Some(None)) {
            self.pages.pop();
        }
        stats
    }

    /// Folds `(page, occupied, digest)` for each non-empty page.
    pub fn fold_hash(&self, h: &mut DetHasher) {
        debug_assert!(self.is_clean(), "fold_hash on an uncommitted column");
        h.write_u64(self.live as u64);
        for (i, page) in self.pages.iter().enumerate() {
            if let Some(page) = page {
                if page.occupied != 0 {
                    h.write_u64(i as u64);
                    h.write_u64(page.occupied);
                    h.write_u64(page.digest);
                }
            }
        }
    }

    /// First `(index, field)` holding a non-finite float.
    pub fn first_nonfinite(&self) -> Option<(u32, &'static str)> {
        self.iter()
            .find_map(|(i, v)| v.first_nonfinite().map(|f| (i, f)))
    }

    /// Number of pages pointer-shared with `other`.
    pub fn shared_pages(&self, other: &Self) -> usize {
        self.pages
            .iter()
            .zip(&other.pages)
            .filter(|(a, b)| matches!((a, b), (Some(a), Some(b)) if Arc::ptr_eq(a, b)))
            .count()
    }

    /// Visits every row that differs between two columns in ascending index.
    /// Pointer-equal pages and pages with equal digests are skipped.
    pub fn diff(&self, other: &Self, mut visit: impl FnMut(u32, Option<&T>, Option<&T>)) {
        let n = self.pages.len().max(other.pages.len());
        for p in 0..n {
            let a = self.page(p);
            let b = other.page(p);
            match (a, b) {
                (None, None) => continue,
                (Some(a), Some(b)) if Arc::ptr_eq(a, b) => continue,
                (Some(a), Some(b)) if a.occupied == b.occupied && a.digest == b.digest => continue,
                _ => {}
            }
            for r in 0..PAGE_ROWS {
                let ra = a.and_then(|pg| pg.rows[r].as_ref());
                let rb = b.and_then(|pg| pg.rows[r].as_ref());
                if ra != rb {
                    visit((p * PAGE_ROWS + r) as u32, ra, rb);
                }
            }
        }
    }
}

/// Exact location of one divergence between two worlds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldDivergence {
    /// `None` for world-level header fields.
    pub entity: Option<EntityId>,
    /// Stable key of the entity in either world, if known.
    pub key: Option<String>,
    pub component: &'static str,
    /// Field name, or `"<present>"` when the row exists on one side only.
    pub field: String,
    pub left: String,
    pub right: String,
}

impl FieldDivergence {
    pub(crate) fn rows<T: Component>(
        entity: Option<EntityId>,
        key: Option<String>,
        left: Option<&T>,
        right: Option<&T>,
        out: &mut Vec<FieldDivergence>,
    ) {
        match (left, right) {
            (Some(l), Some(r)) => {
                let mut deltas = Vec::new();
                l.diff_fields(r, &mut deltas);
                for d in deltas {
                    out.push(FieldDivergence {
                        entity,
                        key: key.clone(),
                        component: T::NAME,
                        field: d.field,
                        left: d.left,
                        right: d.right,
                    });
                }
            }
            (l, r) => out.push(FieldDivergence {
                entity,
                key,
                component: T::NAME,
                field: "<present>".to_string(),
                left: format!("{}", l.is_some()),
                right: format!("{}", r.is_some()),
            }),
        }
    }
}
