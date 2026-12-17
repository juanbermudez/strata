//! Character motion, trigger overlap and millimeter jump traces.
//!
//! Characters are upright capsules swept against solid box colliders with
//! `strata_physics::sweep_capsule` in a slide loop. Vertical motion
//! integrates the exact constant-gravity parabola per tick, and the jump apex
//! is solved analytically inside the tick where vertical velocity crosses
//! zero, so a [`JumpTrace`] margin carries no integration error.

use alloc::{collections::BTreeSet, sync::Arc, vec::Vec};
use strata_core::{
    math::{abs_f32, max_f32, min_f32, sqrt_f32},
    Vec3,
};
use strata_physics::{
    sweep_capsule, ObstacleRayHit, ObstacleRecord, ObstacleRegistry, MAX_OBSTACLES,
};

use crate::{
    components::{ColliderShape, JumpState},
    to_mm,
    vm::Scratch,
    world::{PendingEnter, Phase, RunFault, TickReport, TriggerEnter, World, DT},
    EntityId,
};

/// Outcome of one jump, in signed integer millimeters. A negative value
/// means the jump failed by that amount (`INV-18`).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct JumpTrace {
    pub actor: EntityId,
    /// Elevated solid box the jump was aimed at, chosen at launch.
    pub target_obstacle: Option<EntityId>,
    /// Best planar foot position relative to the target's top footprint:
    /// positive inside it, negative outside by that distance.
    pub horizontal_gap_mm: i32,
    /// Apex foot height minus target top height. `-140` means the apex fell
    /// 140 mm short of the top.
    pub vertical_gap_mm: i32,
    pub cleared: bool,
    pub launch_tick: u64,
    pub end_tick: u64,
    pub apex_foot_mm: i32,
}

/// Probe range for the foot-to-support gap.
const GROUND_PROBE_M: f32 = 10.0;
const FALL_LIMIT_M: f32 = 4.0;
const MAX_JUMP_TICKS: u64 = 600;
const OUT_OF_BOUNDS_Y: f32 = -100.0;
/// Contacts with `normal.y` at or above this are walkable support.
pub const WALKABLE_NORMAL_Y: f32 = 0.7;
const SKIN_M: f32 = 0.0001;
const SLIDE_ITERATIONS: usize = 3;

/// Sweeps a capsule and slides along contacts.
///
/// `vertical` passes deflect along the true contact normal but never gain
/// height from a steep contact (`normal.y < WALKABLE_NORMAL_Y`), so a capsule
/// slides off an edge instead of hanging on it. Horizontal passes slide along
/// the contact normal flattened to the ground plane, so pushing into a ledge
/// never lifts the capsule over it.
fn slide(
    reg: &ObstacleRegistry,
    from: Vec3,
    disp: Vec3,
    half_seg: f32,
    radius: f32,
    vertical: bool,
) -> (Vec3, [Option<ObstacleRayHit>; SLIDE_ITERATIONS]) {
    let mut pos = from;
    let mut rem = disp;
    let mut contacts = [None; SLIDE_ITERATIONS];
    for slot in &mut contacts {
        if rem.len_sq() == 0.0 {
            break;
        }
        let Some(hit) = sweep_capsule(reg, pos, pos + rem, half_seg, radius) else {
            pos = pos + rem;
            break;
        };
        *slot = Some(hit);
        let before = rem.scale(1.0 - hit.t);
        let n = if vertical {
            hit.normal
        } else {
            Vec3::new(hit.normal.x, 0.0, hit.normal.z).normalize_or_zero()
        };
        pos = hit.point + n.scale(SKIN_M);
        rem = before;
        let into = rem.dot(n);
        if into < 0.0 {
            rem = rem - n.scale(into);
        }
        if vertical && hit.normal.y < WALKABLE_NORMAL_Y && rem.y > max_f32(before.y, 0.0) {
            rem.y = max_f32(before.y, 0.0);
        }
        if !vertical {
            rem.y = 0.0;
        }
    }
    (pos, contacts)
}

fn rect_signed_mm(o: &ObstacleRecord, x: f32, z: f32) -> i32 {
    let dx = abs_f32(x - o.center.x) - o.half_extents.x;
    let dz = abs_f32(z - o.center.z) - o.half_extents.z;
    if dx <= 0.0 && dz <= 0.0 {
        to_mm(min_f32(-dx, -dz))
    } else {
        let (ox, oz) = (max_f32(dx, 0.0), max_f32(dz, 0.0));
        -to_mm(sqrt_f32(ox * ox + oz * oz))
    }
}

