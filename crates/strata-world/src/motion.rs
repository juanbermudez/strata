use alloc::{collections::BTreeSet, sync::Arc, vec, vec::Vec};
use strata_core::{
    math::{abs_f32, max_f32, min_f32, sqrt_f32},
    Vec3,
};
use strata_physics::{
    capsule_capsule_penetration, sweep_capsule, ObstacleRayHit, ObstacleRecord, ObstacleRegistry,
    UniformGrid16m, MAX_OBSTACLES,
};

use crate::{
    components::{ColliderShape, JumpState},
    to_mm,
    vm::{Intent, Scratch},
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

const GROUND_PROBE_M: f32 = 10.0;
const FALL_LIMIT_M: f32 = 4.0;
const MAX_JUMP_TICKS: u64 = 600;
const OUT_OF_BOUNDS_Y: f32 = -100.0;
/// Contacts with `normal.y` at or above this are walkable support.
pub const WALKABLE_NORMAL_Y: f32 = 0.7;
const SKIN_M: f32 = 0.0001;
const SLIDE_ITERATIONS: usize = 3;
const GRID_PAD_M: f32 = 1e-3;

struct ObstacleIndex {
    records: Vec<ObstacleRecord>,
    owners: Vec<EntityId>,
    grid: UniformGrid16m,
}

fn sweep_capsule_grid(
    index: &ObstacleIndex,
    from: Vec3,
    to: Vec3,
    half_seg: f32,
    radius: f32,
    cand_buf: &mut Vec<u32>,
) -> Option<ObstacleRayHit> {
    let min = Vec3::new(
        min_f32(from.x, to.x) - radius - GRID_PAD_M,
        min_f32(from.y, to.y) - half_seg - radius - GRID_PAD_M,
        min_f32(from.z, to.z) - radius - GRID_PAD_M,
    );
    let max = Vec3::new(
        max_f32(from.x, to.x) + radius + GRID_PAD_M,
        max_f32(from.y, to.y) + half_seg + radius + GRID_PAD_M,
        max_f32(from.z, to.z) + radius + GRID_PAD_M,
    );
    index.grid.query_aabb(min, max, cand_buf);
    if cand_buf.is_empty() {
        return None;
    }

    let mut best: Option<ObstacleRayHit> = None;
    for chunk in cand_buf.chunks(MAX_OBSTACLES) {
        let mut reg = ObstacleRegistry::new();
        for &idx in chunk {
            let _ = reg.push(index.records[idx as usize]);
        }
        let Some(mut hit) = sweep_capsule(&reg, from, to, half_seg, radius) else {
            continue;
        };
        let global_idx = chunk[hit.obstacle_idx] as usize;
        hit.obstacle_idx = global_idx;
        if best.is_none_or(|prev| {
            hit.t < prev.t
                || (hit.t == prev.t
                    && index.records[global_idx].id < index.records[prev.obstacle_idx].id)
        }) {
            best = Some(hit);
        }
    }
    best
}

fn slide(
    index: &ObstacleIndex,
    from: Vec3,
    disp: Vec3,
    half_seg: f32,
    radius: f32,
    vertical: bool,
    cand_buf: &mut Vec<u32>,
) -> (Vec3, [Option<ObstacleRayHit>; SLIDE_ITERATIONS]) {
    let mut pos = from;
    let mut rem = disp;
    let mut contacts = [None; SLIDE_ITERATIONS];
    for slot in &mut contacts {
        if rem.len_sq() == 0.0 {
            break;
        }
        let Some(hit) = sweep_capsule_grid(index, pos, pos + rem, half_seg, radius, cand_buf)
        else {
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
    fn build_obstacle_index(&self) -> ObstacleIndex {
        let mut records = Vec::new();
        let mut owners = Vec::new();
        let mut grid = UniformGrid16m::new();
        for (i, c) in self.cols.collider.iter() {
            let ColliderShape::Box { half_extents: h } = c.shape else {
                continue;
            };
            if !c.solid {
                continue;
            }
            let (Some(e), Some(t)) = (self.entity_at(i), self.cols.transform.get(i)) else {
                continue;
            };
            let center = Vec3::new(t.pos.x, t.pos.y - h.y, t.pos.z);
            let rec =
                ObstacleRecord::new(i, 0, 0, 0, center, h.x, 2.0 * h.y, h.z, 0.0, 0.0, 0.0, 0);
            let slot = records.len() as u32;
            records.push(rec);
            owners.push(e);
            grid.insert_aabb(
                slot,
                Vec3::new(t.pos.x - h.x, t.pos.y - h.y, t.pos.z - h.z),
                Vec3::new(t.pos.x + h.x, t.pos.y + h.y, t.pos.z + h.z),
            );
        }
        ObstacleIndex {
            records,
            owners,
            grid,
        }
    }

    pub(crate) fn run_motion(&mut self, scratch: &mut Scratch, report: &mut TickReport) {
        let index = self.build_obstacle_index();
        let tick = self.tick;
        let chars: Vec<u32> = self.cols.character.iter().map(|(i, _)| i).collect();
        let mut cand_buf = Vec::new();
        let mut active_walkers: Vec<(u32, Vec3, f32, f32, bool)> = Vec::with_capacity(chars.len());

        for i in chars {
            let Some(e) = self.entity_at(i) else { continue };
            if scratch.despawn.contains(&e) {
                continue;
            }
            let Some(ch) = self.cols.character.get(i).copied() else {
                continue;
            };
            let Some(mut rt) = self.cols.character_rt.get(i).copied() else {
                continue;
            };
            let Some(tr) = self.cols.transform.get(i).copied() else {
                continue;
            };
            let mut vel = self.cols.velocity.get(i).map_or(Vec3::ZERO, |v| v.lin);
            let intent = match (scratch.intents.get(&e).copied(), self.get_body_intent(e)) {
                (Some(mut si), Some(bi)) if !self.cols.behavior.contains(i) => {
                    si.movement = bi.move_xz;
                    si.jump = si.jump || bi.jump;
                    si
                }
                (Some(si), _) => si,
                (None, Some(bi)) => Intent {
                    movement: bi.move_xz,
                    jump: bi.jump,
                },
                (None, None) => Intent::default(),
            };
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
                let target = select_target(&index, pos, foot, dir, &mut cand_buf);
                rt.jump = Some(JumpState {
                    launch_tick: tick,
                    launch_pos: pos,
                    launch_foot_y: foot,
                    apex_foot_y: foot,
                    target: target.map(|(target_e, _, _)| target_e),
                    target_top_y: target.map_or(0.0, |(_, top, _)| top),
                    best_horizontal_mm: target
                        .map_or(0, |(_, _, k)| rect_signed_mm(&index.records[k], pos.x, pos.z)),
                });
            }

            let vy0 = vel.y;
            let dy = vy0 * DT - 0.5 * ch.gravity * DT * DT;
            let vy1 = vy0 - ch.gravity * DT;
            let disp = Vec3::new(vel.x * DT, dy, vel.z * DT);
            let (mid, vcontacts) = slide(
                &index,
                pos,
                Vec3::new(0.0, disp.y, 0.0),
                half_seg,
                ch.radius,
                true,
                &mut cand_buf,
            );
            let (new_pos, hcontacts) = slide(
                &index,
                mid,
                Vec3::new(disp.x, 0.0, disp.z),
                half_seg,
                ch.radius,
                false,
                &mut cand_buf,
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
                sweep_capsule_grid(&index, new_pos, probe, half_seg, ch.radius, &mut cand_buf)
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
                if let Some(k) = js.target.and_then(|t| index.owners.iter().position(|o| *o == t)) {
                    js.best_horizontal_mm = js.best_horizontal_mm.max(rect_signed_mm(
                        &index.records[k],
                        new_pos.x,
                        new_pos.z,
                    ));
                }
                let ended = (landed && tick > js.launch_tick)
                    || new_foot < js.launch_foot_y - FALL_LIMIT_M
                    || tick - js.launch_tick >= MAX_JUMP_TICKS;
                if ended {
                    let landed_on = support.and_then(|k| index.owners.get(k).copied());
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
            active_walkers.push((i, new_pos, half_seg, ch.radius, landed));
        }

        if active_walkers.len() > 1 {
            self.resolve_walker_contacts(&index, &active_walkers, &mut cand_buf);
        }

        self.update_triggers(scratch, report);
    }

    fn resolve_walker_contacts(
        &mut self,
        index: &ObstacleIndex,
        active_walkers: &[(u32, Vec3, f32, f32, bool)],
        cand_buf: &mut Vec<u32>,
    ) {
        let mut char_grid = UniformGrid16m::new();
        for (slot, &(_, pos, half_seg, radius, _)) in active_walkers.iter().enumerate() {
            char_grid.insert_aabb(
                slot as u32,
                Vec3::new(pos.x - radius, pos.y - half_seg - radius, pos.z - radius),
                Vec3::new(pos.x + radius, pos.y + half_seg + radius, pos.z + radius),
            );
        }

        let mut deltas = vec![Vec3::ZERO; active_walkers.len()];
        for a in 0..active_walkers.len() {
            let (_, pos_a, hs_a, r_a, grounded_a) = active_walkers[a];
            let pad = r_a + GRID_PAD_M;
            char_grid.query_aabb(
                Vec3::new(pos_a.x - pad, pos_a.y - hs_a - pad, pos_a.z - pad),
                Vec3::new(pos_a.x + pad, pos_a.y + hs_a + pad, pos_a.z + pad),
                cand_buf,
            );
            for &b_u32 in cand_buf.iter() {
                let b = b_u32 as usize;
                if b <= a {
                    continue;
                }
                let (_, pos_b, hs_b, r_b, grounded_b) = active_walkers[b];
                let Some((normal, depth)) =
                    capsule_capsule_penetration(pos_a, hs_a, r_a, pos_b, hs_b, r_b)
                else {
                    continue;
                };
                let half_push = normal.scale(depth * 0.5);
                let mut push_a = half_push;
                let mut push_b = half_push.scale(-1.0);
                if grounded_a && push_a.y < 0.0 {
                    push_b.y -= push_a.y;
                    push_a.y = 0.0;
                }
                if grounded_b && push_b.y < 0.0 {
                    push_a.y -= push_b.y;
                    push_b.y = 0.0;
                }
                deltas[a] = deltas[a] + push_a;
                deltas[b] = deltas[b] + push_b;
            }
        }

        for (slot, &(idx, pos, half_seg, radius, _)) in active_walkers.iter().enumerate() {
            let d = deltas[slot];
            if d.len_sq() == 0.0 {
                continue;
            }
            let mid = if d.y != 0.0 {
                slide(
                    index,
                    pos,
                    Vec3::new(0.0, d.y, 0.0),
                    half_seg,
                    radius,
                    true,
                    cand_buf,
                )
                .0
            } else {
                pos
            };
            let final_pos = if d.x != 0.0 || d.z != 0.0 {
                slide(
                    index,
                    mid,
                    Vec3::new(d.x, 0.0, d.z),
                    half_seg,
                    radius,
                    false,
                    cand_buf,
                )
                .0
            } else {
                mid
            };
            if let Some(t) = self.cols.transform.get_mut(idx) {
                t.pos = final_pos;
            }
        }
    }

    fn update_triggers(&mut self, scratch: &mut Scratch, report: &mut TickReport) {
        let mut now = BTreeSet::new();
        if self.cols.trigger.iter().next().is_some() {
            let mut char_grid = UniformGrid16m::new();
            for (ci, ch) in self.cols.character.iter() {
                let Some(ct) = self.cols.transform.get(ci) else {
                    continue;
                };
                char_grid.insert_aabb(
                    ci,
                    Vec3::new(
                        ct.pos.x - ch.radius,
                        ct.pos.y - ch.half_height,
                        ct.pos.z - ch.radius,
                    ),
                    Vec3::new(
                        ct.pos.x + ch.radius,
                        ct.pos.y + ch.half_height,
                        ct.pos.z + ch.radius,
                    ),
                );
            }

            let mut cand_buf = Vec::new();
            for (ti, trig) in self.cols.trigger.iter() {
                let (Some(te), Some(tt)) = (self.entity_at(ti), self.cols.transform.get(ti)) else {
                    continue;
                };
                char_grid.query_aabb(
                    Vec3::new(
                        tt.pos.x - trig.half_extents.x - GRID_PAD_M,
                        tt.pos.y - trig.half_extents.y - GRID_PAD_M,
                        tt.pos.z - trig.half_extents.z - GRID_PAD_M,
                    ),
                    Vec3::new(
                        tt.pos.x + trig.half_extents.x + GRID_PAD_M,
                        tt.pos.y + trig.half_extents.y + GRID_PAD_M,
                        tt.pos.z + trig.half_extents.z + GRID_PAD_M,
                    ),
                    &mut cand_buf,
                );
                for &ci in &cand_buf {
                    if ci == ti {
                        continue;
                    }
                    let (Some(ce), Some(ch), Some(ct)) = (
                        self.entity_at(ci),
                        self.cols.character.get(ci),
                        self.cols.transform.get(ci),
                    ) else {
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

fn select_target(
    index: &ObstacleIndex,
    pos: Vec3,
    foot: f32,
    dir: Option<[f32; 2]>,
    cand_buf: &mut Vec<u32>,
) -> Option<(EntityId, f32, usize)> {
    const TARGET_RANGE_M: f32 = 10.0;
    let pad = TARGET_RANGE_M + GRID_PAD_M;
    index.grid.query_aabb(
        Vec3::new(pos.x - pad, pos.y, pos.z - pad),
        Vec3::new(pos.x + pad, pos.y, pos.z + pad),
        cand_buf,
    );
    let mut best: Option<(f32, EntityId, f32, usize)> = None;
    for &k_u32 in cand_buf.iter() {
        let k = k_u32 as usize;
        let o = &index.records[k];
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
        if dist > TARGET_RANGE_M {
            continue;
        }
        if let Some([vx, vz]) = dir {
            if dist > 0.0 && dx * vx + dz * vz <= 0.0 {
                continue;
            }
        }
        let e = index.owners[k];
        if best.is_none_or(|(bd, be, _, _)| dist < bd || (dist == bd && e < be)) {
            best = Some((dist, e, top, k));
        }
    }
    best.map(|(_, e, top, k)| (e, top, k))
}

#[cfg(test)]
mod tests {
    use alloc::format;
    use serde_json::{json, Map};

    use crate::{BodyIntent, SceneDoc, TickInputs, Transform3D, World};

    #[test]
    fn grid_broadphase_handles_more_than_48_obstacles_and_body_intents() {
        let mut entities = Map::new();
        entities.insert(
            "ground".into(),
            json!({ "components": {
                "transform": { "pos": [0.0, -0.5, 0.0] },
                "collider": { "shape": "box", "half_extents": [300.0, 0.5, 300.0] }
            }}),
        );
        for k in 0..80usize {
            let x = (k as f32) * 3.0 + 10.0;
            let z = if k == 75 { 0.0 } else { 40.0 };
            entities.insert(
                format!("wall_{k:03}"),
                json!({ "components": {
                    "transform": { "pos": [x, 1.0, z] },
                    "collider": { "shape": "box", "half_extents": [0.5, 1.0, 2.0] }
                }}),
            );
        }
        entities.insert(
            "w0".into(),
            json!({ "components": {
                "transform": { "pos": [233.5, 0.9001, 0.0] },
                "collider": { "shape": "capsule", "radius": 0.3, "half_height": 0.9 },
                "character": {}
            }}),
        );
        entities.insert(
            "w1".into(),
            json!({ "components": {
                "transform": { "pos": [0.0, 0.9001, 0.0] },
                "collider": { "shape": "capsule", "radius": 0.3, "half_height": 0.9 },
                "character": {}
            }}),
        );
        entities.insert(
            "w2".into(),
            json!({ "components": {
                "transform": { "pos": [0.4, 0.9001, 0.0] },
                "collider": { "shape": "capsule", "radius": 0.3, "half_height": 0.9 },
                "character": {}
            }}),
        );

        let doc: SceneDoc =
            serde_json::from_value(json!({ "version": 1, "name": "grid80", "entities": entities }))
                .expect("doc");
        let mut world = World::from_scene(&doc).expect("world");
        let w0 = world.entity_by_key("w0").expect("w0");
        let w1 = world.entity_by_key("w1").expect("w1");
        let w2 = world.entity_by_key("w2").expect("w2");

        for _ in 0..40 {
            let inputs = TickInputs::new()
                .with_body_intent(
                    w0,
                    BodyIntent {
                        move_xz: [6.0, 0.0],
                        aim_yaw_pitch: [0.0, 0.0],
                        jump: false,
                        buttons: 0,
                    },
                )
                .with_body_intent(
                    w1,
                    BodyIntent {
                        move_xz: [0.0, 0.0],
                        aim_yaw_pitch: [0.0, 0.0],
                        jump: false,
                        buttons: 0,
                    },
                )
                .with_body_intent(
                    w2,
                    BodyIntent {
                        move_xz: [0.0, 0.0],
                        aim_yaw_pitch: [0.0, 0.0],
                        jump: false,
                        buttons: 0,
                    },
                );
            world.step(&inputs).expect("step");
        }

        let p0 = world.get::<Transform3D>(w0).expect("p0").pos;
        assert!(p0.x <= 234.25, "obstacle #75 must block walker: x={}", p0.x);

        let p1 = world.get::<Transform3D>(w1).expect("p1").pos;
        let p2 = world.get::<Transform3D>(w2).expect("p2").pos;
        let sep = ((p2.x - p1.x) * (p2.x - p1.x) + (p2.z - p1.z) * (p2.z - p1.z)).sqrt();
        assert!(sep >= 0.59, "walkers must separate symmetrically: sep={sep}");
    }

    #[test]
    fn body_intent_jump_is_one_tick_edge_and_does_not_repeat() {
        let mut entities = Map::new();
        entities.insert(
            "ground".into(),
            json!({ "components": {
                "transform": { "pos": [0.0, -0.5, 0.0] },
                "collider": { "shape": "box", "half_extents": [50.0, 0.5, 50.0] }
            }}),
        );
        entities.insert(
            "jumper".into(),
            json!({ "components": {
                "transform": { "pos": [0.0, 0.9001, 0.0] },
                "collider": { "shape": "capsule", "radius": 0.3, "half_height": 0.9 },
                "character": {}
            }}),
        );

        let doc: SceneDoc = serde_json::from_value(
            json!({ "version": 1, "name": "jump_edge", "entities": entities }),
        )
        .expect("doc");
        let mut world = World::from_scene(&doc).expect("world");
        let jumper = world.entity_by_key("jumper").expect("jumper");

        let empty = TickInputs::new();
        for _ in 0..3 {
            world.step(&empty).expect("settle");
        }

        let mut jump_traces = alloc::vec::Vec::new();
        let launch_inputs = TickInputs::new().with_body_intent(
            jumper,
            BodyIntent {
                move_xz: [0.0, 0.0],
                aim_yaw_pitch: [0.0, 0.0],
                jump: true,
                buttons: 0,
            },
        );
        let first_report = world.step(&launch_inputs).expect("launch");
        jump_traces.extend(first_report.jumps);

        for _ in 0..240 {
            let report = world.step(&empty).expect("coast");
            jump_traces.extend(report.jumps);
        }

        assert_eq!(
            jump_traces.len(),
            1,
            "one-tick jump intent must produce exactly one jump, got {}",
            jump_traces.len()
        );
        assert!(
            !world.get_body_intent(jumper).expect("intent").jump,
            "jump edge must remain cleared after Admit"
        );
    }
}
