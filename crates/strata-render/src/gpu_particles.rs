//! The live particle pool: simulated by compute, sorted and drawn indirectly.
//!
//! The CPU decides which slot every new particle takes, by walking a ring, so a frame is
//! reproducible and needs no allocation on the GPU. When a ring wraps, the oldest
//! particles give way first. Short and long lived particles use separate rings, so a
//! shower of sparks cannot erase smoke that should linger.
//!
//! Each frame runs `spawn`, `update`, `scan` and `scatter`. `update` integrates forces and
//! collides against this frame's depth. `scan` and `scatter` counting-sort the visible
//! particles by view depth and write one indirect draw per depth slab, so the renderer can
//! draw other transparent effects between slabs.
use crate::{
    pipeline::{
        create_pipeline, ColorTargetDesc, CoverageMode, DepthMode, PipelineDesc, VertexLayout,
    },
    shading::*,
    vfx::{ParticleEmitter3D, ParticlesLayer},
};
use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use std::{collections::HashMap, sync::Arc};
use wgpu as g;

/// Slots for particles that live under [`LONG_LIFE_SEC`].
pub const SHORT_PARTICLES: u32 = 24_576;
/// Slots for particles that linger.
pub const LONG_PARTICLES: u32 = 8_192;
pub const MAX_PARTICLES: u32 = SHORT_PARTICLES + LONG_PARTICLES;
/// Particles born in one frame. The rest are dropped.
pub const MAX_PARTICLE_SPAWNS: usize = 4_096;
pub const MAX_PARTICLE_EMITTERS: usize = 256;
const MAX_DEFS: usize = 256;
pub const LONG_LIFE_SEC: f32 = 2.5;
/// Depth-sorted groups that other transparent effects can be drawn between.
pub const PARTICLE_SLABS: usize = 8;
const SORT_BUCKETS: u32 = 4_096;
const SORT_NEAR_M: f32 = 0.4;
const SORT_FAR_M: f32 = 400.;
/// An emitter unseen this long is forgotten.
const FORGET_SEC: f32 = 10.;
/// A larger jump in scene time, or any step back, starts the pool afresh.
const MAX_GAP_SEC: f32 = 1.;

pub const PARTICLE_SIM: &str = concat!(
    include_str!("wgsl/frame.wgsl"),
    include_str!("wgsl/world_base.wgsl"),
    include_str!("wgsl/particles.wgsl"),
    include_str!("wgsl/particles_sim.wgsl")
);
pub const PARTICLE_DRAW: &str = concat!(
    include_str!("wgsl/frame.wgsl"),
    include_str!("wgsl/world_base.wgsl"),
    include_str!("wgsl/shield.wgsl"),
    include_str!("wgsl/fire_smoke.wgsl"),
    include_str!("wgsl/fog_grid.wgsl"),
    include_str!("wgsl/particles.wgsl"),
    include_str!("wgsl/particles_draw.wgsl")
);

/// One particle as the shaders store it.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuParticle64B {
    pub position: [f32; 3],
    /// Negative until the first update: the time still owed since birth.
    pub age: f32,
    pub velocity: [f32; 3],
    pub life: f32,
    pub tint: [f32; 3],
    pub size: f32,
    pub angle: f32,
    pub floor_y: f32,
    pub seed: u32,
    pub def: u32,
}

/// A `particles` layer packed for the shaders.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ParticleDefGpu {
    /// Sprite, collide flag, spawn shape, launch direction.
    pub kind: [u32; 4],
    pub life_speed: [f32; 4],
    /// Size min and max, spawn radius, cosine of the launch cone.
    pub birth: [f32; 4],
    /// Gravity, drag, wind share, buoyancy.
    pub motion: [f32; 4],
    /// Turbulence speed, swirls per metre, bounce, friction.
    pub contact: [f32; 4],
    pub color: [f32; 4],
    pub color_end: [f32; 4],
    /// Kelvin at birth and death, glow, opacity.
    pub heat: [f32; 4],
    /// Streak seconds, spin, inherited velocity.
    pub misc: [f32; 4],
    pub size_curve: [f32; 8],
    pub opacity_curve: [f32; 8],
}

