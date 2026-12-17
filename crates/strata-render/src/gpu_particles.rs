//! Bounded GPU particle pool with a deterministic CPU fallback.
//!
//! The pool owns `max_particles` slots. Live slot indices sit in `alive_list` and dead
//! ones in `free_stack`, so every slot is in exactly one of them. One frame runs three
//! passes, in this order on both paths:
//!
//! 1. `update`: age every live particle, integrate survivors into the next alive list
//!    and push expired slots onto the free stack ([`GpuParticlePool::step_cpu`]).
//! 2. `spawn`: claim free slots for new particles and drop requests once the stack is
//!    empty ([`GpuParticlePool::emit_burst`]).
//! 3. `finalize`: write `DrawIndirect` and update-dispatch arguments from the alive count
//!    ([`GpuParticlePool::draw_args`]).
//!
//! The GPU path writes lists in atomic order, so slot order can differ from the CPU path,
//! but survival, recycling and draw counts are identical for identical inputs. Initial
//! attributes come from `Pcg32` on the CPU and a hash on the GPU, so they differ.

use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use strata_core::Pcg32;

/// The slot holds a live particle.
pub const GPU_PARTICLE_FLAG_ALIVE: u32 = 1;
/// Vertices per particle billboard (two triangles).
pub const PARTICLE_QUAD_VERTICES: u32 = 6;
/// Workgroup size of every particle compute entry point.
pub const PARTICLE_WORKGROUP_SIZE: u32 = 64;

/// One particle: four 16 B rows.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct GpuParticle64B {
    pub position: [f32; 3],
    pub age: f32,
    pub velocity: [f32; 3],
    pub lifetime: f32,
    pub color_rgba: [f32; 4],
    pub size_start_end: [f32; 2],
    pub seed: u32,
    pub flags: u32,
}

/// Spawn request and simulation parameters for one frame (uniform binding 0).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct ParticleEmitterGpu {
    pub position: [f32; 3],
    pub spawn_count: u32,
    pub base_velocity: [f32; 3],
    /// Each velocity component gets a uniform offset in `[-jitter, jitter]`.
    pub velocity_jitter: f32,
    pub gravity: [f32; 3],
    /// Linear drag per second.
    pub drag: f32,
    pub color_rgba: [f32; 4],
    pub lifetime_min: f32,
    pub lifetime_max: f32,
    pub size_start: f32,
    pub size_end: f32,
    pub seed: u32,
    /// Timestep of the update pass, in seconds.
    pub dt: f32,
    pub frame: u32,
    pub _pad: u32,
}

/// wgpu/WebGPU `DrawIndirect` arguments (16 B).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct DrawIndirectArgs16B {
    pub vertex_count: u32,
    pub instance_count: u32,
    pub first_vertex: u32,
    pub first_instance: u32,
}

/// Counter block of [`WGSL_GPU_PARTICLES_COMPUTE_SHADER`] (binding 5).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct GpuParticleCounters16B {
    pub alive_in_count: u32,
    pub alive_out_count: u32,
    pub free_count: u32,
    pub dropped: u32,
}

/// Forces applied by the update pass.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ParticleForces {
    pub gravity: [f32; 3],
    pub drag: f32,
}

impl Default for ParticleForces {
    fn default() -> Self {
        Self {
            gravity: [0.0, -9.81, 0.0],
            drag: 0.0,
        }
    }
}

/// Fixed-capacity particle pool.
#[derive(Clone, Debug)]
pub struct GpuParticlePool {
    particles: Vec<GpuParticle64B>,
    free_stack: Vec<u32>,
    alive_list: Vec<u32>,
    rng: Pcg32,
    pub forces: ParticleForces,
    dropped_spawns: u64,
}

impl GpuParticlePool {
    /// An empty pool. The free stack pops slot 0 first.
    pub fn new(max_particles: u32, seed: u64) -> Self {
        Self {
            particles: vec![GpuParticle64B::default(); max_particles as usize],
            free_stack: (0..max_particles).rev().collect(),
            alive_list: Vec::with_capacity(max_particles as usize),
            rng: Pcg32::from_seed(seed),
            forces: ParticleForces::default(),
            dropped_spawns: 0,
        }
    }

    pub fn max_particles(&self) -> u32 {
        self.particles.len() as u32
    }

    pub fn alive_count(&self) -> u32 {
        self.alive_list.len() as u32
    }

    pub fn alive_list(&self) -> &[u32] {
        &self.alive_list
    }

    pub fn free_stack(&self) -> &[u32] {
        &self.free_stack
    }

    pub fn particles(&self) -> &[GpuParticle64B] {
        &self.particles
    }

