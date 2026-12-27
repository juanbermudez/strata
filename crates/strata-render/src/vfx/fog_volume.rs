//! The `fog_volume` layer: a soft cloud with real depth. Light shafts cross it, objects
//! stand inside it and it shades the ground below.
use super::{Curve, VfxPlay};
use glam::Vec3;
use serde::{Deserialize, Serialize};

fn one() -> f32 {
    1.
}
fn half() -> f32 {
    0.5
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FogVolumeLayer {
    /// Half width, half height and half depth in metres at birth.
    pub size: Vec3,
    /// Multiplies `size`.
    #[serde(default)]
    pub size_over_life: Curve,
    /// Light stopped per metre at the core.
    pub density: f32,
    /// Linear albedo.
    pub color: Vec3,
    /// Blend from `color` toward the struck surface's own colour, 0 to 1.
    #[serde(default)]
    pub surface_tint: f32,
    /// Light given off per metre at the core.
    #[serde(default)]
    pub glow: Vec3,
    #[serde(default)]
    pub glow_over_life: Curve,
    /// Metres the centre sits above the origin.
    #[serde(default)]
    pub lift: f32,
    /// Climb speed in m/s at birth. It dies away over the lifetime.
    #[serde(default)]
    pub rise: f32,
    /// Share of the scene wind that carries it.
    #[serde(default)]
    pub wind: f32,
    /// How ragged it is, 0 smooth to 1 torn into wisps.
    #[serde(default = "half")]
    pub break_up: f32,
    /// Width of the billows in metres.
    #[serde(default = "one")]
    pub grain: f32,
    /// How dark a shadow it lays on the ground, 0 to 1.
    #[serde(default = "one")]
    pub shadow: f32,
    /// Stay at the middle of every curve until the effect stops being played.
    #[serde(default)]
    pub hold: bool,
}

/// A live `fog_volume` layer this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FogVolume3D {
    pub center: Vec3,
    pub half_size: Vec3,
    /// Light stopped per metre at the core.
    pub density: f32,
    pub color: Vec3,
    pub glow: Vec3,
    pub break_up: f32,
    pub grain: f32,
    pub shadow: f32,
    /// Seconds of scene wind the cloud has been carried by.
    pub wind_seconds: f32,
    /// Metres it has climbed, so its billows climb too.
    pub climbed: f32,
    /// 0 to 1, moves the billows of one cloud away from the next.
    pub variation: f32,
}

impl FogVolumeLayer {
    /// The cloud `t` seconds into the layer.
    pub(super) fn at(
        &self,
        t: f32,
        lifetime: f32,
        gain: f32,
        play: &VfxPlay,
        variation: f32,
    ) -> FogVolume3D {
        let u = self.age(t, lifetime);
        // A steady rise that eases to a stop at the end of life.
        let climbed = self.rise * if self.hold { 0. } else { t * (1. - 0.5 * u) };
        let reach = play.strength.max(0.).cbrt();
        FogVolume3D {
            center: play.origin + Vec3::Y * (self.lift * reach + climbed),
            half_size: self.size * self.size_over_life.at(u) * reach,
            density: self.density * gain * play.strength.min(1.),
            color: self.color.lerp(play.surface.powder(), self.surface_tint),
            glow: self.glow * self.glow_over_life.at(u),
            break_up: self.break_up,
            grain: self.grain,
            shadow: self.shadow,
            wind_seconds: if self.hold { 0. } else { self.wind * t },
            climbed: if self.hold { self.rise * t } else { climbed },
            variation,
        }
    }

    pub(super) fn age(&self, t: f32, lifetime: f32) -> f32 {
        let u = t / lifetime;
        if self.hold {
            u.min(0.5)
        } else {
            u
        }
    }
}