impl ParticleDefGpu {
    fn new(l: &ParticlesLayer) -> Self {
        let baked = |c: &crate::vfx::Curve| std::array::from_fn(|i| c.at(i as f32 / 7.));
        Self {
            kind: [
                l.sprite as u32,
                l.collide as u32,
                l.shape as u32,
                l.direction as u32,
            ],
            life_speed: [l.life[0], l.life[1], l.speed[0], l.speed[1]],
            birth: [
                l.size[0],
                l.size[1],
                l.spawn_radius,
                l.cone.to_radians().cos(),
            ],
            motion: [l.gravity, l.drag, l.wind, l.buoyancy],
            contact: [
                l.turbulence,
                1. / l.turbulence_scale.max(0.01),
                l.bounce,
                l.friction,
            ],
            color: l.color.extend(l.surface_tint).into(),
            color_end: l.color_end.unwrap_or(l.color).extend(0.).into(),
            heat: [l.temperature[0], l.temperature[1], l.emission, l.opacity],
            misc: [l.stretch, l.spin, l.inherit_velocity, 0.],
            size_curve: baked(&l.size_over_life),
            opacity_curve: baked(&l.opacity_over_life),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ParticleEmitterGpu {
    origin_floor: [f32; 4],
    /// Where the emitter was last frame, and the seconds between the two.
    previous_dt: [f32; 4],
    direction_strength: [f32; 4],
    velocity_wet: [f32; 4],
    surface: [f32; 4],
    /// Def index and the two halves of the emitter key.
    ids: [u32; 4],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, Pod, Zeroable)]
struct StepParams {
    /// Spawn count, slots, buckets, slabs.
    counts: [u32; 4],
    /// Seconds, near depth, buckets per e-fold of depth.
    step: [f32; 4],
}

/// Slot, emitter index, ordinal within the emitter, seconds since birth.
type Spawn = [u32; 4];

struct EmitterState {
    emitted: u32,
    origin: Vec3,
    seen: f32,
}

/// The CPU half of the pool: who is born this frame and where they go.
#[derive(Default)]
pub struct ParticleSchedule {
    time: Option<f32>,
    cursors: [u32; 2],
    emitters: HashMap<(u64, usize), EmitterState>,
    defs: Vec<Arc<ParticlesLayer>>,
    /// Scene time after which every particle is dead.
    busy_until: f32,
    spawns: Vec<Spawn>,
    batch: Vec<ParticleEmitterGpu>,
    dropped: u64,
}

/// What the GPU has to do for one frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ParticleStep {
    pub dt: f32,
    pub spawned: u32,
    /// The pool must forget everything first.
    pub reset: bool,
    /// Something may still be alive.
    pub live: bool,
    new_defs: usize,
}

impl ParticleSchedule {
    /// Particles that could not be born because a frame asked for too many.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    fn def_index(&mut self, layer: &Arc<ParticlesLayer>) -> Option<u32> {
        let found = self.defs.iter().position(|d| Arc::ptr_eq(d, layer));
        if found.is_none() && self.defs.len() < MAX_DEFS {
            self.defs.push(layer.clone());
            return Some(self.defs.len() as u32 - 1);
        }
        found.map(|i| i as u32)
    }

