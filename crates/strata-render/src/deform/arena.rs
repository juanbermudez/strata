//! Persistent vertex storage for mesh LODs.

use std::{collections::BTreeMap, ops::Range};

use strata_asset::Vertex44B;
use wgpu as g;

use crate::{pipeline::VertexLayout, RenderTelemetry};

pub const DEFORM_ARENA_HIGH_SLOTS: u32 = 240_000;
pub const DEFORM_ARENA_SMOOTH_SLOTS: u32 = 120_000;
const VERTEX_BYTES: u64 = size_of::<Vertex44B>() as u64;

#[derive(Clone, Copy, Debug)]
pub enum DeformQuality {
    High,
    Smooth,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeformSlot {
    pub dst_vertex_base: u32,
    pub vertex_count: u32,
    pub pose_generation: u64,
    pub newly_allocated: bool,
}

pub fn should_dispatch(slot: DeformSlot, instance_pose_generation: u64) -> bool {
    slot.newly_allocated || slot.pose_generation != instance_pose_generation
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeformAllocation {
    Ready(DeformSlot),
    Full { resident: Option<DeformSlot> },
}

pub struct DeformArena {
    buffer: g::Buffer,
    capacity_slots: u32,
    arena_full_count: u32,
    slots: BTreeMap<(u64, u8), DeformSlot>,
    free: Vec<Range<u32>>,
}

impl DeformArena {
    pub fn new(device: &g::Device, quality: DeformQuality) -> Self {
        let capacity_slots = match quality {
            DeformQuality::High => DEFORM_ARENA_HIGH_SLOTS,
            DeformQuality::Smooth => DEFORM_ARENA_SMOOTH_SLOTS,
        };
        let buffer = device.create_buffer(&g::BufferDescriptor {
            label: Some("deform arena"),
            size: VERTEX_BYTES * u64::from(capacity_slots),
            usage: g::BufferUsages::STORAGE | g::BufferUsages::VERTEX | g::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        Self {
            buffer,
            capacity_slots,
            arena_full_count: 0,
            slots: BTreeMap::new(),
            free: std::iter::once(0..capacity_slots).collect(),
        }
    }

    pub fn buffer(&self) -> &g::Buffer {
        &self.buffer
    }

    pub fn capacity_slots(&self) -> u32 {
        self.capacity_slots
    }

    pub fn arena_full_count(&self) -> u32 {
        self.arena_full_count
    }

    pub fn record_telemetry(&self, telemetry: &mut RenderTelemetry) {
        telemetry.deform_arena_full = self.arena_full_count;
    }

    pub fn slot(&self, key: u64, lod: u8) -> Option<DeformSlot> {
        self.slots.get(&(key, lod)).copied()
    }

    /// Requests an LOD while preserving the caller's currently resident LOD on exhaustion.
    pub fn allocate(
        &mut self,
        key: u64,
        lod: u8,
        vertex_count: u32,
        resident_lod: Option<u8>,
    ) -> DeformAllocation {
        assert!(vertex_count > 0, "empty meshes need no deform slot");
        if let Some(slot) = self.slot(key, lod) {
            assert_eq!(slot.vertex_count, vertex_count);
            return DeformAllocation::Ready(slot);
        }

        let Some(index) = self
            .free
            .iter()
            .position(|range| range.end - range.start >= vertex_count)
        else {
            self.arena_full_count = self.arena_full_count.saturating_add(1);
            return DeformAllocation::Full {
                resident: resident_lod.and_then(|resident| self.slot(key, resident)),
            };
        };
        let range = &mut self.free[index];
        let slot = DeformSlot {
            dst_vertex_base: range.start,
            vertex_count,
            pose_generation: 0,
            newly_allocated: true,
        };
        range.start += vertex_count;
        if range.start == range.end {
            self.free.remove(index);
        }
        self.slots.insert((key, lod), slot);
        DeformAllocation::Ready(slot)
    }

    /// Releases a slot after its last use has been submitted.
    pub fn release(&mut self, key: u64, lod: u8) -> bool {
        let Some(slot) = self.slots.remove(&(key, lod)) else {
            return false;
        };
        let mut range = slot.dst_vertex_base..slot.dst_vertex_base + slot.vertex_count;
        let mut index = self.free.partition_point(|free| free.start < range.start);
        if index > 0 && self.free[index - 1].end == range.start {
            index -= 1;
            range.start = self.free.remove(index).start;
        }
        if index < self.free.len() && self.free[index].start == range.end {
            range.end = self.free.remove(index).end;
        }
        self.free.insert(index, range);
        true
    }

    /// Records a fill after the compute dispatch for this slot has been submitted.
    pub fn mark_dispatched(&mut self, key: u64, lod: u8, pose_generation: u64) {
        let slot = self
            .slots
            .get_mut(&(key, lod))
            .expect("missing deform slot");
        slot.pose_generation = pose_generation;
        slot.newly_allocated = false;
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DeformDrawOffsets {
    pub arena_byte_offset: u64,
    pub base_vertex: i32,
}

pub fn groom_draw_offsets(dst_vertex_base: u32) -> DeformDrawOffsets {
    DeformDrawOffsets {
        arena_byte_offset: VERTEX_BYTES * u64::from(dst_vertex_base),
        base_vertex: 0,
    }
}

pub fn deform_draw_offsets(
    layout: VertexLayout,
    dst_vertex_base: u32,
) -> Option<DeformDrawOffsets> {
    match layout {
        VertexLayout::Mesh44 => Some(DeformDrawOffsets {
            arena_byte_offset: 0,
            base_vertex: i32::try_from(dst_vertex_base).expect("deform base vertex exceeds i32"),
        }),
        VertexLayout::Mesh44PlusGroom16 => Some(groom_draw_offsets(dst_vertex_base)),
        VertexLayout::None => None,
    }
}
