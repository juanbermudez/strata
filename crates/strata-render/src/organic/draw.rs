//! Deterministic per-instance rows and the shared opaque pass variant.

use super::{DeformInstance, LodDrawDecision};
pub use strata_asset::abi::OrganicDraw64;

pub const ORGANIC_SCENE_WGSL: &str = include_str!("../wgsl/organic_scene.wgsl");

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DrawVariant {
    Steady,
    Dither,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OpaqueBody {
    Skin,
    FurBase,
    Eye,
}

impl DrawVariant {
    pub fn depth_pipeline(self) -> &'static str {
        match self {
            Self::Steady => "depth_prepass",
            Self::Dither => "depth_prepass_dither",
        }
    }

    pub fn color_pipeline(self, body: OpaqueBody) -> &'static str {
        match (body, self) {
            (OpaqueBody::Skin, Self::Steady) => "organic_skin",
            (OpaqueBody::Skin, Self::Dither) => "organic_skin_dither",
            (OpaqueBody::FurBase, Self::Steady) => "organic_fur_base",
            (OpaqueBody::FurBase, Self::Dither) => "organic_fur_base_dither",
            (OpaqueBody::Eye, Self::Steady) => "organic_eye",
            (OpaqueBody::Eye, Self::Dither) => "organic_eye_dither",
        }
    }

    pub fn depth_entry(self) -> &'static str {
        match self {
            Self::Steady => "fs_depth_steady",
            Self::Dither => "fs_depth_dither",
        }
    }

    pub fn color_entry(self) -> &'static str {
        match self {
            Self::Steady => "fs_color_steady",
            Self::Dither => "fs_color_dither",
        }
    }
}

impl LodDrawDecision {
    pub fn variant(self) -> DrawVariant {
        match self {
            Self::Crossfade { t, .. } if t > 0.0 && t < 1.0 => DrawVariant::Dither,
            _ => DrawVariant::Steady,
        }
    }
}

fn draw_row(instance: &DeformInstance<'_>, flags: u32, fade: f32) -> OrganicDraw64 {
    let p = instance.organic;
    OrganicDraw64 {
        indices: [instance.pose_index, 0, 0, flags],
        state: [p.water_film, p.soak, p.blink, p.pupil],
        wrinkles: p.wrinkles,
        coat: [fade, p.coat_length_scale, p.droop_scale, p.lid_occlusion],
    }
}

/// Emit in submission order, resident before target. Both passes reuse these rows.
pub fn build_draw_rows(
    instance: &DeformInstance<'_>,
    decision: LodDrawDecision,
    flags: u32,
) -> impl Iterator<Item = (u8, OrganicDraw64)> {
    let (first, second) = match decision {
        LodDrawDecision::Crossfade {
            resident,
            target,
            t,
        } if decision.variant() == DrawVariant::Dither => (
            (resident, draw_row(instance, flags, -t)),
            Some((target, draw_row(instance, flags, t))),
        ),
        _ => (
            (decision.single_lod(), draw_row(instance, flags, 0.0)),
            None,
        ),
    };
    std::iter::once(first).chain(second)
}

/// One contiguous instanced draw at the dominant LOD. The base occupies height zero.
pub fn shell_rows(
    instance: &DeformInstance<'_>,
    decision: LodDrawDecision,
    flags: u32,
    shell_count: u32,
) -> impl Iterator<Item = (u8, OrganicDraw64)> {
    let base = draw_row(instance, flags, 0.0);
    let lod = decision.single_lod();
    (1..=shell_count).map(move |index| {
        let mut row = base;
        row.indices[1] = index;
        row.indices[2] = shell_count;
        (lod, row)
    })
}

pub fn dither_should_discard_cpu(fade: f32, frag_xy: [f32; 2]) -> bool {
    let dot = frag_xy[0] * 0.06711056 + frag_xy[1] * 0.00583715;
    let noise = 52.9829189_f64 as f32 * (dot - dot.floor());
    let u = noise - noise.floor();
    if fade > 0.0 {
        u >= fade
    } else {
        u < -fade
    }
}