    /// Advance to `time` with these emitters alive. Rendering the same time twice is free.
    pub fn plan(&mut self, time: f32, emitters: &[ParticleEmitter3D]) -> ParticleStep {
        self.spawns.clear();
        self.batch.clear();
        let gap = self.time.map_or(0., |t| time - t);
        // A full definition table only happens while recipes are being edited live.
        let full = self.defs.len() == MAX_DEFS
            && emitters
                .iter()
                .any(|e| !self.defs.iter().any(|d| Arc::ptr_eq(d, &e.layer)));
        let reset = !(0. ..=MAX_GAP_SEC).contains(&gap) || full;
        if reset {
            *self = Self {
                dropped: self.dropped,
                ..Default::default()
            };
        }
        let dt = if reset { 0. } else { gap };
        self.time = Some(time);
        let known_defs = self.defs.len();
        for e in emitters {
            if self.batch.len() == MAX_PARTICLE_EMITTERS {
                break;
            }
            // Two recipes may play with one seed.
            let key = (e.key, Arc::as_ptr(&e.layer) as usize);
            let state = self.emitters.get(&key);
            let (had, from) = state.map_or((0, e.origin), |s| (s.emitted, s.origin));
            let first = state.is_none();
            self.emitters.insert(
                key,
                EmitterState {
                    emitted: e.emitted.max(had),
                    origin: e.origin,
                    seen: time,
                },
            );
            let fresh = e.emitted.saturating_sub(had);
            if fresh == 0 {
                continue;
            }
            let Some(def) = self.def_index(&e.layer) else {
                continue;
            };
            // Seconds over which these were born. A first sighting may be late.
            let span = if first { e.age } else { dt }.max(0.);
            let life = e.layer.life[1];
            let ring = usize::from(life > LONG_LIFE_SEC);
            let (base, len) = [(0, SHORT_PARTICLES), (SHORT_PARTICLES, LONG_PARTICLES)][ring];
            let index = self.batch.len() as u32;
            let mut any = false;
            for k in 0..fresh {
                let since = span * (1. - (k as f32 + 0.5) / fresh as f32);
                if since >= life {
                    continue;
                }
                if self.spawns.len() == MAX_PARTICLE_SPAWNS {
                    self.dropped += u64::from(fresh - k);
                    break;
                }
                let slot = base + self.cursors[ring];
                self.cursors[ring] = (self.cursors[ring] + 1) % len;
                self.spawns.push([slot, index, had + k, since.to_bits()]);
                any = true;
            }
            if any {
                self.busy_until = self.busy_until.max(time + life);
                self.batch.push(ParticleEmitterGpu {
                    origin_floor: e.origin.extend(e.floor_y).into(),
                    previous_dt: from.extend(span).into(),
                    direction_strength: e.direction.extend(e.strength).into(),
                    velocity_wet: e.velocity.extend(e.surface.wetness).into(),
                    surface: e.surface.color.extend(0.).into(),
                    ids: [def, e.key as u32, (e.key >> 32) as u32, 0],
                });
            }
        }
        self.emitters.retain(|_, s| time - s.seen < FORGET_SEC);
        ParticleStep {
            dt,
            spawned: self.spawns.len() as u32,
            reset,
            live: time <= self.busy_until,
            new_defs: self.defs.len() - known_defs,
        }
    }
}

fn buckets_per_e_fold() -> f32 {
    SORT_BUCKETS as f32 / (SORT_FAR_M / SORT_NEAR_M).ln()
}

/// Bucket for a view depth: 0 is nearest.
fn depth_bucket(z: f32) -> u32 {
    ((z / SORT_NEAR_M).max(1.).ln() * buckets_per_e_fold()).min(SORT_BUCKETS as f32 - 1.) as u32
}

/// Slab a view depth falls in. Slab 0 is the farthest and is drawn first.
pub fn particle_slab(z: f32) -> usize {
    PARTICLE_SLABS - 1 - (depth_bucket(z) as usize * PARTICLE_SLABS / SORT_BUCKETS as usize)
}

struct Buffers {
    params: g::Buffer,
    defs: g::Buffer,
    emitters: g::Buffer,
    spawns: g::Buffer,
    particles: g::Buffer,
    histogram: g::Buffer,
    order: g::Buffer,
    args: g::Buffer,
    sim_group: g::BindGroup,
}

pub(crate) struct ParticleSystem {
    schedule: ParticleSchedule,
    buffers: Buffers,
    frame_layout: g::BindGroupLayout,
    draw_layout: g::BindGroupLayout,
    pub world_layout: g::BindGroupLayout,
    empty: g::BindGroup,
    spawn: g::ComputePipeline,
    update: g::ComputePipeline,
    scan: g::ComputePipeline,
    scatter: g::ComputePipeline,
    draw: g::RenderPipeline,
    step: ParticleStep,
}

