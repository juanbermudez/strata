//! A sparse height field in world XZ. Replay recent stamps on the original triangles
//! when the active set changes, so camera motion never resamples a track.
use crate::geometry::MeshBuilder;
use glam::{Vec2, Vec3, Vec3Swizzles};
use serde::{Deserialize, Serialize};

pub const MAX_GROUND_MARKS: usize = 128;
const NEAR_MARKS: usize = 32;
const MAX_SPLITS: usize = 65_536;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StampShape {
    Bowl,
    Pad,
    SplitTread,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Soil {
    Hard,
    #[default]
    Loam,
    Sand,
    Mud,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GroundMarkLayer {
    pub shape: StampShape,
    /// Half length along the projected direction and half width, 0.08..=6 m.
    pub half_extents: [f32; 2],
    /// Depression in loam, 0..=1.5 m.
    pub depth: f32,
    /// Displaced lip in loam, 0..=0.6 m.
    pub rim: f32,
    #[serde(default)]
    pub soil: Soil,
    /// Length of trailing scrape, 0..=5 m.
    #[serde(default)]
    pub drag: f32,
    /// Water retained in the hollow and burnt fraction, both 0..=1.
    #[serde(default)]
    pub water: f32,
    #[serde(default)]
    pub char: f32,
}

impl GroundMarkLayer {
    pub(crate) fn valid(&self) -> bool {
        self.half_extents.iter().all(|x| (0.08..=6.).contains(x))
            && (0.0..=1.5).contains(&self.depth)
            && (0.0..=0.6).contains(&self.rim)
            && (0.0..=5.).contains(&self.drag)
            && (0.0..=1.).contains(&self.water)
            && (0.0..=1.).contains(&self.char)
    }
}

/// Submit the living stamps each frame, oldest first. Age is a fraction of lifetime.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GroundMark {
    pub layer: GroundMarkLayer,
    pub center: Vec2,
    pub forward: Vec2,
    pub seed: u32,
    pub strength: f32,
    pub age: f32,
}

impl GroundMark {
    pub fn depth(self) -> f32 {
        let scale = match self.layer.soil {
            Soil::Hard => 0.12,
            Soil::Loam => 1.,
            Soil::Sand => 1.25,
            Soil::Mud => 1.55,
        };
        (scale * self.layer.depth * self.strength).min(1.5)
    }
}

#[derive(Clone, Copy, Default, Debug)]
struct Sample {
    height: f32,
    loose: f32,
    water: f32,
    char: f32,
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0., 1.);
    x * x * (3. - 2. * x)
}

// Interpolate between random clods. Align the noise to the stamp, independent of mesh density.
fn clods(p: Vec2, seed: u32) -> f32 {
    let lo = p.floor();
    let hash = |x: u32, y: u32| {
        let a = (lo.x as i32 as u32).wrapping_add(x);
        let b = (lo.y as i32 as u32).wrapping_add(y);
        let n = seed ^ a.wrapping_mul(0x9e3779b1) ^ b.wrapping_mul(0x85ebca77);
        let h = (n ^ (n >> 16)).wrapping_mul(0x7feb352d);
        (h as i32 as f32) * (1. / 2_147_483_648.)
    };
    let x = smooth(p.x - lo.x);
    let y = smooth(p.y - lo.y);
    (hash(0, 0) * (1. - x) + hash(1, 0) * x) * (1. - y)
        + (hash(0, 1) * (1. - x) + hash(1, 1) * x) * y
}

#[derive(Clone, Copy)]
struct Stamp {
    mark: GroundMark,
    min: Vec2,
    max: Vec2,
    fade: f32,
}

impl Stamp {
    fn new(mark: GroundMark) -> Self {
        let f = mark.forward;
        let l = mark.layer;
        let radius = (f.abs() * l.half_extents[0] + f.perp().abs() * l.half_extents[1]) * 1.58
            + Vec2::splat(0.12);
        let tail = mark.center - f * l.drag;
        Self {
            mark,
            min: mark.center.min(tail) - radius,
            max: mark.center.max(tail) + radius,
            fade: 1. - smooth(mark.age),
        }
    }

