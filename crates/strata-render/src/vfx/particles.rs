//! The `particles` layer: many small bodies simulated and drawn on the GPU.
//!
//! A layer describes how particles are born and what moves them. The renderer owns the
//! live particles, so a recipe only says "this emitter exists and is this old".
use super::{Curve, VfxSurface};
use glam::Vec3;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// What a particle looks like and how it is lit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParticleSprite {
    /// Thin powder that tears into wisps as it fades.
    Dust,
    /// Dense billow that shadows itself.
    Smoke,
    /// Burning gas that cools into soot.
    Fire,
    /// Hot streak along the velocity.
    Spark,
    /// Slow glowing fleck that flickers.
    Ember,
    /// Solid tumbling clod, chip or shard.
    Chunk,
    /// Flat tumbling leaf, ash or paint scrap.
    Flake,
    /// Soft clean vapour: steam, spray, breath.
    Mist,
    /// Water drop drawn as a bright streak.
    Droplet,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpawnShape {
    /// Anywhere inside a ball.
    #[default]
    Sphere,
    /// Anywhere on a flat disc facing the emitter direction.
    Disc,
    /// On the rim of that disc.
    Ring,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LaunchDirection {
    /// Along the direction the effect was played with.
    #[default]
    Axis,
    Up,
    /// Away from the centre, across the plane facing the effect direction.
    Outward,
}

fn one() -> f32 {
    1.
}
fn white() -> Vec3 {
    Vec3::ONE
}
fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ParticlesLayer {
    pub sprite: ParticleSprite,
    /// Particles born over the layer lifetime, at strength 1.
    pub count: u32,
    /// Seconds each particle lives, `[min, max]`.
    pub life: [f32; 2],
    /// Radius in metres at birth, `[min, max]`.
    pub size: [f32; 2],
    #[serde(default)]
    pub size_over_life: Curve,
    #[serde(default = "one")]
    pub opacity: f32,
    #[serde(default)]
    pub opacity_over_life: Curve,
    #[serde(default)]
    pub shape: SpawnShape,
    /// Metres.
    #[serde(default)]
    pub spawn_radius: f32,
    #[serde(default)]
    pub direction: LaunchDirection,
    /// Half angle of the launch cone, degrees. 180 fires everywhere.
    #[serde(default)]
    pub cone: f32,
    /// Launch speed in m/s, `[min, max]`.
    #[serde(default)]
    pub speed: [f32; 2],
    /// Share of the emitter's own velocity handed to each particle.
    #[serde(default)]
    pub inherit_velocity: f32,
    /// Downward acceleration in m/s². Negative rises.
    #[serde(default)]
    pub gravity: f32,
    /// How fast the particle takes on the speed of the air, per second.
    #[serde(default)]
    pub drag: f32,
    /// Share of the scene wind the air around the particle carries.
    #[serde(default)]
    pub wind: f32,
    /// Speed of the swirling air in m/s. Needs `drag` to take hold.
    #[serde(default)]
    pub turbulence: f32,
    /// Width of one swirl in metres.
    #[serde(default = "one")]
    pub turbulence_scale: f32,
    /// Upward acceleration from heat in m/s², gone by the end of life.
    #[serde(default)]
    pub buoyancy: f32,
    /// Bounce off and slide over the ground and visible surfaces.
    #[serde(default = "yes")]
    pub collide: bool,
    /// Speed kept off a surface, 0 to 1.
    #[serde(default)]
    pub bounce: f32,
    /// Speed lost along a surface at each touch, 0 to 1.
    #[serde(default)]
    pub friction: f32,
    /// Linear albedo at birth.
    #[serde(default = "white")]
    pub color: Vec3,
    /// Linear albedo at death. Defaults to `color`.
    #[serde(default)]
    pub color_end: Option<Vec3>,
    /// Blend from `color` toward the struck surface's own colour, 0 to 1.
    #[serde(default)]
    pub surface_tint: f32,
    /// Kelvin at birth and death, cooling fast then slow.
    #[serde(default)]
    pub temperature: [f32; 2],
    /// Brightness of the glow that `temperature` gives.
    #[serde(default = "one")]
    pub emission: f32,
    /// Seconds of travel a `spark` or `droplet` streak covers.
    #[serde(default)]
    pub stretch: f32,
    /// Fastest roll or tumble in radians per second.
    #[serde(default)]
    pub spin: f32,
    /// Keep emitting `count` particles per lifetime until the effect stops being played.
    #[serde(default)]
    pub looping: bool,
}

impl ParticlesLayer {
    /// Particles born by `t` seconds into the layer.
    pub fn emitted(&self, t: f32, window: f32, rate: &Curve, strength: f32) -> u32 {
        let total = self.count as f32 * strength;
        if t < 0. {
            return 0;
        }
        // A window shorter than a frame is a burst: everything on the first frame.
        if !self.looping && window <= 1. / 60. {
            return total.round() as u32;
        }
        let u = t / window;
        let (cycles, u) = if self.looping {
            (u.floor(), u.fract())
        } else {
            (0., u.min(1.))
        };
        (total * (cycles + rate.share(u))).floor() as u32
    }

    /// Most particles this layer can have alive at once at strength 1.
    pub fn peak_alive(&self, window: f32) -> u32 {
        if self.looping {
            (self.count as f32 * (self.life[1] / window).max(1.)).ceil() as u32
        } else {
            self.count
        }
    }
}

/// A live `particles` layer this frame.
#[derive(Clone, Debug)]
pub struct ParticleEmitter3D {
    /// Stays the same for the life of one played effect.
    pub key: u64,
    pub layer: Arc<ParticlesLayer>,
    /// Particles this emitter should have released by now.
    pub emitted: u32,
    /// Seconds since the layer began.
    pub age: f32,
    pub origin: Vec3,
    pub direction: Vec3,
    pub velocity: Vec3,
    /// Fallback ground height where the scene has no ground map.
    pub floor_y: f32,
    pub strength: f32,
    pub surface: VfxSurface,
}
