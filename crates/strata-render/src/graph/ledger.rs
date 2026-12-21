use crate::shading::{buffer, sampled};
use wgpu as g;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayoutId {
    FrameMesh,
    FrameSky,
    Material,
    MaterialOrganic,
    MaterialOrganicShell,
    TerrainLayers,
    DecalAtlas,
    Pyro,
    Scene,
    SceneOrganic,
    World,
    SkyCloud,
    Depth1x,
    DepthMsaa,
    Post,
    DeformG3,
    UiSceneG0,
    UiSceneG1,
    UiSceneG3,
    UiSdf,
    Empty,
}

pub struct LayoutDesc {
    pub id: LayoutId,
    pub label: &'static str,
    pub entries: &'static [g::BindGroupLayoutEntry],
}

impl LayoutDesc {
    pub fn build(&self, d: &g::Device) -> g::BindGroupLayout {
        d.create_bind_group_layout(&g::BindGroupLayoutDescriptor {
            label: Some(self.label),
            entries: self.entries,
        })
    }
}

const VF: g::ShaderStages = g::ShaderStages::VERTEX_FRAGMENT;
const F: g::ShaderStages = g::ShaderStages::FRAGMENT;
const C: g::ShaderStages = g::ShaderStages::COMPUTE;
const UBO: g::BindingType = buffer(false);
const RO: g::BindingType = buffer(true);
const TEX: g::BindingType = sampled(g::TextureViewDimension::D2, false);
const ARRAY: g::BindingType = sampled(g::TextureViewDimension::D2Array, false);
const CUBE: g::BindingType = sampled(g::TextureViewDimension::Cube, false);
const VOLUME: g::BindingType = sampled(g::TextureViewDimension::D3, false);
const DEPTH: g::BindingType = sampled(g::TextureViewDimension::D2, true);
const SAMP: g::BindingType = g::BindingType::Sampler(g::SamplerBindingType::Filtering);
const CMP: g::BindingType = g::BindingType::Sampler(g::SamplerBindingType::Comparison);

const fn entry(
    binding: u32,
    visibility: g::ShaderStages,
    ty: g::BindingType,
) -> g::BindGroupLayoutEntry {
    g::BindGroupLayoutEntry {
        binding,
        visibility,
        ty,
        count: None,
    }
}

const fn material_entries(
    maps: g::BindingType,
    auxiliary: g::ShaderStages,
    lut: g::BindingType,
) -> [g::BindGroupLayoutEntry; 10] {
    [
        entry(0, VF, UBO),
        entry(1, F, maps),
        entry(2, F, maps),
        entry(3, F, maps),
        entry(4, auxiliary, maps),
        entry(5, F, TEX),
        entry(6, auxiliary, SAMP),
        entry(7, F, CUBE),
        entry(8, F, lut),
        entry(9, VF, UBO),
    ]
}

const MATERIAL: [g::BindGroupLayoutEntry; 10] = material_entries(TEX, F, TEX);
const MATERIAL_ORGANIC: [g::BindGroupLayoutEntry; 10] = material_entries(TEX, F, ARRAY);
const TERRAIN: [g::BindGroupLayoutEntry; 10] = material_entries(ARRAY, F, TEX);
const ORGANIC_SHELL: [g::BindGroupLayoutEntry; 10] = material_entries(TEX, VF, ARRAY);

const SCENE: [g::BindGroupLayoutEntry; 4] = [
    entry(0, VF, RO),
    entry(1, VF, RO),
    entry(2, VF, RO),
    entry(3, VF, RO),
];

