//! Optional toolsets: `profile`, `ui`, `render` and `net`.

use std::collections::VecDeque;

use glam::Vec3;
use serde_json::{json, Value};
use strata_core::DetHasher;
use strata_net::{
    CompactInput8B, Generation, InputAuthority, RedundantInputDatagram, RollbackConfig,
    RollbackSession, RollbackWorld, RoomEpoch, RoomId, SeatId, SeatInput, SeatKey, StateHash, Tick,
    MAX_DATAGRAM_LEN,
};
use strata_observe::{check_ui, profile_blame as blame_rows, swarm, BlameBy, DiagnosticFinding};
use strata_render::{
    CameraDesc, ClusterBuildStats, ClusterGridConfig, ClusteredLightGrid, PointSpotLight64B,
    CLUSTER_DIMS,
};
use strata_world::{scene::LightKindDoc, Phase};

use super::{
    base::{no_play, opt},
    session::fail,
    Session, ToolResult,
};

pub fn profile_blame(s: &mut Session, a: &Value) -> ToolResult {
    let by = match opt::<String>(a, "by")?.as_deref() {
        None | Some("phase") => BlameBy::Phase,
        Some("entity") => BlameBy::Entity,
        Some(_) => return Err(fail("invalid_arguments", None, "by is phase or entity.")),
    };
    let from: u64 = opt(a, "from")?.unwrap_or(0);
    let to: u64 = opt(a, "to")?.unwrap_or(u64::MAX);
    let limit = opt::<usize>(a, "limit")?.unwrap_or(10);
    let p = s.play.as_ref().ok_or_else(no_play)?;
    let rows: Vec<Value> = blame_rows(p.engine.profile(), from, to, by, Some(&p.world), limit)
        .into_iter()
        .map(|r| json!([r.key, r.total, r.peak, r.peak_tick, r.share_e4]))
        .collect();
    Ok(json!({ "cols": ["key", "total", "peak", "peak_tick", "share_e4"], "rows": rows }))
}

pub fn profile_ticks(s: &mut Session, a: &Value) -> ToolResult {
    let from: u64 = opt(a, "from")?.unwrap_or(0);
    let to: u64 = opt(a, "to")?.unwrap_or(u64::MAX);
    let limit = opt::<usize>(a, "limit")?.unwrap_or(50);
    let p = s.play.as_ref().ok_or_else(no_play)?;
    let mut cols = vec!["tick"];
    cols.extend(Phase::ALL.iter().map(|ph| ph.name()));
    cols.push("dirty_pages");
    let ticks: Vec<_> = p.engine.profile().range(from, to).collect();
    let total = ticks.len();
    let rows: Vec<Value> = ticks
        .into_iter()
        .take(limit)
        .map(|t| {
            let mut row = vec![json!(t.tick)];
            row.extend(t.phase_units.iter().map(|u| json!(u)));
            row.push(json!(t.dirty_pages));
            Value::Array(row)
        })
        .collect();
    Ok(json!({ "cols": cols, "rows": rows, "total": total }))
}

