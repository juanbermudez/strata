//! Stateless, seedable recipes. Lengths are world units, durations are seconds,
//! and colors are linear HDR. Evaluation appends so multiple recipes can share a packet.
use crate::*;
use crate::imprint::{GroundMark, GroundMarkLayer, MAX_GROUND_MARKS};
use glam::{Vec2, Vec3Swizzles};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use strata_core::Pcg32;

mod fog_volume;
mod particles;
pub mod schema;
mod surface;
pub use fog_volume::{FogVolume3D, FogVolumeLayer};
pub use particles::{
    LaunchDirection, ParticleEmitter3D, ParticleSprite, ParticlesLayer, SpawnShape,
};
pub use surface::{VfxMaterial, VfxSurface};

/// Piecewise linear [normalized age, value] keys, held beyond either endpoint.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Curve(pub Vec<[f32; 2]>);
impl Default for Curve {
    fn default() -> Self {
        Self(vec![[0., 1.]])
    }
}
impl Curve {
    fn peak(&self) -> f32 {
        self.0.iter().map(|k| k[1]).fold(0., f32::max)
    }
    pub(crate) fn at(&self, age: f32) -> f32 {
        let i = self.0.partition_point(|k| k[0] < age);
        match (i.checked_sub(1).and_then(|i| self.0.get(i)), self.0.get(i)) {
            (Some(&[a, v]), Some(&[b, w])) => v + (w - v) * (age - a) / (b - a),
            (Some(k), _) | (_, Some(k)) => k[1],
            _ => 0.,
        }
    }
    fn area(&self, to: f32) -> f32 {
        let mut knots = vec![0.];
        knots.extend(self.0.iter().map(|k| k[0]).filter(|&x| x > 0. && x < to));
        knots.push(to);
        knots
            .windows(2)
            .map(|p| (p[1] - p[0]) * 0.5 * (self.at(p[0]) + self.at(p[1])))
            .sum()
    }
    /// Share of the area under the curve that lies before `age`.
    fn share(&self, age: f32) -> f32 {
        self.area(age) / self.area(1.).max(1e-6)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VfxRecipe {
    pub layers: Vec<VfxLayer>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VfxLayer {
    #[serde(default)]
    pub delay: f32,
    pub lifetime: f32,
    #[serde(default)]
    pub intensity: Curve,
    /// Surfaces this layer answers to. Empty means all of them.
    #[serde(default)]
    pub surfaces: Vec<VfxMaterial>,
    #[serde(flatten)]
    pub emitter: Emitter,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Emitter {
    BeamRibbon(BeamRibbonLayer),
    ShockRing(ShockRingLayer),
    PressureFront(PressureFrontLayer),
    VolumetricPlume(VolumetricPlumeLayer),
    SparkArc(SparkArcLayer),
    ShellBurst(ShellBurstLayer),
    FlashLight(FlashLightLayer),
    GroundMark(GroundMarkLayer),
    SurfaceMark(SurfaceMarkLayer),
    WeatherSheet(WeatherSheetLayer),
    Particles(Arc<ParticlesLayer>),
    FogVolume(FogVolumeLayer),
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BeamRibbonLayer {
    pub core_width: f32,
    pub core_color: Vec3,
    pub sheath_width: f32,
    pub sheath_color: Vec3,
    pub noise_speed: f32,
    pub length: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShockRingLayer {
    pub count: u16,
    pub spacing: f32,
    pub start_radius: f32,
    pub end_radius: f32,
    pub thickness: f32,
    pub color: Vec3,
    pub drift_speed: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PressureFrontLayer {
    pub start_radius: f32,
    pub end_radius: f32,
    pub half_angle: f32,
    pub thickness: f32,
    pub refraction: f32,
    pub cell: f32,
    pub color: Vec3,
    /// Light of the plasma threads over life.
    pub glow: Curve,
    /// Mist behind the front over life.
    pub vapor: Curve,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlumeKind {
    Blast,
    Flame,
    Smoke,
    ThrusterPlume,
    MuzzleFlare,
    ShockDisc,
    /// Expanding radial heat-haze shockwave distortion shell with dusty rim.
    HeatHaze,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VolumetricPlumeLayer {
    pub kind: PlumeKind,
    pub count: u16,
    pub spread: f32,
    pub upward_loft: f32,
    pub min_deck_clearance: f32,
    pub radius: Curve,
    pub tint: Vec3,
    pub opacity: Curve,
    /// Optional 6-point blackbody temperature / emission multiplier (`<= 0.0` defaults to `1.0`).
    #[serde(default)]
    pub emission_gain: f32,
    /// Optional flipbook playback speed multiplier (defaults to 0.72 for smoke and 1.0 otherwise).
    #[serde(default)]
    pub flipbook_speed: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SparkArcLayer {
    pub count: u16,
    pub speed_min: f32,
    pub speed_max: f32,
    pub gravity: f32,
    pub streak_length: f32,
    pub drag: f32,
    pub color: Vec3,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShellBurstLayer {
    pub count: u16,
    pub eject_velocity: Vec3,
    pub spin: f32,
    pub bounce_height: f32,
    pub color: Vec3,
    pub radius: f32,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FlashLightLayer {
    pub radius: f32,
    pub color: Vec3,
    pub peak_intensity: f32,
    pub decay_rate: f32,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WeatherSheetKind {
    Rain,
    Ash,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WeatherSheetLayer {
    pub kind: WeatherSheetKind,
    pub density: u16,
    pub slant_angle: f32,
    pub shimmer_intensity: f32,
}
/// One moment of one played effect. `..Default::default()` fills what you leave out.
#[derive(Clone, Copy, Debug)]
pub struct VfxPlay {
    /// Seconds since the effect began.
    pub time: f32,
    pub origin: Vec3,
    /// Surface normal of an impact, or the way a jet or beam points.
    pub direction: Vec3,
    /// Speed of whatever the effect is attached to.
    pub velocity: Vec3,
    /// Ground height, used where the scene has no ground map.
    pub floor_y: f32,
    /// Same seed, same effect. Keep it for as long as the effect plays.
    pub seed: u64,
    /// 1 is the authored size. Count grows with it, speed and spread with its square root,
    /// particle size with its cube root.
    pub strength: f32,
    pub surface: VfxSurface,
}
impl Default for VfxPlay {
    fn default() -> Self {
        Self {
            time: 0.,
            origin: Vec3::ZERO,
            direction: Vec3::Y,
            velocity: Vec3::ZERO,
            floor_y: 0.,
            seed: 0,
            strength: 1.,
            surface: VfxSurface::default(),
        }
    }
}
/// Seconds a `particles` layer stays listed after its window, so a slow frame still
/// releases the last of them.
const EMIT_TAIL_SEC: f32 = 0.25;
#[derive(Default)]
pub struct VfxEmitOut {
    pub ground_marks: Vec<GroundMark>,
    pub surface_marks: Vec<ClusterDecal64B>,
    pub beams: Vec<BeamFx3D>,
    pub billboards: Vec<BillboardFx3D>,
    pub lights: Vec<PointLight3D>,
    pub particles: Vec<ParticleEmitter3D>,
    pub fog_volumes: Vec<FogVolume3D>,
}
impl VfxEmitOut {
    pub fn apply_to_frame<'a>(&'a self, frame: &mut FramePacket<'a>) {
        frame.ground_marks = &self.ground_marks;
        frame.decals = &self.surface_marks;
        frame.fx_beams = &self.beams;
        frame.fx_billboards = &self.billboards;
        frame.lights = &self.lights;
        frame.particles = &self.particles;
        frame.fog_volumes = &self.fog_volumes;
    }
}

fn unit(rng: &mut Pcg32) -> Vec3 {
    let y = rng.range_f32(-1., 1.);
    let (s, c) = (rng.next_f32() * std::f32::consts::TAU).sin_cos();
    let r = (1. - y * y).sqrt();
    Vec3::new(r * c, y, r * s)
}

impl VfxRecipe {
    /// Parse and check a recipe. The error lists every problem with the way to fix it.
    pub fn from_json(s: &str) -> Result<Self, String> {
        let problems = schema::check_recipe(s);
        if problems.is_empty() {
            let recipe: Self = serde_json::from_str(s).map_err(|e| e.to_string())?;
            // The table cannot say "exactly -1 or 0 to 1", so the marks check themselves too.
            for (i, layer) in recipe.layers.iter().enumerate() {
                let valid = match &layer.emitter {
                    Emitter::GroundMark(l) => l.valid(),
                    Emitter::SurfaceMark(l) => l.valid(),
                    _ => true,
                };
                if !valid {
                    return Err(format!("layers[{i}]: a mark setting is outside its range."));
                }
            }
            return Ok(recipe);
        }
        let lines: Vec<_> = problems.iter().map(ToString::to_string).collect();
        Err(lines.join("\n"))
    }
    /// Seconds until the last layer and its particles are gone.
    pub fn duration(&self) -> f32 {
        self.layers
            .iter()
            .map(|l| {
                let tail = match &l.emitter {
                    Emitter::Particles(p) => p.life[1],
                    _ => 0.,
                };
                l.delay + l.lifetime + tail
            })
            .fold(0., f32::max)
    }
    pub fn sample_energy_beam() -> Self {
        Self::from_json(include_str!("../fixtures/energy_beam.vfx.json"))
            .expect("embedded energy beam")
    }
    pub fn sample_detonation() -> Self {
        Self::from_json(include_str!("../fixtures/detonation.vfx.json"))
            .expect("embedded detonation")
    }

    pub fn evaluate(
        &self,
        t_sec: f32,
        origin: Vec3,
        dir: Vec3,
        deck_y: f32,
        seed: u64,
        out: &mut VfxEmitOut,
    ) {
        self.play(
            &VfxPlay {
                time: t_sec,
                origin,
                direction: dir,
                floor_y: deck_y,
                seed,
                ..Default::default()
            },
            out,
        );
    }

    /// Append everything this effect shows at `at.time`. Call it every frame the effect is
    /// alive; the renderer keeps particles moving after the calls stop.
    pub fn play(&self, at: &VfxPlay, out: &mut VfxEmitOut) {
        let VfxPlay {
            time: t_sec,
            origin,
            direction: dir,
            floor_y: deck_y,
            seed,
            ..
        } = *at;
        let axis = dir.normalize_or(Vec3::Y);
        let first_light = out.lights.len();
        for (index, layer) in self.layers.iter().enumerate() {
            if !layer.surfaces.is_empty() && !layer.surfaces.contains(&at.surface.material) {
                continue;
            }
            let t = t_sec - layer.delay;
            let age = t / layer.lifetime;
            if let Emitter::Particles(l) = &layer.emitter {
                if t >= 0. && (l.looping || t < layer.lifetime + EMIT_TAIL_SEC) {
                    let damp = at.surface.damp(l.sprite);
                    out.particles.push(ParticleEmitter3D {
                        key: seed ^ (index as u64 + 1).wrapping_mul(0x9e37_79b9_7f4a_7c15),
                        emitted: l.emitted(t, layer.lifetime, &layer.intensity, at.strength * damp),
                        layer: l.clone(),
                        age: t,
                        origin,
                        direction: axis,
                        velocity: at.velocity,
                        floor_y: deck_y,
                        strength: at.strength,
                        surface: at.surface,
                    });
                }
                continue;
            }
            let held = matches!(&layer.emitter, Emitter::FogVolume(l) if l.hold);
            if age < 0. || (age >= 1. && !held) {
                continue;
            }
            let gain = layer.intensity.at(age);
            if gain <= 0. {
                continue;
            }
            let mut rng = Pcg32::new(seed, index as u64);
            match &layer.emitter {
                Emitter::Particles(_) => {}
                Emitter::FogVolume(l) => {
                    let gain = layer.intensity.at(l.age(t, layer.lifetime));
                    let variation = rng.next_f32();
                    let cloud = l.at(t, layer.lifetime, gain, at, variation);
                    out.fog_volumes.push(cloud);
                }
                Emitter::BeamRibbon(l) => out.beams.push(BeamFx3D {
                    start: origin,
                    end: origin + axis * l.length,
                    width: l.sheath_width,
                    color: l.sheath_color * gain,
                    kind: BeamKind::LayeredPlasma {
                        core_color: l.core_color * gain,
                        core_fraction: l.core_width / l.sheath_width,
                        phase: t * l.noise_speed,
                    },
                }),
                Emitter::ShockRing(l) => {
                    for j in 0..l.count {
                        let center = origin + axis * (j as f32 * l.spacing + t * l.drift_speed);
                        let radius = l.start_radius + (l.end_radius - l.start_radius) * age;
                        out.beams.push(BeamFx3D {
                            start: center,
                            end: center + axis * radius,
                            width: l.thickness,
                            color: l.color * gain,
                            kind: BeamKind::ShockRing,
                        });
                    }
                }
                Emitter::PressureFront(l) => {
                    // A blast slows as it spreads: radius grows with time to the power 2/5.
                    let radius = l.start_radius + (l.end_radius - l.start_radius) * age.powf(0.4);
                    out.beams.push(BeamFx3D {
                        start: origin,
                        end: origin + axis * radius,
                        width: l.thickness,
                        color: l.color,
                        kind: BeamKind::PressureFront(PressureFront {
                            half_angle: l.half_angle,
                            age,
                            refraction: l.refraction * gain * (1. - age).sqrt(),
                            glow: l.glow.at(age) * gain,
                            vapor: l.vapor.at(age) * gain,
                            cell: l.cell,
                        }),
                    });
                }
                Emitter::VolumetricPlume(l) => {
                    let is_thruster = matches!(l.kind, PlumeKind::ThrusterPlume);
                    let (loft_time, spread) = match l.kind {
                        PlumeKind::Smoke | PlumeKind::Blast => {
                            (-(-1.35 * t).exp_m1() / 1.35, 0.22 + 0.78 * age.powf(0.65))
                        }
                        _ => (t, 0.25 + age),
                    };
                    for _ in 0..l.count {
                        let offset = unit(&mut rng) * l.spread * rng.next_f32().cbrt();
                        let radius = l.radius.at(age) * rng.range_f32(0.82, 1.18);
                        let center = if is_thruster {
                            origin
                        } else {
                            let mut center =
                                origin + offset * spread + Vec3::Y * l.upward_loft * loft_time;
                            let half_height =
                                if matches!(l.kind, PlumeKind::ShockDisc | PlumeKind::HeatHaze) {
                                    0.
                                } else {
                                    radius
                                };
                            center.y = center.y.max(deck_y + l.min_deck_clearance + half_height);
                            center
                        };
                        let kind = match l.kind {
                            PlumeKind::Blast => ParticleKind::Blast,
                            PlumeKind::Flame => ParticleKind::Flame,
                            PlumeKind::Smoke => ParticleKind::Smoke,
                            PlumeKind::ThrusterPlume => ParticleKind::ThrusterPlume,
                            PlumeKind::MuzzleFlare => ParticleKind::MuzzleFlare,
                            PlumeKind::ShockDisc | PlumeKind::HeatHaze => ParticleKind::ShockDisc,
                        };
                        let speed = if l.flipbook_speed > 0. {
                            l.flipbook_speed
                        } else if matches!(l.kind, PlumeKind::Smoke) {
                            0.72
                        } else {
                            1.
                        };
                        let em = if l.emission_gain > 0. {
                            l.emission_gain
                        } else {
                            1.
                        };
                        out.billboards.push(BillboardFx3D {
                            center,
                            rotation: match l.kind {
                                PlumeKind::Smoke | PlumeKind::Blast => {
                                    rng.range_f32(0., std::f32::consts::TAU)
                                }
                                PlumeKind::Flame => rng.range_f32(-0.24, 0.24),
                                _ => 0.,
                            },
                            velocity: if is_thruster {
                                dir.normalize_or(Vec3::NEG_Y)
                            } else {
                                axis
                            },
                            radius,
                            color: l.tint * em,
                            opacity: (gain * l.opacity.at(age)).clamp(0., 1.),
                            age: (age * speed).clamp(0., 0.999),
                            kind,
                        });
                    }
                }
                Emitter::SparkArc(l) => {
                    for _ in 0..l.count {
                        let velocity = (unit(&mut rng) + Vec3::Y * 0.55 + axis * 0.18)
                            .normalize_or(axis)
                            * rng.range_f32(l.speed_min, l.speed_max);
                        let position = |s: f32| {
                            let travel = if l.drag > 0.0001 {
                                -(-l.drag * s).exp_m1() / l.drag
                            } else {
                                s
                            };
                            origin + velocity * travel - Vec3::Y * (0.5 * l.gravity * s * s)
                        };
                        let head = position(t);
                        if head.y < deck_y {
                            continue;
                        }
                        let trail_time = (l.streak_length / velocity.length().max(0.01)).min(t);
                        if trail_time <= 0. {
                            continue;
                        }
                        let tail = position(t - trail_time);
                        let bend = position(t - trail_time * 0.5) - (tail + head) * 0.5;
                        out.beams.push(BeamFx3D {
                            start: tail,
                            end: head,
                            width: l.streak_length * 0.047,
                            color: l.color * gain,
                            kind: BeamKind::SparkArc { bend },
                        });
                    }
                }
                Emitter::ShellBurst(l) => {
                    for _ in 0..l.count {
                        let basis = axis.any_orthonormal_vector();
                        let vel = basis * l.eject_velocity.x
                            + axis.cross(basis) * l.eject_velocity.y
                            + axis * l.eject_velocity.z
                            + unit(&mut rng) * l.eject_velocity.length() * 0.22;
                        let floor = deck_y + l.radius;
                        let mut pos = origin + vel * t - Vec3::Y * (4.905 * t * t);
                        let impact = (vel.y
                            + (vel.y * vel.y + 19.62 * (origin.y - floor).max(0.)).sqrt())
                            / 9.81;
                        if t >= impact {
                            let elapsed = t - impact;
                            pos.y = floor
                                + ((19.62 * l.bounce_height).sqrt() * elapsed
                                    - 4.905 * elapsed * elapsed)
                                    .max(0.);
                        }
                        out.billboards.push(BillboardFx3D {
                            rotation: 0.,
                            center: pos,
                            velocity: vel,
                            radius: l.radius,
                            color: l.color,
                            opacity: gain.min(1.),
                            age: (rng.next_f32() * std::f32::consts::TAU + t * l.spin) / 9.,
                            kind: ParticleKind::Casing,
                        });
                    }
                }
                Emitter::FlashLight(l) => out.lights.push(PointLight3D {
                    position_radius: origin.extend(l.radius).into(),
                    color_intensity: l
                        .color
                        .extend(gain * l.peak_intensity * (-t * l.decay_rate).exp())
                        .into(),
                    ..Default::default()
                }),
                Emitter::SurfaceMark(l) => {
                    if out.surface_marks.len() < MAX_CLUSTERED_DECALS {
                        out.surface_marks.push(l.project(origin, axis, gain));
                    }
                }
                Emitter::GroundMark(l) => {
                    if out.ground_marks.len() < MAX_GROUND_MARKS {
                        out.ground_marks.push(GroundMark {
                            layer: *l,
                            center: origin.xz(),
                            forward: axis.xz().normalize_or(Vec2::X),
                            age,
                            strength: gain.min(2.),
                            seed: seed as u32 ^ index as u32,
                        });
                    }
                }
                Emitter::WeatherSheet(l) => {
                    for _ in 0..l.density {
                        let rain = matches!(l.kind, WeatherSheetKind::Rain);
                        let (s, c) = l.slant_angle.sin_cos();
                        let vel = Vec3::new(s, -c, 0.) * if rain { 10. } else { 0.7 };
                        let span = Vec3::new(12., 7., 8.);
                        let start =
                            Vec3::new(rng.next_f32(), rng.next_f32(), rng.next_f32()) * span;
                        let pos = origin + (start + vel * t).rem_euclid(span) - span * 0.5;
                        let color = if rain {
                            Vec3::new(0.38, 0.52, 0.62)
                        } else {
                            Vec3::splat(0.48)
                        };
                        out.beams.push(BeamFx3D {
                            start: pos,
                            end: pos + vel * 0.032,
                            width: if rain { 0.008 } else { 0.018 },
                            color: color
                                * (gain * l.shimmer_intensity)
                                * (0.75 + 0.25 * (t * 4. + start.x).sin()),
                            kind: BeamKind::Rain,
                        });
                    }
                }
            }
        }
        for light in &mut out.lights[first_light..] {
            light.position_radius[3] *= at.strength.cbrt();
            light.color_intensity[3] *= at.strength;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_layer_type_has_a_working_example_and_a_field_for_each_setting() {
        for spec in schema::LAYERS {
            let recipe = VfxRecipe::from_json(&format!("{{\"layers\": [{}]}}", spec.example))
                .unwrap_or_else(|e| panic!("{}: {e}", spec.name));
            let whole = serde_json::to_value(&recipe.layers[0]).unwrap();
            let mut settings: Vec<_> = whole.as_object().unwrap().keys().cloned().collect();
            settings.retain(|k| k != "type");
            let mut known: Vec<_> = schema::COMMON_FIELDS
                .iter()
                .chain(spec.fields)
                .map(|f| f.name.to_string())
                .collect();
            settings.sort();
            known.sort();
            assert_eq!(settings, known, "{}", spec.name);
        }
    }

    #[test]
    fn a_stronger_hit_throws_brighter_light_further() {
        let recipe = VfxRecipe::from_json(
            r#"{"layers": [{"type": "flash_light", "lifetime": 0.3, "radius": 10, "color": [1, 1, 1], "peak_intensity": 50, "decay_rate": 9}]}"#,
        )
        .unwrap();
        let light = |strength| {
            let mut out = VfxEmitOut::default();
            recipe.play(
                &VfxPlay {
                    strength,
                    ..Default::default()
                },
                &mut out,
            );
            (
                out.lights[0].position_radius[3],
                out.lights[0].color_intensity[3],
            )
        };
        let (near, dim) = light(1.);
        let (far, bright) = light(8.);
        assert!((far / near - 2.).abs() < 1e-4 && (bright / dim - 8.).abs() < 1e-4);
    }

    #[test]
    fn powder_is_paler_and_greyer_than_the_ground_it_came_from() {
        for material in VfxMaterial::ALL {
            let surface = VfxSurface::of(material, 0.);
            let powder = surface.powder();
            let tint = |c: Vec3| c.max_element() / c.min_element();
            assert!(
                powder.min_element() > surface.color.min_element(),
                "{material:?}"
            );
            assert!(tint(powder) <= tint(surface.color), "{material:?}");
        }
    }

    #[test]
    fn a_broken_recipe_names_each_field_and_the_way_to_fix_it() {
        let e = VfxRecipe::from_json(
            r#"{"layers": [
                {"type": "particels", "lifetime": 1},
                {"type": "particles", "sprite": "dusty", "count": 20, "life": [2, 1], "size": [0.1, 0.2], "lifetime": 1, "dragg": 3},
                {"type": "flash_light", "lifetime": -1, "radius": 4, "color": [1, 1, 1], "peak_intensity": 9}
            ]}"#,
        )
        .unwrap_err();
        for expected in [
            "layers[0].type: \"particels\" is not a layer type. Did you mean \"particles\"?",
            "layers[1].sprite: \"dusty\" is not known. Did you mean \"dust\"?",
            "layers[1].life: [2,1] runs from high to low.",
            "layers[1].dragg: is not a particles field. Did you mean \"drag\"?",
            "layers[2].lifetime: -1 is outside 0.001 to 600.",
            "layers[2].decay_rate: is required.",
        ] {
            assert!(e.contains(expected), "missing {expected:?} in:\n{e}");
        }
    }

    #[test]
    fn surface_mark_projects_onto_a_vertical_receiver_and_expires() {
        let src = r#"{"layers":[{"type":"surface_mark","slot":7,"lifetime":1,"half_extents":[1,0.4,0.02]}]}"#;
        let recipe = VfxRecipe::from_json(src).unwrap();
        let mut out = VfxEmitOut::default();
        for t in [0.5, 1.] {
            recipe.evaluate(t, Vec3::Y, Vec3::X, 0., 0, &mut out);
        }
        assert_eq!(out.surface_marks.len(), 1);
        let pose = out.surface_marks[0].obb_to_world().unwrap();
        assert!(
            pose.transform_point3(Vec3::Z)
                .distance(Vec3::Y + Vec3::X * 0.02)
                < 0.0001
        );
        assert!(VfxRecipe::from_json(&src.replace('7', "8")).is_err());
        assert!(VfxRecipe::from_json(&src.replace("0.02", "-1")).is_err());
    }

    #[test]
    fn thruster_plumes_stay_at_the_nozzle_while_smoke_respects_deck_clearance() {
        let plume = VolumetricPlumeLayer {
            kind: PlumeKind::ThrusterPlume,
            count: 3,
            spread: 0.1,
            upward_loft: 0.05,
            min_deck_clearance: 0.4,
            radius: Curve(vec![[0., 0.32]]),
            tint: Vec3::ONE,
            opacity: Curve::default(),
            emission_gain: 1.0,
            flipbook_speed: 1.0,
        };
        let recipe = VfxRecipe {
            layers: [
                plume.clone(),
                VolumetricPlumeLayer {
                    kind: PlumeKind::Smoke,
                    ..plume
                },
            ]
            .map(|plume| VfxLayer {
                delay: 0.0,
                lifetime: 1.0,
                intensity: Curve::default(),
                surfaces: vec![],
                emitter: Emitter::VolumetricPlume(plume),
            })
            .into(),
        };
        let nozzle = Vec3::new(2.0, 0.1, -1.0);
        let exhaust = Vec3::new(0.0, -3.0, 4.0);
        let deck_y = 0.2;

        for (age, direction) in [(0.0, exhaust), (0.6, Vec3::ZERO)] {
            let mut out = VfxEmitOut::default();
            recipe.evaluate(age, nozzle, direction, deck_y, 42, &mut out);
            assert_eq!(out.billboards.len(), 6);
            for jet in &out.billboards[..3] {
                assert!(matches!(jet.kind, ParticleKind::ThrusterPlume));
                assert_eq!(jet.center, nozzle);
                assert_eq!(jet.velocity, direction.normalize_or(Vec3::NEG_Y));
            }
            for smoke in &out.billboards[3..] {
                assert!(matches!(smoke.kind, ParticleKind::Smoke));
                assert!(smoke.center.y >= deck_y + 0.4 + smoke.radius);
            }
        }
    }

    #[test]
    fn two_copies_of_a_recipe_played_alike_give_the_same_particles() {
        let example = |name| {
            let spec = schema::LAYERS.iter().find(|l| l.name == name);
            spec.unwrap().example
        };
        let json = format!(r#"{{"layers": [{}, {0}]}}"#, example("particles"));
        let keys = |recipe: &VfxRecipe, seed| {
            let mut out = VfxEmitOut::default();
            let play = VfxPlay {
                seed,
                ..Default::default()
            };
            recipe.play(&play, &mut out);
            [out.particles[0].key, out.particles[1].key]
        };
        let [a, b] = [(); 2].map(|_| VfxRecipe::from_json(&json).unwrap());
        assert_eq!(keys(&a, 5), keys(&b, 5));
        assert_ne!(keys(&a, 5), keys(&a, 6));
        assert_ne!(keys(&a, 5)[0], keys(&a, 5)[1]);
    }

    #[test]
    fn a_held_cloud_stays_and_a_plain_one_ends() {
        let cloud = |hold: bool| {
            let json = format!(
                r#"{{"layers": [{{"type": "fog_volume", "lifetime": 2, "size": [1, 1, 1], "density": 1, "color": [1, 1, 1], "hold": {hold}}}]}}"#
            );
            let mut out = VfxEmitOut::default();
            let late = VfxPlay {
                time: 50.,
                ..Default::default()
            };
            VfxRecipe::from_json(&json).unwrap().play(&late, &mut out);
            out.fog_volumes.len()
        };
        assert_eq!([cloud(true), cloud(false)], [1, 0]);
    }
}
