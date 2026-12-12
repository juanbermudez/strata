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
    d.create_shader_module(g::ShaderModuleDescriptor {
        label: None,
        source: g::ShaderSource::Wgsl(src.into()),
    })
}
pub(crate) fn layout(d: &g::Device, types: &[g::BindingType]) -> g::BindGroupLayout {
    let entries: Vec<_> = types
        .iter()
        .enumerate()
        .map(|(i, ty)| g::BindGroupLayoutEntry {
            binding: i as u32,
            visibility: g::ShaderStages::VERTEX_FRAGMENT,
            ty: *ty,
            count: None,
        })
        .collect();
    d.create_bind_group_layout(&g::BindGroupLayoutDescriptor {
        label: None,
        entries: &entries,
    })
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
pub(crate) fn sampled(dim: g::TextureViewDimension, depth: bool) -> g::BindingType {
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
impl Pipeline<'_> {
    pub fn build(
        self,
        d: &g::Device,
        l: &g::PipelineLayout,
        m: &g::ShaderModule,
    ) -> g::RenderPipeline {
        let attrs =
            g::vertex_attr_array![0=>Float32x3,1=>Float32x3,2=>Snorm16x4,3=>Float32x2,4=>Unorm8x4];
        let buffers = [g::VertexBufferLayout {
            array_stride: 44,
            step_mode: g::VertexStepMode::Vertex,
            attributes: &attrs,
        }];
        let single_color_in_mrt = matches!(self.fragment, Some("decal_fs" | "volumetric_upsample"));
        let thermal_red_only = matches!(self.fragment, Some("fx" | "cone_volume"));
        let targets: Vec<_> = self
            .targets
            .iter()
            .enumerate()
            .map(|(idx, &format)| {
                if idx == 1 && single_color_in_mrt {
                    return Some(g::ColorTargetState {
                        format,
                        blend: None,
                        write_mask: g::ColorWrites::empty(),
                    });
                }
                Some(g::ColorTargetState {
                    format,
                    blend: self.blend,
                    write_mask: if idx == 1 && thermal_red_only {
                        g::ColorWrites::RED
                    } else {
                        g::ColorWrites::ALL
                    },
                })
            })
            .collect();
        d.create_render_pipeline(&g::RenderPipelineDescriptor {
            label: self.fragment.or(Some(self.vertex)),
            layout: Some(l),
            vertex: g::VertexState {
                module: m,
                entry_point: Some(self.vertex),
                compilation_options: Default::default(),
                buffers: if matches!(self.vertex, "screen" | "vs") {
                    &[]
                } else {
                    &buffers
                },
            },
            fragment: self.fragment.map(|fs| g::FragmentState {
                module: m,
                entry_point: Some(fs),
                compilation_options: Default::default(),
                targets: &targets,
            }),
            primitive: g::PrimitiveState {
                cull_mode: self.cull,
                ..Default::default()
            },
            depth_stencil: self.depth.map(|write| g::DepthStencilState {
                format: DEPTH,
                depth_write_enabled: write,
                depth_compare: if matches!(self.fragment, Some("volumetric_upsample" | "cone_volume")) {
                    g::CompareFunction::Always
                } else if self.fragment == Some("decal_fs") {
                    g::CompareFunction::GreaterEqual
                } else if !write
                    && matches!(
                        self.fragment,
                        Some("pbr_opaque" | "terrain" | "terrain_layered")
                    )
                {
                    g::CompareFunction::Equal
                } else {
                    g::CompareFunction::LessEqual
                },
                stencil: Default::default(),
                bias: if matches!(self.vertex, "shadow_vertex" | "shadow_alpha_vertex_wind") {
                    g::DepthBiasState {
                        constant: 2,
                        slope_scale: 1.5,
                        clamp: 0.,
                    }
                } else {
                    Default::default()
                },
            }),
            multisample: g::MultisampleState {
                count: self.samples,
                ..Default::default()
            },
            multiview: None,
            cache: None,
        })
    }
}
