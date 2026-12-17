//! Diagnostic character motor: an upright capsule that walks, steps, slides
//! and jumps against an [`ObstacleRegistry`] and optional [`TerrainField`],
//! and reports exact signed millimetre gaps so a failed move explains itself.
//!
//! Conventions:
//! - The motor position is the capsule centre. The foot is
//!   `position.y - half_segment - radius`.
//! - Obstacle boxes span `center.y ..= center.y + half_extents.y`, matching
//!   [`crate::sweep_capsule`]. Ramps are treated as their bounding box.
//! - Gravity is integrated exactly for constant acceleration
//!   (`dx = v*dt + g*dt^2/2`), so sampled positions lie on the analytic arc.
//! - Millimetres round to nearest with ties away from zero.

use crate::{capsule_contact, ObstacleRecord, ObstacleRegistry, TerrainField};
use strata_core::math::{max_f32, round_f32, sqrt_f32};
use strata_core::Vec3;

/// Gravity applied by [`move_and_slide_character`].
pub const CHARACTER_GRAVITY_Y: f32 = -9.81;
/// Range of the ground and ceiling probes, in metres.
pub const MOTOR_PROBE_RANGE_M: f32 = 4.0;
/// Planar search radius for ledge candidates, in metres.
pub const MOTOR_LEDGE_RANGE_M: f32 = 8.0;
/// Highest ledge top above the current support that counts as a candidate.
pub const MOTOR_LEDGE_BAND_M: f32 = 4.0;
/// Extra distance beyond the skin that still counts as standing on support.
const GROUND_TOLERANCE_M: f32 = 0.0005;
/// Slide iterations for one horizontal move.
const MAX_SLIDES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterMotorConfig {
    pub half_segment: f32,
    pub radius: f32,
    /// Minimum `normal.y` of a walkable surface.
    pub max_slope_cos: f32,
    /// Highest rise the motor climbs without jumping.
    pub step_height: f32,
    /// Distance the motor follows descending ground while walking.
    pub ground_snap: f32,
    /// Separation kept between the capsule and every surface.
    pub skin_width: f32,
}

impl CharacterMotorConfig {
    fn is_valid(&self) -> bool {
        [
            self.half_segment,
            self.radius,
            self.max_slope_cos,
            self.step_height,
            self.ground_snap,
            self.skin_width,
        ]
        .iter()
        .all(|v| v.is_finite() && *v >= 0.0)
            && self.radius > 0.0
            && self.max_slope_cos <= 1.0
    }

    fn foot_offset(&self) -> f32 {
        self.half_segment + self.radius
    }
}

/// Signed clearance to the nearest elevated landing in the movement direction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LedgeGapWitness {
    pub obstacle_id: u32,
    /// Planar distance from the foot centre to the landing's top-face edge.
    /// Negative: the foot centre is short of the edge by that much. Positive:
    /// the foot centre is over the top face by that much.
    pub horizontal_gap_mm: i32,
    /// Foot height minus the landing's top. Negative: the foot is below the
    /// ledge by that much (a jump that missed by 140 mm reports `-140`).
    pub vertical_gap_mm: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CharacterMoveReport {
    pub final_position: Vec3,
    pub final_velocity: Vec3,
    pub grounded: bool,
    /// `0` when grounded, `-gap` when airborne above walkable support, and
    /// `i32::MIN` when no support lies within [`MOTOR_PROBE_RANGE_M`].
    pub ground_gap_mm: i32,
    /// Free upward travel to the nearest overhead blocker, `0` at contact, or
    /// `i32::MAX` when nothing lies within [`MOTOR_PROBE_RANGE_M`].
    pub ceiling_clearance_mm: i32,
    pub nearest_ledge: Option<LedgeGapWitness>,
    /// First wall, steep face or ceiling hit during the move (floors excluded).
    pub hit_obstacle_id: Option<u32>,
    pub stepped_up: bool,
}

/// Move with [`CHARACTER_GRAVITY_Y`] applied.
pub fn move_and_slide_character(
    config: &CharacterMotorConfig,
    obstacles: &ObstacleRegistry,
    terrain: Option<&TerrainField>,
    pos: Vec3,
    vel: Vec3,
    dt: f32,
) -> CharacterMoveReport {
    move_and_slide_character_with_gravity(
        config,
        obstacles,
        terrain,
        pos,
        vel,
        Vec3::new(0.0, CHARACTER_GRAVITY_Y, 0.0),
        dt,
    )
}

