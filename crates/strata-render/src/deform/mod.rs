//! Compute deformation pre-pass (`Pass 0`) and persistent `DeformArena`.

pub mod arena;
pub mod dispatch;

pub use arena::{
    deform_draw_offsets, groom_draw_offsets, should_dispatch, DeformAllocation, DeformArena,
    DeformDrawOffsets, DeformQuality, DeformSlot, DEFORM_ARENA_HIGH_SLOTS,
    DEFORM_ARENA_SMOOTH_SLOTS,
};
pub(crate) use dispatch::encode_pass0;
pub use dispatch::{DeformBatch, DeformBuffers, DeformPipeline, PreparedDeform};
