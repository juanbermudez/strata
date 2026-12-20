use crate::pipeline::{self, ColorTargetDesc, CoverageMode, DepthMode, PipelineDesc, VertexLayout};
use wgpu as g;
pub const HDR: g::TextureFormat = g::TextureFormat::Rgba16Float;
pub const AUX: g::TextureFormat = g::TextureFormat::Rg16Float;
pub const DEPTH: g::TextureFormat = g::TextureFormat::Depth32Float;
pub fn scene_hdr(_d: &g::Device) -> g::TextureFormat {
    HDR
}
pub const FRAME: &str = include_str!("wgsl/frame.wgsl");
pub const WORLD: &str = concat!(
    include_str!("wgsl/frame.wgsl"),
    include_str!("wgsl/world_base.wgsl"),
    include_str!("wgsl/world.wgsl"),
    include_str!("wgsl/pbr_mesh.wgsl"),
    include_str!("wgsl/terrain.wgsl"),
    include_str!("wgsl/sky.wgsl"),
    include_str!("wgsl/cockpit_post.wgsl")
);
pub const FX: &str = concat!(
    include_str!("wgsl/frame.wgsl"),
    include_str!("wgsl/world_base.wgsl"),
    include_str!("wgsl/shield.wgsl"),
    include_str!("wgsl/volumetrics.wgsl"),
    include_str!("wgsl/fire_smoke.wgsl"),
    include_str!("wgsl/fx_ribbons.wgsl")
);
pub const TERRAIN_LAYERED: &str = concat!(
    include_str!("wgsl/frame.wgsl"),
    include_str!("wgsl/world_base.wgsl"),
    include_str!("wgsl/terrain_layered.wgsl")
);
pub const DECAL: &str = concat!(
    include_str!("wgsl/frame.wgsl"),
    include_str!("wgsl/world_base.wgsl"),
    include_str!("wgsl/decal.wgsl")
);
pub const VOLUMETRIC: &str = concat!(
    include_str!("wgsl/frame.wgsl"),
    include_str!("wgsl/world_base.wgsl"),
    include_str!("wgsl/volumetric_fog.wgsl")
);
pub const DEPTH_DOWNSAMPLE_1X: &str = concat!(
    include_str!("wgsl/frame.wgsl"),
    include_str!("wgsl/depth_downsample_1x.wgsl")
);
pub const DEPTH_DOWNSAMPLE_MSAA: &str = concat!(
    include_str!("wgsl/frame.wgsl"),
    include_str!("wgsl/depth_downsample_msaa.wgsl")
);
pub const GTAO: &str = concat!(
    include_str!("wgsl/frame.wgsl"),
    include_str!("wgsl/gtao.wgsl")
);
pub const SSR: &str = concat!(
    include_str!("wgsl/frame.wgsl"),
    include_str!("wgsl/ssr.wgsl")
);
pub const POST: &str = concat!(
    include_str!("wgsl/frame.wgsl"),
    include_str!("wgsl/post_optics.wgsl")
);
pub const IBL: &str = concat!(
    include_str!("wgsl/frame.wgsl"),
    include_str!("wgsl/ibl.wgsl")
);
pub const UI: &str = include_str!("wgsl/ui_compose.wgsl");
pub const UI_SDF: &str = include_str!("wgsl/ui_sdf.wgsl");
pub const FLAT: &str = r#"
struct Pose {r0:vec4f,r1:vec4f,r2:vec4f,meta0:vec4f,meta1:vec4f}
@group(0) @binding(0) var<uniform> camera:mat4x4f;
@group(2) @binding(0) var<storage,read> poses:array<Pose>;
@vertex fn vs(@location(0) position:vec3f,@builtin(instance_index) index:u32)->@builtin(position) vec4f{
 let p=vec4f(position,1.0);let m=poses[index];
 return camera*vec4f(dot(m.r0,p),dot(m.r1,p),dot(m.r2,p),1.0);
}
@fragment fn fs()->@location(0) vec4f{return vec4f(0.85,0.25,0.06,1.0);}
"#;

