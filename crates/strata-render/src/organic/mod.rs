//! Organic rendering submission, LOD crossfade, materials, LUTs, and pipelines.

pub mod draw;
pub mod lod;
pub mod luts;
pub mod material;
pub mod pipelines;
pub mod submission;

use wgpu as g;

pub use draw::{build_draw_rows, dither_should_discard_cpu, DrawVariant, OpaqueBody};
pub use lod::{reserve_lod_pair, LodDrawDecision, LodState};
pub use submission::{
    validate_submission, DeformInstance, DeformMeshHandle, MeshMeta, MeshMetaLookup, OrganicParams,
    SceneSubmission, SubmissionError, ViewKind, ViewRequest, ViewTime,
};

pub(crate) fn encode_prepass(_pass: &mut g::RenderPass<'_>, _active_count: usize) {}

pub(crate) fn encode_main(_pass: &mut g::RenderPass<'_>, _active_count: usize) {}