pub static LAYOUT_DESCS: &[LayoutDesc] = {
    use LayoutId::*;
    &[
        LayoutDesc {
            id: FrameMesh,
            label: "frame_mesh",
            entries: &[entry(0, VF, UBO)],
        },
        LayoutDesc {
            id: FrameSky,
            label: "frame_sky",
            entries: &[entry(0, VF, UBO), entry(1, F, TEX), entry(2, F, SAMP)],
        },
        LayoutDesc {
            id: Material,
            label: "material",
            entries: &MATERIAL,
        },
        LayoutDesc {
            id: MaterialOrganic,
            label: "material_organic",
            entries: &MATERIAL_ORGANIC,
        },
        LayoutDesc {
            id: MaterialOrganicShell,
            label: "material_organic_shell",
            entries: &ORGANIC_SHELL,
        },
        LayoutDesc {
            id: TerrainLayers,
            label: "terrain_layers",
            entries: &TERRAIN,
        },
        LayoutDesc {
            id: DecalAtlas,
            label: "decal_atlas",
            entries: &[
                entry(0, VF, RO),
                entry(1, F, TEX),
                entry(2, F, TEX),
                entry(3, F, TEX),
                entry(4, F, TEX),
                entry(5, VF, UBO),
                entry(6, F, SAMP),
                entry(7, F, CUBE),
                entry(8, F, TEX),
                entry(9, VF, UBO),
            ],
        },
        LayoutDesc {
            id: Pyro,
            label: "pyro",
            entries: &[
                entry(0, VF, UBO),
                entry(1, F, TEX),
                entry(2, F, TEX),
                entry(3, F, TEX),
                entry(4, F, TEX),
                entry(5, F, TEX),
                entry(6, F, SAMP),
            ],
        },
        LayoutDesc {
            id: Scene,
            label: "scene",
            entries: &SCENE,
        },
        LayoutDesc {
            id: SceneOrganic,
            label: "scene_organic",
            entries: &[SCENE[0], SCENE[1], SCENE[2], SCENE[3], entry(4, VF, RO)],
        },
        LayoutDesc {
            id: World,
            label: "world",
            entries: &[
                entry(0, F, sampled(g::TextureViewDimension::D2Array, true)),
                entry(1, F, CMP),
                entry(2, F, TEX),
                entry(3, F, SAMP),
                entry(4, F, TEX),
                entry(5, F, VOLUME),
                entry(6, F, TEX),
                entry(7, F, TEX),
                entry(8, F, TEX),
                entry(9, F, DEPTH),
            ],
        },
        LayoutDesc {
            id: SkyCloud,
            label: "sky_cloud",
            entries: &[entry(3, F, SAMP), entry(5, F, VOLUME)],
        },
        LayoutDesc {
            id: Depth1x,
            label: "depth_1x",
            entries: &[entry(0, F, DEPTH)],
        },
        LayoutDesc {
            id: DepthMsaa,
            label: "depth_msaa",
            entries: &[entry(
                0,
                F,
                g::BindingType::Texture {
                    sample_type: g::TextureSampleType::Depth,
                    view_dimension: g::TextureViewDimension::D2,
                    multisampled: true,
                },
            )],
        },
        LayoutDesc {
            id: Post,
            label: "post",
            entries: &[
                entry(0, F, TEX),
                entry(1, F, TEX),
                entry(2, F, TEX),
                entry(3, F, SAMP),
                entry(4, F, TEX),
                entry(5, F, TEX),
            ],
        },
        LayoutDesc {
            id: DeformG3,
            label: "deform_g3",
            entries: &[
                entry(
                    0,
                    C,
                    g::BindingType::Buffer {
                        ty: g::BufferBindingType::Uniform,
                        has_dynamic_offset: true,
                        min_binding_size: g::BufferSize::new(48),
                    },
                ),
                entry(1, C, RO),
                entry(2, C, RO),
                entry(3, C, RO),
                entry(4, C, RO),
                entry(5, C, RO),
                entry(
                    6,
                    C,
                    g::BindingType::Buffer {
                        ty: g::BufferBindingType::Storage { read_only: false },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                ),
            ],
        },
        LayoutDesc {
            id: UiSceneG0,
            label: "ui_scene_g0",
            entries: &[entry(0, VF, UBO), entry(1, VF, RO), entry(2, VF, RO)],
        },
        LayoutDesc {
            id: UiSceneG1,
            label: "ui_scene_g1",
            entries: &[
                entry(0, F, TEX),
                entry(1, F, TEX),
                entry(2, F, TEX),
                entry(3, F, SAMP),
            ],
        },
        LayoutDesc {
            id: UiSceneG3,
            label: "ui_scene_g3",
            entries: &[entry(0, F, TEX), entry(1, F, SAMP)],
        },
        LayoutDesc {
            id: UiSdf,
            label: "ui_sdf",
            entries: &[entry(0, VF, UBO), SCENE[1], SCENE[2], SCENE[3]],
        },
        LayoutDesc {
            id: Empty,
            label: "empty",
            entries: &[],
        },
    ]
};

pub(crate) fn layout_desc(id: LayoutId) -> &'static LayoutDesc {
    LAYOUT_DESCS
        .iter()
        .find(|desc| desc.id == id)
        .expect("missing layout descriptor")
}