impl World {
    /// Solid boxes as obstacle records (base at `center.y`, height in
    /// `half_extents.y`) plus the entity behind each record.
    pub(crate) fn obstacle_registry(&self) -> (ObstacleRegistry, Vec<EntityId>) {
        let mut reg = ObstacleRegistry::new();
        let mut owners = Vec::new();
        for (i, c) in self.cols.collider.iter() {
            let ColliderShape::Box { half_extents: h } = c.shape else {
                continue;
            };
            if !c.solid || owners.len() >= MAX_OBSTACLES {
                continue;
            }
            let (Some(e), Some(t)) = (self.entity_at(i), self.cols.transform.get(i)) else {
                continue;
            };
            let center = Vec3::new(t.pos.x, t.pos.y - h.y, t.pos.z);
            let rec =
                ObstacleRecord::new(i, 0, 0, 0, center, h.x, 2.0 * h.y, h.z, 0.0, 0.0, 0.0, 0);
            if reg.push(rec).is_some() {
                owners.push(e);
            }
        }
        (reg, owners)
    }

    pub(crate) fn run_motion(&mut self, scratch: &mut Scratch, report: &mut TickReport) {
        let (reg, owners) = self.obstacle_registry();
        let tick = self.tick;
        let chars: Vec<u32> = self.cols.character.iter().map(|(i, _)| i).collect();
        for i in chars {
            let Some(e) = self.entity_at(i) else { continue };
            if scratch.despawn.contains(&e) {
                continue;
            }
            let ch = *self.cols.character.get(i).expect("listed");
            let Some(mut rt) = self.cols.character_rt.get(i).copied() else {
                continue;
            };
            let Some(tr) = self.cols.transform.get(i).copied() else {
                continue;
            };
            let mut vel = self.cols.velocity.get(i).map_or(Vec3::ZERO, |v| v.lin);
            let intent = scratch.intents.get(&e).copied().unwrap_or_default();
            let half_seg = max_f32(ch.half_height - ch.radius, 0.0);
            let pos = tr.pos;
            let foot = pos.y - ch.half_height;
            scratch.charge(Phase::Motion, e, 1);

            vel.x = intent.movement[0];
            vel.z = intent.movement[1];
            if intent.jump && rt.grounded {
                vel.y = ch.jump_speed;
                rt.grounded = false;
                let dir = (abs_f32(vel.x) + abs_f32(vel.z) > 0.0).then_some([vel.x, vel.z]);
                let target = select_target(&reg, &owners, pos, foot, dir);
                rt.jump = Some(JumpState {
                    launch_tick: tick,
                    launch_pos: pos,
                    launch_foot_y: foot,
                    apex_foot_y: foot,
                    target: target.map(|(e, _, _)| e),
                    target_top_y: target.map_or(0.0, |(_, top, _)| top),
                    best_horizontal_mm: target
                        .map_or(0, |(_, _, k)| rect_signed_mm(&reg.records[k], pos.x, pos.z)),
                });
            }

            // Exact parabola over one tick.
            let vy0 = vel.y;
            let dy = vy0 * DT - 0.5 * ch.gravity * DT * DT;
            let vy1 = vy0 - ch.gravity * DT;
            let disp = Vec3::new(vel.x * DT, dy, vel.z * DT);
            // Vertical pass first (support and ceilings), then horizontal.
            let (mid, vcontacts) = slide(
                &reg,
                pos,
                Vec3::new(0.0, disp.y, 0.0),
                half_seg,
                ch.radius,
                true,
            );
            let (new_pos, hcontacts) = slide(
                &reg,
                mid,
                Vec3::new(disp.x, 0.0, disp.z),
                half_seg,
                ch.radius,
                false,
            );
            let touched = vcontacts.iter().chain(&hcontacts).flatten().count() as u32;
            scratch.charge(Phase::Motion, e, 2 + touched);
            let mut support = None;
            let mut ceiling = false;
            for c in vcontacts.iter().flatten() {
                if c.normal.y >= WALKABLE_NORMAL_Y {
                    support = Some(c.obstacle_idx);
                }
                if c.normal.y <= -WALKABLE_NORMAL_Y {
                    ceiling = true;
                }
            }
            vel.y = vy1;
            let landed = support.is_some() && vy1 <= 0.0;
            if landed {
                vel.y = 0.0;
            }
            if ceiling && vel.y > 0.0 {
                vel.y = 0.0;
            }
            rt.grounded = landed;
            let new_foot = new_pos.y - ch.half_height;
            rt.ground_gap_mm = if landed {
                0
            } else {
                scratch.charge(Phase::Motion, e, 1);
                let probe = Vec3::new(new_pos.x, new_pos.y - GROUND_PROBE_M, new_pos.z);
                sweep_capsule(&reg, new_pos, probe, half_seg, ch.radius)
                    .map_or(to_mm(GROUND_PROBE_M), |h| to_mm(h.t * GROUND_PROBE_M))
            };
            rt.air_ticks = if landed {
                0
            } else {
                rt.air_ticks.saturating_add(1)
            };

            if let Some(mut js) = rt.jump {
                if vy0 > 0.0 && vy1 <= 0.0 {
                    js.apex_foot_y = max_f32(js.apex_foot_y, foot + vy0 * vy0 / (2.0 * ch.gravity));
                }
                js.apex_foot_y = max_f32(js.apex_foot_y, new_foot);
                if let Some(k) = js.target.and_then(|t| owners.iter().position(|o| *o == t)) {
                    js.best_horizontal_mm = js.best_horizontal_mm.max(rect_signed_mm(
                        &reg.records[k],
                        new_pos.x,
                        new_pos.z,
                    ));
                }
                let ended = (landed && tick > js.launch_tick)
                    || new_foot < js.launch_foot_y - FALL_LIMIT_M
                    || tick - js.launch_tick >= MAX_JUMP_TICKS;
                if ended {
                    let landed_on = support.and_then(|k| owners.get(k).copied());
                    let (vertical, horizontal, cleared) = match js.target {
                        Some(t) => (
                            to_mm(js.apex_foot_y - js.target_top_y),
                            js.best_horizontal_mm,
                            landed && landed_on == Some(t),
                        ),
                        None => (0, 0, landed),
                    };
                    rt.last_ledge_gap_mm = vertical;
                    rt.jump = None;
                    report.jumps.push(JumpTrace {
                        actor: e,
                        target_obstacle: js.target,
                        horizontal_gap_mm: horizontal,
                        vertical_gap_mm: vertical,
                        cleared,
                        launch_tick: js.launch_tick,
                        end_tick: tick,
                        apex_foot_mm: to_mm(js.apex_foot_y),
                    });
                } else {
                    rt.jump = Some(js);
                }
            }
            if new_pos.y < OUT_OF_BOUNDS_Y && pos.y >= OUT_OF_BOUNDS_Y {
                scratch.faults.push(RunFault::FellOutOfBounds { entity: e });
            }

            if let Some(t) = self.cols.transform.get_mut(i) {
                t.pos = new_pos;
            }
            match self.cols.velocity.get_mut(i) {
                Some(v) => v.lin = vel,
                None => {
                    self.cols
                        .velocity
                        .insert(i, crate::components::Velocity3D { lin: vel });
                }
            }
            if let Some(r) = self.cols.character_rt.get_mut(i) {
                *r = rt;
            }
        }
        self.update_triggers(scratch, report);
    }

