use super::{UiCompiler, UiScenePlan, UiView};
use crate::pipeline::{
    build_pipeline, ColorTargetDesc, CoverageMode, DepthMode, LayoutId, PipelineDesc,
    PipelineError, VertexLayout, LAYOUT_DESCS,
};
use std::collections::BTreeMap;
use wgpu::{self as g, util::DeviceExt, BindingResource as Resource, TextureFormat as Format};

pub struct UiScenePipeline {
    pipeline: g::RenderPipeline,
    format: Format,
    layouts: [g::BindGroupLayout; 4],
    empty: g::BindGroup,
    sampler: g::Sampler,
}
#[derive(Clone, Debug)]
pub(super) struct Bindings {
    pipeline: g::RenderPipeline,
    target: g::TextureView,
    fixed: [g::BindGroup; 3],
    views: BTreeMap<UiView, g::BindGroup>,
}

/// Sample resources are concrete single-layer textures. Keeping their handles
/// until binding allows validation against the destination before creating views.
pub struct UiTextures {
    glyph_r8: g::Texture,
    mtsdf: g::Texture,
    fallback: g::Texture,
    pub cmap_lut: g::Texture,
    pub portrait: Option<g::Texture>,
    pub image: Option<g::Texture>,
    pub heatmap: Option<g::Texture>,
    /// Live portrait targets, scatter buffers and other externally held UI allocations.
    pub reserved_bytes: u64,
}

