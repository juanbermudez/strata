//! Engine toolsets: meshlet, GI, cloud, particle, decal and DRS probes for
//! `render`; gateway and snapshot-delta checks for `net`; plus the `anim`,
//! `guest` and `mind` toolsets. Every probe except `mind_step` is a pure
//! function of its arguments, so `strata tool` prints the same bytes.

use std::net::SocketAddr;

use glam::{Quat, Vec3};
use serde_json::{json, Value};
use strata_render::{
    build_meshlets, cull_meshlets_two_phase, fnv1a64, march_cloud_transmittance_cpu,
    ClusterDecal64B, ClusterGridConfig, ClusteredLightGrid, DecalBuildStats, DecalParams,
    DrsGovernor, DrsGovernorConfig, GpuParticlePool, HiZPyramid, MeshletCullStats, MeshletCullView,
    ParticleEmitterGpu, RadianceCascadeConfig, RadianceCascadesVolume, SdfOccluderBox48B,
    VolumetricCloudConfig, CLUSTER_DIMS,
};
use strata_world::{SceneDoc, SnapshotBaselineRing, TickInputs, World, WorldSnapshotDelta};

use super::{
    base::{no_play, opt, play_step, req},
    extra::{camera, scatter},
    session::fail,
    Session, ToolError, ToolResult,
};

fn bad(detail: &str) -> ToolError {
    fail("invalid_arguments", None, detail)
}

/// Four decimals, so f32 values print without binary noise.
fn r4(v: f32) -> f64 {
    (f64::from(v) * 10_000.0).round() / 10_000.0
}

fn hex64(v: u64) -> String {
    format!("{v:016x}")
}

/// Deterministic xorshift in `0..1`.
fn rng(seed: u64) -> impl FnMut() -> f32 {
    let mut state = seed | 1;
    move || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 40) as f32 / (1u64 << 24) as f32
    }
}

// ------------------------------------------------------------------- render

/// Square wall in the XY plane facing +Z.
fn wall(half: f32, n: u32, z: f32) -> (Vec<[f32; 3]>, Vec<u32>) {
    let mut pos = Vec::new();
    for j in 0..=n {
        for i in 0..=n {
            let t = |k: u32| -half + 2.0 * half * k as f32 / n as f32;
            pos.push([t(i), t(j), z]);
        }
    }
    let mut idx = Vec::new();
    for j in 0..n {
        for i in 0..n {
            let a = j * (n + 1) + i;
            let (b, c) = (a + 1, a + n + 1);
            idx.extend_from_slice(&[a, b, c + 1, a, c + 1, c]);
        }
    }
    (pos, idx)
}

/// Outward-facing UV sphere.
fn sphere(center: Vec3, r: f32, rings: u32, segs: u32) -> (Vec<[f32; 3]>, Vec<u32>) {
    let mut pos = Vec::new();
    for i in 0..=rings {
        let theta = std::f32::consts::PI * i as f32 / rings as f32;
        for j in 0..=segs {
            let phi = std::f32::consts::TAU * j as f32 / segs as f32;
            let d = Vec3::new(
                theta.sin() * phi.cos(),
                theta.cos(),
                theta.sin() * phi.sin(),
            );
            pos.push((center + d * r).to_array());
        }
    }
    let mut idx = Vec::new();
    for i in 0..rings {
        for j in 0..segs {
            let a = i * (segs + 1) + j;
            let b = a + segs + 1;
            idx.extend_from_slice(&[a, a + 1, b, a + 1, b + 1, b]);
        }
    }
    (pos, idx)
}

fn cull_json(s: &MeshletCullStats) -> Value {
    json!({
        "candidates": s.candidates,
        "lod_rejected": s.lod_rejected,
        "frustum_culled": s.frustum_culled,
        "backface_culled": s.backface_culled,
        "phase1_drawn": s.phase1_drawn,
        "phase1_retry": s.phase1_retry,
        "phase2_recovered": s.phase2_recovered,
        "phase2_occluded": s.phase2_occluded,
        "total_drawn": s.total_drawn(),
    })
}