pub fn replay_verify(s: &mut Session, a: &Value) -> ToolResult {
    let rows = opt::<usize>(a, "rows")?.unwrap_or_default();
    let check_work = opt::<bool>(a, "check_work")?.unwrap_or_default();
    let p = s.play.as_ref().ok_or_else(no_play)?;
    let mut tape = p.tape.clone();
    tape.finish(&p.world);
    let work = check_work.then(|| tape.verify_with_work(true));
    let (ok, ticks, mut first_mismatch) = if let Some(w) = &work {
        (w.ok, w.ticks, w.first_mismatch.clone())
    } else {
        let verdict = swarm::verify_tape_parallel(&tape, super::workers());
        (verdict.ok, verdict.ticks, verdict.first_mismatch)
    };

    let exact_rows = first_mismatch.as_mut().and_then(|m| {
        let transient = matches!(m.divergences.as_slice(), [d] if d.field == "transient_hash");
        if !transient && rows == 0 {
            return None;
        }
        let expected_snapshot = p.engine.history().get(m.tick)?;
        if expected_snapshot.state_hash() != m.expected {
            return None;
        }
        let keys = tape.keyframe_ticks();
        let segment = keys
            .partition_point(|tick| *tick < m.tick)
            .saturating_sub(1);
        let exact = tape
            .verify_segment_with_snapshots(segment, |tick| {
                (tick == m.tick).then(|| expected_snapshot.clone())
            })
            .mismatch?;
        if exact.tick != m.tick {
            return None;
        }
        if transient {
            m.divergences = exact.divergences;
            None
        } else {
            Some(exact.divergences)
        }
    });
    let mismatch = first_mismatch.as_ref().map(|m| {
        json!({
            "tick": m.tick,
            "expected": format!("{:016x}", m.expected),
            "actual": format!("{:016x}", m.actual),
            "divergences": m.divergences.len(),
        })
    });
    let mut result = json!({
        "ok": ok,
        "ticks": ticks,
        "segments": tape.segment_count(),
        "first_mismatch": mismatch,
    });
    if let Some(work) = work {
        result["work_ok"] = json!(work.work_ok);
        result["first_work_mismatch"] = json!(work
            .first_work_mismatch
            .map(|m| { json!({"tick": m.tick, "expected": m.expected, "actual": m.actual}) }));
    }
    if let Some(m) = first_mismatch.filter(|_| rows > 0) {
        result["cols"] = json!(["entity", "field", "expected", "actual"]);
        result["rows"] = Value::Array(
            exact_rows
                .unwrap_or(m.divergences)
                .into_iter()
                .take(rows)
                .map(|d| {
                    let entity = d.key.or_else(|| d.entity.map(|id| id.to_string()));
                    json!([
                        entity,
                        format!("{}.{}", d.component, d.field),
                        d.right,
                        d.left
                    ])
                })
                .collect(),
        );
    }
    Ok(result)
}

pub fn ui_tree(s: &mut Session, a: &Value) -> ToolResult {
    let view: Option<String> = opt(a, "view")?;
    match view.as_deref() {
        None | Some("authored") => {}
        Some("resolved") => return resolved_ui_tree(s),
        Some(_) => {
            return Err(fail(
                "invalid_arguments",
                None,
                "Pass view=\"authored\" or view=\"resolved\"",
            ));
        }
    }
    let scene: Option<String> = opt(a, "scene")?;
    let (name, st) = s.project()?.scene(scene.as_deref())?;
    let doc = st.history.head_doc();
    let mut nodes: Vec<(&String, &strata_world::scene::UiNodeDoc, Vec<String>)> = doc
        .entities
        .iter()
        .filter_map(|(k, r)| {
            let ui = r.components.ui.as_ref()?;
            let mut binds = ui.captures.clone();
            if let Some(def) = r
                .components
                .behavior
                .as_ref()
                .and_then(|b| doc.behaviors.get(b))
            {
                for rule in &def.rules {
                    if let strata_world::RuleTrigger::OnAction { action, .. } = &rule.on {
                        binds.push(action.clone());
                    }
                }
            }
            binds.sort();
            binds.dedup();
            Some((k, ui, binds))
        })
        .collect();
    nodes.sort_by(|a, b| b.1.z_layer.cmp(&a.1.z_layer).then(a.0.cmp(b.0)));
    let routes: serde_json::Map<String, Value> = doc
        .actions
        .iter()
        .map(|action| {
            let by = nodes
                .iter()
                .filter(|(_, ui, _)| ui.visible)
                .find(|(_, ui, binds)| ui.modal || binds.contains(action))
                .map(|(k, _, _)| json!(k))
                .unwrap_or(json!("gameplay"));
            (action.clone(), by)
        })
        .collect();
    let rows: Vec<Value> = nodes
        .iter()
        .map(|(k, ui, binds)| {
            json!([k, ui.node_id, ui.z_layer, ui.visible, ui.modal, binds, ui.rect_px])
        })
        .collect();
    Ok(json!({
        "scene": name,
        "rev": st.history.head().0,
        "cols": ["key", "node_id", "z", "visible", "modal", "binds", "rect_px"],
        "rows": rows,
        "routes": routes,
    }))
}

