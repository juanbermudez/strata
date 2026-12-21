//! Explicit organic pipelines. The caller supplies the shared frame and world layouts.

use crate::{
    graph::ledger::layout_desc,
    pipeline::{
        build_pipeline, ColorTargetDesc, CoverageMode, DepthMode, LayoutId, PipelineDesc,
        PipelineError, VertexLayout, PIPELINE_LAYOUTS,
    },
    shading::{create_module, AUX, FRAME, HDR},
};
use std::collections::BTreeMap;
use wgpu as g;

pub struct OrganicLayouts {
    pub frame: g::BindGroupLayout,
    pub material: g::BindGroupLayout,
    pub shell: g::BindGroupLayout,
    pub scene: g::BindGroupLayout,
    pub world: g::BindGroupLayout,
}

impl OrganicLayouts {
    pub fn new(d: &g::Device) -> Self {
        Self::with_shared(
            d,
            layout_desc(LayoutId::FrameMesh).build(d),
            layout_desc(LayoutId::World).build(d),
        )
    }

    pub fn with_shared(
        d: &g::Device,
        frame: g::BindGroupLayout,
        world: g::BindGroupLayout,
    ) -> Self {
        Self {
            frame,
            material: layout_desc(LayoutId::MaterialOrganic).build(d),
            shell: layout_desc(LayoutId::MaterialOrganicShell).build(d),
            scene: layout_desc(LayoutId::SceneOrganic).build(d),
            world,
        }
    }
}

pub fn shading_source() -> String {
    let world = include_str!("../wgsl/world_base.wgsl")
        .replace("@group(1) @binding(8) var lut: texture_2d<f32>;", "");
    [
        FRAME,
        &world,
        include_str!("../wgsl/organic_shading.wgsl"),
        include_str!("../wgsl/organic_eye.wgsl"),
    ]
    .join("\n")
}

pub fn coverage_for(name: &str, samples: u32) -> Result<CoverageMode, PipelineError> {
    use CoverageMode::*;
    let mode = match name.trim_end_matches("_dither") {
        "organic_shell" | "organic_card" => AlphaToCoverage,
        "organic_card_core" | "organic_card_fringe" => CutoutCoreFringe,
        "organic_eye_film" => Blend,
        "organic_skin" | "organic_fur_base" | "organic_eye" => Opaque,
        _ => return Err(PipelineError::InvalidCoverage("unknown organic pipeline")),
    };
    match (mode, samples) {
        (AlphaToCoverage, 4) | (CutoutCoreFringe, 1) | (Opaque | Blend, 1 | 4) => Ok(mode),
        _ => Err(PipelineError::InvalidCoverage(
            "organic coverage and sample count disagree",
        )),
    }
}

pub struct OrganicPipelines {
    pub pipelines: BTreeMap<&'static str, g::RenderPipeline>,
}

impl OrganicPipelines {
    pub fn new(
        d: &g::Device,
        groups: &OrganicLayouts,
        samples: u32,
    ) -> Result<Self, PipelineError> {
        coverage_for("organic_skin", samples)?;
        let module = create_module(d, "organic", &shading_source());
        let layout = |material| {
            d.create_pipeline_layout(&g::PipelineLayoutDescriptor {
                label: Some("organic"),
                bind_group_layouts: &[&groups.frame, material, &groups.scene, &groups.world],
                push_constant_ranges: &[],
            })
        };
        let base = layout(&groups.material);
        let shell = layout(&groups.shell);
        let mut pipelines = BTreeMap::new();
        for &(name, ids) in PIPELINE_LAYOUTS
            .iter()
            .filter(|(name, _)| name.starts_with("organic_"))
        {
            let Ok(coverage) = coverage_for(name, samples) else {
                continue;
            };
            let kind = name.trim_end_matches("_dither");
            let is_shell = kind == "organic_shell";
            let is_card = kind.starts_with("organic_card");
            let premul = matches!(kind, "organic_card_fringe" | "organic_eye_film");
            let a2c = coverage == CoverageMode::AlphaToCoverage;
            let targets = [
                ColorTargetDesc {
                    format: HDR,
                    blend: premul.then_some(g::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: g::ColorWrites::ALL,
                },
                ColorTargetDesc {
                    format: AUX,
                    blend: None,
                    write_mask: if premul {
                        g::ColorWrites::empty()
                    } else {
                        g::ColorWrites::ALL
                    },
                },
            ];
            let desc = PipelineDesc {
                label: name,
                module: &module,
                vertex_entry: if is_shell {
                    "vs_shell"
                } else if is_card {
                    "vs_card"
                } else {
                    "vs"
                },
                fragment_entry: Some(name),
                layout: if ids[1] == LayoutId::MaterialOrganicShell {
                    &shell
                } else {
                    &base
                },
                vertex_layout: if is_card {
                    VertexLayout::Mesh44PlusGroom16
                } else {
                    VertexLayout::Mesh44
                },
                depth: DepthMode::Test {
                    compare: if premul || a2c {
                        g::CompareFunction::LessEqual
                    } else {
                        g::CompareFunction::Equal
                    },
                    write: a2c,
                },
                depth_bias: Default::default(),
                coverage,
                sample_count: samples,
                cull_mode: (!is_card && !premul).then_some(g::Face::Back),
                color_targets: &targets,
            };
            pipelines.insert(name, build_pipeline(d, &desc)?);
        }
        for (name, fragment, card) in [
            ("depth_prepass", None, false),
            ("depth_inline", Some("depth_steady"), false),
            ("depth_prepass_dither", Some("depth_dither"), false),
            ("depth_alpha", Some("depth_alpha_fs"), true),
            ("depth_alpha_dither", Some("depth_alpha_dither"), true),
            ("shadow", None, false),
            ("shadow_alpha", Some("depth_alpha_fs"), true),
        ] {
            let shadow = name.starts_with("shadow");
            let masked = [HDR, AUX].map(|format| ColorTargetDesc {
                format,
                blend: None,
                write_mask: g::ColorWrites::empty(),
            });
            let desc = PipelineDesc {
                label: name,
                module: &module,
                vertex_entry: if shadow { "vs_shadow" } else { "vs" },
                fragment_entry: fragment,
                layout: &base,
                vertex_layout: VertexLayout::Mesh44,
                depth: DepthMode::Test {
                    compare: g::CompareFunction::LessEqual,
                    write: true,
                },
                depth_bias: if shadow {
                    g::DepthBiasState {
                        constant: 1,
                        slope_scale: 1.,
                        clamp: 0.,
                    }
                } else {
                    Default::default()
                },
                coverage: if card {
                    CoverageMode::CutoutCoreFringe
                } else {
                    CoverageMode::Opaque
                },
                sample_count: if shadow { 1 } else { samples },
                cull_mode: (!card).then_some(g::Face::Back),
                color_targets: if name == "depth_inline" { &masked } else { &[] },
            };
            if !card || shadow || samples == 1 {
                pipelines.insert(name, build_pipeline(d, &desc)?);
            }
        }
        Ok(Self { pipelines })
    }
}