pub fn render_meshlet_cull(_: &mut Session, a: &Value) -> ToolResult {
    let rings = opt::<u32>(a, "rings")?.unwrap_or(24);
    let lod_px = opt::<f32>(a, "lod_px")?.unwrap_or(1.0);
    let occluder = opt::<bool>(a, "occluder")?.unwrap_or(true);
    if !(4..=96).contains(&rings) || !(0.0..=64.0).contains(&lod_px) {
        return Err(bad("rings 4..=96, lod_px 0..=64."));
    }
    // A sphere behind an optional wall, seen from +Z.
    let (mut pos, mut idx) = if occluder {
        wall(3.0, 16, 0.0)
    } else {
        (Vec::new(), Vec::new())
    };
    let (sp, si) = sphere(Vec3::new(0.0, 0.0, -4.0), 1.0, rings, rings + rings / 2);
    let base = pos.len() as u32;
    pos.extend(sp);
    idx.extend(si.into_iter().map(|i| i + base));
    let mesh = build_meshlets(&pos, &idx);
    let mut view = MeshletCullView::look_at(
        Vec3::new(0.0, 0.0, 8.0),
        Vec3::ZERO,
        60f32.to_radians(),
        [256, 144],
        0.1,
        100.0,
    );
    view.lod_threshold_px = lod_px;
    let raster =
        |d: &[strata_render::DrawIndexedIndirectArgs20B]| mesh.rasterize_draws_depth(d, &view);
    // Frame A has no history; frame B reuses frame A's depth.
    let first = cull_meshlets_two_phase(&mesh, &view, &HiZPyramid::cleared(256, 144), raster);
    let hiz = mesh.rasterize_draws_depth(&first.draws, &view);
    let second = cull_meshlets_two_phase(&mesh, &view, &hiz, raster);
    Ok(json!({
        "meshlets": mesh.meshlets.len(),
        "lod_levels": mesh.lod_level_count,
        "source_triangles": mesh.source_triangle_count,
        "frame_a": cull_json(&first.stats),
        "frame_b": cull_json(&second.stats),
        "occlusion_saved": first.stats.total_drawn() - second.stats.total_drawn().min(first.stats.total_drawn()),
    }))
}

pub fn render_gi_probe(_: &mut Session, a: &Value) -> ToolResult {
    let position: [f32; 3] = opt(a, "position")?.unwrap_or([0.0; 3]);
    let normal: [f32; 3] = opt(a, "normal")?.unwrap_or([1.0, 0.0, 0.0]);
    let emissive: [f32; 3] = opt(a, "emissive")?.unwrap_or([6.0, 0.0, 0.0]);
    let occluder = opt::<bool>(a, "occluder")?.unwrap_or(false);
    if position
        .iter()
        .chain(&normal)
        .chain(&emissive)
        .any(|v| !v.is_finite() || v.abs() > 1e4)
        || emissive.iter().any(|v| *v < 0.0)
        || Vec3::from(normal).length() < 1e-3
    {
        return Err(bad("finite position, a nonzero normal and emissive >= 0."));
    }
    let cfg = RadianceCascadeConfig::default();
    let mut v = RadianceCascadesVolume::new(cfg).map_err(|e| bad(&e))?;
    // Emissive wall 3 m along +X, optional neutral slab between.
    let push = |v: &mut RadianceCascadesVolume, b| v.push_box(b).map_err(|e| bad(&e));
    push(
        &mut v,
        SdfOccluderBox48B::new(
            [3.0, 0.0, 0.0],
            [0.1, 2.5, 2.5],
            0.0,
            [0.8, 0.8, 0.8],
            emissive,
        ),
    )?;
    if occluder {
        push(
            &mut v,
            SdfOccluderBox48B::new([1.5, 0.0, 0.0], [0.1, 4.0, 4.0], 0.0, [0.5; 3], [0.0; 3]),
        )?;
    }
    let e = v.evaluate_probe_irradiance(position, normal);
    Ok(json!({
        "irradiance": e,
        "luminance": 0.2126 * e[0] + 0.7152 * e[1] + 0.0722 * e[2],
        "boxes": v.packed_boxes().len(),
        "cascades": cfg.cascade_count,
    }))
}

pub fn render_cloud_sample(_: &mut Session, a: &Value) -> ToolResult {
    let eye: [f32; 3] = opt(a, "eye")?.unwrap_or([0.0; 3]);
    let dir: [f32; 3] = opt(a, "dir")?.unwrap_or([0.0, 1.0, 0.0]);
    let sun: [f32; 3] = opt(a, "sun")?.unwrap_or([0.3, 0.8, 0.2]);
    let time = opt::<f32>(a, "time")?.unwrap_or(0.0);
    let mut cfg = VolumetricCloudConfig::default();
    if let Some(c) = opt::<f32>(a, "coverage")? {
        cfg.coverage = c;
    }
    if !(0.0..=1.0).contains(&cfg.coverage)
        || !time.is_finite()
        || eye.iter().chain(&dir).chain(&sun).any(|v| !v.is_finite())
        || Vec3::from(dir).length() < 1e-6
    {
        return Err(bad(
            "coverage 0..=1, finite eye/sun/time and a nonzero dir.",
        ));
    }
    let s = march_cloud_transmittance_cpu(&cfg, eye, dir, sun, time);
    Ok(json!({
        "transmittance": s.transmittance,
        "in_scatter": s.in_scatter,
        "entry_m": s.entry_m,
        "exit_m": s.exit_m,
        "steps": s.steps,
        "shell_m": [cfg.base_altitude_m, cfg.top_altitude_m],
        "coverage": cfg.coverage,
    }))
}