fn resolved_ui_tree(s: &Session) -> ToolResult {
    use strata_ui::{
        scene::{UiNodeKind, UiSceneNode},
        UiNodeId, UiRect, UiScene,
    };
    use strata_world::{behavior::CompiledTrigger, BehaviorComponent, InputFate, UiNodeComponent};

    let play = s
        .play
        .as_ref()
        .ok_or_else(|| fail("no_play", None, "Call play_step first."))?;
    let world = &play.world;
    let mut scene = UiScene::empty();
    for (entity, layer) in world.ui_order() {
        let ui = world.get::<UiNodeComponent>(entity).expect("visible UI");
        let interactive = ui.captures_actions != 0
            || world
                .get::<BehaviorComponent>(entity)
                .and_then(|b| world.program(&b.behavior_name))
                .is_some_and(|p| {
                    p.rules
                        .iter()
                        .any(|r| matches!(r.trigger, CompiledTrigger::Action { .. }))
                });
        let [x, y, w, h] = ui.rect_px.map(|v| v as f32);
        scene.nodes.push(UiSceneNode {
            id: UiNodeId(entity.index()),
            kind: if interactive {
                UiNodeKind::Button
            } else {
                UiNodeKind::Panel
            },
            rect_px: UiRect::new(x, y, w, h),
            layer,
            modal: ui.modal,
            ..Default::default()
        });
    }

    let ledger = play.engine.ledger();
    let mut ordinals = Vec::new();
    let report_tick = world.tick().checked_sub(1);
    if let Some(tick) = report_tick {
        let count = play.tape.frame(tick).expect("recorded tick").edges.len();

        for (record, ordinal) in ledger
            .iter()
            .rev()
            .take_while(|r| r.tick == tick)
            .zip((0..count).rev())
        {
            if let InputFate::ConsumedByUi { ui_entity, .. } = record.fate {
                if world.is_alive(ui_entity) {
                    ordinals.push((UiNodeId(ui_entity.index()), ordinal as u64));
                }
            }
        }
        ordinals.reverse();
    }
    let focus = ledger
        .iter()
        .rev()
        .find_map(|record| match record.fate {
            InputFate::ConsumedByUi { ui_entity, .. } if record.pressed => Some(ui_entity),
            _ => None,
        })
        .and_then(|entity| {
            let ui = world.get::<UiNodeComponent>(entity)?;
            (ui.visible
                && ui.rect_px[2] > 0
                && ui.rect_px[3] > 0
                && !scene.nodes.iter().any(|n| {
                    n.modal && n.layer > ui.z_layer && n.rect_px.w > 0.0 && n.rect_px.h > 0.0
                }))
            .then_some(UiNodeId(entity.index()))
        });
    scene.resolve_snapshot(focus, &ordinals);
    let snapshot = scene.resolved_snapshot();
    let nodes: Vec<_> = snapshot
        .nodes
        .iter()
        .map(|node| {
            let entity = world.entity_at(node.id.0).expect("live UI entity");
            let ui = world.get::<UiNodeComponent>(entity).expect("visible UI");
            let mut value = json!(node);
            value["key"] = json!(world.key_of(entity));
            value["node_id"] = json!(ui.node_id);
            value
        })
        .collect();
    Ok(json!({
        "scene": play.scene, "rev": play.scene_rev(world.revision().0),
        "tick": world.tick(), "fate_tick": report_tick, "nodes": nodes,
        "modal_floor": snapshot.modal_floor, "focused_node": snapshot.focused_node,
    }))
}

pub fn critic_check_ui(s: &mut Session, a: &Value) -> ToolResult {
    let scene: Option<String> = opt(a, "scene")?;
    let vp: [u32; 2] = opt(a, "viewport")?.unwrap_or([1280, 720]);
    let (name, st) = s.project()?.scene(scene.as_deref())?;
    let findings = check_ui(st.history.head_doc(), vp);
    Ok(json!({
        "scene": name,
        "rev": st.history.head().0,
        "viewport": vp,
        "findings": findings.iter().map(DiagnosticFinding::to_json).collect::<Vec<_>>(),
    }))
}

const NEAR: f32 = 0.1;
const FAR: f32 = 200.0;