pub(crate) const fn entry(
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

const RW: g::BindingType = g::BindingType::Buffer {
    ty: g::BufferBindingType::Storage { read_only: false },
    has_dynamic_offset: false,
    min_binding_size: None,
};

/// Same slots as the shared world group, but readable from every stage.
pub(crate) fn every_stage_world_layout(d: &g::Device) -> g::BindGroupLayout {
    use g::TextureViewDimension as D;
    let all = g::ShaderStages::VERTEX_FRAGMENT | g::ShaderStages::COMPUTE;
    let flat = sampled(D::D2, false);
    let slots = [
        sampled(D::D2Array, true),
        g::BindingType::Sampler(g::SamplerBindingType::Comparison),
        flat,
        g::BindingType::Sampler(g::SamplerBindingType::Filtering),
        flat,
        sampled(D::D3, false),
        sampled(D::D2Array, false),
        flat,
        flat,
        sampled(D::D2, true),
        buffer(true),
        buffer(true),
    ];
    let entries: Vec<_> = (0..).zip(slots).map(|(i, ty)| entry(i, all, ty)).collect();
    d.create_bind_group_layout(&g::BindGroupLayoutDescriptor {
        label: Some("world for every stage"),
        entries: &entries,
    })
}

impl ParticleSystem {
    pub fn new(d: &g::Device, scene_layout: &g::BindGroupLayout, samples: u32) -> Self {
        use g::ShaderStages as S;
        let all = S::VERTEX_FRAGMENT | S::COMPUTE;
        let layout = |label, entries: &[g::BindGroupLayoutEntry]| {
            d.create_bind_group_layout(&g::BindGroupLayoutDescriptor {
                label: Some(label),
                entries,
            })
        };
        use g::TextureViewDimension as D;
        let filter = g::BindingType::Sampler(g::SamplerBindingType::Filtering);
        let frame_layout = layout("particle frame", &[entry(0, all, buffer(false))]);
        let sim_layout = layout(
            "particle pool",
            &[
                entry(10, S::COMPUTE, buffer(true)),
                entry(11, S::COMPUTE, RW),
                entry(12, S::COMPUTE, RW),
                entry(13, S::COMPUTE, buffer(true)),
                entry(14, S::COMPUTE, buffer(true)),
                entry(15, S::COMPUTE, RW),
                entry(16, S::COMPUTE, RW),
                entry(17, S::COMPUTE, buffer(false)),
            ],
        );
        let mut draw_entries = vec![entry(0, all, buffer(false))];
        draw_entries.extend((1..6).map(|i| entry(i, S::FRAGMENT, sampled(D::D2, false))));
        draw_entries.extend([
            entry(6, S::FRAGMENT, filter),
            entry(9, S::VERTEX_FRAGMENT, buffer(false)),
            entry(10, S::VERTEX_FRAGMENT, buffer(true)),
            entry(18, S::VERTEX, buffer(true)),
            entry(19, S::VERTEX, buffer(true)),
            entry(20, S::VERTEX, sampled(D::D3, false)),
        ]);
        let draw_layout = layout("particle draw", &draw_entries);
        let world_layout = every_stage_world_layout(d);
        let empty_layout = layout("particle empty", &[]);
        let sim_module = module(d, PARTICLE_SIM);
        let sim = pipeline_layout(
            d,
            &[&frame_layout, &sim_layout, &empty_layout, &world_layout],
        );
        let compute = |name: &str| {
            d.create_compute_pipeline(&g::ComputePipelineDescriptor {
                label: Some(name),
                layout: Some(&sim),
                module: &sim_module,
                entry_point: Some(name),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let storage = |label, size: u64, extra| {
            d.create_buffer(&g::BufferDescriptor {
                label: Some(label),
                size,
                usage: g::BufferUsages::STORAGE | g::BufferUsages::COPY_DST | extra,
                mapped_at_creation: false,
            })
        };
        let none = g::BufferUsages::empty();
        let bytes = |n: usize, stride: usize| (n * stride) as u64;
        let params = d.create_buffer(&g::BufferDescriptor {
            label: Some("particle step"),
            size: size_of::<StepParams>() as u64,
            usage: g::BufferUsages::UNIFORM | g::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let defs = storage(
            "particle defs",
            bytes(MAX_DEFS, size_of::<ParticleDefGpu>()),
            none,
        );
        let emitters = storage(
            "particle emitters",
            bytes(MAX_PARTICLE_EMITTERS, size_of::<ParticleEmitterGpu>()),
            none,
        );
        let spawns = storage(
            "particle births",
            bytes(MAX_PARTICLE_SPAWNS, size_of::<Spawn>()),
            none,
        );
        let particles = storage(
            "particles",
            bytes(MAX_PARTICLES as usize, size_of::<GpuParticle64B>()),
            none,
        );
        let histogram = storage("particle histogram", bytes(SORT_BUCKETS as usize, 4), none);
        // Sort key per slot, then the sorted slot list.
        let order = storage("particle order", bytes(MAX_PARTICLES as usize * 2, 4), none);
        let args = storage(
            "particle draws",
            bytes(PARTICLE_SLABS, 16),
            g::BufferUsages::INDIRECT,
        );
        let sim_group = d.create_bind_group(&g::BindGroupDescriptor {
            label: Some("particle pool"),
            layout: &sim_layout,
            entries: &[
                (10, &defs),
                (11, &particles),
                (12, &order),
                (13, &emitters),
                (14, &spawns),
                (15, &histogram),
                (16, &args),
                (17, &params),
            ]
            .map(|(binding, b)| g::BindGroupEntry {
                binding,
                resource: b.as_entire_binding(),
            }),
        });
        let draw = Self::draw_pipeline(
            d,
            &pipeline_layout(
                d,
                &[&frame_layout, &draw_layout, scene_layout, &world_layout],
            ),
            samples,
        );
        Self {
            schedule: Default::default(),
            empty: bind(d, &empty_layout, &[]),
            spawn: compute("spawn"),
            update: compute("update"),
            scan: compute("scan"),
            scatter: compute("scatter"),
            draw,
            step: Default::default(),
            frame_layout,
            draw_layout,
            world_layout,
            buffers: Buffers {
                params,
                defs,
                emitters,
                spawns,
                particles,
                histogram,
                order,
                args,
                sim_group,
            },
        }
    }

    fn draw_pipeline(d: &g::Device, layout: &g::PipelineLayout, samples: u32) -> g::RenderPipeline {
        let target = |format| ColorTargetDesc {
            format,
            blend: Some(g::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
            write_mask: g::ColorWrites::ALL,
        };
        create_pipeline(
            d,
            &PipelineDesc {
                label: "particles",
                module: &module(d, PARTICLE_DRAW),
                vertex_entry: "particle_vs",
                fragment_entry: Some("particle_fs"),
                layout,
                vertex_layout: VertexLayout::None,
                depth: DepthMode::Test {
                    compare: g::CompareFunction::LessEqual,
                    write: false,
                },
                depth_bias: Default::default(),
                coverage: CoverageMode::Blend,
                sample_count: samples,
                cull_mode: None,
                color_targets: &[target(scene_hdr(d)), target(AUX)],
            },
        )
    }

    pub fn schedule(&mut self, q: &g::Queue, time: f32, emitters: &[ParticleEmitter3D]) {
        let step = self.schedule.plan(time, emitters);
        self.step = step;
        if !step.live {
            return;
        }
        let s = &self.schedule;
        let b = &self.buffers;
        if step.new_defs > 0 {
            let first = s.defs.len() - step.new_defs;
            let packed: Vec<_> = s.defs[first..]
                .iter()
                .map(|l| ParticleDefGpu::new(l))
                .collect();
            let at = (first * size_of::<ParticleDefGpu>()) as u64;
            q.write_buffer(&b.defs, at, bytemuck::cast_slice(&packed));
        }
        if step.spawned > 0 {
            q.write_buffer(&b.emitters, 0, bytemuck::cast_slice(&s.batch));
            q.write_buffer(&b.spawns, 0, bytemuck::cast_slice(&s.spawns));
        }
        let params = StepParams {
            counts: [
                step.spawned,
                MAX_PARTICLES,
                SORT_BUCKETS,
                PARTICLE_SLABS as u32,
            ],
            step: [step.dt, SORT_NEAR_M, buckets_per_e_fold(), 0.],
        };
        q.write_buffer(&b.params, 0, bytemuck::bytes_of(&params));
    }

    /// Something may be on screen this frame.
    pub fn live(&self) -> bool {
        self.step.live
    }

    /// Move, collide and sort. `world.depths` holds half-resolution depth and normals.
    pub fn simulate(
        &self,
        d: &g::Device,
        e: &mut g::CommandEncoder,
        frame: &g::Buffer,
        world: &g::BindGroup,
    ) {
        let b = &self.buffers;
        if self.step.reset {
            e.clear_buffer(&b.particles, 0, None);
        }
        e.clear_buffer(&b.histogram, 0, None);
        let frame = bind(d, &self.frame_layout, &[frame.as_entire_binding()]);
        let mut p = e.begin_compute_pass(&g::ComputePassDescriptor {
            label: Some("particles"),
            timestamp_writes: None,
        });
        p.set_bind_group(0, &frame, &[]);
        p.set_bind_group(1, &b.sim_group, &[]);
        p.set_bind_group(2, &self.empty, &[]);
        p.set_bind_group(3, world, &[]);
        let slots = MAX_PARTICLES.div_ceil(64);
        for (pipe, groups) in [
            (&self.spawn, self.step.spawned.div_ceil(64)),
            (&self.update, slots),
            (&self.scan, 1),
            (&self.scatter, slots),
        ] {
            if groups > 0 {
                p.set_pipeline(pipe);
                p.dispatch_workgroups(groups, 1, 1);
            }
        }
    }

    /// The groups every slab draw shares. `world.depths` holds full-resolution depth and
    /// `world.planar` the share of sun and sky the haze receives. `fog` is the summed fog grid.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_groups(
        &self,
        d: &g::Device,
        frame: &g::Buffer,
        pyro: &PyroViews,
        clamp: &g::Sampler,
        sh: &g::Buffer,
        fog: &g::TextureView,
        world: g::BindGroup,
    ) -> ParticleDrawGroups {
        let b = &self.buffers;
        let mut entries = vec![(0, pyro.params.as_entire_binding())];
        entries.extend(
            pyro.sheets
                .iter()
                .enumerate()
                .map(|(i, v)| (i as u32 + 1, g::BindingResource::TextureView(v))),
        );
        entries.extend([
            (6, g::BindingResource::Sampler(clamp)),
            (9, sh.as_entire_binding()),
            (10, b.defs.as_entire_binding()),
            (18, b.particles.as_entire_binding()),
            (19, b.order.as_entire_binding()),
            (20, g::BindingResource::TextureView(fog)),
        ]);
        let entries: Vec<_> = entries
            .into_iter()
            .map(|(binding, resource)| g::BindGroupEntry { binding, resource })
            .collect();
        ParticleDrawGroups {
            frame: bind(d, &self.frame_layout, &[frame.as_entire_binding()]),
            pool: d.create_bind_group(&g::BindGroupDescriptor {
                label: Some("particle draw"),
                layout: &self.draw_layout,
                entries: &entries,
            }),
            world,
        }
    }

    /// Draw one depth slab. Slab 0 is the farthest.
    pub fn draw(
        &self,
        p: &mut g::RenderPass,
        groups: &ParticleDrawGroups,
        scene: &g::BindGroup,
        slab: usize,
    ) {
        p.set_pipeline(&self.draw);
        p.set_bind_group(0, &groups.frame, &[]);
        p.set_bind_group(1, &groups.pool, &[]);
        p.set_bind_group(2, scene, &[]);
        p.set_bind_group(3, &groups.world, &[]);
        p.draw_indirect(&self.buffers.args, slab as u64 * 16);
    }
}

pub(crate) struct ParticleDrawGroups {
    frame: g::BindGroup,
    pool: g::BindGroup,
    world: g::BindGroup,
}

/// The lit smoke and explosion sheets: explosion RLT, BBF and fire, then smoke RLT and BBF.
pub(crate) struct PyroViews {
    pub params: g::Buffer,
    pub sheets: [g::TextureView; 5],
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vfx::{Curve, VfxSurface};

    fn layer(count: u32, life: f32) -> Arc<ParticlesLayer> {
        Arc::new(
            serde_json::from_value(serde_json::json!({
                "sprite": "spark", "count": count, "life": [life, life], "size": [0.1, 0.1]
            }))
            .unwrap(),
        )
    }

    fn emitter(key: u64, layer: &Arc<ParticlesLayer>, age: f32, window: f32) -> ParticleEmitter3D {
        ParticleEmitter3D {
            key,
            layer: layer.clone(),
            emitted: layer.emitted(age, window, &Curve::default(), 1.),
            age,
            origin: Vec3::ZERO,
            direction: Vec3::Y,
            velocity: Vec3::ZERO,
            floor_y: 0.,
            strength: 1.,
            surface: VfxSurface::default(),
        }
    }

    #[test]
    fn a_steady_emitter_releases_its_count_once_however_frames_fall() {
        let l = layer(100, 2.);
        for fps in [24., 60., 144.] {
            let mut s = ParticleSchedule::default();
            let mut born = 0;
            for i in 0..=(fps * 1.2) as u32 {
                let t = i as f32 / fps;
                born += s.plan(10. + t, &[emitter(1, &l, t, 1.)]).spawned;
                assert_eq!(s.plan(10. + t, &[emitter(1, &l, t, 1.)]).spawned, 0);
            }
            assert_eq!(born, 100, "{fps} fps");
        }
    }

    #[test]
    fn a_late_first_sighting_skips_particles_that_already_died() {
        let l = layer(100, 0.25);
        let mut s = ParticleSchedule::default();
        let step = s.plan(5., &[emitter(1, &l, 1., 1.)]);
        assert_eq!(step.spawned, 25);
        assert!(s.spawns.iter().all(|b| f32::from_bits(b[3]) < 0.25));
    }

    #[test]
    fn slots_and_births_stay_inside_their_fixed_caps() {
        let (short, long) = (layer(3_000, 1.), layer(3_000, 6.));
        let mut s = ParticleSchedule::default();
        for i in 0..40u64 {
            let t = i as f32 * 0.1;
            let step = s.plan(
                t,
                &[
                    emitter(i * 2, &short, 0., 0.),
                    emitter(i * 2 + 1, &long, 0., 0.),
                ],
            );
            assert!(step.spawned as usize <= MAX_PARTICLE_SPAWNS);
            for b in &s.spawns {
                let lingers = s.batch[b[1] as usize].ids[0] == 1;
                assert_eq!(b[0] >= SHORT_PARTICLES, lingers);
                assert!(b[0] < MAX_PARTICLES);
            }
        }
        assert!(s.dropped() > 0);
    }

    #[test]
    fn a_jump_in_scene_time_clears_the_pool_and_a_still_frame_does_not() {
        let l = layer(10, 1.);
        let mut s = ParticleSchedule::default();
        s.plan(3., &[emitter(1, &l, 0., 0.)]);
        assert_eq!(s.plan(3., &[]).dt, 0.);
        assert!(s.plan(3.5, &[]).live);
        assert!(!s.plan(4.4, &[]).live);
        assert!(s.plan(2., &[]).reset);
        assert!(s.plan(9., &[]).reset);
    }

    #[test]
    fn slabs_run_far_to_near() {
        assert_eq!(particle_slab(0.1), PARTICLE_SLABS - 1);
        assert_eq!(particle_slab(1e6), 0);
        assert!(particle_slab(5.) > particle_slab(50.));
    }
}
