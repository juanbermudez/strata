//! Local fog with depth: soft clouds added up in a grid of cells in front of the eye.
//!
//! `fog_fill` finds the density and light of every cell, `fog_sum` adds them along each
//! ray, and one full-screen draw lays the result over the opaque scene along with the
//! shadow the clouds cast. Particles read the same grid at their own depth. Nothing runs
//! while no cloud is alive.
use crate::{
    gpu_particles::{entry, every_stage_world_layout},
    pipeline::{
        create_pipeline, ColorTargetDesc, CoverageMode, DepthMode, PipelineDesc, VertexLayout,
    },
    shading::*,
    vfx::FogVolume3D,
    PointLight3D,
};
use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use wgpu as g;

/// Clouds drawn in one frame. The nearest ones win.
pub const MAX_FOG_VOLUMES: usize = 64;
const MAX_FOG_LIGHTS: usize = 32;
/// Cells across, down and deep.
const GRID: [u32; 3] = [128, 72, 96];

pub(crate) const FOG_VOLUMES: &str = concat!(
    include_str!("wgsl/frame.wgsl"),
    include_str!("wgsl/world_base.wgsl"),
    include_str!("wgsl/fog_grid.wgsl"),
    include_str!("wgsl/fog_volumes.wgsl")
);

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct FogVolumeGpu {
    center_density: [f32; 4],
    size_grain: [f32; 4],
    color_break: [f32; 4],
    glow_shadow: [f32; 4],
    flow: [f32; 4],
}

impl FogVolumeGpu {
    fn new(v: &FogVolume3D, wind: Vec3) -> Self {
        let carried = wind * v.wind_seconds;
        Self {
            center_density: (v.center + carried).extend(v.density).into(),
            size_grain: v
                .half_size
                .max(Vec3::splat(0.01))
                .extend(v.grain.max(0.05))
                .into(),
            color_break: v.color.extend(v.break_up).into(),
            glow_shadow: v.glow.extend(v.shadow).into(),
            flow: (carried + Vec3::Y * v.climbed).extend(v.variation).into(),
        }
    }
}

fn pack(clouds: &[FogVolume3D], wind: Vec3, eye: Vec3) -> Vec<FogVolumeGpu> {
    let mut seen: Vec<_> = clouds.iter().filter(|v| v.density > 1e-4).collect();
    if seen.len() > MAX_FOG_VOLUMES {
        seen.sort_by(|a, b| {
            let d = |v: &FogVolume3D| v.center.distance_squared(eye);
            d(a).total_cmp(&d(b))
        });
        seen.truncate(MAX_FOG_VOLUMES);
    }
    seen.iter().map(|v| FogVolumeGpu::new(v, wind)).collect()
}

pub(crate) struct FogVolumes {
    volumes: g::Buffer,
    lights: g::Buffer,
    params: g::Buffer,
    cells: g::TextureView,
    summed: g::TextureView,
    frame_layout: g::BindGroupLayout,
    grid_layout: g::BindGroupLayout,
    over_layout: g::BindGroupLayout,
    pub world_layout: g::BindGroupLayout,
    empty: g::BindGroup,
    fill: g::ComputePipeline,
    sum: g::ComputePipeline,
    over: g::RenderPipeline,
    count: usize,
}