/// Move with an explicit gravity vector. `dt == 0` only measures. Invalid
/// inputs return the unchanged pose with its measurements.
pub fn move_and_slide_character_with_gravity(
    config: &CharacterMotorConfig,
    obstacles: &ObstacleRegistry,
    terrain: Option<&TerrainField>,
    pos: Vec3,
    vel: Vec3,
    gravity: Vec3,
    dt: f32,
) -> CharacterMoveReport {
    let scene = Scene {
        cfg: config,
        obstacles,
        terrain,
    };
    let valid = config.is_valid()
        && pos.is_finite()
        && vel.is_finite()
        && gravity.is_finite()
        && dt.is_finite()
        && dt >= 0.0;
    if !valid {
        return scene.measure(pos, vel, None, false, false);
    }
    let displacement = vel.scale(dt) + gravity.scale(0.5 * dt * dt);
    let mut velocity = vel + gravity.scale(dt);
    let start_support = scene.ground(pos, config.skin_width + GROUND_TOLERANCE_M);
    let grounded_start = start_support.is_some() && vel.y <= 1e-4;
    let support_y = start_support.map(|s| s.top_y);

    let mut hit_id = None;
    let mut stepped_up = false;
    let mut p = pos;

    // Horizontal phase: slide along walls, climbing steps when grounded.
    let mut remaining = Vec3::new(displacement.x, 0.0, displacement.z);
    for _ in 0..MAX_SLIDES {
        if remaining.len_sq() <= 1e-14 {
            break;
        }
        let target = p + remaining;
        let Some(hit) = scene.sweep(p, target, |_| true) else {
            p = scene.follow_terrain(p, target, &mut remaining, &mut velocity);
            continue;
        };
        let walkable = hit.normal.y >= config.max_slope_cos;
        if !walkable && grounded_start && !stepped_up {
            if let Some(stepped) = scene.try_step(p, remaining, hit.t, support_y) {
                p = stepped;
                stepped_up = true;
                break;
            }
        }
        if !walkable && hit_id.is_none() {
            hit_id = hit.obstacle_id;
        }
        p = hit.point + hit.normal.scale(config.skin_width);
        let rest = remaining.scale(1.0 - hit.t);
        let plane = if walkable {
            hit.normal
        } else {
            // Steep faces never add upward motion.
            Vec3::new(hit.normal.x, 0.0, hit.normal.z).normalize_or_zero()
        };
        remaining = rest - plane.scale(rest.dot(plane).min(0.0));
        let vn = velocity.dot(plane);
        if vn < 0.0 {
            velocity = velocity - plane.scale(vn);
        }
    }

    // Vertical phase: fall onto floors or stop under ceilings.
    let mut grounded = false;
    if displacement.y != 0.0 {
        let target = p + Vec3::new(0.0, displacement.y, 0.0);
        let hit = scene.sweep(p, target, |_| true);
        let drop = -displacement.y;
        let footing = (displacement.y < 0.0)
            .then(|| scene.ground(p, drop + config.skin_width))
            .flatten()
            .filter(|s| hit.is_none_or(|h| h.t * drop >= s.gap - config.skin_width - 1e-6));
        let terrain_t = scene.terrain_hit(p, displacement.y);
        let terrain_first = terrain_t.filter(|&(t, _)| hit.is_none_or(|h| t < h.t));
        if let Some(s) = footing {
            p.y -= s.gap - config.skin_width;
            grounded = true;
            velocity.y = max_f32(velocity.y, 0.0);
        } else if let Some((t, normal)) = terrain_first {
            p.y += displacement.y * t + config.skin_width;
            if normal.y >= config.max_slope_cos {
                grounded = true;
                velocity.y = max_f32(velocity.y, 0.0);
            } else {
                velocity = velocity - normal.scale(velocity.dot(normal).min(0.0));
                velocity.y = velocity.y.min(0.0);
            }
        } else if let Some(h) = hit {
            let floor = displacement.y < 0.0 && h.on_top && h.normal.y >= config.max_slope_cos;
            if floor {
                p = h.point + Vec3::new(0.0, config.skin_width, 0.0);
                grounded = true;
                velocity.y = max_f32(velocity.y, 0.0);
            } else {
                if hit_id.is_none() {
                    hit_id = h.obstacle_id;
                }
                p = h.point + h.normal.scale(config.skin_width);
                if displacement.y > 0.0 {
                    velocity.y = velocity.y.min(0.0);
                } else {
                    let flat = Vec3::new(h.normal.x, 0.0, h.normal.z).normalize_or_zero();
                    let vn = velocity.dot(flat);
                    if vn < 0.0 {
                        velocity = velocity - flat.scale(vn);
                    }
                }
            }
        } else {
            p = target;
        }
    }

    // Ground snap: follow walkable ground while walking downhill.
    if !grounded && grounded_start && velocity.y <= 0.0 && config.ground_snap > 0.0 {
        if let Some(s) = scene.ground(p, config.ground_snap + config.skin_width) {
            p.y -= s.gap - config.skin_width;
            velocity.y = 0.0;
        }
    }
    scene.measure(p, velocity, hit_id, stepped_up, true)
}