    /// Spawn requests rejected because the pool was full.
    pub fn dropped_spawns(&self) -> u64 {
        self.dropped_spawns
    }

    /// Spawn up to `emitter.spawn_count` particles. Returns how many were spawned.
    pub fn emit_burst(&mut self, emitter: &ParticleEmitterGpu) -> u32 {
        let mut spawned = 0;
        for _ in 0..emitter.spawn_count {
            let Some(slot) = self.free_stack.pop() else {
                self.dropped_spawns += u64::from(emitter.spawn_count - spawned);
                break;
            };
            let j = emitter.velocity_jitter;
            let jitter = Vec3::new(
                self.rng.range_f32(-j, j),
                self.rng.range_f32(-j, j),
                self.rng.range_f32(-j, j),
            );
            let lifetime = if emitter.lifetime_max > emitter.lifetime_min {
                self.rng
                    .range_f32(emitter.lifetime_min, emitter.lifetime_max)
            } else {
                emitter.lifetime_min
            };
            self.particles[slot as usize] = GpuParticle64B {
                position: emitter.position,
                age: 0.0,
                velocity: (Vec3::from_array(emitter.base_velocity) + jitter).to_array(),
                lifetime,
                color_rgba: emitter.color_rgba,
                size_start_end: [emitter.size_start, emitter.size_end],
                seed: self.rng.next_u32(),
                flags: GPU_PARTICLE_FLAG_ALIVE,
            };
            self.alive_list.push(slot);
            spawned += 1;
        }
        spawned
    }

    /// Age and integrate every live particle; recycle the expired ones.
    pub fn step_cpu(&mut self, dt: f32) {
        let gravity = Vec3::from_array(self.forces.gravity);
        let damping = (1.0 - self.forces.drag * dt).max(0.0);
        let mut next = Vec::with_capacity(self.alive_list.len());
        for &slot in &self.alive_list {
            let p = &mut self.particles[slot as usize];
            p.age += dt;
            if p.age >= p.lifetime {
                p.flags &= !GPU_PARTICLE_FLAG_ALIVE;
                self.free_stack.push(slot);
                continue;
            }
            let v = (Vec3::from_array(p.velocity) + gravity * dt) * damping;
            p.velocity = v.to_array();
            p.position = (Vec3::from_array(p.position) + v * dt).to_array();
            next.push(slot);
        }
        self.alive_list = next;
    }

    /// Indirect draw for the live particles: one instanced billboard each.
    pub fn draw_args(&self) -> DrawIndirectArgs16B {
        DrawIndirectArgs16B {
            vertex_count: PARTICLE_QUAD_VERTICES,
            instance_count: self.alive_count(),
            first_vertex: 0,
            first_instance: 0,
        }
    }

    /// Counters the GPU `finalize` pass leaves behind for the next frame.
    pub fn counters(&self) -> GpuParticleCounters16B {
        GpuParticleCounters16B {
            alive_in_count: self.alive_count(),
            alive_out_count: 0,
            free_count: self.free_stack.len() as u32,
            dropped: self.dropped_spawns.min(u64::from(u32::MAX)) as u32,
        }
    }

    /// Check that every slot is in exactly one list and its alive flag matches.
    pub fn check_invariants(&self) -> Result<(), String> {
        let cap = self.particles.len();
        if self.alive_list.len() + self.free_stack.len() != cap {
            return Err(format!(
                "{} alive + {} free != capacity {cap}",
                self.alive_list.len(),
                self.free_stack.len()
            ));
        }
        let mut seen = vec![false; cap];
        for (list, alive) in [(&self.alive_list, true), (&self.free_stack, false)] {
            for &slot in list.iter() {
                let s = slot as usize;
                if s >= cap || seen[s] {
                    return Err(format!("slot {slot} is out of range or listed twice"));
                }
                seen[s] = true;
                if (self.particles[s].flags & GPU_PARTICLE_FLAG_ALIVE != 0) != alive {
                    return Err(format!("slot {slot} alive flag does not match its list"));
                }
            }
        }
        Ok(())
    }
}

/// Particle compute passes: `update`, `spawn` and `finalize`, dispatched in that order.
/// `update` is dispatched indirectly from `indirect.update_dispatch`, `spawn` over
/// `spawn_count` invocations and `finalize` with one invocation. After `finalize` the
/// host swaps the `alive_in` and `alive_out` bindings.
pub const WGSL_GPU_PARTICLES_COMPUTE_SHADER: &str = r#"
struct Particle {
    position: vec3<f32>,
    age: f32,
    velocity: vec3<f32>,
    lifetime: f32,
    color: vec4<f32>,
    size_start_end: vec2<f32>,
    seed: u32,
    flags: u32,
}

