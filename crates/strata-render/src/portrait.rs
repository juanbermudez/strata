//! Private 1× portrait RTT and the sampled Pass 7 tile atlas ([SPEC-ORG-33], R5, E9).

use crate::{
    graph::{ledger::layout_desc, FORMAT},
    organic::{pipelines::OrganicPipelines, DrawVariant, OpaqueBody},
    pipeline::{
        build_pipeline, ColorTargetDesc, CoverageMode, DepthMode, LayoutId, PipelineDesc,
        VertexLayout,
    },
    shading::{create_module, AUX, DEPTH, FRAME, HDR},
    text::{atlas::GLYPH_ATLAS_MAX_BYTES, mtsdf::MTSDF_PAGE_BYTES},
    ui_scene::{UiCompiler, UiScenePlan, UiTextures},
};
use wgpu::{self as gpu, TextureUsages as Usage};

pub const PORTRAIT_DEFAULT_EDGE: u16 = 256;
pub const PORTRAIT_LARGE_EDGE: u16 = 384;
pub const PORTRAIT_BYTES_PER_PX: u64 = 20;
pub const PORTRAIT_ATLAS_WIDTH: u32 = 1024;
pub const PORTRAIT_ATLAS_HEIGHT: u32 = 512;
pub const PORTRAIT_ATLAS_MAX_TILES: u8 = 8;
pub const PORTRAIT_ATLAS_BYTES: u64 =
    PORTRAIT_ATLAS_WIDTH as u64 * PORTRAIT_ATLAS_HEIGHT as u64 * 4;
pub const UI_SCATTER_BYTES: u64 = 1_600_000;
pub const UI_POOL_WATERMARK_MAX_BYTES: u64 = 12 * 1024 * 1024;
pub const UI_FIXED_BYTES: u64 =
    GLYPH_ATLAS_MAX_BYTES + MTSDF_PAGE_BYTES + UI_SCATTER_BYTES + PORTRAIT_ATLAS_BYTES;
const TILE: u32 = PORTRAIT_DEFAULT_EDGE as u32;
const COLUMNS: u32 = PORTRAIT_ATLAS_WIDTH / TILE;

pub fn portrait_bytes(edge_px: u16) -> u64 {
    u64::from(edge_px).pow(2) * PORTRAIT_BYTES_PER_PX
}

/// Extra bytes include instance and canvas buffers, camera UBO, staging and any
/// other resident UI resources beyond the four fixed reservations.
pub fn can_allocate_portrait_edge(edge_px: u16, extra_ui_bytes: u64) -> bool {
    matches!(edge_px, PORTRAIT_DEFAULT_EDGE | PORTRAIT_LARGE_EDGE)
        && extra_ui_bytes <= UI_POOL_WATERMARK_MAX_BYTES - UI_FIXED_BYTES - portrait_bytes(edge_px)
}

fn tile_origin(tile: u8) -> Result<gpu::Origin3d, String> {
    if tile >= PORTRAIT_ATLAS_MAX_TILES {
        return Err(format!("invalid portrait tile {tile}"));
    }
    Ok(gpu::Origin3d {
        x: u32::from(tile) % COLUMNS * TILE,
        y: u32::from(tile) / COLUMNS * TILE,
        z: 0,
    })
}

/// Normalized [u_min, v_min, u_max, v_max] for a Pass 7 image.
pub fn tile_uv_rect(tile: u8) -> Result<[f32; 4], String> {
    let gpu::Origin3d { x, y, .. } = tile_origin(tile)?;
    let w = PORTRAIT_ATLAS_WIDTH as f32;
    let h = PORTRAIT_ATLAS_HEIGHT as f32;
    Ok([
        x as f32 / w,
        y as f32 / h,
        (x + TILE) as f32 / w,
        (y + TILE) as f32 / h,
    ])
}

#[derive(Clone, Debug, Default)]
pub struct PortraitAtlas {
    pub active_edge_px: u16,
    pub tracked_bytes: u64,
}