/// Apply a grounded jump. Airborne motors return `Err(report.ground_gap_mm)`;
/// a non-finite or non-positive speed returns `Err(i32::MIN)`.
pub fn try_character_jump(
    report: &CharacterMoveReport,
    jump_speed: f32,
    velocity: &mut Vec3,
) -> Result<(), i32> {
    if !jump_speed.is_finite() || jump_speed <= 0.0 {
        return Err(i32::MIN);
    }
    if !report.grounded {
        return Err(report.ground_gap_mm);
    }
    velocity.y = max_f32(velocity.y, 0.0) + jump_speed;
    Ok(())
}

/// Metres to signed millimetres, saturating; non-finite becomes `i32::MIN`.
fn to_mm(m: f32) -> i32 {
    let mm = round_f32(m * 1000.0);
    if !mm.is_finite() {
        i32::MIN
    } else if mm >= i32::MAX as f32 {
        i32::MAX
    } else if mm <= i32::MIN as f32 {
        i32::MIN
    } else {
        mm as i32
    }
}

fn box_top(o: &ObstacleRecord) -> f32 {
    o.center.y + o.half_extents.y
}

/// Planar distance from `p` to the obstacle's footprint rectangle.
fn planar_distance(o: &ObstacleRecord, p: Vec3) -> f32 {
    let (lx, lz) = o.world_to_local_xz(p.x, p.z);
    let dx = max_f32(lx.abs() - o.half_extents.x, 0.0);
    let dz = max_f32(lz.abs() - o.half_extents.z, 0.0);
    sqrt_f32(dx * dx + dz * dz)
}

fn usable(o: &ObstacleRecord) -> bool {
    o.active
        && o.center.is_finite()
        && o.half_extents.is_finite()
        && o.half_extents.x > 0.0
        && o.half_extents.y > 0.0
        && o.half_extents.z > 0.0
}

#[derive(Clone, Copy)]
struct Hit {
    t: f32,
    /// Capsule centre at contact.
    point: Vec3,
    normal: Vec3,
    obstacle_id: Option<u32>,
    /// The capsule's lower sphere centre was at or above the box top, so the
    /// contact lies on the top face or its rim and supports the motor.
    on_top: bool,
}

#[derive(Clone, Copy)]
struct Support {
    /// Axial travel down to the support.
    gap: f32,
    top_y: f32,
    obstacle_id: Option<u32>,
}

struct Scene<'a> {
    cfg: &'a CharacterMotorConfig,
    obstacles: &'a ObstacleRegistry,
    terrain: Option<&'a TerrainField>,
}

