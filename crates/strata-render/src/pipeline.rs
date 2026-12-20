//! Explicit render pipeline descriptors replacing entry-point name inference.

use core::fmt;
use wgpu as g;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VertexLayout {
    None,
    Mesh44,
    Mesh44PlusGroom16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DepthMode {
    Off,
    Test {
        compare: g::CompareFunction,
        write: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverageMode {
    Opaque,
    AlphaToCoverage,
    CutoutCoreFringe,
    Blend,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorTargetDesc {
    pub format: g::TextureFormat,
    pub blend: Option<g::BlendState>,
    pub write_mask: g::ColorWrites,
}

pub struct PipelineDesc<'a> {
    pub label: &'a str,
    pub module: &'a g::ShaderModule,
    pub vertex_entry: &'a str,
    pub fragment_entry: Option<&'a str>,
    pub layout: &'a g::PipelineLayout,
    pub vertex_layout: VertexLayout,
    pub depth: DepthMode,
    pub depth_bias: g::DepthBiasState,
    pub coverage: CoverageMode,
    pub sample_count: u32,
    pub cull_mode: Option<g::Face>,
    pub color_targets: &'a [ColorTargetDesc],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PipelineError {
    InvalidCoverage(&'static str),
    VertexLayoutMismatch(&'static str),
    Unimplemented(&'static str),
}

impl fmt::Display for PipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCoverage(msg) => write!(f, "invalid coverage mode: {msg}"),
            Self::VertexLayoutMismatch(msg) => write!(f, "vertex layout mismatch: {msg}"),
            Self::Unimplemented(name) => write!(f, "unimplemented: {name}"),
        }
    }
}

impl core::error::Error for PipelineError {}

pub fn build_pipeline(
    _d: &g::Device,
    _desc: &PipelineDesc<'_>,
) -> Result<g::RenderPipeline, PipelineError> {
    Err(PipelineError::Unimplemented("build_pipeline"))
}