    fn press(&self, p: Vec2, s: &mut Sample) {
        let mark = self.mark;
        let l = mark.layer;
        let v = p - mark.center;
        let along = v.dot(mark.forward);
        let slide = (-along).clamp(0., l.drag);
        let x = (along + slide) / l.half_extents[0];
        let y = v.dot(mark.forward.perp()) / l.half_extents[1];
        let envelope = x.abs().max(y.abs()).max((x.abs() + y.abs()) * 0.58);
        let r = match l.shape {
            StampShape::Bowl => x.hypot(y),
            StampShape::Pad => envelope,
            StampShape::SplitTread => {
                let width = 0.88 + 0.12 * smooth((x + 0.38) * 2.);
                let side = (y.abs() / width - 0.565).abs() / 0.435;
                let pad = if x < -0.1 {
                    (x + 0.604).abs() / 0.396
                } else {
                    (x - 0.554).abs() / 0.446
                };
                side.max(pad).max((side + pad) * 0.56)
            }
        };
        if r.min(envelope) > 1.58 {
            return;
        }
        let bowl = l.shape == StampShape::Bowl;
        let local = Vec2::new(x, y);
        let wave = clods(local * 5.7, mark.seed);
        let grain = clods(local * 18.2, !mark.seed);
        let r = r * (1. + (0.105 * wave + 0.038 * grain) * if bowl { 1. } else { 0.45 });
        let slope = 0.32 + mark.age * 0.35;
        let mut core = 1. - smooth((r - 1. + slope) / slope);
        if bowl {
            core *= (1. - r * r * 0.84).max(0.);
        } else if l.shape == StampShape::SplitTread {
            let rib = (x * 25. + 2.7 * y.abs()).cos();
            let under = 1. - smooth((envelope - 0.72) / 0.36);
            core =
                0.26 * under + 0.74 * core * (1. - smooth((rib - 0.16) * 1.6) * 0.32 * self.fade);
        }
        let (rim_gain, spread) = match l.soil {
            Soil::Hard => (0.06, 0.25),
            Soil::Loam => (1., 0.36),
            Soil::Sand => (0.76, 0.5),
            Soil::Mud => (1.52, 0.32),
        };
        let outer = if bowl {
            r
        } else {
            envelope * (1. + 0.05 * wave + 0.022 * grain)
        };
        let lip = smooth(1. - ((outer - 1.125) / spread).abs());
        let trail = 1. - 0.46 * slide / (l.drag + 0.001);
        let depression = core * mark.depth() * self.fade * trail;
        let rim = l.rim
            * rim_gain
            * lip
            * (1. + 0.55 * wave + 0.24 * grain)
            * self.fade
            * self.fade
            * mark.strength;
        // Repeated contact compacts to hardpan. A new load can crush an older lip.
        let height = rim.min(0.65) - depression;
        if height < 0. {
            s.height = s.height.min(height);
        } else if s.height >= 0. {
            s.height = s.height.max(height);
        }
        let cover = 1. - smooth((outer - 0.88) / 0.56);
        let gain = self.fade * mark.strength.min(1.);
        s.loose = s.loose.max((cover * 0.68 + core * 0.32) * gain);
        s.water = s.water.max(l.water * core * gain);
        s.char = s
            .char
            .max(l.char * cover * (1. - 0.24 * r + 0.11 * grain) * gain);
    }
}

pub(crate) fn visible(marks: &[GroundMark], eye: Vec3) -> Vec<GroundMark> {
    let mut near: Vec<_> = marks
        .iter()
        .rev()
        .take(MAX_GROUND_MARKS)
        .copied()
        .filter(|m| {
            m.layer.valid()
                && m.center.is_finite()
                && m.forward.is_finite()
                && (0.0..1.).contains(&m.age)
                && m.strength.is_finite()
                && m.strength > 0.
                && eye.xz().distance_squared(m.center) < 48. * 48.
        })
        .collect();
    near.sort_by(|a, b| {
        eye.xz()
            .distance_squared(a.center)
            .total_cmp(&eye.xz().distance_squared(b.center))
    });
    near.truncate(NEAR_MARKS);
    for m in &mut near {
        m.forward = m.forward.normalize_or(Vec2::X);
        m.strength = m.strength.min(2.);
        m.age = (m.age * 64.).floor() / 64.;
    }
    // Crossing the distance order of two stamps must not invalidate the field.
    near.sort_by_key(|m| m.seed);
    near
}

