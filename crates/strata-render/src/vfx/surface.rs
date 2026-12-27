//! What an effect lands on.
use super::ParticleSprite;
use glam::Vec3;
use serde::{Deserialize, Serialize};

/// What the struck or trodden surface is made of.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VfxMaterial {
    #[default]
    Soil,
    Mud,
    Sand,
    Rock,
    Concrete,
    Metal,
    Wood,
    Foliage,
    Snow,
    Water,
}

impl VfxMaterial {
    pub const ALL: [Self; 10] = [
        Self::Soil,
        Self::Mud,
        Self::Sand,
        Self::Rock,
        Self::Concrete,
        Self::Metal,
        Self::Wood,
        Self::Foliage,
        Self::Snow,
        Self::Water,
    ];

    /// Linear albedo of the dust and chips the material sheds.
    pub fn albedo(self) -> Vec3 {
        let [r, g, b] = match self {
            Self::Soil => [0.155, 0.105, 0.066],
            Self::Mud => [0.075, 0.052, 0.034],
            Self::Sand => [0.46, 0.34, 0.21],
            Self::Rock => [0.27, 0.255, 0.235],
            Self::Concrete => [0.40, 0.385, 0.36],
            Self::Metal => [0.21, 0.205, 0.20],
            Self::Wood => [0.30, 0.19, 0.105],
            Self::Foliage => [0.075, 0.105, 0.035],
            Self::Snow => [0.82, 0.86, 0.90],
            Self::Water => [0.62, 0.68, 0.72],
        };
        Vec3::new(r, g, b)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VfxSurface {
    pub material: VfxMaterial,
    /// Linear albedo. Pass the ground's own colour when it is known.
    pub color: Vec3,
    /// 0 is bone dry, 1 is soaked. Wet ground throws darker clods and little dust.
    pub wetness: f32,
}

impl VfxSurface {
    /// The colour once ground to powder: paler and greyer than the packed surface.
    /// `particles_sim.wgsl` does the same for dust sprites.
    pub fn powder(&self) -> Vec3 {
        let pale = self.color.powf(0.68);
        Vec3::splat(pale.dot(Vec3::new(0.2126, 0.7152, 0.0722))).lerp(pale, 0.6)
    }

    pub fn of(material: VfxMaterial, wetness: f32) -> Self {
        Self {
            material,
            color: material.albedo(),
            wetness,
        }
    }

    /// Share of a layer's particles this surface lets go of.
    pub(super) fn damp(&self, sprite: ParticleSprite) -> f32 {
        match sprite {
            ParticleSprite::Dust => 1. - 0.8 * self.wetness.clamp(0., 1.),
            _ => 1.,
        }
    }
}

impl Default for VfxSurface {
    fn default() -> Self {
        Self::of(VfxMaterial::default(), 0.)
    }
}
