//! Proofs for the baseline-delta snapshots, hierarchical tags, cue outbox
//! and rollback visual spring.

use serde_json::{json, Map, Value};
use strata_core::{Quat, Vec3};
use strata_world::{
    diff_worlds, matches_hierarchical_prefix, CueDeduplicator, CuePhase, CueRecord, DeltaError,
    ExternalEvent, GuardCode, InputFate, RollbackVisualSpring, SceneDoc, SnapshotBaselineRing,
    TagContainer, TagQuery, TagRegistry, TickInputs, Transform3D, VarsComponent, World,
    WorldSnapshotDelta, BASELINE_RING_SLOTS,
};

fn doc(v: Value) -> SceneDoc {
    serde_json::from_value(v).expect("scene doc")
}

/// 489 static blocks, one ground slab and 10 free characters: 500 entities.
fn crowd_doc() -> SceneDoc {
    let mut entities = Map::new();
    entities.insert(
        "ground".into(),
        json!({ "components": {
            "transform": { "pos": [0.0, -0.5, 0.0] },
            "collider": { "shape": "box", "half_extents": [400.0, 0.5, 400.0] }
        }}),
    );
    for i in 0..489 {
        let (x, z) = ((i % 30) as f32 * 4.0 - 60.0, (i / 30) as f32 * 4.0 + 20.0);
        entities.insert(
            format!("block_{i:03}"),
            json!({ "tags": ["prop.static"], "components": {
                "transform": { "pos": [x, 0.5, z] },
                "collider": { "shape": "box", "half_extents": [0.5, 0.5, 0.5] },
                "mesh": { "asset": "meshes/block" }
            }}),
        );
    }
    for i in 0..10 {
        entities.insert(
            format!("mover_{i:02}"),
            json!({ "tags": ["actor"], "components": {
                "transform": { "pos": [i as f32 * 2.0 - 10.0, 0.9001, -10.0] },
                "collider": { "shape": "capsule", "radius": 0.3, "half_height": 0.9 },
                "character": {}
            }}),
        );
    }
    doc(json!({ "version": 1, "name": "crowd", "seed": 3, "entities": entities }))
}