struct Emitter {
    position: vec3<f32>,
    spawn_count: u32,
    base_velocity: vec3<f32>,
    velocity_jitter: f32,
    gravity: vec3<f32>,
    drag: f32,
    color: vec4<f32>,
    lifetime_min: f32,
    lifetime_max: f32,
    size_start: f32,
    size_end: f32,
    seed: u32,
    dt: f32,
    frame: u32,
    pad: u32,
}

struct Counters {
    alive_in_count: u32,
    alive_out_count: atomic<u32>,
    free_count: atomic<u32>,
    dropped: atomic<u32>,
}

struct DrawIndirect {
    vertex_count: u32,
    instance_count: u32,
    first_vertex: u32,
    first_instance: u32,
}

struct IndirectArgs {
    draw: DrawIndirect,
    update_dispatch: vec4<u32>,
}

@group(0) @binding(0) var<uniform> emitter: Emitter;
@group(0) @binding(1) var<storage, read_write> particles: array<Particle>;
@group(0) @binding(2) var<storage, read> alive_in: array<u32>;
@group(0) @binding(3) var<storage, read_write> alive_out: array<u32>;
@group(0) @binding(4) var<storage, read_write> free_stack: array<u32>;
@group(0) @binding(5) var<storage, read_write> counters: Counters;
@group(0) @binding(6) var<storage, read_write> indirect: IndirectArgs;

const FLAG_ALIVE: u32 = 1u;
const QUAD_VERTICES: u32 = 6u;
const WORKGROUP: u32 = 64u;

fn pcg_hash(v: u32) -> u32 {
    let state = v * 747796405u + 2891336453u;
    let word = ((state >> ((state >> 28u) + 4u)) ^ state) * 277803737u;
    return (word >> 22u) ^ word;
}

fn rand01(state: ptr<function, u32>) -> f32 {
    *state = pcg_hash(*state);
    return f32(*state >> 8u) / 16777216.0;
}

@compute @workgroup_size(64)
fn update(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= counters.alive_in_count) {
        return;
    }
    let slot = alive_in[gid.x];
    var p = particles[slot];
    p.age += emitter.dt;
    if (p.age >= p.lifetime) {
        p.flags &= ~FLAG_ALIVE;
        particles[slot] = p;
        let top = atomicAdd(&counters.free_count, 1u);
        free_stack[top] = slot;
        return;
    }
    p.velocity = (p.velocity + emitter.gravity * emitter.dt) * max(1.0 - emitter.drag * emitter.dt, 0.0);
    p.position += p.velocity * emitter.dt;
    particles[slot] = p;
    let out = atomicAdd(&counters.alive_out_count, 1u);
    alive_out[out] = slot;
}

@compute @workgroup_size(64)
fn spawn(@builtin(global_invocation_id) gid: vec3<u32>) {
    if (gid.x >= emitter.spawn_count) {
        return;
    }
    var slot = 0u;
    var claimed = false;
    loop {
        let top = atomicLoad(&counters.free_count);
        if (top == 0u) {
            break;
        }
        let r = atomicCompareExchangeWeak(&counters.free_count, top, top - 1u);
        if (r.exchanged) {
            slot = free_stack[top - 1u];
            claimed = true;
            break;
        }
    }
    if (!claimed) {
        atomicAdd(&counters.dropped, 1u);
        return;
    }
    var rng = pcg_hash(emitter.seed ^ pcg_hash(gid.x + emitter.frame * 0x9e3779b9u));
    let j = emitter.velocity_jitter;
    let jitter = vec3<f32>(rand01(&rng), rand01(&rng), rand01(&rng)) * (2.0 * j) - vec3<f32>(j);
    var p: Particle;
    p.position = emitter.position;
    p.age = 0.0;
    p.velocity = emitter.base_velocity + jitter;
    p.lifetime = mix(emitter.lifetime_min, max(emitter.lifetime_max, emitter.lifetime_min), rand01(&rng));
    p.color = emitter.color;
    p.size_start_end = vec2<f32>(emitter.size_start, emitter.size_end);
    p.seed = rng;
    p.flags = FLAG_ALIVE;
    particles[slot] = p;
    let out = atomicAdd(&counters.alive_out_count, 1u);
    alive_out[out] = slot;
}

@compute @workgroup_size(1)
fn finalize() {
    let alive = atomicLoad(&counters.alive_out_count);
    indirect.draw = DrawIndirect(QUAD_VERTICES, alive, 0u, 0u);
    indirect.update_dispatch = vec4<u32>((alive + WORKGROUP - 1u) / WORKGROUP, 1u, 1u, 0u);
    counters.alive_in_count = alive;
    atomicStore(&counters.alive_out_count, 0u);
}
"#;
