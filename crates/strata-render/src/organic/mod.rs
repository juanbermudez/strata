//! Organic rendering submission, LOD crossfade, materials, LUTs, and pipelines.

pub mod draw;
pub mod lod;
pub mod luts;
pub mod material;
pub mod pipelines;
pub mod submission;

use wgpu as g;

pub use submission::{
    DeformInstance, DeformMeshHandle, OrganicParams, SceneSubmission, ViewKind, ViewRequest,
    ViewTime,
};

pub(crate) fn encode_prepass(_pass: &mut g::RenderPass<'_>, _active_count: usize) {}

pub(crate) fn encode_main(_pass: &mut g::RenderPass<'_>, _active_count: usize) {}