pub fn render_particles_step(_: &mut Session, a: &Value) -> ToolResult {
    let max = opt::<u32>(a, "max")?.unwrap_or(1024);
    let burst = opt::<u32>(a, "burst")?.unwrap_or(256);
    let rate = opt::<u32>(a, "rate")?.unwrap_or(0);
    let steps = opt::<u32>(a, "steps")?.unwrap_or(60);
    let dt = opt::<f32>(a, "dt")?.unwrap_or(1.0 / 60.0);
    let seed = opt::<u64>(a, "seed")?.unwrap_or(7);
    if !(1..=65_536).contains(&max)
        || burst > 65_536
        || rate > 4096
        || steps > 3600
        || !(dt > 0.0 && dt <= 0.25)
    {
        return Err(bad(
            "max 1..=65536, burst <= 65536, rate <= 4096, steps <= 3600, dt 0..=0.25.",
        ));
    }
    let mut pool = GpuParticlePool::new(max, seed);
    let mut emitter = ParticleEmitterGpu {
        spawn_count: burst,
        base_velocity: [0.0, 5.0, 0.0],
        velocity_jitter: 1.5,
        color_rgba: [1.0; 4],
        lifetime_min: 0.4,
        lifetime_max: 1.6,
        size_start: 0.2,
        size_end: 0.0,
        seed: seed as u32,
        dt,
        ..Default::default()
    };
    let mut spawned = pool.emit_burst(&emitter);
    let mut peak = pool.alive_count();
    emitter.spawn_count = rate;
    for frame in 0..steps {
        pool.step_cpu(dt);
        if rate > 0 {
            emitter.frame = frame + 1;
            spawned += pool.emit_burst(&emitter);
        }
        peak = peak.max(pool.alive_count());
    }
    let d = pool.draw_args();
    let c = pool.counters();
    Ok(json!({
        "spawned": spawned,
        "alive": pool.alive_count(),
        "peak_alive": peak,
        "dropped_spawns": pool.dropped_spawns(),
        "draw_args": [d.vertex_count, d.instance_count, d.first_vertex, d.first_instance],
        "counters": [c.alive_in_count, c.alive_out_count, c.free_count, c.dropped],
        "invariants_ok": pool.check_invariants().is_ok(),
        "digest": hex64(fnv1a64(bytemuck::cast_slice(pool.particles()))),
    }))
}

fn decal_stats_json(s: &DecalBuildStats) -> Value {
    json!({
        "input_decals": s.input_decals,
        "accepted_decals": s.accepted_decals,
        "rejected_decals": s.rejected_decals,
        "visible_decals": s.visible_decals,
        "culled_decals": s.culled_decals,
        "assignments": s.assignments,
        "max_decals_in_cluster": s.max_decals_in_cluster,
        "overflowed_clusters": s.overflowed_clusters,
        "dropped_assignments": s.dropped_assignments,
    })
}

pub fn render_decal_drs_check(_: &mut Session, a: &Value) -> ToolResult {
    let count = opt::<usize>(a, "decals")?.unwrap_or(256);
    let cap = opt::<u32>(a, "cap")?.unwrap_or(32);
    let load_ms = opt::<f32>(a, "load_ms")?.unwrap_or(30.0);
    let frames = opt::<u32>(a, "frames")?.unwrap_or(120);
    let capture = opt::<u32>(a, "capture_frames")?.unwrap_or(10);
    if !(count <= 8192
        && (1..=4096).contains(&cap)
        && load_ms > 0.0
        && load_ms <= 1000.0
        && (1..=1000).contains(&frames)
        && capture <= frames)
    {
        return Err(bad(
            "decals <= 8192, cap 1..=4096, load_ms 0..=1000, frames 1..=1000, capture_frames <= frames.",
        ));
    }
    // Decals scattered in front of the camera; lights share the froxels.
    let mut next = rng(0x9e37_79b9_7f4a_7c15);
    let decals: Vec<ClusterDecal64B> = (0..count)
        .map(|_| {
            let depth = 2.0 + next() * 80.0;
            let center = Vec3::new(
                (next() - 0.5) * depth * 1.4,
                (next() - 0.5) * depth * 0.8,
                -depth,
            );
            let half = Vec3::new(0.3 + next() * 2.0, 0.3 + next() * 2.0, 0.2 + next());
            let rot = Quat::from_rotation_y((next() - 0.5) * 3.0);
            ClusterDecal64B::from_obb(center, rot, half, DecalParams::default())
        })
        .collect();
    let mut grid = ClusteredLightGrid::new(ClusterGridConfig {
        dims: CLUSTER_DIMS,
        near: 0.1,
        far: 200.0,
        max_lights_per_cluster: cap,
    })
    .map_err(|e| bad(&format!("cluster grid: {e:?}")))?;
    let cam = camera([0.0; 3], [0.0, 0.0, -1.0]);
    let (lights, decal_stats) = grid.assign_lights_and_decals(&cam, &scatter(256), &decals);
    let decal_digest = fnv1a64(
        &[
            bytemuck::cast_slice::<_, u8>(grid.decal_records()),
            bytemuck::cast_slice(grid.decal_indices()),
        ]
        .concat(),
    );

    // GPU time scales with pixel count: load_ms at scale 1, load_ms * s^2 at s.
    let cfg = DrsGovernorConfig::default();
    let mut gov = DrsGovernor::new(cfg).map_err(|e| bad(&e))?;
    let mut scale = 1.0f32;
    let (mut trace, mut first_saturated, mut min_seen) = (Vec::new(), None, 1.0f32);
    let mut capture_ok = true;
    let mut steady_ms = load_ms;
    for f in 0..frames {
        let capturing = f >= frames - capture;
        let measured = load_ms * scale * scale;
        let d = gov.observe_frame(measured, capturing);
        if capturing {
            capture_ok &= d.scale_factor == 1.0;
        } else {
            steady_ms = measured;
            min_seen = min_seen.min(d.scale_factor);
        }
        if d.budget_saturated && first_saturated.is_none() {
            first_saturated = Some(f);
        }
        scale = d.scale_factor;
        trace.push(r4(d.scale_factor));
    }
    Ok(json!({
        "decals": decal_stats_json(&decal_stats),
        "visible_lights": lights.visible_lights,
        "decal_digest": hex64(decal_digest),
        "drs": {
            "target_ms": r4(cfg.target_frame_ms),
            "governed_scale": r4(gov.scale()),
            "min_scale_seen": r4(min_seen),
            "steady_ms": r4(steady_ms),
            "first_saturated_frame": first_saturated,
            "capture_locked": capture_ok,
            "trace": trace,
        },
    }))
}