pub(super) fn camera(eye: [f32; 3], target: [f32; 3]) -> CameraDesc {
    CameraDesc::perspective(
        Vec3::from(eye),
        Vec3::from(target),
        60f32.to_radians(),
        16.0 / 9.0,
        NEAR,
        FAR,
    )
}

pub(super) fn grid(cap: u32) -> Result<ClusteredLightGrid, super::ToolError> {
    ClusteredLightGrid::new(ClusterGridConfig {
        dims: CLUSTER_DIMS,
        near: NEAR,
        far: FAR,
        max_lights_per_cluster: cap,
    })
    .map_err(|e| fail("invalid_arguments", None, &format!("cluster grid: {e:?}")))
}

fn stats_json(st: &ClusterBuildStats) -> Value {
    json!({
        "input_lights": st.input_lights,
        "accepted_lights": st.accepted_lights,
        "rejected_lights": st.rejected_lights,
        "visible_lights": st.visible_lights,
        "culled_lights": st.culled_lights,
        "assignments": st.assignments,
        "max_lights_in_cluster": st.max_lights_in_cluster,
        "overflowed_clusters": st.overflowed_clusters,
        "dropped_assignments": st.dropped_assignments,
    })
}

/// Deterministic scatter of point and spot lights in front of the camera.
pub(super) fn scatter(count: usize) -> Vec<PointSpotLight64B> {
    let mut state = 0x2545_f491_4f6c_dd1du64;
    let mut next = move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 40) as f32 / (1u64 << 24) as f32
    };
    (0..count)
        .map(|i| {
            let depth = 1.0 + next() * 120.0;
            let pos = Vec3::new(
                (next() - 0.5) * depth * 1.6,
                (next() - 0.5) * depth * 0.9,
                -depth,
            );
            let range = 0.5 + next() * 6.0;
            let color = Vec3::new(next(), next(), next());
            if i % 3 == 0 {
                let dir = Vec3::new(next() - 0.5, -1.0, next() - 0.5);
                PointSpotLight64B::spot(pos, range, color, 10.0, dir, 0.95, 0.85)
            } else {
                PointSpotLight64B::point(pos, range, color, 5.0)
            }
        })
        .collect()
}

pub fn render_cluster_preview(_: &mut Session, a: &Value) -> ToolResult {
    let lights = opt::<usize>(a, "lights")?.unwrap_or(1024).clamp(1, 8192);
    let cap = opt::<u32>(a, "cap")?.unwrap_or(256).clamp(1, 4096);
    let mut g = grid(cap)?;
    let stats = g.assign_lights(&camera([0.0; 3], [0.0, 0.0, -1.0]), &scatter(lights));
    let [dx, dy, dz] = CLUSTER_DIMS;
    let records = g.cluster_records();
    let mut slices = vec![0u32; dz as usize];
    let mut tiles = vec![vec![0u16; dx as usize]; dy as usize];
    for z in 0..dz {
        for y in 0..dy {
            for x in 0..dx {
                let c = records[g.cluster_index(x, y, z)].count;
                slices[z as usize] += u32::from(c);
                let t = &mut tiles[y as usize][x as usize];
                *t = (*t).max(c);
            }
        }
    }
    Ok(json!({
        "dims": CLUSTER_DIMS,
        "cap": cap,
        "stats": stats_json(&stats),
        "slice_assignments": slices,
        "tile_max": tiles,
    }))
}

pub fn render_stats(s: &mut Session, a: &Value) -> ToolResult {
    let scene: Option<String> = opt(a, "scene")?;
    let eye: [f32; 3] = opt(a, "eye")?.unwrap_or([0.0, 3.0, 10.0]);
    let target: [f32; 3] = opt(a, "target")?.unwrap_or([0.0, 1.0, 0.0]);
    let (name, st) = s.project()?.scene(scene.as_deref())?;
    let doc = st.history.head_doc();
    let mut directional = 0;
    let mut lights = Vec::new();
    for r in doc.entities.values() {
        let (Some(l), Some(t)) = (&r.components.light, &r.components.transform) else {
            continue;
        };
        let (pos, color) = (Vec3::from(t.pos), Vec3::from(l.color));
        match l.kind {
            LightKindDoc::Directional => directional += 1,
            LightKindDoc::Point => {
                lights.push(PointSpotLight64B::point(pos, l.range, color, l.intensity))
            }
            LightKindDoc::Spot => {
                let half = (l.cone_deg * 0.5).to_radians();
                lights.push(PointSpotLight64B::spot(
                    pos,
                    l.range,
                    color,
                    l.intensity,
                    Vec3::NEG_Y,
                    (half * 0.8).cos(),
                    half.cos(),
                ));
            }
        }
    }
    let mut g = grid(256)?;
    let stats = g.assign_lights(&camera(eye, target), &lights);
    Ok(json!({
        "scene": name,
        "rev": st.history.head().0,
        "directional": directional,
        "stats": stats_json(&stats),
    }))
}