#[test]
fn baseline_delta_compresses_sparse_500_entity_tick_over_85_percent_and_matches_hash() {
    let mut world = World::from_scene(&crowd_doc()).expect("valid");
    assert_eq!(world.entity_count(), 500);
    let walk = TickInputs::new().with_axes([1.0, 0.0, 0.0]);
    let mut ring = SnapshotBaselineRing::new();
    ring.push(world.snapshot());
    for _ in 0..8 {
        world.step(&walk).expect("step");
        ring.push(world.snapshot());
    }
    let base = ring.get(7).expect("baseline retained").clone();
    let target = ring.get(8).expect("target retained").clone();
    let moved: Vec<_> = diff_worlds(&base, &target)
        .into_iter()
        .filter(|d| d.component == "transform")
        .collect();
    assert_eq!(moved.len(), 10, "exactly the 10 movers moved");

    let delta = WorldSnapshotDelta::between(Some(&base), &target);
    let full = WorldSnapshotDelta::between(None, &target);
    let (delta_bytes, full_bytes) = (delta.encode_bytes(), full.encode_bytes());

    // Unchanged pages were skipped: only the movers' rows travel.
    assert!(delta.doc_json.is_none() && delta.alloc.is_none() && delta.keys.is_none());
    assert!(
        delta.row_count() >= 10 && delta.row_count() <= 30,
        "{}",
        delta.row_count()
    );
    assert!(delta.page_count() <= 3, "{}", delta.page_count());

    // Byte-level round trip, then rebuild bit-for-bit from the baseline.
    let decoded = WorldSnapshotDelta::decode_bytes(&delta_bytes).expect("decode");
    assert_eq!(decoded, delta);
    let rebuilt = decoded.apply_to(Some(&base)).expect("apply delta");
    assert_eq!(rebuilt.state_hash(), target.state_hash());
    assert_eq!(rebuilt.world().state_hash(), target.state_hash());
    assert!(diff_worlds(&rebuilt, &target).is_empty());

    // The full snapshot rebuilds the same world from nothing.
    let from_full = WorldSnapshotDelta::decode_bytes(&full_bytes)
        .expect("decode full")
        .apply_to(None)
        .expect("apply full");
    assert_eq!(from_full.state_hash(), target.state_hash());
    assert!(diff_worlds(&from_full, &target).is_empty());

    // Both rebuilt worlds keep simulating identically.
    let (mut a, mut b, mut c) = (rebuilt.to_world(), from_full.to_world(), target.to_world());
    for _ in 0..5 {
        let ha = a.step(&walk).unwrap().state_hash;
        let hb = b.step(&walk).unwrap().state_hash;
        assert_eq!(ha, c.step(&walk).unwrap().state_hash);
        assert_eq!(hb, ha);
    }

    let reduction = 1.0 - delta_bytes.len() as f64 / full_bytes.len() as f64;
    println!(
        "baseline delta: {} B vs full {} B -> {:.2}% reduction ({} rows, {} pages)",
        delta_bytes.len(),
        full_bytes.len(),
        reduction * 100.0,
        delta.row_count(),
        delta.page_count()
    );
    assert!(reduction > 0.85, "reduction {reduction}");
    // Still > 85% when the full snapshot's scene document is not counted.
    let full_rows_only = full_bytes.len() - full.doc_json.as_ref().map_or(0, |d| d.len() + 4);
    let rows_reduction = 1.0 - delta_bytes.len() as f64 / full_rows_only as f64;
    println!(
        "excluding scene JSON: {} B vs {} B -> {:.2}% reduction",
        delta_bytes.len(),
        full_rows_only,
        rows_reduction * 100.0
    );
    assert!(
        rows_reduction > 0.85,
        "rows-only reduction {rows_reduction}"
    );

    // Wrong or missing baselines and corrupt bytes fail loudly.
    assert!(matches!(
        delta.apply_to(Some(&target)),
        Err(DeltaError::BaselineMismatch { .. })
    ));
    assert_eq!(
        delta.apply_to(None).unwrap_err(),
        DeltaError::BaselineMissing
    );
    assert_eq!(
        WorldSnapshotDelta::decode_bytes(&delta_bytes[..delta_bytes.len() - 1]).unwrap_err(),
        DeltaError::Truncated
    );
    let mut bad = delta_bytes.clone();
    bad[0] ^= 0xFF;
    assert_eq!(
        WorldSnapshotDelta::decode_bytes(&bad).unwrap_err(),
        DeltaError::BadMagic
    );

    // The ring keeps 32 ticks; an evicted ack falls back to a full snapshot.
    for _ in 0..BASELINE_RING_SLOTS {
        world.step(&walk).unwrap();
        ring.push(world.snapshot());
    }
    assert!(ring.get(7).is_none());
    assert_eq!(ring.ticks().len(), BASELINE_RING_SLOTS);
    let latest = world.snapshot();
    assert!(ring.delta_for(Some(7), &latest).baseline.is_none());
    let acked = latest.tick() - 3;
    let fresh = ring.delta_for(Some(acked), &latest);
    assert_eq!(fresh.baseline.map(|b| b.0), Some(acked));
    let ok = fresh.apply_to(ring.get(acked)).expect("apply");
    assert_eq!(ok.state_hash(), latest.state_hash());
}

