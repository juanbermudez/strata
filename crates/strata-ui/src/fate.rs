use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::UiNodeId;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UiFate {
    pub node: u32,
    pub layer: i32,
}

impl UiFate {
    pub const fn new(node: UiNodeId, layer: i32) -> Self {
        Self {
            node: node.0,
            layer,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum UiFateKind {
    #[default]
    ActionActivated,
    FocusRejectedDisabled,
    ModalDismissed,
    MenuCanceled,
    ToastExpired,
    TrapBlockedLowerLayer,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UiFateEntry {
    pub fate: UiFate,
    pub kind: UiFateKind,
}

impl UiFateEntry {
    pub const fn new(node: UiNodeId, layer: i32, kind: UiFateKind) -> Self {
        Self {
            fate: UiFate::new(node, layer),
            kind,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UiFateLog {
    entries: Vec<UiFateEntry>,
    capacity: usize,
    dropped: u64,
}

impl Default for UiFateLog {
    fn default() -> Self {
        Self::with_capacity(256)
    }
}

impl UiFateLog {
    pub fn with_capacity(capacity: usize) -> Self {
        Self {
            entries: Vec::new(),
            capacity: capacity.max(1),
            dropped: 0,
        }
    }

    pub fn push(&mut self, node: UiNodeId, layer: i32, kind: UiFateKind) {
        self.push_entry(UiFateEntry::new(node, layer, kind));
    }

    pub fn push_fate(&mut self, fate: UiFate, kind: UiFateKind) {
        self.push_entry(UiFateEntry { fate, kind });
    }

    pub fn push_entry(&mut self, entry: UiFateEntry) {
        if self.entries.len() >= self.capacity {
            self.entries.remove(0);
            self.dropped = self.dropped.saturating_add(1);
        }
        self.entries.push(entry);
    }

    pub fn entries(&self) -> &[UiFateEntry] {
        &self.entries
    }

    pub fn fates(&self) -> Vec<UiFate> {
        self.entries.iter().map(|entry| entry.fate).collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn dropped_count(&self) -> u64 {
        self.dropped
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn drain_all(&mut self) -> Vec<UiFateEntry> {
        core::mem::take(&mut self.entries)
    }
}

pub fn emit_fate(fates: Option<&mut UiFateLog>, node: UiNodeId, layer: i32, kind: UiFateKind) {
    if let Some(log) = fates {
        log.push(node, layer, kind);
    }
}