// ---------------------------------------------------------------------- net

pub fn net_gateway_selftest(_: &mut Session, a: &Value) -> ToolResult {
    use strata_net::{
        CompactInput8B, Generation, RecordOp, RedundantInputDatagram, RoomBundlePacket, RoomEpoch,
        RoomId, SeatId, SeatKey, Tick,
    };
    use strata_server::{
        compute_websocket_accept_key, decode_frame, encode_frame, BrowserEdgeGateway, FrameRole,
        GatewayLimits, Opcode, RelayLimits, ServerConfig, ShardDrainState, WebTransportCapsule,
        WEBSOCKET_SUBPROTOCOL,
    };
    const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";
    let ticks = opt::<u64>(a, "ticks")?.unwrap_or(4);
    if !(1..=64).contains(&ticks) {
        return Err(bad("ticks 1..=64."));
    }
    let gw = |e: strata_server::GatewayError| fail("gateway_error", None, &format!("{e:?}"));
    let (room, epoch) = (RoomId(7), RoomEpoch(1));
    let mut g = BrowserEdgeGateway::new(
        ServerConfig {
            bind: SocketAddr::from(([127, 0, 0, 1], 0)),
            max_clients: 16,
            drain: ShardDrainState::Ok,
        },
        RelayLimits {
            max_sessions: 16,
            max_rooms: 2,
            max_seats_per_room: 8,
            tick_ring_len: 16,
        },
        GatewayLimits {
            max_connections: 8,
            max_pending_frames: 64,
            max_pending_bytes: 1 << 16,
            ..GatewayLimits::default()
        },
    )
    .map_err(gw)?;
    g.relay_mut()
        .open_room(room, epoch, 2)
        .map_err(|e| fail("gateway_error", None, &format!("{e:?}")))?;
    g.grant_ticket("wt-0", room, SeatId(0));
    g.grant_ticket("ws-1", room, SeatId(1));
    let wt = g.open_webtransport("wt-0").map_err(gw)?;
    let ws = g.open_websocket().map_err(gw)?;
    let upgrade = format!(
        "GET /?ticket=ws-1 HTTP/1.1\r\nHost: localhost\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Key: {KEY}\r\n\
         Sec-WebSocket-Protocol: {WEBSOCKET_SUBPROTOCOL}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    g.on_bytes(ws, upgrade.as_bytes()).map_err(gw)?;
    let drain = |g: &mut BrowserEdgeGateway, id: u32| {
        let (x, y) = g.pending_output(id);
        let out = [x, y].concat();
        g.consume_output(id, out.len());
        out
    };
    let accept = compute_websocket_accept_key(KEY);
    let head = String::from_utf8_lossy(&drain(&mut g, ws)).into_owned();
    let handshake_ok = head.starts_with("HTTP/1.1 101") && head.contains(&accept);
    g.seal_and_fanout(room, Tick(1)).map_err(gw)?;
    drain(&mut g, wt);
    drain(&mut g, ws);

    let sample = |seat: u16, t: u64| CompactInput8B {
        buttons: (t as u16).wrapping_mul(31) ^ seat,
        axes: [(t % 100) as i8, -(seat as i8), 3, 0],
        sequence: t as u16,
    };
    let datagram = |seat: u16, t: u64| -> Result<Vec<u8>, ToolError> {
        let key = SeatKey {
            seat: SeatId(seat),
            generation: Generation::FIRST,
        };
        let dg = RedundantInputDatagram::new(room, epoch, key, Tick(t), &[sample(seat, t)])
            .map_err(|e| fail("wire_error", None, &format!("{e:?}")))?;
        let mut out = vec![0u8; dg.encoded_len()];
        dg.encode(&mut out)
            .map_err(|e| fail("wire_error", None, &format!("{e:?}")))?;
        Ok(out)
    };
    let (mut identical, mut both_seats, mut bundle_bytes) = (0u64, 0u64, 0usize);
    for t in 2..ticks + 2 {
        let mut capsule = Vec::new();
        WebTransportCapsule::Datagram(&datagram(0, t)?)
            .encode(&mut capsule)
            .map_err(|e| fail("wire_error", None, &format!("{e:?}")))?;
        g.on_bytes(wt, &capsule).map_err(gw)?;
        let mut frame = Vec::new();
        encode_frame(
            &mut frame,
            Opcode::Binary,
            &datagram(1, t)?,
            Some([0xA5, 0x5A, 0x3C, 0xC3]),
        );
        g.on_bytes(ws, &frame).map_err(gw)?;
        g.seal_and_fanout(room, Tick(t)).map_err(gw)?;
        let wt_out = drain(&mut g, wt);
        let mut ws_out = drain(&mut g, ws);
        let Ok(Some((WebTransportCapsule::Datagram(over_wt), _))) =
            WebTransportCapsule::decode(&wt_out, 1200)
        else {
            continue;
        };
        let Ok(Some(f)) = decode_frame(&mut ws_out, 1200, FrameRole::Client) else {
            continue;
        };
        if over_wt == &ws_out[f.payload.clone()] {
            identical += 1;
        }
        bundle_bytes = over_wt.len();
        if let Ok(bundle) = RoomBundlePacket::decode(over_wt) {
            let has = |seat: u16| {
                bundle
                    .records
                    .iter()
                    .any(|r| r.seat == SeatId(seat) && r.op == RecordOp::Sample(sample(seat, t)))
            };
            if has(0) && has(1) {
                both_seats += 1;
            }
        }
    }
    let c = g.counters();
    Ok(json!({
        "accept_key": accept,
        "accept_key_ok": accept == "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=",
        "ws_handshake_ok": handshake_ok,
        "ticks": ticks,
        "datagrams_ingested": c.datagrams_ingested,
        "datagrams_rejected": c.datagrams_rejected,
        "frames_out": c.frames_out,
        "identical_payload_ticks": identical,
        "both_seats_relayed_ticks": both_seats,
        "bundle_bytes": bundle_bytes,
        "round_trip_ok": handshake_ok && identical == ticks && both_seats == ticks,
    }))
}

fn crowd_doc(statics: usize, movers: usize) -> Result<SceneDoc, ToolError> {
    let mut entities = serde_json::Map::new();
    entities.insert(
        "ground".into(),
        json!({ "components": {
            "transform": { "pos": [0.0, -0.5, 0.0] },
            "collider": { "shape": "box", "half_extents": [400.0, 0.5, 400.0] }
        }}),
    );
    for i in 0..statics {
        let (x, z) = ((i % 30) as f32 * 4.0 - 60.0, (i / 30) as f32 * 4.0 + 20.0);
        entities.insert(
            format!("block_{i:04}"),
            json!({ "tags": ["prop.static"], "components": {
                "transform": { "pos": [x, 0.5, z] },
                "collider": { "shape": "box", "half_extents": [0.5, 0.5, 0.5] }
            }}),
        );
    }
    for i in 0..movers {
        entities.insert(
            format!("mover_{i:02}"),
            json!({ "tags": ["actor"], "components": {
                "transform": { "pos": [i as f32 * 2.0 - 60.0, 0.9001, -10.0] },
                "collider": { "shape": "capsule", "radius": 0.3, "half_height": 0.9 },
                "character": {}
            }}),
        );
    }
    serde_json::from_value(
        json!({ "version": 1, "name": "crowd", "seed": 3, "entities": entities }),
    )
    .map_err(|e| fail("scene_invalid", None, &e.to_string()))
}

fn delta_report(
    base: &strata_world::WorldSnapshot,
    target: &strata_world::WorldSnapshot,
) -> Result<Value, ToolError> {
    let delta = WorldSnapshotDelta::between(Some(base), target);
    let full = WorldSnapshotDelta::between(None, target);
    let (db, fb) = (delta.encode_bytes(), full.encode_bytes());
    let rebuilt = WorldSnapshotDelta::decode_bytes(&db)
        .and_then(|d| d.apply_to(Some(base)))
        .map_err(|e| fail("delta_error", None, &format!("{e:?}")))?;
    let savings = 1.0 - db.len() as f64 / fb.len().max(1) as f64;
    Ok(json!({
        "baseline_tick": base.tick(),
        "target_tick": target.tick(),
        "entities": target.world().entity_count(),
        "delta_bytes": db.len(),
        "full_bytes": fb.len(),
        "savings_pct": (savings * 10_000.0).round() / 100.0,
        "rows": delta.row_count(),
        "pages": delta.page_count(),
        "hash_match": rebuilt.state_hash() == target.state_hash(),
        "target_hash": hex64(target.state_hash()),
    }))
}

pub fn net_snapshot_delta(s: &mut Session, a: &Value) -> ToolResult {
    if opt::<bool>(a, "live")?.unwrap_or(false) {
        let p = s.play.as_ref().ok_or_else(no_play)?;
        let h = p.engine.history();
        let target = h.latest().ok_or_else(no_play)?;
        let base = target
            .tick()
            .checked_sub(1)
            .and_then(|t| h.get(t))
            .ok_or_else(|| fail("no_baseline", None, "Step the live world at least once."))?;
        return delta_report(base, target);
    }
    let statics = opt::<usize>(a, "statics")?.unwrap_or(489);
    let movers = opt::<usize>(a, "movers")?.unwrap_or(10);
    let ticks = opt::<u64>(a, "ticks")?.unwrap_or(8);
    if statics > 4000 || !(1..=64).contains(&movers) || !(1..=120).contains(&ticks) {
        return Err(bad("statics <= 4000, movers 1..=64, ticks 1..=120."));
    }
    let mut world = World::from_scene(&crowd_doc(statics, movers)?)
        .map_err(|e| fail("scene_invalid", None, &format!("{e:?}")))?;
    let walk = TickInputs::new().with_axes([1.0, 0.0, 0.0]);
    let mut ring = SnapshotBaselineRing::new();
    ring.push(world.snapshot());
    for _ in 0..ticks {
        world
            .step(&walk)
            .map_err(|e| fail("step_fault", None, &format!("{e:?}")))?;
        ring.push(world.snapshot());
    }
    let (base, target) = (ring.get(ticks - 1), ring.get(ticks));
    let (Some(base), Some(target)) = (base, target) else {
        return Err(fail("no_baseline", None, "Baseline ring lost a tick."));
    };
    delta_report(base, target)
}

// --------------------------------------------------------------------- anim

pub fn anim_graph_step(_: &mut Session, a: &Value) -> ToolResult {
    use strata_anim::*;
    use strata_core::{Mat3x4, Quat as Q, Vec3 as V};
    let ticks = opt::<u32>(a, "ticks")?.unwrap_or(60);
    let speed = opt::<f32>(a, "speed")?.unwrap_or(2.0);
    let gesture_at: Option<u32> = opt(a, "gesture_at")?;
    let socket = opt::<String>(a, "socket")?.unwrap_or_else(|| "grip".into());
    if !(1..=3600).contains(&ticks) || !speed.is_finite() {
        return Err(bad("ticks 1..=3600 and a finite speed."));
    }
    let joint = |name: &str, parent: Option<u16>, t: V| JointDef {
        name: name.into(),
        parent: parent.map(JointId),
        rest_local: JointTransform::from_translation(t),
        inverse_bind: Mat3x4::IDENTITY,
    };
    let skeleton = Skeleton::with_rest_bind(
        vec![
            joint("root", None, V::new(0.0, 0.0, 0.0)),
            joint("spine", Some(0), V::new(0.0, 1.0, 0.0)),
            joint("arm", Some(1), V::new(0.3, 0.4, 0.0)),
            joint("hand", Some(2), V::new(0.5, 0.0, 0.0)),
        ],
        vec![BoneSocket {
            name: "grip".into(),
            joint: JointId(3),
            local_offset: JointTransform::from_translation(V::new(0.1, 0.0, 0.0)),
        }],
    )
    .map_err(|e| fail("anim_error", None, &format!("{e:?}")))?;
    let y = V::new(0.0, 1.0, 0.0);
    let z = V::new(0.0, 0.0, 1.0);
    let swing = |name: &str, dur: f32, amp: f32| {
        AnimClip::new(name, dur, true)
            .with_track(
                AnimTrack::new(JointId(2))
                    .with_rotation(0.0, Q::from_axis_angle(y, -amp))
                    .with_rotation(dur * 0.5, Q::from_axis_angle(y, amp))
                    .with_rotation(dur, Q::from_axis_angle(y, -amp)),
            )
            .with_event(0.0, "step", 0)
            .with_event(0.5, "step", 1)
    };
    let clips = vec![
        AnimClip::new("idle", 2.0, true).with_track(
            AnimTrack::new(JointId(1))
                .with_rotation(0.0, Q::from_axis_angle(z, 0.0))
                .with_rotation(1.0, Q::from_axis_angle(z, 0.05))
                .with_rotation(2.0, Q::from_axis_angle(z, 0.0)),
        ),
        swing("walk", 1.0, 0.6),
        swing("run", 0.6, 1.2),
        AnimClip::new("gesture", 0.8, false)
            .with_track(
                AnimTrack::new(JointId(3))
                    .with_rotation(0.0, Q::from_axis_angle(z, 0.0))
                    .with_rotation(0.8, Q::from_axis_angle(z, 1.5)),
            )
            .with_event(0.5, "contact", 7),
    ];
    let samples = [(0.0, 0), (1.5, 1), (4.0, 2)]
        .map(|(threshold, clip)| BlendSample1D { threshold, clip })
        .to_vec();
    let graph =
        AnimGraph::new(clips).with_layer(AnimLayer::new(
            "base",
            vec![
                AnimState::blend_1d("locomotion", BlendSpace1D::new("speed", samples))
                    .with_transition(1, vec![TransitionCondition::Trigger("gesture".into())], 0.2),
                AnimState::clip("gesture", 3).with_transition(
                    0,
                    vec![TransitionCondition::ExitTime(0.95)],
                    0.25,
                ),
            ],
        ));
    let mut inst = AnimGraphInstance::new(&graph, &skeleton)
        .map_err(|e| fail("anim_error", None, &format!("{e:?}")))?;
    inst.set_float("speed", speed);
    let (mut events, mut transitions, mut inertial_ticks) = (Vec::new(), Vec::new(), 0u32);
    let mut last = None;
    for t in 0..ticks {
        if gesture_at == Some(t) {
            inst.fire_trigger("gesture");
        }
        let out = inst.step(&graph, &skeleton, 1.0 / 60.0);
        for e in &out.events {
            if events.len() < 64 {
                events.push(json!([t, e.event_name, e.payload_i32]));
            }
        }
        if out.transitioned {
            transitions.push(json!([t, out.active_state]));
        }
        if inst.is_inertializing(0) {
            inertial_ticks += 1;
        }
        last = Some(out);
    }
    let out = last.expect("ticks >= 1");
    let sock = skeleton
        .socket_transform(&out.model_pose, &socket)
        .ok_or_else(|| bad("socket: use grip."))?;
    let p = mat3x4_translation(&sock);
    Ok(json!({
        "tick": inst.tick(),
        "active_state": out.active_state,
        "phase": inst.layer_phase(0),
        "inertializing": inst.is_inertializing(0),
        "inertialized_ticks": inertial_ticks,
        "transitions": transitions,
        "events": events,
        "socket": { "name": socket, "pos": [p.x, p.y, p.z] },
        "palette_joints": out.palette.matrices.len(),
        "state_hash": hex64(inst.state_hash()),
    }))
}

// -------------------------------------------------------------------- guest

/// `run(n)`: sums `1..=n` in a loop and stores the sum at address 0.
/// `spin()`: loops forever.
fn builtin_guest() -> Vec<u8> {
    use strata_guest::{op, BlockType, Code, ValType, WasmBuilder};
    let i32t = ValType::I32;
    let mut b = WasmBuilder::new();
    b.memory(1, Some(1)).export_memory("memory");
    let mut run = Code::new();
    run.block(BlockType::Empty)
        .loop_(BlockType::Empty)
        .local_get(0)
        .op(op::I32_EQZ)
        .br_if(1)
        .local_get(1)
        .local_get(0)
        .op(op::I32_ADD)
        .local_set(1)
        .local_get(0)
        .i32_const(1)
        .op(op::I32_SUB)
        .local_set(0)
        .br(0)
        .end()
        .end()
        .i32_const(0)
        .local_get(1)
        .mem(op::I32_STORE, 0)
        .local_get(1);
    let f = b.func(&[i32t], &[i32t], &[i32t], &run);
    b.export_func("run", f);
    let mut spin = Code::new();
    spin.loop_(BlockType::Empty).br(0).end();
    let s = b.func(&[], &[], &[], &spin);
    b.export_func("spin", s);
    b.build()
}

fn decode_hex(text: &str) -> Result<Vec<u8>, ToolError> {
    let t = text.trim();
    if t.len() % 2 != 0 || t.len() > 512 * 1024 {
        return Err(bad("wasm_hex: even length, at most 256 KiB decoded."));
    }
    (0..t.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&t[i..i + 2], 16).map_err(|_| bad("wasm_hex: not hex.")))
        .collect()
}