pub static PIPELINE_LAYOUTS: &[(&str, [LayoutId; 4])] = {
    use LayoutId::*;
    let rigid = [FrameMesh, Material, Scene, World];
    let organic = [FrameMesh, MaterialOrganic, SceneOrganic, World];
    let fx = [FrameMesh, Pyro, Scene, World];
    let post = [FrameMesh, Empty, Empty, Post];
    let ibl = [FrameSky, Empty, Empty, Empty];
    let depth_1x = [FrameMesh, Empty, Empty, Depth1x];
    let depth_msaa = [FrameMesh, Empty, Empty, DepthMsaa];
    &[
        ("pbr_opaque", rigid),
        ("pbr_opaque_cutout", rigid),
        ("pbr_mirror", rigid),
        ("pbr_mirror_cutout", rigid),
        ("depth_prepass", rigid),
        ("depth_prepass_cutout", rigid),
        ("terrain", rigid),
        ("terrain_layered", [FrameMesh, TerrainLayers, Scene, World]),
        ("shadow", rigid),
        ("shadow_cutout", rigid),
        ("cabin_hdr", rigid),
        ("cabin", rigid),
        ("canopy", rigid),
        ("canopy_diagnostic", rigid),
        ("organic_skin", organic),
        ("organic_skin_dither", organic),
        ("organic_fur_base", organic),
        ("organic_fur_base_dither", organic),
        ("organic_card", organic),
        ("organic_card_dither", organic),
        ("organic_card_core", organic),
        ("organic_card_core_dither", organic),
        ("organic_card_fringe", organic),
        ("organic_card_fringe_dither", organic),
        ("organic_eye", organic),
        ("organic_eye_dither", organic),
        ("organic_eye_film", organic),
        ("organic_eye_film_dither", organic),
        (
            "organic_shell",
            [FrameMesh, MaterialOrganicShell, SceneOrganic, World],
        ),
        ("decal", [FrameMesh, DecalAtlas, Scene, World]),
        ("sky", [FrameSky, Empty, Empty, SkyCloud]),
        ("ibl", ibl),
        ("prefilter", ibl),
        ("integrate", ibl),
        ("deform", [Empty, Empty, Empty, DeformG3]),
        ("ui_scene", [UiSceneG0, UiSceneG1, Empty, UiSceneG3]),
        ("ui_sdf", [UiSdf, Empty, Empty, Empty]),
        ("display", [FrameSky, Empty, Empty, Empty]),
        ("ui", [FrameSky, Empty, Empty, Empty]),
        ("fx", fx),
        ("cone", fx),
        ("front", fx),
        ("back", fx),
        ("volumetric_raymarch", [FrameMesh, Empty, Scene, World]),
        ("volumetric_upsample", post),
        ("depth_downsample_1x", depth_1x),
        ("nearest_depth_1x", depth_1x),
        ("depth_downsample_msaa", depth_msaa),
        ("nearest_depth_msaa", depth_msaa),
        ("gtao_contact", post),
        ("gtao_blur_h", post),
        ("gtao_blur_v", post),
        ("ssr_pass", post),
        ("ssr_composite", post),
        ("glare_filter", post),
        ("extract", post),
        ("down", post),
        ("bloom_upsample", post),
        ("adapt_exposure", post),
        ("post", post),
        ("copy_color", post),
        ("upscale", post),
    ]
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StageBindings {
    pub sampled_textures: u32,
    pub samplers: u32,
    pub storage_buffers: u32,
    pub uniform_buffers: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LedgerRow {
    pub pipeline: &'static str,
    pub groups: [LayoutId; 4],
    pub vertex: StageBindings,
    pub fragment: StageBindings,
    pub compute: StageBindings,
}

pub fn binding_ledger() -> Vec<LedgerRow> {
    PIPELINE_LAYOUTS
        .iter()
        .map(|&(pipeline, groups)| {
            let count_stage = |stage| {
                let mut bindings = StageBindings::default();
                for id in groups {
                    for entry in layout_desc(id)
                        .entries
                        .iter()
                        .filter(|e| e.visibility.contains(stage))
                    {
                        let count = entry.count.map_or(1, core::num::NonZeroU32::get);
                        match entry.ty {
                            g::BindingType::Texture { .. } => bindings.sampled_textures += count,
                            g::BindingType::Sampler(_) => bindings.samplers += count,
                            g::BindingType::Buffer {
                                ty: g::BufferBindingType::Storage { .. },
                                ..
                            } => bindings.storage_buffers += count,
                            g::BindingType::Buffer {
                                ty: g::BufferBindingType::Uniform,
                                ..
                            } => bindings.uniform_buffers += count,
                            _ => {}
                        }
                    }
                }
                bindings
            };
            LedgerRow {
                pipeline,
                groups,
                vertex: count_stage(g::ShaderStages::VERTEX),
                fragment: count_stage(F),
                compute: count_stage(C),
            }
        })
        .collect()
}

/// Reflects transitive texture access across the renderer's vertex entry points.
#[cfg(not(target_arch = "wasm32"))]
pub fn vertex_group3_textures() -> Vec<(&'static str, String, u32)> {
    use crate::shading::*;
    use wgpu::naga::{
        self,
        valid::{Capabilities, ValidationFlags, Validator},
        ShaderStage, TypeInner,
    };

    let mut textures = Vec::new();
    for (label, source) in [
        ("world", WORLD),
        ("fx", FX),
        ("terrain_layered", TERRAIN_LAYERED),
        ("decal", DECAL),
        ("volumetric", VOLUMETRIC),
        ("depth_downsample_1x", DEPTH_DOWNSAMPLE_1X),
        ("depth_downsample_msaa", DEPTH_DOWNSAMPLE_MSAA),
        ("gtao", GTAO),
        ("ssr", SSR),
        ("post", POST),
        ("ibl", IBL),
        ("ui", UI),
        ("ui_sdf", UI_SDF),
        ("flat", FLAT),
    ] {
        let module = naga::front::wgsl::parse_str(source)
            .unwrap_or_else(|err| panic!("{label}: {}", err.emit_to_string(source)));
        let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
            .validate(&module)
            .unwrap_or_else(|err| panic!("{label}: {err:?}"));
        for (index, entry) in module.entry_points.iter().enumerate() {
            if entry.stage != ShaderStage::Vertex {
                continue;
            }
            for (handle, var) in module.global_variables.iter() {
                if let Some(binding) = var.binding.as_ref() {
                    if binding.group == 3
                        && matches!(module.types[var.ty].inner, TypeInner::Image { .. })
                        && !info.get_entry_point(index)[handle].is_empty()
                    {
                        textures.push((label, entry.name.clone(), binding.binding));
                    }
                }
            }
        }
    }
    textures
}