pub(crate) fn rebuild(base: &MeshBuilder, marks: &[GroundMark]) -> (MeshBuilder, Vec<[u8; 4]>) {
    let stamps: Vec<_> = marks.iter().copied().map(Stamp::new).collect();
    let area: f32 = stamps
        .iter()
        .map(|s| {
            let span = s.max - s.min;
            span.x * span.y
        })
        .sum();
    let bounds: Vec<_> = stamps
        .iter()
        .map(|s| {
            (
                Vec3::new(s.min.x, 0., s.min.y),
                Vec3::new(s.max.x, 0., s.max.y),
            )
        })
        .collect();
    let (mut mesh, masks) = crate::geometry::refine(
        base,
        &bounds,
        Vec3::new(1., 0., 1.),
        (area / 36_000.).max(0.075 * 0.075),
        MAX_SPLITS,
    );
    let mut channels = vec![[0; 4]; masks.len()];
    for (i, v) in mesh.vertices.iter_mut().enumerate() {
        if masks[i] == 0 {
            continue;
        }
        let sample = |p| {
            let mut s = Sample::default();
            let mut mask = masks[i];
            while mask != 0 {
                stamps[mask.trailing_zeros() as usize].press(p, &mut s);
                mask &= mask - 1;
            }
            s
        };
        let p = Vec3::from(v.position).xz();
        let s = sample(p);
        if s.loose == 0. && s.height == 0. {
            continue;
        }
        v.position[1] += s.height;
        let diff =
            |axis: Vec2| (sample(p + axis * 0.035).height - sample(p - axis * 0.035).height) / 0.07;
        let n = Vec3::from(v.normal);
        v.normal = (n - n.y * Vec3::new(diff(Vec2::X), 0., diff(Vec2::Y)))
            .normalize_or(Vec3::Y)
            .into();
        channels[i] = [s.loose, s.water, s.char, -s.height * 4.].map(|x| (x * 255.).round() as u8);
    }
    (mesh, channels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        geometry::TerrainMeshBuilder,
        vfx::{VfxEmitOut, VfxRecipe},
    };

    const RECIPE: &str = r#"{"layers":[{"type":"ground_mark","shape":"pad","soil":"mud",
        "half_extents":[1,0.6],"depth":0.15,"rim":0.08,"drag":0.9,
        "char":0.5,"water":0.8,"lifetime":20}]}"#;

    #[test]
    fn a_dragged_pad_refines_a_coarse_floor_without_moving_the_base() {
        let recipe = VfxRecipe::from_json(RECIPE).unwrap();
        let mut out = VfxEmitOut::default();
        recipe.evaluate(0., Vec3::ZERO, Vec3::X, 0., 7, &mut out);
        let marks = visible(&out.ground_marks, Vec3::Y);
        assert!(visible(&out.ground_marks, Vec3::X * 80.).is_empty());
        assert_eq!(visible(&out.ground_marks, Vec3::Z * 4.), marks);
        let floor =
            TerrainMeshBuilder::build([2, 2], Vec2::splat(-5.), Vec2::splat(10.), &[0.; 4], &[])
                .unwrap();
        let (mesh, channels) = rebuild(&floor, &marks);
        mesh.validate().unwrap();
        assert!(floor.vertices.iter().all(|v| v.position[1] == 0.));
        assert!(mesh.vertices.iter().any(|v| v.position[1] > 0.07));
        assert!(mesh
            .vertices
            .iter()
            .any(|v| v.position[0] < -1.25 && v.position[1] < -0.08));
        assert!(channels
            .iter()
            .any(|c| c[0] > 180 && c[1] > 150 && c[2] > 70 && c[3] > 160));
        let mut hard = marks[0];
        hard.layer.soil = Soil::Hard;
        assert!(hard.depth() < marks[0].depth() * 0.2);
        let mut old = marks[0];
        old.age = 0.8;
        let mut s = Sample::default();
        Stamp::new(old).press(Vec2::ZERO, &mut s);
        assert!(s.height < 0. && s.height > -0.04);
        assert!(VfxRecipe::from_json(&RECIPE.replace("0.15", "5.0")).is_err());
    }
}