pub fn guest_wasm_run(_: &mut Session, a: &Value) -> ToolResult {
    use strata_guest::{GuestInstance, NoHost, Val, ValType};
    let custom: Option<String> = opt(a, "wasm_hex")?;
    let wasm = match &custom {
        Some(h) => decode_hex(h)?,
        None => builtin_guest(),
    };
    let export = opt::<String>(a, "export")?.unwrap_or_else(|| "run".into());
    let fuel = opt::<u64>(a, "fuel")?.unwrap_or(1_000_000);
    if fuel > 100_000_000 {
        return Err(bad("fuel <= 100000000."));
    }
    let args: Vec<f64> = opt(a, "args")?.unwrap_or_else(|| {
        if custom.is_none() && export == "run" {
            vec![1000.0]
        } else {
            Vec::new()
        }
    });
    let invalid = |e: strata_guest::GuestError| fail("guest_invalid", None, &format!("{e}"));
    let mut g = GuestInstance::from_wasm(&wasm, fuel).map_err(invalid)?;
    let func = g
        .module()
        .exported_func(&export)
        .ok_or_else(|| bad("export: not an exported function."))?;
    let ty = g
        .module()
        .func_type(func)
        .cloned()
        .ok_or_else(|| bad("export"))?;
    if ty.params.len() != args.len() {
        return Err(bad(&format!("args: expected {} values.", ty.params.len())));
    }
    let vals: Vec<Val> = ty
        .params
        .iter()
        .zip(&args)
        .map(|(t, v)| match t {
            ValType::I32 => Val::I32(*v as i32),
            ValType::I64 => Val::I64(*v as i64),
            ValType::F32 => Val::from_f32(*v as f32),
            ValType::F64 => Val::from_f64(*v),
        })
        .collect();
    let started = g.run_start(&mut NoHost);
    let outcome = started.and_then(|_| g.invoke(&export, &vals, &mut NoHost));
    let (results, trap) = match outcome {
        Ok(vs) => (
            vs.iter()
                .map(|v| match *v {
                    Val::I32(x) => json!(x),
                    Val::I64(x) => json!(x),
                    Val::F32(b) => json!(f32::from_bits(b)),
                    Val::F64(b) => json!(f64::from_bits(b)),
                })
                .collect(),
            Value::Null,
        ),
        Err(t) => (Vec::new(), json!(format!("{t:?}"))),
    };
    // A snapshot restored into a fresh instance reproduces the state hash.
    let snap = g.snapshot();
    let mut fresh = GuestInstance::from_wasm(&wasm, 0).map_err(invalid)?;
    let restored = fresh.restore(&snap).is_ok() && fresh.state_hash() == g.state_hash();
    Ok(json!({
        "export": export,
        "module_bytes": wasm.len(),
        "results": results,
        "trap": trap,
        "fuel_limit": fuel,
        "fuel_consumed": g.fuel_consumed(),
        "fuel_remaining": g.fuel_remaining(),
        "snapshot_hash": hex64(g.state_hash()),
        "snapshot_restored": restored,
    }))
}