fn texture(
    d: &g::Device,
    q: &g::Queue,
    format: Format,
    [width, height]: [u32; 2],
    bytes: &[u8],
) -> g::Texture {
    d.create_texture_with_data(
        q,
        &g::TextureDescriptor {
            label: Some("ui_scene"),
            size: g::Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: g::TextureDimension::D2,
            format,
            usage: g::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        g::util::TextureDataOrder::LayerMajor,
        bytes,
    )
}

/// Explicit sentinel values and non-finite input are missing. All other
/// samples round to a finite half distinct from the sentinel.
pub fn heatmap_texture(d: &g::Device, q: &g::Queue, size: [u32; 2], values: &[f32]) -> g::Texture {
    use strata_ui::chart::{clamp_heatmap_r16, HEATMAP_MISSING_SENTINEL};
    assert_eq!(size[0] as usize * size[1] as usize, values.len());
    let half: Vec<_> = values
        .iter()
        .map(|&v| {
            crate::f32_to_f16_bits(if v == HEATMAP_MISSING_SENTINEL {
                v
            } else {
                clamp_heatmap_r16(v)
            })
        })
        .collect();
    texture(d, q, Format::R16Float, size, bytemuck::cast_slice(&half))
}

impl UiTextures {
    /// Upload the boot atlas and a caller-supplied 256 by 8 linear RGBA palette.
    pub fn new(
        d: &g::Device,
        q: &g::Queue,
        compiler: &UiCompiler<'_>,
        lut: &[[[u8; 4]; 256]; 8],
    ) -> Self {
        let atlas = &compiler.glyphs.atlas;
        let page = &compiler.mtsdf;
        Self {
            glyph_r8: texture(
                d,
                q,
                Format::R8Unorm,
                [atlas.width, atlas.height],
                atlas.pixels(),
            ),
            mtsdf: texture(d, q, Format::Rgba8Unorm, [page.edge_px; 2], page.pixels()),
            fallback: texture(d, q, Format::R16Float, [1; 2], &[0, 0]),
            cmap_lut: texture(
                d,
                q,
                Format::Rgba8Unorm,
                [256, 8],
                bytemuck::cast_slice(lut),
            ),
            portrait: None,
            image: None,
            heatmap: None,
            reserved_bytes: 0,
        }
    }

    /// Count the native pass buffers and sampled textures, excluding the shared surface.
    pub fn pool_bytes(&self, plan: &UiScenePlan) -> u64 {
        let mut textures = Vec::with_capacity(7);
        textures.extend([&self.glyph_r8, &self.mtsdf, &self.cmap_lut, &self.fallback]);
        textures.extend(self.portrait.iter().chain(&self.heatmap).chain(&self.image));
        textures.sort_unstable();
        textures.dedup();
        let mut bytes = 64
            + std::mem::size_of_val(plan.instances.as_slice()) as u64
            + std::mem::size_of_val(plan.canvases.as_slice()) as u64;
        for tex in textures {
            let bpp = u64::from(tex.format().block_copy_size(None).unwrap_or(16));
            for mip in 0..tex.mip_level_count() {
                let w = (tex.width() >> mip).max(1);
                let h = (tex.height() >> mip).max(1);
                bytes += u64::from(w) * u64::from(h) * bpp;
            }
        }
        bytes.saturating_add(self.reserved_bytes)
    }

    /// Call once after each prepare. Existing pixel coordinates survive growth.
    pub fn sync_glyphs(&mut self, d: &g::Device, q: &g::Queue, compiler: &UiCompiler<'_>) {
        let atlas = &compiler.glyphs.atlas;
        if self.glyph_r8.width() != atlas.width {
            self.glyph_r8 = texture(
                d,
                q,
                Format::R8Unorm,
                [atlas.width, atlas.height],
                atlas.pixels(),
            );
        } else {
            for mask in compiler.glyphs.updates() {
                let [x, y] = mask.origin;
                let [width, height] = mask.size;
                let start = (y * atlas.width + x) as usize;
                let end = start + ((height - 1) * atlas.width + width) as usize;
                let mut dst = self.glyph_r8.as_image_copy();
                dst.origin = g::Origin3d { x, y, z: 0 };
                q.write_texture(
                    dst,
                    &atlas.pixels()[start..end],
                    g::TexelCopyBufferLayout {
                        offset: 0,
                        bytes_per_row: Some(atlas.width),
                        rows_per_image: None,
                    },
                    g::Extent3d {
                        width,
                        height,
                        depth_or_array_layers: 1,
                    },
                );
            }
        }
    }
}

fn group(d: &g::Device, layout: &g::BindGroupLayout, resources: &[Resource<'_>]) -> g::BindGroup {
    let entries: Vec<_> = resources
        .iter()
        .cloned()
        .enumerate()
        .map(|(i, resource)| g::BindGroupEntry {
            binding: i as u32,
            resource,
        })
        .collect();
    d.create_bind_group(&g::BindGroupDescriptor {
        label: Some("ui_scene"),
        layout,
        entries: &entries,
    })
}

impl UiScenePipeline {
    pub fn new(d: &g::Device, format: Format) -> Result<Self, PipelineError> {
        let layouts = [
            LayoutId::UiSceneG0,
            LayoutId::UiSceneG1,
            LayoutId::Empty,
            LayoutId::UiSceneG3,
        ]
        .map(|id| {
            LAYOUT_DESCS
                .iter()
                .find(|row| row.id == id)
                .unwrap()
                .build(d)
        });
        let layout = d.create_pipeline_layout(&g::PipelineLayoutDescriptor {
            label: Some("ui_scene"),
            bind_group_layouts: &layouts.each_ref(),
            push_constant_ranges: &[],
        });
        let module =
            crate::shading::create_module(d, "ui_scene", include_str!("../wgsl/ui_scene.wgsl"));
        let pipeline = build_pipeline(
            d,
            &PipelineDesc {
                label: "ui_scene",
                module: &module,
                vertex_entry: "vs",
                fragment_entry: Some("fs"),
                layout: &layout,
                vertex_layout: VertexLayout::None,
                depth: DepthMode::Off,
                depth_bias: Default::default(),
                coverage: CoverageMode::Blend,
                sample_count: 1,
                cull_mode: None,
                color_targets: &[ColorTargetDesc {
                    format,
                    blend: Some(g::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                    write_mask: g::ColorWrites::ALL,
                }],
            },
        )?;
        let empty = group(d, &layouts[2], &[]);
        let sampler = d.create_sampler(&g::SamplerDescriptor {
            min_filter: g::FilterMode::Linear,
            mag_filter: g::FilterMode::Linear,
            ..Default::default()
        });
        Ok(Self {
            pipeline,
            format,
            layouts,
            empty,
            sampler,
        })
    }

    /// Freeze the render target together with the checked sample views.
    pub fn upload(
        &self,
        d: &g::Device,
        plan: &mut UiScenePlan,
        target: &g::Texture,
        t: &UiTextures,
    ) -> Result<(), &'static str> {
        plan.bindings = None;
        if plan.is_empty() {
            return Ok(());
        }
        if target.format() != self.format
            || target.dimension() != g::TextureDimension::D2
            || target.depth_or_array_layers() != 1
            || target.sample_count() != 1
            || [target.width(), target.height()] != plan.surface_px
            || !target.usage().contains(g::TextureUsages::RENDER_ATTACHMENT)
        {
            return Err("incompatible UI target");
        }
        let view = |tex: &g::Texture, format| {
            if tex == target {
                return Err("cannot sample active attachment");
            }
            if tex.format() != format
                || tex.dimension() != g::TextureDimension::D2
                || tex.depth_or_array_layers() != 1
                || tex.sample_count() != 1
                || !tex.usage().contains(g::TextureUsages::TEXTURE_BINDING)
            {
                return Err("incompatible UI sample texture");
            }
            Ok(tex.create_view(&Default::default()))
        };
        let mut views = BTreeMap::new();
        for run in &plan.runs {
            if views.contains_key(&run.view) {
                continue;
            }
            let (tex, format) = match run.view {
                UiView::None => (&t.fallback, Format::R16Float),
                UiView::PortraitAtlas => (
                    t.portrait.as_ref().ok_or("missing portrait")?,
                    Format::Rgba8UnormSrgb,
                ),
                UiView::ImageAtlas => (
                    t.image.as_ref().ok_or("missing image")?,
                    Format::Rgba8UnormSrgb,
                ),
                UiView::HeatmapR16F => (
                    t.heatmap.as_ref().ok_or("missing heatmap")?,
                    Format::R16Float,
                ),
            };
            let v = view(tex, format)?;
            views.insert(
                run.view,
                group(
                    d,
                    &self.layouts[3],
                    &[Resource::TextureView(&v), Resource::Sampler(&self.sampler)],
                ),
            );
        }
        if t.pool_bytes(plan) > crate::portrait::UI_POOL_WATERMARK_MAX_BYTES {
            return Err("UI pool exceeds 12 MiB");
        }
        let buffer = |contents: &[u8], usage| {
            d.create_buffer_init(&g::util::BufferInitDescriptor {
                label: Some("ui_scene"),
                contents,
                usage,
            })
        };
        let g0 = group(
            d,
            &self.layouts[0],
            &[
                buffer(
                    bytemuck::cast_slice(&glam::Mat4::IDENTITY.to_cols_array()),
                    g::BufferUsages::UNIFORM,
                )
                .as_entire_binding(),
                buffer(
                    bytemuck::cast_slice(&plan.instances),
                    g::BufferUsages::STORAGE,
                )
                .as_entire_binding(),
                buffer(
                    bytemuck::cast_slice(&plan.canvases),
                    g::BufferUsages::STORAGE,
                )
                .as_entire_binding(),
            ],
        );
        let g1 = group(
            d,
            &self.layouts[1],
            &[
                Resource::TextureView(&view(&t.glyph_r8, Format::R8Unorm)?),
                Resource::TextureView(&view(&t.mtsdf, Format::Rgba8Unorm)?),
                Resource::TextureView(&view(&t.cmap_lut, Format::Rgba8Unorm)?),
                Resource::Sampler(&self.sampler),
            ],
        );
        plan.bindings = Some(Bindings {
            pipeline: self.pipeline.clone(),
            target: target.create_view(&Default::default()),
            fixed: [g0, g1, self.empty.clone()],
            views,
        });
        Ok(())
    }
}

impl UiScenePlan {
    pub fn render(
        &self,
        encoder: &mut g::CommandEncoder,
        load: g::LoadOp<g::Color>,
        timestamp_writes: Option<g::RenderPassTimestampWrites<'_>>,
    ) {
        if self.is_empty() {
            return;
        }
        let bindings = self
            .bindings
            .as_ref()
            .expect("upload UI plan before rendering");
        let mut pass = encoder.begin_render_pass(&g::RenderPassDescriptor {
            label: Some("ui_scene"),
            color_attachments: &[Some(g::RenderPassColorAttachment {
                view: &bindings.target,
                resolve_target: None,
                ops: g::Operations {
                    load,
                    store: g::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes,
            occlusion_query_set: None,
        });
        encode_ui_scene(&mut pass, self)
    }
}

pub(crate) fn encode_ui_scene(pass: &mut g::RenderPass<'_>, plan: &UiScenePlan) {
    let Some(b) = &plan.bindings else { return };
    pass.set_pipeline(&b.pipeline);
    for (i, group) in b.fixed.iter().enumerate() {
        pass.set_bind_group(i as u32, group, &[]);
    }
    for run in &plan.runs {
        pass.set_bind_group(3, &b.views[&run.view], &[]);
        pass.draw(0..6, run.instances.clone());
    }
}