impl Scene<'_> {
    fn sweep(&self, from: Vec3, to: Vec3, filter: impl Fn(&ObstacleRecord) -> bool) -> Option<Hit> {
        let reg = self.obstacles;
        let hit = capsule_contact(
            reg,
            from,
            to,
            self.cfg.half_segment,
            self.cfg.radius,
            |o| usable(o) && filter(o),
            true,
        )?;
        let o = &reg.records[hit.obstacle_idx];
        Some(Hit {
            t: hit.t,
            point: hit.point,
            normal: hit.normal,
            obstacle_id: Some(o.id),
            on_top: hit.point.y - self.cfg.half_segment >= box_top(o) - 1e-4,
        })
    }

    /// Fraction of a vertical move at which the foot meets the terrain.
    fn terrain_hit(&self, p: Vec3, dy: f32) -> Option<(f32, Vec3)> {
        let terrain = self.terrain?;
        if dy >= 0.0 {
            return None;
        }
        let foot = p.y - self.cfg.foot_offset();
        let h = terrain.sample_height(p.x, p.z);
        if foot + dy > h {
            return None;
        }
        let t = ((foot - h) / -dy).clamp(0.0, 1.0);
        Some((t, terrain.sample_terrain(p.x, p.z).normal))
    }

    /// Move horizontally to `target`, riding walkable terrain and blocking on
    /// steep terrain by sliding along its planar normal.
    fn follow_terrain(
        &self,
        p: Vec3,
        target: Vec3,
        remaining: &mut Vec3,
        velocity: &mut Vec3,
    ) -> Vec3 {
        let Some(terrain) = self.terrain else {
            *remaining = Vec3::ZERO;
            return target;
        };
        let h = terrain.sample_height(target.x, target.z);
        let foot = target.y - self.cfg.foot_offset();
        if foot >= h {
            *remaining = Vec3::ZERO;
            return target;
        }
        let normal = terrain.sample_terrain(target.x, target.z).normal;
        if normal.y >= self.cfg.max_slope_cos && h - foot <= self.cfg.step_height {
            *remaining = Vec3::ZERO;
            return Vec3::new(
                target.x,
                h + self.cfg.foot_offset() + self.cfg.skin_width,
                target.z,
            );
        }
        let flat = Vec3::new(normal.x, 0.0, normal.z).normalize_or_zero();
        *remaining = remaining.project_onto_plane(flat);
        if remaining.dot(flat) < 0.0 || flat == Vec3::ZERO {
            *remaining = Vec3::ZERO;
        }
        let vn = velocity.dot(flat);
        if vn < 0.0 {
            *velocity = *velocity - flat.scale(vn);
        }
        p
    }

    /// First walkable support within `range` below the capsule.
    /// Nearest walkable support within `range` below the foot. The foot is a
    /// flat disc of the capsule radius: a box top supports the motor when it
    /// lies under that disc, so the motor can stand partly over a rim.
    fn ground(&self, p: Vec3, range: f32) -> Option<Support> {
        let foot = p.y - self.cfg.foot_offset();
        let reg = self.obstacles;
        let mut best: Option<Support> = None;
        for o in &reg.records[..reg.count] {
            if !usable(o) {
                continue;
            }
            let top = box_top(o);
            let gap = foot - top;
            if !(-GROUND_TOLERANCE_M..=range).contains(&gap)
                || planar_distance(o, p) >= self.cfg.radius
            {
                continue;
            }
            let gap = max_f32(gap, 0.0);
            if best.is_none_or(|b| {
                gap < b.gap || (gap == b.gap && b.obstacle_id.is_some_and(|id| o.id < id))
            }) {
                best = Some(Support {
                    gap,
                    top_y: top,
                    obstacle_id: Some(o.id),
                });
            }
        }
        if let Some(terrain) = self.terrain {
            let sample = terrain.sample_terrain(p.x, p.z);
            let gap = p.y - self.cfg.foot_offset() - sample.height_m;
            if gap <= range
                && sample.normal.y >= self.cfg.max_slope_cos
                && best.is_none_or(|b| gap < b.gap)
            {
                best = Some(Support {
                    gap,
                    top_y: sample.height_m,
                    obstacle_id: None,
                });
            }
        }
        best
    }

    /// Up, forward and down sweeps. Accepts a walkable landing no higher than
    /// the step limit that makes more forward progress than sliding.
    fn try_step(
        &self,
        p: Vec3,
        remaining: Vec3,
        slide_t: f32,
        support_y: Option<f32>,
    ) -> Option<Vec3> {
        let support_y = support_y?;
        let cfg = self.cfg;
        let lift = cfg.step_height + cfg.skin_width;
        let up = match self.sweep(p, p + Vec3::new(0.0, lift, 0.0), |_| true) {
            Some(h) => max_f32(h.t * lift - cfg.skin_width, 0.0),
            None => lift,
        };
        let raised = p + Vec3::new(0.0, up, 0.0);
        let ahead = match self.sweep(raised, raised + remaining, |_| true) {
            Some(h) => raised + remaining.scale(h.t),
            None => raised + remaining,
        };
        let dir = remaining.normalize_or_zero();
        let progress = (ahead - p).dot(dir);
        if progress <= remaining.len() * slide_t + 1e-6 {
            return None;
        }
        let drop = up + cfg.skin_width;
        let landing = self.ground(ahead, drop)?;
        let rise = landing.top_y - support_y;
        if rise > cfg.step_height + 1e-4 || rise <= 0.0 {
            return None;
        }
        Some(ahead - Vec3::new(0.0, landing.gap - cfg.skin_width, 0.0))
    }

    fn measure(
        &self,
        p: Vec3,
        velocity: Vec3,
        hit_obstacle_id: Option<u32>,
        stepped_up: bool,
        valid: bool,
    ) -> CharacterMoveReport {
        let cfg = self.cfg;
        let ground = valid.then(|| self.ground(p, MOTOR_PROBE_RANGE_M)).flatten();
        let grounded = ground
            .is_some_and(|g| g.gap <= cfg.skin_width + GROUND_TOLERANCE_M && velocity.y <= 1e-4);
        let ground_gap_mm = match ground {
            _ if grounded => 0,
            Some(g) => -to_mm(max_f32(g.gap, 0.0)),
            None => i32::MIN,
        };
        let ceiling_clearance_mm = if valid {
            let up = p + Vec3::new(0.0, MOTOR_PROBE_RANGE_M, 0.0);
            match self.sweep(p, up, |o| o.center.y >= p.y + cfg.half_segment - 1e-4) {
                Some(h) => to_mm(h.t * MOTOR_PROBE_RANGE_M),
                None => i32::MAX,
            }
        } else {
            i32::MAX
        };
        let foot = p.y - cfg.foot_offset();
        let support = ground.map_or((foot, None), |g| (g.top_y, g.obstacle_id));
        let nearest_ledge = if valid {
            self.nearest_ledge(p, velocity, support)
        } else {
            None
        };
        CharacterMoveReport {
            final_position: p,
            final_velocity: velocity,
            grounded,
            ground_gap_mm,
            ceiling_clearance_mm,
            nearest_ledge,
            hit_obstacle_id,
            stepped_up,
        }
    }

    fn nearest_ledge(
        &self,
        p: Vec3,
        velocity: Vec3,
        (support_y, support_id): (f32, Option<u32>),
    ) -> Option<LedgeGapWitness> {
        let dir = Vec3::new(velocity.x, 0.0, velocity.z).normalize_or_zero();
        let foot = p.y - self.cfg.foot_offset();
        let reg = self.obstacles;
        let mut best: Option<(f32, &ObstacleRecord)> = None;
        for o in &reg.records[..reg.count] {
            let top = box_top(o);
            if !usable(o)
                || Some(o.id) == support_id
                || top <= support_y + 1e-3
                || top - support_y > MOTOR_LEDGE_BAND_M
            {
                continue;
            }
            let (lx, lz) = o.world_to_local_xz(p.x, p.z);
            let dx = lx.abs() - o.half_extents.x;
            let dz = lz.abs() - o.half_extents.z;
            let (ox, oz) = (max_f32(dx, 0.0), max_f32(dz, 0.0));
            let outside = sqrt_f32(ox * ox + oz * oz);
            let signed = if outside > 0.0 {
                outside
            } else {
                max_f32(dx, dz)
            };
            if signed > MOTOR_LEDGE_RANGE_M {
                continue;
            }
            if signed > 0.0 && dir != Vec3::ZERO {
                let qx = lx.clamp(-o.half_extents.x, o.half_extents.x);
                let qz = lz.clamp(-o.half_extents.z, o.half_extents.z);
                let (wx, wz) = o.local_to_world_vec_xz(qx - lx, qz - lz);
                if wx * dir.x + wz * dir.z <= 0.0 {
                    continue;
                }
            }
            if best.is_none_or(|(d, b)| signed < d || (signed == d && o.id < b.id)) {
                best = Some((signed, o));
            }
        }
        best.map(|(signed, o)| LedgeGapWitness {
            obstacle_id: o.id,
            horizontal_gap_mm: to_mm(-signed),
            vertical_gap_mm: to_mm(foot - box_top(o)),
        })
    }
}