#[test]
fn hierarchical_tags_match_dot_prefixes_in_o_log_k_and_block_actions() {
    assert!(matches_hierarchical_prefix("status.stun", "status.stun"));
    assert!(matches_hierarchical_prefix(
        "status.stun.emp",
        "status.stun"
    ));
    assert!(!matches_hierarchical_prefix(
        "status.stunned",
        "status.stun"
    ));
    assert!(!matches_hierarchical_prefix("status", "status.stun"));
    assert!(!matches_hierarchical_prefix("status", ""));

    let reg = TagRegistry::new([
        "status.stunned",
        "status.immobilized.frozen",
        "role.crew",
        "status.stun.emp",
        "status.immobilized.rooted",
    ]);
    // Ancestors are registered in segment pre-order.
    let names: Vec<&str> = reg.names().iter().map(String::as_str).collect();
    assert_eq!(
        names,
        [
            "role",
            "role.crew",
            "status",
            "status.immobilized",
            "status.immobilized.frozen",
            "status.immobilized.rooted",
            "status.stun",
            "status.stun.emp",
            "status.stunned",
        ]
    );
    let stun = reg.range("status.stun").unwrap();
    assert!(stun.contains(reg.id("status.stun.emp").unwrap()));
    assert!(!stun.contains(reg.id("status.stunned").unwrap()));
    let status = reg.range("status").unwrap();
    assert_eq!((status.id, status.prefix_end), (2, 9));

    let mut c = TagContainer::new();
    let frozen = reg.id("status.immobilized.frozen").unwrap();
    assert_eq!(c.add(frozen), 1);
    assert_eq!(c.add(frozen), 2);
    c.add(reg.id("role.crew").unwrap());
    let immobilized = reg.range("status.immobilized").unwrap();
    assert!(c.has_any_in(immobilized));
    assert!(!c.has_any_in(stun));
    let q = TagQuery {
        require_all: vec![reg.range("role").unwrap()],
        require_any: vec![],
        block_any: vec![immobilized],
    };
    assert!(!q.matches(&c));
    assert!(c.remove(frozen) && c.has_any_in(immobilized), "ref-counted");
    assert!(c.remove(frozen) && !c.has_any_in(immobilized));
    assert!(q.matches(&c));
    assert!(!c.remove(frozen));

    // The same rules drive behavior guards on `NameTag.tags`.
    let scene = doc(json!({
        "version": 1, "name": "tags", "actions": ["interact"],
        "behaviors": { "operator": { "rules": [
            { "id": "use", "on": { "on_action": { "action": "interact" } },
              "guards": [ { "require_tag_prefix": { "prefix": "role" } },
                          { "block_tag_prefix": { "prefix": "status.immobilized" } } ],
              "do": [ { "add_var": { "var": "uses", "delta": 1 } } ] },
            { "id": "thaw", "on": { "on_external_event": { "channel": "thaw" } },
              "do": [ { "revoke_tag": { "tag": "status.immobilized.frozen" } },
                      { "grant_tag": { "tag": "status.immobilized_free" } } ] }
        ]}},
        "entities": { "operator": {
            "tags": ["role.crew", "status.immobilized.frozen"],
            "components": { "behavior": "operator" }
        }}
    }));
    let mut w = World::from_scene(&scene).expect("valid");
    let op = w.entity_by_key("operator").unwrap();
    let r = w.step(&TickInputs::new().press(0)).unwrap();
    assert_eq!(
        r.fates[0].fate,
        InputFate::RejectedByGuard {
            entity: op,
            guard_code: GuardCode::TagBlocked,
            margin_mm: -1
        }
    );
    w.step(&TickInputs::new().event(ExternalEvent {
        channel: "thaw".into(),
        target: None,
        payload_i64: 0,
        label: String::new(),
        payload_bytes: Vec::new(),
    }))
    .unwrap();
    // `status.immobilized_free` does not match the `status.immobilized` prefix.
    let r = w.step(&TickInputs::new().press(0)).unwrap();
    assert!(matches!(
        r.fates[0].fate,
        InputFate::ConsumedByGameplay { .. }
    ));
    assert_eq!(w.get::<VarsComponent>(op).unwrap().vars["uses"], 1);
}

fn cue_doc() -> SceneDoc {
    doc(json!({
        "version": 1, "name": "cues", "actions": ["fire"],
        "behaviors": { "emitter": { "rules": [
            { "id": "pulse", "on": { "on_tick": { "every": 3 } },
              "do": [ { "emit_cue": { "cue": "cue.effect.spark", "magnitude_milli": 250 } } ] },
            { "id": "fire", "on": { "on_action": { "action": "fire" } },
              "do": [ { "emit_cue": { "cue": "cue.effect.flash", "phase": "activated" } },
                      { "emit_cue": { "cue": "cue.effect.flash", "phase": "activated" } } ] }
        ]}},
        "entities": { "emitter": {
            "components": { "transform": { "pos": [1.0, 2.0, 3.0] }, "behavior": "emitter" }
        }}
    }))
}