pub(crate) fn module(d: &g::Device, src: &str) -> g::ShaderModule {
    shader_module(d, None, src)
}

fn shader_module(d: &g::Device, label: Option<&str>, src: &str) -> g::ShaderModule {
    d.create_shader_module(g::ShaderModuleDescriptor {
        label,
        source: g::ShaderSource::Wgsl(src.into()),
    })
}

/// A shader module with vertex input metadata registered for explicit pipeline builds.
pub struct WgslModule(g::ShaderModule);

impl core::ops::Deref for WgslModule {
    type Target = g::ShaderModule;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for WgslModule {
    fn drop(&mut self) {
        pipeline::reflection::unregister(&self.0);
    }
}

/// Creates a WGSL module for use with [`pipeline::build_pipeline`].
pub fn create_module(d: &g::Device, label: &str, src: &str) -> WgslModule {
    let module = shader_module(d, Some(label), src);
    #[cfg(not(target_arch = "wasm32"))]
    pipeline::reflection::register_wgsl_source(&module, src);
    WgslModule(module)
}

pub(crate) const fn buffer(storage: bool) -> g::BindingType {
    g::BindingType::Buffer {
        ty: if storage {
            g::BufferBindingType::Storage { read_only: true }
        } else {
            g::BufferBindingType::Uniform
        },
        has_dynamic_offset: false,
        min_binding_size: None,
    }
}
pub(crate) const fn sampled(dim: g::TextureViewDimension, depth: bool) -> g::BindingType {
    g::BindingType::Texture {
        sample_type: if depth {
            g::TextureSampleType::Depth
        } else {
            g::TextureSampleType::Float { filterable: true }
        },
        view_dimension: dim,
        multisampled: false,
    }
}
pub(crate) fn bind(
    d: &g::Device,
    l: &g::BindGroupLayout,
    resources: &[g::BindingResource],
) -> g::BindGroup {
    let entries: Vec<_> = resources
        .iter()
        .enumerate()
        .map(|(i, r)| g::BindGroupEntry {
            binding: i as u32,
            resource: r.clone(),
        })
        .collect();
    d.create_bind_group(&g::BindGroupDescriptor {
        label: None,
        layout: l,
        entries: &entries,
    })
}
pub(crate) fn pipeline_layout(d: &g::Device, layouts: &[&g::BindGroupLayout]) -> g::PipelineLayout {
    d.create_pipeline_layout(&g::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: layouts,
        push_constant_ranges: &[],
    })
}
pub(crate) struct Pipeline<'a> {
    pub vertex: &'a str,
    pub fragment: Option<&'a str>,
    pub targets: &'a [g::TextureFormat],
    pub samples: u32,
    pub depth: Option<bool>,
    pub cull: Option<g::Face>,
    pub blend: Option<g::BlendState>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LegacyPipelineState {
    pub buffers: VertexLayout,
    pub depth_compare: Option<g::CompareFunction>,
    pub depth_write: Option<bool>,
    pub depth_bias: g::DepthBiasState,
    pub color_masks: &'static [g::ColorWrites],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LegacyPipelineStateRow {
    pub vertex_entry: &'static str,
    pub fragment_entry: Option<&'static str>,
    pub state: LegacyPipelineState,
}

const ALL: g::ColorWrites = g::ColorWrites::ALL;
const OFF: g::ColorWrites = g::ColorWrites::empty();
const RED: g::ColorWrites = g::ColorWrites::RED;
const NO_BIAS: g::DepthBiasState = g::DepthBiasState {
    constant: 0,
    slope_scale: 0.,
    clamp: 0.,
};
const SHADOW_BIAS: g::DepthBiasState = g::DepthBiasState {
    constant: 2,
    slope_scale: 1.5,
    clamp: 0.,
};