// --------------------------------------------------------------------- mind

pub fn mind_step(s: &mut Session, a: &Value) -> ToolResult {
    use strata_mind::*;
    let agent: String = req(a, "agent")?;
    let actions: Vec<String> = req(a, "actions")?;
    let radius = opt::<f32>(a, "radius_m")?.unwrap_or(20.0);
    let budget = opt::<usize>(a, "budget_bytes")?.unwrap_or(2048);
    let fallback: UtilityFallbackPolicy = opt(a, "fallback")?.unwrap_or_default();
    let proposal: Option<String> = match a.get("proposal") {
        None | Some(Value::Null) => None,
        Some(Value::String(t)) => Some(t.clone()),
        Some(v) => Some(v.to_string()),
    };
    if budget > 65_536 {
        return Err(bad("budget_bytes <= 65536."));
    }
    let p = s.play.as_ref().ok_or_else(no_play)?;
    if p.world.entity_by_key(&agent).is_none() {
        return Err(fail(
            "unknown_entity",
            None,
            "agent must be an entity key in the live world.",
        ));
    }
    let spec = MindAgentSpec {
        agent_id: agent.clone(),
        entity_name: agent.clone(),
        model_tier: "tool".into(),
        perception_radius_m: radius,
        max_context_bytes: budget,
        cooldown_ticks: 0,
        deadline_ticks: 1,
        allowed_actions: actions,
    };
    spec.validate()
        .map_err(|e| bad(&format!("agent spec: {e:?}")))?;
    let packet = extract_perception(&p.world, &spec);
    let request_id = p.world.tick();
    let mut rejected = Value::Null;
    let model = proposal.map(|text| {
        decode_proposal(&text).and_then(|prop| {
            validate_proposal_with(&prop, &spec, Some(&packet), &DecisionLimits::default())
        })
    });
    let decision = match model {
        Some(Ok(d)) => d,
        other => {
            if let Some(Err(reason)) = other {
                rejected = json!(format!("{reason:?}"));
            }
            fallback
                .decide(request_id, &spec, &packet)
                .map_err(|e| fail("no_fallback", None, &format!("{e:?}")))?
        }
    };
    let event = decision.to_external_event(&spec);
    let step = play_step(
        s,
        &json!({ "inputs": [ { "tick": 0, "external": [ &event ] } ] }),
    )?;
    let p = s.play.as_ref().ok_or_else(no_play)?;
    let mut tape = p.tape.clone();
    tape.finish(&p.world);
    let verdict = tape.verify();
    Ok(json!({
        "agent": agent,
        "s": step["s"],
        "perception": {
            "context_hash": hex64(packet.context_hash),
            "context_bytes": packet.context.len(),
            "nearby": packet.nearby.iter().map(|e| &e.key).collect::<Vec<_>>(),
            "dropped": packet.dropped,
        },
        "decision": {
            "source": decision.source,
            "action": decision.action,
            "target": decision.target,
            "value": decision.value_i64,
            "utterance": decision.utterance,
            "clamped": decision.clamped,
        },
        "rejected": rejected,
        "event": { "channel": event.channel, "target": event.target, "payload_i64": event.payload_i64 },
        "state_hash": hex64(p.world.state_hash()),
        "replay_ok": verdict.ok,
        "replay_ticks": verdict.ticks,
    }))
}
