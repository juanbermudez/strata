//! Native-resolution UI compiler and Pass 7 encoder.

pub mod compiler;
mod gpu;

pub use compiler::{
    CanvasRow, DrawRun, UiCompiler, UiPrimitive, UiScenePlan, UiSdfInstance, UiView,
};
pub(crate) use gpu::encode_ui_scene;
pub use gpu::{heatmap_texture, UiScenePipeline, UiTextures};