fn infer_legacy_state(
    vertex: &str,
    fragment: Option<&str>,
    depth: Option<bool>,
    color_count: usize,
) -> LegacyPipelineState {
    let buffers = if matches!(vertex, "screen" | "vs") {
        VertexLayout::None
    } else {
        VertexLayout::Mesh44
    };
    let color_masks: &[_] = match (color_count, fragment) {
        (0, _) => &[],
        (1, _) => &[ALL],
        (_, Some("decal_fs" | "volumetric_upsample")) => &[ALL, OFF],
        (_, Some("fx" | "cone_volume")) => &[ALL, RED],
        _ => &[ALL, ALL],
    };
    let depth_compare = depth.map(|write| match fragment {
        Some("volumetric_upsample" | "cone_volume") => g::CompareFunction::Always,
        Some("decal_fs") => g::CompareFunction::GreaterEqual,
        Some("pbr_opaque" | "terrain" | "terrain_layered") if !write => g::CompareFunction::Equal,
        _ => g::CompareFunction::LessEqual,
    });
    let depth_bias =
        if depth.is_some() && matches!(vertex, "shadow_vertex" | "shadow_alpha_vertex_wind") {
            SHADOW_BIAS
        } else {
            NO_BIAS
        };
    LegacyPipelineState {
        buffers,
        depth_compare,
        depth_write: depth,
        depth_bias,
        color_masks,
    }
}

impl LegacyPipelineStateRow {
    pub fn inferred_state(&self) -> LegacyPipelineState {
        infer_legacy_state(
            self.vertex_entry,
            self.fragment_entry,
            self.state.depth_write,
            self.state.color_masks.len(),
        )
    }
}

impl Pipeline<'_> {
    pub fn build(
        self,
        d: &g::Device,
        l: &g::PipelineLayout,
        m: &g::ShaderModule,
    ) -> g::RenderPipeline {
        let state = infer_legacy_state(self.vertex, self.fragment, self.depth, self.targets.len());
        debug_assert!(
            legacy_pipeline_state_table().iter().any(|row| {
                row.vertex_entry == self.vertex
                    && row.fragment_entry == self.fragment
                    && row.state == state
            }),
            "missing or changed legacy state for {} / {:?}",
            self.vertex,
            self.fragment
        );
        let targets: Vec<_> = self
            .targets
            .iter()
            .zip(state.color_masks)
            .map(|(&format, &write_mask)| ColorTargetDesc {
                format,
                blend: if write_mask.is_empty() {
                    None
                } else {
                    self.blend
                },
                write_mask,
            })
            .collect();
        pipeline::create_pipeline(
            d,
            &PipelineDesc {
                label: self.fragment.unwrap_or(self.vertex),
                layout: l,
                module: m,
                vertex_entry: self.vertex,
                fragment_entry: self.fragment,
                vertex_layout: state.buffers,
                depth: match (state.depth_compare, state.depth_write) {
                    (Some(compare), Some(write)) => DepthMode::Test { compare, write },
                    _ => DepthMode::Off,
                },
                depth_bias: state.depth_bias,
                coverage: CoverageMode::Opaque,
                sample_count: self.samples,
                cull_mode: self.cull,
                color_targets: &targets,
            },
        )
    }
}