pub fn net_relay_bench(_: &mut Session, a: &Value) -> ToolResult {
    let c = crate::relay_bench::config(
        opt(a, "sessions")?,
        opt(a, "rooms")?,
        opt(a, "seats")?,
        opt(a, "ticks")?,
    )
    .map_err(|e| fail("invalid_arguments", None, &e))?;
    Ok(crate::relay_bench::bench(&c))
}

/// Integer bodies steered by seat inputs, with pairwise contact.
#[derive(Clone)]
struct Bodies {
    tick: u64,
    pos: Vec<[i64; 2]>,
    vel: Vec<[i64; 2]>,
    score: Vec<i64>,
}

impl Bodies {
    fn new(n: usize) -> Self {
        Self {
            tick: 0,
            pos: (0..n)
                .map(|i| [i as i64 * 3000, -(i as i64) * 1500])
                .collect(),
            vel: vec![[0; 2]; n],
            score: vec![0; n],
        }
    }
}

impl RollbackWorld for Bodies {
    type Snapshot = Bodies;
    fn save(&self) -> Bodies {
        self.clone()
    }
    fn restore(&mut self, snapshot: &Bodies) {
        self.clone_from(snapshot);
    }
    fn advance(&mut self, tick: Tick, inputs: &[SeatInput]) {
        for (i, input) in inputs.iter().enumerate() {
            if let SeatInput::Active(c) = input {
                for ax in 0..2 {
                    self.vel[i][ax] = self.vel[i][ax] * 7 / 8 + i64::from(c.axes[ax]) * 4;
                }
                if c.buttons & 1 != 0 {
                    self.score[i] += 1 + (tick.0 % 7) as i64;
                }
            }
            for ax in 0..2 {
                self.pos[i][ax] = (self.pos[i][ax] + self.vel[i][ax]).clamp(-100_000, 100_000);
            }
        }
        for i in 0..self.pos.len() {
            for j in i + 1..self.pos.len() {
                let (a, b) = (self.pos[i], self.pos[j]);
                if (a[0] - b[0]).abs() + (a[1] - b[1]).abs() < 4000 {
                    let push = (a[0] - b[0]).signum() * 16;
                    self.vel[i][0] += push;
                    self.vel[j][0] -= push;
                    self.score[i] += self.score[j] & 3;
                }
            }
        }
        self.tick = tick.0;
    }
    fn state_hash(&self) -> StateHash {
        let mut h = DetHasher::new();
        h.write_u64(self.tick);
        for i in 0..self.pos.len() {
            for v in [
                self.pos[i][0],
                self.pos[i][1],
                self.vel[i][0],
                self.vel[i][1],
                self.score[i],
            ] {
                h.write_u64(v as u64);
            }
        }
        StateHash(h.finish())
    }
}

/// Scripted controls: each seat changes its controls every few ticks.
fn script(seat: u16, tick: u64) -> CompactInput8B {
    let period = 4 + u64::from(seat % 5);
    let phase = (tick + u64::from(seat) * 13) / period;
    let mix = phase.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ u64::from(seat).wrapping_mul(0xBF58_476D);
    let axis = |shift: u32| (((mix >> shift) % 255) as i64 - 127) as i8;
    CompactInput8B {
        buttons: ((mix >> 7) & 3) as u16,
        axes: [axis(11), axis(23), 0, 0],
        sequence: phase as u16,
    }
}

