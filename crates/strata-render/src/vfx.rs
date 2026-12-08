//! Stateless, seedable recipes. Lengths are world units, durations are seconds,
//! and colors are linear HDR. Evaluation appends so multiple recipes can share a packet.
use crate::*;
use serde::{Deserialize, Serialize};
use strata_core::Pcg32;

/// Piecewise linear [normalized age, value] keys, held beyond either endpoint.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Curve(pub Vec<[f32; 2]>);
impl Default for Curve {
    fn default() -> Self {
        Self(vec![[0., 1.]])
    }
}
impl Curve {
    fn valid(&self) -> bool {
        !self.0.is_empty()
            && self
                .0
                .iter()
                .all(|&[x, y]| (0. ..=1.).contains(&x) && y >= 0.)
            && self.0.windows(2).all(|p| p[0][0] < p[1][0])
    }
    fn at(&self, age: f32) -> f32 {
        let i = self.0.partition_point(|k| k[0] < age);
        match (i.checked_sub(1).and_then(|i| self.0.get(i)), self.0.get(i)) {
            (Some(&[a, v]), Some(&[b, w])) => v + (w - v) * (age - a) / (b - a),
            (Some(k), _) | (_, Some(k)) => k[1],
            _ => 0.,
        }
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
    #[serde(flatten)]
    pub emitter: Emitter,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Emitter {
    BeamRibbon(BeamRibbonLayer),
    ShockRing(ShockRingLayer),
    VolumetricPlume(VolumetricPlumeLayer),
    SparkArc(SparkArcLayer),
    ShellBurst(ShellBurstLayer),
    FlashLight(FlashLightLayer),
    WeatherSheet(WeatherSheetLayer),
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
#[derive(Default)]
pub struct VfxEmitOut {
    pub beams: Vec<BeamFx3D>,
    pub billboards: Vec<BillboardFx3D>,
    pub lights: Vec<PointLight3D>,
}
impl VfxEmitOut {
    pub fn apply_to_frame<'a>(&'a self, frame: &mut FramePacket<'a>) {
        frame.fx_beams = &self.beams;
        frame.fx_billboards = &self.billboards;
        frame.lights = &self.lights;
    }
}

fn unit(rng: &mut Pcg32) -> Vec3 {
    let y = rng.range_f32(-1., 1.);
    let (s, c) = (rng.next_f32() * std::f32::consts::TAU).sin_cos();
    let r = (1. - y * y).sqrt();
    Vec3::new(r * c, y, r * s)
}

impl VfxRecipe {
    pub fn from_json(s: &str) -> Result<Self, String> {
        let recipe: Self = serde_json::from_str(s).map_err(|e| e.to_string())?;
        for (i, layer) in recipe.layers.iter().enumerate() {
            let valid = match &layer.emitter {
                Emitter::BeamRibbon(l) => {
                    l.core_width > 0. && l.sheath_width >= l.core_width && l.length > 0.
                }
                Emitter::ShockRing(l) => {
                    l.start_radius > 0. && l.end_radius > 0. && l.thickness > 0.
                }
                Emitter::VolumetricPlume(l) => {
                    l.radius.valid()
                        && l.opacity.valid()
                        && l.spread >= 0.
                        && l.min_deck_clearance >= 0.
                }
                Emitter::SparkArc(l) => {
                    l.speed_min >= 0.
                        && l.speed_max >= l.speed_min
                        && l.drag >= 0.
                        && l.streak_length > 0.
                }
                Emitter::ShellBurst(l) => l.radius > 0. && l.bounce_height >= 0.,
                Emitter::FlashLight(l) => {
                    l.radius > 0. && l.decay_rate >= 0. && l.peak_intensity >= 0.
                }
                Emitter::WeatherSheet(l) => l.shimmer_intensity >= 0.,
            };
            if !valid || layer.lifetime <= 0. || layer.delay < 0. || !layer.intensity.valid() {
                return Err(format!("invalid timing, curve or dimensions in layer {i}"));
            }
        }
        Ok(recipe)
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
        let axis = dir.normalize_or(Vec3::Y);
        for (index, layer) in self.layers.iter().enumerate() {
            let t = t_sec - layer.delay;
            let age = t / layer.lifetime;
            if !(0. ..1.).contains(&age) {
                continue;
            }
            let gain = layer.intensity.at(age);
            if gain <= 0. {
                continue;
            }
            let mut rng = Pcg32::new(seed, index as u64);
            match &layer.emitter {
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
                Emitter::VolumetricPlume(l) => {
                    let is_thruster = matches!(l.kind, PlumeKind::ThrusterPlume);
                    let (loft_time, spread) = match l.kind {
                        PlumeKind::Smoke | PlumeKind::Blast => (
                            -(-1.35 * t).exp_m1() / 1.35,
                            0.22 + 0.78 * age.powf(0.65),
                        ),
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
                                PlumeKind::Smoke | PlumeKind::Blast => rng.range_f32(0., std::f32::consts::TAU),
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