/// Expected state of each legacy entry-point pair and depth variant. Pipelines
/// that differ only in formats, MSAA, culling or blending share a row.
pub fn legacy_pipeline_state_table() -> &'static [LegacyPipelineStateRow] {
    use g::CompareFunction::{Always, Equal, GreaterEqual, LessEqual};

    const SCREEN: LegacyPipelineState = LegacyPipelineState {
        buffers: VertexLayout::None,
        depth_compare: None,
        depth_write: None,
        depth_bias: NO_BIAS,
        color_masks: &[ALL],
    };
    const MESH: LegacyPipelineState = LegacyPipelineState {
        buffers: VertexLayout::Mesh44,
        depth_compare: Some(LessEqual),
        depth_write: Some(true),
        ..SCREEN
    };
    const DEPTH: LegacyPipelineState = LegacyPipelineState {
        color_masks: &[],
        ..MESH
    };
    const SHADOW: LegacyPipelineState = LegacyPipelineState {
        depth_bias: SHADOW_BIAS,
        ..DEPTH
    };
    const MRT: LegacyPipelineState = LegacyPipelineState {
        color_masks: &[ALL, ALL],
        ..MESH
    };
    const PREPASSED: LegacyPipelineState = LegacyPipelineState {
        depth_compare: Some(Equal),
        depth_write: Some(false),
        ..MRT
    };
    const SKY: LegacyPipelineState = LegacyPipelineState {
        buffers: VertexLayout::None,
        depth_write: Some(false),
        ..MRT
    };
    const CANOPY: LegacyPipelineState = LegacyPipelineState {
        depth_write: Some(false),
        ..MESH
    };
    const DISPLAY: LegacyPipelineState = LegacyPipelineState {
        buffers: VertexLayout::None,
        ..CANOPY
    };
    const DECAL: LegacyPipelineState = LegacyPipelineState {
        color_masks: &[ALL, OFF],
        depth_compare: Some(GreaterEqual),
        ..CANOPY
    };
    const VOLUME: LegacyPipelineState = LegacyPipelineState {
        color_masks: &[ALL, OFF],
        depth_compare: Some(Always),
        ..SKY
    };
    const FX: LegacyPipelineState = LegacyPipelineState {
        color_masks: &[ALL, RED],
        ..CANOPY
    };
    const CONE: LegacyPipelineState = LegacyPipelineState {
        depth_compare: Some(Always),
        ..FX
    };

    const fn row(
        vertex_entry: &'static str,
        fragment_entry: Option<&'static str>,
        state: LegacyPipelineState,
    ) -> LegacyPipelineStateRow {
        LegacyPipelineStateRow {
            vertex_entry,
            fragment_entry,
            state,
        }
    }

    const fn screen(fragment: &'static str) -> LegacyPipelineStateRow {
        row("screen", Some(fragment), SCREEN)
    }

    const ROWS: &[LegacyPipelineStateRow] = &[
        row("mesh", None, DEPTH),
        row("mesh_wind", Some("depth_alpha_fs"), DEPTH),
        row("screen", Some("sky"), SKY),
        row("mesh", Some("pbr_opaque"), PREPASSED),
        row("mesh_wind", Some("pbr_opaque"), PREPASSED),
        row("mesh", Some("pbr_mirror"), MRT),
        row("mesh_wind", Some("pbr_mirror"), MRT),
        row("mesh", Some("terrain"), PREPASSED),
        row("mesh", Some("terrain"), MRT),
        row("mesh", Some("terrain_layered"), PREPASSED),
        row("mesh", Some("terrain_layered"), MRT),
        row("decal_vs", Some("decal_fs"), DECAL),
        row("screen", Some("volumetric_upsample"), VOLUME),
        row("fx_vertex", Some("fx"), FX),
        row("fx_vertex", Some("cone_volume"), CONE),
        row("shadow_vertex", None, SHADOW),
        row("shadow_alpha_vertex_wind", Some("shadow_alpha_fs"), SHADOW),
        row("mesh", Some("cabin_hdr"), MESH),
        row("mesh", Some("cabin"), MESH),
        row("mesh", Some("canopy"), CANOPY),
        row("mesh", Some("canopy_diagnostic"), CANOPY),
        row("vs", Some("fs"), DISPLAY),
        row("vs", Some("fs"), SCREEN),
        screen("depth_downsample"),
        screen("nearest_depth"),
        screen("gtao_contact"),
        screen("gtao_blur_h"),
        screen("gtao_blur_v"),
        row(
            "screen",
            Some("volumetric_raymarch"),
            LegacyPipelineState {
                color_masks: &[ALL, ALL],
                ..SCREEN
            },
        ),
        screen("ssr_pass"),
        screen("ssr_composite"),
        screen("glare_filter"),
        screen("extract"),
        screen("down"),
        screen("bloom_upsample"),
        screen("adapt_exposure"),
        screen("prefilter"),
        screen("integrate"),
        screen("post"),
        screen("copy_color"),
        screen("upscale"),
    ];
    ROWS
}
