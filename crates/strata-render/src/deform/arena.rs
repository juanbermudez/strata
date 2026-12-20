//! Persistent `V44` deformation arena stub.

pub const DEFORM_ARENA_HIGH_SLOTS: u32 = 240_000;
pub const DEFORM_ARENA_SMOOTH_SLOTS: u32 = 120_000;

#[derive(Default)]
pub struct DeformArena {
    pub capacity_slots: u32,
    pub arena_full_count: u32,
}