#[test]
fn cue_deduplicator_suppresses_duplicate_vfx_across_rollback_resim() {
    let fire_at = |t: u64, extra: Option<u64>| {
        if t == 4 || Some(t) == extra {
            TickInputs::new().press(0)
        } else {
            TickInputs::new()
        }
    };
    let mut world = World::from_scene(&cue_doc()).expect("valid");
    let mut outbox = CueDeduplicator::new(64);
    let mut played: Vec<CueRecord> = Vec::new();
    let mut checkpoint = None;
    for t in 0..12 {
        if t == 5 {
            checkpoint = Some(world.snapshot());
        }
        let r = world.step(&fire_at(t, None)).unwrap();
        played.extend(outbox.filter(&r.cues));
    }
    // Ticks 0,3,6,9 pulse; tick 4 fires two ordinals of the same cue.
    assert_eq!(played.len(), 6);
    let flashes: Vec<_> = played.iter().filter(|c| c.tick == 4).collect();
    assert_eq!(
        flashes.iter().map(|c| c.ordinal).collect::<Vec<_>>(),
        [0, 1]
    );
    assert!(flashes.iter().all(|c| c.phase == CuePhase::Activated));
    assert_eq!(played[0].pos_mm, [1000, 2000, 3000]);
    assert_eq!(played[0].magnitude_milli, 250);

    // Rollback to tick 5 and re-simulate the same inputs: nothing replays.
    let checkpoint = checkpoint.unwrap();
    world.restore(&checkpoint);
    let mut resim = Vec::new();
    for t in 5..12 {
        let r = world.step(&fire_at(t, None)).unwrap();
        resim.extend(outbox.filter(&r.cues));
    }
    assert!(resim.is_empty(), "{resim:?}");
    assert_eq!(outbox.suppressed(), 2);

    // Rollback again with a late-arriving input at tick 7: only the newly
    // discovered cues play.
    world.restore(&checkpoint);
    let mut fresh = Vec::new();
    for t in 5..12 {
        let r = world.step(&fire_at(t, Some(7))).unwrap();
        fresh.extend(outbox.filter(&r.cues));
    }
    assert_eq!(fresh.len(), 2);
    assert!(fresh
        .iter()
        .all(|c| c.tick == 7 && c.cue_name == "cue.effect.flash"));
}

#[test]
fn rollback_visual_spring_eliminates_pop_and_decays_to_authoritative_pose() {
    let mut world = World::from_scene(&cue_doc()).expect("valid");
    let e = world.entity_by_key("emitter").unwrap();
    let before = *world.get::<Transform3D>(e).unwrap();

    let mut spring = RollbackVisualSpring::default();
    assert_eq!(spring.half_life_sec, 0.035);
    let old_visual = Vec3::new(0.0, 0.0, 0.0);
    let corrected = Vec3::new(0.06, 0.0, -0.02);
    spring.on_rollback_snap(old_visual, corrected);
    spring.on_rollback_snap_rot(
        Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), 0.3),
        Quat::IDENTITY,
    );

    // Frame 0: no pop, the rendered pose stays where it was.
    let shown = spring.step_visual(corrected, 0.0);
    assert!(shown.dist(old_visual) < 1e-6, "{shown:?}");

    // One half-life halves the error.
    let e0 = spring.error_m();
    spring.step_visual(corrected, 0.035);
    assert!((spring.error_m() / e0 - 0.5).abs() < 1e-3);

    // Strictly decreasing at 60 Hz until it lands exactly on the sim pose.
    let mut last = spring.error_m();
    let mut frames = 0;
    while !spring.is_settled() {
        let p = spring.step_visual(corrected, 1.0 / 60.0);
        assert!(spring.error_m() < last || spring.error_m() == 0.0);
        last = spring.error_m();
        frames += 1;
        assert!(frames < 120, "spring never settled");
        if spring.is_settled() {
            assert_eq!(p, corrected);
        }
    }
    assert_eq!(spring.visual_rot(Quat::IDENTITY), Quat::IDENTITY);

    // Teleport-sized corrections snap instead of smoothing.
    spring.on_rollback_snap(Vec3::ZERO, Vec3::new(50.0, 0.0, 0.0));
    assert_eq!(spring.error_m(), 0.0);

    // Presentation never touches authoritative state.
    world.step(&TickInputs::new()).unwrap();
    assert_eq!(*world.get::<Transform3D>(e).unwrap(), before);
}