/// A fixed LOD has no shell or dither variant. Cards supply the groom stream.
#[derive(Clone, Copy)]
pub enum PortraitSurface<'a> {
    Body(OpaqueBody),
    Card(gpu::BufferSlice<'a>),
    EyeFilm,
}

pub struct PortraitDraw<'a> {
    pub surface: PortraitSurface<'a>,
    pub material: &'a gpu::BindGroup,
    pub vertices: gpu::BufferSlice<'a>,
    pub indices: gpu::BufferSlice<'a>,
    pub index_count: u32,
    pub row: u32,
}

/// Transparent draws are submitted in back-to-front order.
pub struct PortraitScene<'a> {
    pub pipelines: &'a OrganicPipelines,
    pub frame: &'a gpu::BindGroup,
    pub scene: &'a gpu::BindGroup,
    pub world: &'a gpu::BindGroup,
    pub draws: &'a [PortraitDraw<'a>],
}

impl PortraitScene<'_> {
    fn draw(&self, pass: &mut gpu::RenderPass<'_>, draw: &PortraitDraw<'_>, pipeline: &str) {
        pass.set_pipeline(&self.pipelines.pipelines[pipeline]);
        pass.set_bind_group(0, self.frame, &[]);
        pass.set_bind_group(1, draw.material, &[]);
        pass.set_bind_group(2, self.scene, &[]);
        pass.set_bind_group(3, self.world, &[]);
        pass.set_vertex_buffer(0, draw.vertices);
        if let PortraitSurface::Card(groom) = draw.surface {
            pass.set_vertex_buffer(1, groom);
        }
        pass.set_index_buffer(draw.indices, gpu::IndexFormat::Uint32);
        pass.draw_indexed(0..draw.index_count, 0, draw.row..draw.row + 1);
    }
}

const TONEMAP: &str = r#"
@group(3) @binding(0) var portrait_hdr: texture_2d<f32>;
@group(3) @binding(1) var linear_clamp: sampler;

@fragment fn fs(i: Screen) -> @location(0) vec4f {
    let c = textureSample(portrait_hdr, linear_clamp, i.uv);
    let rgb = c.rgb / max(c.a, 0.00001);
    return vec4f(tonemap_filmic(rgb), c.a);
}
"#;

/// Only the atlas is exposed for sampling. The private views retain the RTTs.
pub struct PortraitTarget {
    pub atlas: PortraitAtlas,
    hdr: gpu::TextureView,
    aux: gpu::TextureView,
    depth: gpu::TextureView,
    output: gpu::Texture,
    output_view: gpu::TextureView,
    tile_atlas: gpu::Texture,
    tonemap: gpu::RenderPipeline,
    empty: gpu::BindGroup,
    source: gpu::BindGroup,
}

impl PortraitTarget {
    /// Reserve glyph growth and scatter, then charge the actual UI buffers, LUT,
    /// fallback, optional maps and staging before allocating any portrait textures.
    /// Pass freshly synced UI textures, with other allocations in reserved_bytes.
    pub fn for_ui(
        d: &gpu::Device,
        edge_px: u16,
        ui: &mut UiTextures,
        compiler: &UiCompiler<'_>,
        plan: &UiScenePlan,
        staging_bytes: u64,
    ) -> Result<Self, String> {
        if ui.portrait.is_some() {
            return Err("portrait atlas already bound".into());
        }
        let growth = GLYPH_ATLAS_MAX_BYTES - compiler.glyphs.atlas.pixels().len() as u64;
        let reserve =
            (growth + UI_SCATTER_BYTES + portrait_bytes(edge_px)).saturating_add(staging_bytes);
        let total = ui
            .pool_bytes(plan)
            .saturating_add(reserve)
            .saturating_add(PORTRAIT_ATLAS_BYTES);
        let extra = total.saturating_sub(UI_FIXED_BYTES + portrait_bytes(edge_px));
        let target = Self::new(d, edge_px, extra)?;
        ui.reserved_bytes += reserve;
        ui.portrait = Some(target.tile_atlas.clone());
        Ok(target)
    }