    fn update_triggers(&mut self, scratch: &mut Scratch, report: &mut TickReport) {
        let mut now = BTreeSet::new();
        for (ti, trig) in self.cols.trigger.iter() {
            let (Some(te), Some(tt)) = (self.entity_at(ti), self.cols.transform.get(ti)) else {
                continue;
            };
            for (ci, ch) in self.cols.character.iter() {
                if ci == ti {
                    continue;
                }
                let (Some(ce), Some(ct)) = (self.entity_at(ci), self.cols.transform.get(ci)) else {
                    continue;
                };
                scratch.units[Phase::Motion as usize] += 1;
                let reach = [ch.radius, ch.half_height, ch.radius];
                let d = [
                    ct.pos.x - tt.pos.x,
                    ct.pos.y - tt.pos.y,
                    ct.pos.z - tt.pos.z,
                ];
                let h = [
                    trig.half_extents.x,
                    trig.half_extents.y,
                    trig.half_extents.z,
                ];
                if (0..3).all(|k| abs_f32(d[k]) <= h[k] + reach[k]) {
                    now.insert((te, ce));
                }
            }
        }
        let mut pending = Vec::new();
        for &(te, ce) in now.difference(&self.overlaps) {
            let tag = self
                .cols
                .trigger
                .get(te.index())
                .map(|t| t.event_tag.clone())
                .unwrap_or_default();
            report.trigger_enters.push(TriggerEnter {
                tick: self.tick,
                trigger: te,
                other: ce,
                event_tag: tag,
            });
            pending.push(PendingEnter {
                trigger: te,
                other: ce,
            });
        }
        if *self.overlaps != now {
            self.overlaps = Arc::new(now);
        }
        if !pending.is_empty() || !self.pending.is_empty() {
            self.pending = Arc::new(pending);
        }
    }
}

/// Nearest elevated solid box ahead of the launch position:
/// `(entity, top_y, registry index)`.
fn select_target(
    reg: &ObstacleRegistry,
    owners: &[EntityId],
    pos: Vec3,
    foot: f32,
    dir: Option<[f32; 2]>,
) -> Option<(EntityId, f32, usize)> {
    let mut best: Option<(f32, EntityId, f32, usize)> = None;
    for (k, o) in reg.records[..reg.count].iter().enumerate() {
        let top = o.center.y + o.half_extents.y;
        if top <= foot + 0.02 {
            continue;
        }
        let qx = pos
            .x
            .clamp(o.center.x - o.half_extents.x, o.center.x + o.half_extents.x);
        let qz = pos
            .z
            .clamp(o.center.z - o.half_extents.z, o.center.z + o.half_extents.z);
        let (dx, dz) = (qx - pos.x, qz - pos.z);
        let dist = sqrt_f32(dx * dx + dz * dz);
        if dist > 10.0 {
            continue;
        }
        if let Some([vx, vz]) = dir {
            if dist > 0.0 && dx * vx + dz * vz <= 0.0 {
                continue;
            }
        }
        let e = owners[k];
        if best.is_none_or(|(bd, be, _, _)| dist < bd || (dist == bd && e < be)) {
            best = Some((dist, e, top, k));
        }
    }
    best.map(|(_, e, top, k)| (e, top, k))
}