pub fn net_rollback_selftest(_: &mut Session, a: &Value) -> ToolResult {
    let peers = opt::<u16>(a, "peers")?.unwrap_or(4);
    let ticks = opt::<u64>(a, "ticks")?.unwrap_or(240);
    let delay = opt::<u64>(a, "delay")?.unwrap_or(3);
    if !(2..=16).contains(&peers) || !(1..=5000).contains(&ticks) || delay > 12 {
        return Err(fail(
            "invalid_arguments",
            None,
            "peers 2..=16, ticks 1..=5000, delay 0..=12.",
        ));
    }
    let err = |e: strata_net::RollbackError| fail("rollback_error", None, &format!("{e:?}"));
    let n = usize::from(peers);
    let key = |seat: u16| SeatKey {
        seat: SeatId(seat),
        generation: Generation::FIRST,
    };
    let mut sessions = (0..peers)
        .map(|seat| {
            let cfg = RollbackConfig {
                max_seats: peers,
                local_seat: SeatId(seat),
                prediction_horizon: 16,
                history_len: 128,
            };
            RollbackSession::new(Bodies::new(n), cfg, InputAuthority::Peers)
        })
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    let mut queue: VecDeque<(u64, usize, Vec<u8>)> = VecDeque::new();
    let (mut rolled_back, mut datagrams) = (0u64, 0u64);
    let mut deliver = |sessions: &mut [RollbackSession<Bodies>],
                       queue: &mut VecDeque<(u64, usize, Vec<u8>)>,
                       now: u64|
     -> Result<(), super::ToolError> {
        while queue.front().is_some_and(|q| q.0 <= now) {
            let (_, to, bytes) = queue.pop_front().expect("front");
            let dg = RedundantInputDatagram::decode(&bytes).map_err(|e| err(e.into()))?;
            rolled_back += u64::from(
                sessions[to]
                    .ingest_remote_input(&dg)
                    .map_err(err)?
                    .rolled_back_ticks,
            );
        }
        Ok(())
    };
    let mut buf = [0u8; MAX_DATAGRAM_LEN];
    for t in 1..=ticks {
        deliver(&mut sessions, &mut queue, t)?;
        for seat in 0..peers {
            let s = &mut sessions[usize::from(seat)];
            s.advance_local(script(seat, t)).map_err(err)?;
            let dg = s
                .local_datagram(RoomId(1), RoomEpoch(1), key(seat), 3)
                .ok_or_else(|| fail("rollback_error", None, "no local datagram"))?;
            let len = dg.encode(&mut buf).map_err(|e| err(e.into()))?;
            for to in (0..n).filter(|to| *to != usize::from(seat)) {
                queue.push_back((t + delay, to, buf[..len].to_vec()));
                datagrams += 1;
            }
        }
    }
    deliver(&mut sessions, &mut queue, u64::MAX)?;
    let mut reference = Bodies::new(n);
    for t in 1..=ticks {
        let row: Vec<SeatInput> = (0..peers)
            .map(|s| SeatInput::Active(script(s, t)))
            .collect();
        reference.advance(Tick(t), &row);
    }
    let expected = reference.state_hash();
    let digests: Vec<Option<StateHash>> = sessions
        .iter()
        .map(|s| s.local_digest(Tick(ticks)))
        .collect();
    let confirmed = sessions
        .iter()
        .map(|s| s.confirmed_tick().0)
        .min()
        .unwrap_or(0);
    let converged = confirmed == ticks && digests.iter().all(|d| *d == Some(expected));
    let mut votes_matched = 0;
    for a in &sessions {
        for (seat, d) in digests.iter().enumerate() {
            if let Some(d) = d {
                if a.verify_peer_digest(Tick(ticks), SeatId(seat as u16), *d)
                    == strata_net::DigestCheckOutcome::Match
                {
                    votes_matched += 1;
                }
            }
        }
    }
    Ok(json!({
        "peers": peers,
        "ticks": ticks,
        "delay": delay,
        "confirmed": confirmed,
        "converged": converged,
        "digest": digests[0].map(|d| format!("{:016x}", d.0)),
        "reference": format!("{:016x}", expected.0),
        "rolled_back_ticks": rolled_back,
        "datagrams": datagrams,
        "votes_matched": votes_matched,
    }))
}