    pub fn new(d: &gpu::Device, edge_px: u16, extra_ui_bytes: u64) -> Result<Self, String> {
        if !can_allocate_portrait_edge(edge_px, extra_ui_bytes) {
            return Err(format!("unsupported portrait edge or UI pool over 12 MiB: {edge_px}px, {extra_ui_bytes} extra bytes"));
        }
        let edge = u32::from(edge_px);
        let texture = |label, width, height, format, usage| {
            d.create_texture(&gpu::TextureDescriptor {
                label: Some(label),
                size: gpu::Extent3d {
                    width,
                    height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: gpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let attachment = |label, format, usage| {
            texture(label, edge, edge, format, Usage::RENDER_ATTACHMENT | usage)
        };
        let hdr = attachment("portrait HDR", HDR, Usage::TEXTURE_BINDING)
            .create_view(&Default::default());
        let aux = attachment("portrait AUX", AUX, Usage::empty()).create_view(&Default::default());
        let depth =
            attachment("portrait depth", DEPTH, Usage::empty()).create_view(&Default::default());
        let output = attachment("portrait resolved", FORMAT, Usage::COPY_SRC);
        let output_view = output.create_view(&Default::default());
        let tile_atlas = texture(
            "portrait tiles",
            PORTRAIT_ATLAS_WIDTH,
            PORTRAIT_ATLAS_HEIGHT,
            FORMAT,
            Usage::TEXTURE_BINDING | Usage::COPY_DST,
        );

        let frame = layout_desc(LayoutId::FrameMesh).build(d);
        let empty_layout = layout_desc(LayoutId::Empty).build(d);
        let sampled = layout_desc(LayoutId::UiSceneG3).build(d);
        let layout = d.create_pipeline_layout(&gpu::PipelineLayoutDescriptor {
            label: Some("portrait tonemap"),
            bind_group_layouts: &[&frame, &empty_layout, &empty_layout, &sampled],
            push_constant_ranges: &[],
        });
        let module = create_module(d, "portrait tonemap", &[FRAME, TONEMAP].concat());
        let tonemap = build_pipeline(
            d,
            &PipelineDesc {
                label: "portrait tonemap",
                module: &module,
                vertex_entry: "screen",
                fragment_entry: Some("fs"),
                layout: &layout,
                vertex_layout: VertexLayout::None,
                depth: DepthMode::Off,
                depth_bias: Default::default(),
                coverage: CoverageMode::Opaque,
                sample_count: 1,
                cull_mode: None,
                color_targets: &[ColorTargetDesc {
                    format: FORMAT,
                    blend: None,
                    write_mask: gpu::ColorWrites::ALL,
                }],
            },
        )
        .map_err(|e| e.to_string())?;
        let empty = d.create_bind_group(&gpu::BindGroupDescriptor {
            label: None,
            layout: &empty_layout,
            entries: &[],
        });
        let sampler = d.create_sampler(&gpu::SamplerDescriptor {
            min_filter: gpu::FilterMode::Linear,
            mag_filter: gpu::FilterMode::Linear,
            ..Default::default()
        });
        let source = d.create_bind_group(&gpu::BindGroupDescriptor {
            label: Some("portrait HDR"),
            layout: &sampled,
            entries: &[
                gpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu::BindingResource::TextureView(&hdr),
                },
                gpu::BindGroupEntry {
                    binding: 1,
                    resource: gpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        Ok(Self {
            atlas: PortraitAtlas {
                active_edge_px: edge_px,
                tracked_bytes: UI_FIXED_BYTES + portrait_bytes(edge_px) + extra_ui_bytes,
            },
            hdr,
            aux,
            depth,
            output,
            output_view,
            tile_atlas,
            tonemap,
            empty,
            source,
        })
    }

    pub fn tile_atlas(&self) -> &gpu::Texture {
        &self.tile_atlas
    }

    /// Timestamp pairs cover depth, color and tonemap, in order. Tonemapping
    /// filters the full live image into one tile even at 384². Encode Pass 7
    /// after this call so its atlas reads follow the copy.
    pub fn render_and_resolve_tile(
        &self,
        encoder: &mut gpu::CommandEncoder,
        tile: u8,
        scene: &PortraitScene<'_>,
        timestamps: [Option<gpu::RenderPassTimestampWrites<'_>>; 3],
    ) -> Result<(), String> {
        use PortraitSurface::*;
        let origin = tile_origin(tile)?;
        let [depth_time, color_time, tone_time] = timestamps;
        if !scene.pipelines.pipelines.contains_key("organic_card_core") {
            return Err("portrait requires 1x CutoutCoreFringe pipelines".into());
        }
        let depth = |load, store| {
            Some(gpu::RenderPassDepthStencilAttachment {
                view: &self.depth,
                depth_ops: Some(gpu::Operations { load, store }),
                stencil_ops: None,
            })
        };
        {
            let mut pass = encoder.begin_render_pass(&gpu::RenderPassDescriptor {
                label: Some("portrait depth"),
                color_attachments: &[],
                depth_stencil_attachment: depth(gpu::LoadOp::Clear(1.), gpu::StoreOp::Store),
                timestamp_writes: depth_time,
                occlusion_query_set: None,
            });
            for draw in scene.draws {
                let pipeline = match draw.surface {
                    Body(_) => DrawVariant::Steady.depth_pipeline(),
                    Card(_) => "depth_alpha",
                    EyeFilm => continue,
                };
                scene.draw(&mut pass, draw, pipeline);
            }
        }
        let color = |view, store| {
            Some(gpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                ops: gpu::Operations {
                    load: gpu::LoadOp::Clear(gpu::Color::TRANSPARENT),
                    store,
                },
            })
        };
        {
            let mut pass = encoder.begin_render_pass(&gpu::RenderPassDescriptor {
                label: Some("portrait core and fringe"),
                timestamp_writes: color_time,
                color_attachments: &[
                    color(&self.hdr, gpu::StoreOp::Store),
                    color(&self.aux, gpu::StoreOp::Discard),
                ],
                depth_stencil_attachment: depth(gpu::LoadOp::Load, gpu::StoreOp::Discard),
                ..Default::default()
            });
            for draw in scene.draws {
                let pipeline = match draw.surface {
                    Body(body) => DrawVariant::Steady.color_pipeline(body),
                    Card(_) => "organic_card_core",
                    EyeFilm => continue,
                };
                scene.draw(&mut pass, draw, pipeline);
            }
            for draw in scene.draws {
                let pipeline = match draw.surface {
                    Body(_) => continue,
                    Card(_) => "organic_card_fringe",
                    EyeFilm => "organic_eye_film",
                };
                scene.draw(&mut pass, draw, pipeline);
            }
        }
        {
            let mut pass = encoder.begin_render_pass(&gpu::RenderPassDescriptor {
                label: Some("portrait tonemap"),
                color_attachments: &[color(&self.output_view, gpu::StoreOp::Store)],
                timestamp_writes: tone_time,
                ..Default::default()
            });
            pass.set_pipeline(&self.tonemap);
            pass.set_bind_group(0, scene.frame, &[]);
            pass.set_bind_group(1, &self.empty, &[]);
            pass.set_bind_group(2, &self.empty, &[]);
            pass.set_bind_group(3, &self.source, &[]);
            pass.set_viewport(0., 0., TILE as f32, TILE as f32, 0., 1.);
            pass.draw(0..3, 0..1);
        }
        let mut dst = self.tile_atlas.as_image_copy();
        dst.origin = origin;
        encoder.copy_texture_to_texture(
            self.output.as_image_copy(),
            dst,
            gpu::Extent3d {
                width: TILE,
                height: TILE,
                depth_or_array_layers: 1,
            },
        );
        Ok(())
    }
}

pub(crate) fn encode_portrait(_encoder: &mut gpu::CommandEncoder, _active_count: usize) {}