impl FogVolumes {
    pub fn new(d: &g::Device, samples: u32) -> Self {
        use g::ShaderStages as S;
        use g::TextureViewDimension as D;
        let layout = |label, entries: &[g::BindGroupLayoutEntry]| {
            d.create_bind_group_layout(&g::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        let buffer_of = |label, size: usize, usage| {
            d.create_buffer(&g::BufferDescriptor {
                label: Some(label),
                size: size as u64,
                usage: usage | g::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            })
        };
        let volumes = buffer_of(
            "fog volumes",
            MAX_FOG_VOLUMES * size_of::<FogVolumeGpu>(),
            g::BufferUsages::STORAGE,
        );
        let lights = buffer_of(
            "fog lights",
            MAX_FOG_LIGHTS * size_of::<PointLight3D>(),
            g::BufferUsages::STORAGE,
        );
        let params = buffer_of("fog params", 16, g::BufferUsages::UNIFORM);
        let grid = |label| {
            d.create_texture(&g::TextureDescriptor {
                label: Some(label),
                size: g::Extent3d {
                    width: GRID[0],
                    height: GRID[1],
                    depth_or_array_layers: GRID[2],
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: g::TextureDimension::D3,
                format: HDR,
                usage: g::TextureUsages::STORAGE_BINDING | g::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            })
            .create_view(&Default::default())
        };
        let (cells, summed) = (grid("fog cells"), grid("fog summed"));
        let write = g::BindingType::StorageTexture {
            access: g::StorageTextureAccess::WriteOnly,
            format: HDR,
            view_dimension: D::D3,
        };
        let both = S::COMPUTE | S::FRAGMENT;
        let mut shared = vec![
            entry(10, both, buffer(true)),
            entry(11, both, buffer(false)),
            entry(12, S::COMPUTE, buffer(true)),
            entry(14, both, sampled(D::D3, false)),
            entry(9, both, buffer(false)),
        ];
        let over_layout = layout("fog over", &shared);
        shared.push(entry(13, S::COMPUTE, write));
        let grid_layout = layout("fog grid", &shared);
        let frame_layout = layout("fog frame", &[entry(0, both | S::VERTEX, buffer(false))]);
        let world_layout = every_stage_world_layout(d);
        let empty_layout = layout("fog empty", &[]);
        let source = module(d, FOG_VOLUMES);
        let grid_pipes = pipeline_layout(
            d,
            &[&frame_layout, &grid_layout, &empty_layout, &world_layout],
        );
        let compute = |name: &str| {
            d.create_compute_pipeline(&g::ComputePipelineDescriptor {
                label: Some(name),
                layout: Some(&grid_pipes),
                module: &source,
                entry_point: Some(name),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let keep = |src, dst| g::BlendComponent {
            src_factor: src,
            dst_factor: dst,
            operation: g::BlendOperation::Add,
        };
        let over = create_pipeline(
            d,
            &PipelineDesc {
                label: "fog over",
                module: &source,
                vertex_entry: "screen",
                fragment_entry: Some("fog_over"),
                layout: &pipeline_layout(
                    d,
                    &[&frame_layout, &over_layout, &empty_layout, &world_layout],
                ),
                vertex_layout: VertexLayout::None,
                depth: DepthMode::Test {
                    compare: g::CompareFunction::Always,
                    write: false,
                },
                depth_bias: Default::default(),
                coverage: CoverageMode::Blend,
                sample_count: samples,
                cull_mode: None,
                color_targets: &[
                    ColorTargetDesc {
                        format: scene_hdr(d),
                        blend: Some(g::BlendState {
                            color: keep(g::BlendFactor::One, g::BlendFactor::SrcAlpha),
                            alpha: keep(g::BlendFactor::Zero, g::BlendFactor::One),
                        }),
                        write_mask: g::ColorWrites::ALL,
                    },
                    ColorTargetDesc {
                        format: AUX,
                        blend: None,
                        write_mask: g::ColorWrites::empty(),
                    },
                ],
            },
        );
        Self {
            empty: bind(d, &empty_layout, &[]),
            fill: compute("fog_fill"),
            sum: compute("fog_sum"),
            over,
            volumes,
            lights,
            params,
            cells,
            summed,
            frame_layout,
            grid_layout,
            over_layout,
            world_layout,
            count: 0,
        }
    }

    /// Take this frame's clouds. `wind` is in metres per second.
    pub fn prepare(
        &mut self,
        q: &g::Queue,
        clouds: &[FogVolume3D],
        lights: &[PointLight3D],
        wind: Vec3,
        eye: Vec3,
    ) {
        let packed = pack(clouds, wind, eye);
        self.count = packed.len();
        if packed.is_empty() {
            return;
        }
        let lights = &lights[..lights.len().min(MAX_FOG_LIGHTS)];
        q.write_buffer(&self.volumes, 0, bytemuck::cast_slice(&packed));
        q.write_buffer(&self.lights, 0, bytemuck::cast_slice(lights));
        let counts = [packed.len() as u32, lights.len() as u32, 0, 0];
        q.write_buffer(&self.params, 0, bytemuck::cast_slice(&counts));
    }

    pub fn live(&self) -> bool {
        self.count > 0
    }

    /// Light in front of every cell, and the share that passes. See `fog_grid.wgsl`.
    pub fn grid(&self) -> &g::TextureView {
        &self.summed
    }

    /// Light the grid and add it up. `world` needs the sun shadow maps.
    pub fn simulate(
        &self,
        d: &g::Device,
        e: &mut g::CommandEncoder,
        frame: &g::Buffer,
        sh: &g::Buffer,
        world: &g::BindGroup,
    ) {
        let frame = bind(d, &self.frame_layout, &[frame.as_entire_binding()]);
        let fill = self.group(d, sh, &self.summed, Some(&self.cells));
        let sum = self.group(d, sh, &self.cells, Some(&self.summed));
        let mut p = e.begin_compute_pass(&g::ComputePassDescriptor {
            label: Some("fog volumes"),
            timestamp_writes: None,
        });
        p.set_bind_group(0, &frame, &[]);
        p.set_bind_group(2, &self.empty, &[]);
        p.set_bind_group(3, world, &[]);
        p.set_pipeline(&self.fill);
        p.set_bind_group(1, &fill, &[]);
        p.dispatch_workgroups(GRID[0] / 4, GRID[1] / 4, GRID[2] / 4);
        p.set_pipeline(&self.sum);
        p.set_bind_group(1, &sum, &[]);
        p.dispatch_workgroups(GRID[0] / 8, GRID[1] / 8, 1);
    }

    /// Groups for [`Self::draw`]. `world.depths` holds full-resolution depth.
    pub fn draw_groups(
        &self,
        d: &g::Device,
        frame: &g::Buffer,
        sh: &g::Buffer,
        world: g::BindGroup,
    ) -> [g::BindGroup; 3] {
        [
            bind(d, &self.frame_layout, &[frame.as_entire_binding()]),
            self.group(d, sh, &self.summed, None),
            world,
        ]
    }

    /// Lay the fog over the opaque scene.
    pub fn draw(&self, p: &mut g::RenderPass, [frame, fog, world]: &[g::BindGroup; 3]) {
        p.set_pipeline(&self.over);
        p.set_bind_group(0, frame, &[]);
        p.set_bind_group(1, fog, &[]);
        p.set_bind_group(2, &self.empty, &[]);
        p.set_bind_group(3, world, &[]);
        p.draw(0..3, 0..1);
    }

    fn group(
        &self,
        d: &g::Device,
        sh: &g::Buffer,
        read: &g::TextureView,
        write: Option<&g::TextureView>,
    ) -> g::BindGroup {
        let view = g::BindingResource::TextureView;
        let mut entries = vec![
            (9, sh.as_entire_binding()),
            (10, self.volumes.as_entire_binding()),
            (11, self.params.as_entire_binding()),
            (12, self.lights.as_entire_binding()),
            (14, view(read)),
        ];
        entries.extend(write.map(|w| (13, view(w))));
        let entries: Vec<_> = entries
            .into_iter()
            .map(|(binding, resource)| g::BindGroupEntry { binding, resource })
            .collect();
        d.create_bind_group(&g::BindGroupDescriptor {
            label: Some("fog grid"),
            layout: match write {
                Some(_) => &self.grid_layout,
                None => &self.over_layout,
            },
            entries: &entries,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_frame_keeps_the_nearest_clouds_and_wind_carries_them() {
        let clouds: Vec<_> = (0..100)
            .rev()
            .map(|i| FogVolume3D {
                center: Vec3::X * i as f32,
                half_size: Vec3::ONE,
                density: 1.,
                wind_seconds: 2.,
                ..Default::default()
            })
            .collect();
        let packed = pack(&clouds, Vec3::Z * 3., Vec3::ZERO);
        assert_eq!(packed.len(), MAX_FOG_VOLUMES);
        assert!(packed.iter().all(|v| v.center_density[0] < 64.));
        assert!(packed.iter().all(|v| v.center_density[2] == 6.));
    }

    #[test]
    fn a_cloud_with_nothing_in_it_costs_nothing() {
        assert!(pack(&[FogVolume3D::default()], Vec3::ZERO, Vec3::ZERO).is_empty());
    }
}
