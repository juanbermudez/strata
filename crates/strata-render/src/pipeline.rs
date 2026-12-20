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
}

impl fmt::Display for PipelineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidCoverage(msg) => write!(f, "invalid coverage mode: {msg}"),
            Self::VertexLayoutMismatch(msg) => write!(f, "vertex layout mismatch: {msg}"),
        }
    }
}

impl core::error::Error for PipelineError {}

pub use crate::graph::build_boot_pipelines;
#[cfg(not(target_arch = "wasm32"))]
pub use crate::graph::ledger::vertex_group3_textures;
pub use crate::graph::ledger::{
    binding_ledger, LayoutDesc, LayoutId, LedgerRow, StageBindings, LAYOUT_DESCS, PIPELINE_LAYOUTS,
};
pub use crate::shading::{
    legacy_pipeline_state_table, LegacyPipelineState, LegacyPipelineStateRow,
};

const MESH44: g::VertexBufferLayout<'_> = g::VertexBufferLayout {
    array_stride: 44,
    step_mode: g::VertexStepMode::Vertex,
    attributes: &g::vertex_attr_array![0 => Float32x3, 1 => Float32x3, 2 => Snorm16x4, 3 => Float32x2, 4 => Unorm8x4],
};
const GROOM16: g::VertexBufferLayout<'_> = g::VertexBufferLayout {
    array_stride: 16,
    step_mode: g::VertexStepMode::Vertex,
    attributes: &g::vertex_attr_array![5 => Float32x2, 6 => Snorm16x2, 7 => Unorm8x4],
};

/// Builds a render pipeline using explicit state. On native targets, use
/// [`crate::shading::create_module`] to register WGSL for vertex layout checks.
pub fn build_pipeline(
    d: &g::Device,
    desc: &PipelineDesc<'_>,
) -> Result<g::RenderPipeline, PipelineError> {
    match desc.coverage {
        CoverageMode::AlphaToCoverage if desc.sample_count != 4 => {
            return Err(PipelineError::InvalidCoverage(
                "alpha to coverage requires 4 samples",
            ));
        }
        CoverageMode::CutoutCoreFringe if desc.sample_count != 1 => {
            return Err(PipelineError::InvalidCoverage(
                "cutout core/fringe requires 1 sample",
            ));
        }
        _ => {}
    }
    #[cfg(not(target_arch = "wasm32"))]
    reflection::validate(desc)?;

    Ok(create_pipeline(d, desc))
}

pub(crate) fn create_pipeline(d: &g::Device, desc: &PipelineDesc<'_>) -> g::RenderPipeline {
    let buffers: &[_] = match desc.vertex_layout {
        VertexLayout::None => &[],
        VertexLayout::Mesh44 => &[MESH44],
        VertexLayout::Mesh44PlusGroom16 => &[MESH44, GROOM16],
    };
    let targets: Vec<_> = desc
        .color_targets
        .iter()
        .map(|target| {
            Some(g::ColorTargetState {
                format: target.format,
                blend: target.blend,
                write_mask: target.write_mask,
            })
        })
        .collect();
    d.create_render_pipeline(&g::RenderPipelineDescriptor {
        label: Some(desc.label),
        layout: Some(desc.layout),
        vertex: g::VertexState {
            module: desc.module,
            entry_point: Some(desc.vertex_entry),
            compilation_options: Default::default(),
            buffers,
        },
        fragment: desc.fragment_entry.map(|fs| g::FragmentState {
            module: desc.module,
            entry_point: Some(fs),
            compilation_options: Default::default(),
            targets: &targets,
        }),
        primitive: g::PrimitiveState {
            cull_mode: desc.cull_mode,
            ..Default::default()
        },
        depth_stencil: match desc.depth {
            DepthMode::Off => None,
            DepthMode::Test { compare, write } => Some(g::DepthStencilState {
                format: crate::shading::DEPTH,
                depth_write_enabled: write,
                depth_compare: compare,
                stencil: Default::default(),
                bias: desc.depth_bias,
            }),
        },
        multisample: g::MultisampleState {
            count: desc.sample_count,
            alpha_to_coverage_enabled: desc.coverage == CoverageMode::AlphaToCoverage,
            ..Default::default()
        },
        multiview: None,
        cache: None,
    })
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) mod reflection {
    use super::*;
    use std::{
        collections::HashMap,
        sync::{LazyLock, Mutex},
    };
    use wgpu::naga::{self, Binding, ShaderStage, TypeInner};

    type EntryLocations = Vec<(String, u64)>;

    static MODULES: LazyLock<Mutex<HashMap<g::ShaderModule, EntryLocations>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    fn location_bit(binding: Option<&Binding>) -> u64 {
        match binding {
            Some(Binding::Location { location, .. }) => 1 << (*location).min(63),
            _ => 0,
        }
    }

    pub(crate) fn register_wgsl_source(shader: &g::ShaderModule, src: &str) {
        if let Ok(module) = naga::front::wgsl::parse_str(src) {
            let entries = module
                .entry_points
                .into_iter()
                .filter(|entry| entry.stage == ShaderStage::Vertex)
                .map(|entry| {
                    let locations = entry.function.arguments.iter().fold(0, |bits, arg| {
                        let input = match &module.types[arg.ty].inner {
                            TypeInner::Struct { members, .. } => {
                                members.iter().fold(0, |bits, member| {
                                    bits | location_bit(member.binding.as_ref())
                                })
                            }
                            _ => location_bit(arg.binding.as_ref()),
                        };
                        bits | input
                    });
                    (entry.name, locations)
                })
                .collect();
            MODULES.lock().unwrap().insert(shader.clone(), entries);
        }
    }

    pub(crate) fn unregister(shader: &g::ShaderModule) {
        MODULES.lock().unwrap().remove(shader);
    }

    pub(super) fn validate(desc: &PipelineDesc<'_>) -> Result<(), PipelineError> {
        if desc.vertex_layout == VertexLayout::Mesh44 {
            return Ok(());
        }
        let modules = MODULES.lock().unwrap();
        let locations = modules
            .get(desc.module)
            .and_then(|entries| entries.iter().find(|(name, _)| name == desc.vertex_entry))
            .map(|&(_, locations)| locations)
            .ok_or(PipelineError::VertexLayoutMismatch(
                "vertex entry point must be registered with shading::create_module",
            ))?;
        match desc.vertex_layout {
            VertexLayout::None if locations != 0 => Err(PipelineError::VertexLayoutMismatch(
                "vertex entry point declares location inputs",
            )),
            VertexLayout::Mesh44PlusGroom16 if locations & 0b1110_0000 != 0b1110_0000 => {
                Err(PipelineError::VertexLayoutMismatch(
                    "groom vertex entry point must declare locations 5, 6 and 7",
                ))
            }
            _ => Ok(()),
        }
    }
}
