//! Native-resolution `UiScene` compiler and Pass 7 encoder (`[SPEC-ORG-40]`).

pub mod compiler;

pub use compiler::{UiCompiler, UiScenePlan};

use wgpu as gpu;

pub(crate) fn encode_ui_scene(_pass: &mut gpu::RenderPass<'_>, _plan: &UiScenePlan) {}
