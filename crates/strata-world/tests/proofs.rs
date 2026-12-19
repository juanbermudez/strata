//! Named proof tests for `strata-world` (`INV-07..21`).

mod common;

use common::*;
use strata_world::{
    diff_worlds, ExternalEvent, GuardCode, InputFate, InputFateLedger, ReplayTape, RevisionHistory,
    ScenePatchOp, StepFault, TickInputs, Transform3D, VarsComponent, World,
    BUILTIN_CHARACTER_HANDLER,
};

fn actions(w: &World) -> (u16, u16) {
    (w.action_id("jump").unwrap(), w.action_id("cancel").unwrap())
}

#[test]
fn snapshot_restore_exact() {
    let mut world = World::from_scene(&course(-0.3, false)).unwrap();
    let (jump, _) = actions(&world);
    let script = |t: u64| {
        let mut i =
            TickInputs::new().with_axes([if (t / 90) % 2 == 0 { 1.0 } else { -1.0 }, 0.0, 0.25]);
        if t % 45 == 3 {
            i = i.press(jump);
        }
        if t % 100 == 50 {
            i = i.event(ExternalEvent {
                channel: "decision".into(),
                target: Some("actor".into()),
                payload_i64: t as i64,
                label: "probe".into(),
                payload_bytes: Vec::new(),
            });
        }
        i
    };
    for t in 0..600 {
        let snap = world.snapshot();
        assert_eq!(snap.state_hash(), world.state_hash());
        // Snapshot shares every page with the live world.
        assert_eq!(world.shared_pages(snap.world()), world.page_count());
        let inputs = script(t);
        let first = world.step(&inputs).unwrap().state_hash;
        world.restore(&snap);
        assert_eq!(world.state_hash(), snap.state_hash(), "INV-09 at tick {t}");
        assert!(diff_worlds(&world, &snap).is_empty());
        let second = world.step(&inputs).unwrap().state_hash;
        assert_eq!(first, second, "re-step after restore diverged at tick {t}");
    }
    assert_eq!(world.tick(), 600);
}

#[test]
fn fault_leaves_world_unchanged() {
    let mut doc = course(0.5, false);
    // A teleport next to the float limit overflows to infinity on the next move.
    doc.entities
        .get_mut("actor")
        .unwrap()
        .components
        .character
        .as_mut()
        .unwrap()
        .move_speed = 1.0e37;
    doc.behaviors.get_mut("hopper").unwrap().rules.push(
        serde_json::from_value(serde_json::json!({
            "id": "warp", "on": { "on_action": { "action": "ping" } },
            "do": [ { "teleport": { "pos": [3.4028e38, 1.0, 0.0] } } ]
        }))
        .unwrap(),
    );
    let mut world = World::from_scene(&doc).unwrap();
    let ping = world.action_id("ping").unwrap();
    step_n(&mut world, 5, |_| TickInputs::new());
    let before = world.snapshot();
    let fault = world
        .step(&TickInputs::new().with_axes([1.0, 0.0, 0.0]).press(ping))
        .unwrap_err();
    assert!(
        matches!(
            fault,
            StepFault::NonFinite {
                component: "transform",
                ..
            }
        ),
        "{fault:?}"
    );
    assert_eq!(world.state_hash(), before.state_hash(), "INV-07");
    assert_eq!(world.tick(), 5);
    assert!(diff_worlds(&world, &before).is_empty());
}

fn record(ticks: u64, keyframe_every: u64) -> (ReplayTape, Vec<u64>, World) {
    let mut world = World::from_scene(&course(-0.3, false)).unwrap();
    let (jump, _) = actions(&world);
    let mut tape = ReplayTape::start(&world, keyframe_every);
    let mut hashes = vec![world.state_hash()];
    for t in 0..ticks {
        let mut i = run_toward_ledge(t, 30, jump);
        if t % 70 == 69 {
            i = i.press(jump);
        }
        if t == 50 {
            i = i.event(ExternalEvent {
                channel: "decision".into(),
                target: Some("actor".into()),
                payload_i64: 42,
                label: "model output".into(),
                payload_bytes: Vec::new(),
            });
        }
        world.step(&i).unwrap();
        tape.record(&i, &world);
        hashes.push(world.state_hash());
    }
    tape.finish(&world);
    (tape, hashes, world)
}

#[test]
fn seek_equals_linear() {
    let (tape, hashes, end) = record(300, 64);
    assert_eq!(tape.keyframe_ticks(), vec![0, 64, 128, 192, 256, 300]);
    for t in [0u64, 1, 63, 64, 65, 150, 255, 256, 299, 300] {
        let w = tape.seek(t).unwrap();
        assert_eq!(w.tick(), t);
        assert_eq!(w.state_hash(), hashes[t as usize], "seek({t})");
    }
    let last = tape.seek(300).unwrap();
    assert!(diff_worlds(&last, &end).is_empty());
    let verdict = tape.verify();
    assert!(verdict.ok, "{verdict:?}");
    let segments: Vec<_> = (0..tape.segment_count())
        .map(|i| tape.verify_segment(i))
        .collect();
    assert!(segments.iter().all(|s| s.ok));
    assert_eq!(
        strata_world::ReplayVerdict::from_segments(tape.end_tick(), &segments),
        verdict
    );
    assert!(tape.seek(301).is_err());
}

#[test]
fn one_field_fault_is_located() {
    let (mut tape, _, _) = record(200, 64);
    // Corrupt one recorded external decision: the payload that sets `score`.
    tape.frame_mut(50).unwrap().external[0].payload_i64 = 41;
    let verdict = tape.verify();
    assert!(!verdict.ok);
    let m = verdict.first_mismatch.expect("mismatch");
    assert_eq!(m.tick, 51, "first divergent world tick");
    let actor = tape.seek(0).unwrap().entity_by_key("actor").unwrap();
    assert_eq!(m.divergences.len(), 1, "{:?}", m.divergences);
    let d = &m.divergences[0];
    assert_eq!(d.entity, Some(actor));
    assert_eq!(d.key.as_deref(), Some("actor"));
    assert_eq!(d.component, "vars");
    assert_eq!(d.field, "score");
    assert_eq!(
        (d.left.as_str(), d.right.as_str()),
        ("Some(41)", "Some(42)")
    );
    assert!(tape.seek(60).is_err(), "seek re-checks recorded hashes");
}

#[test]
fn patch_then_revert_restores_digest() {
    let mut history = RevisionHistory::new(course(0.14, false)).unwrap();
    let d0 = history.digest(history.head()).unwrap();
    let ops: Vec<ScenePatchOp> = serde_json::from_value(serde_json::json!([
        { "op": "set_component", "id": "actor", "component": "character", "value": { "jump_speed": 6.0 }, "merge": true },
        { "op": "add_entity", "id": "pad_c", "record": { "components": {
            "transform": { "pos": [6.0, 0.25, 0.0] }, "collider": { "shape": "box", "half_extents": [0.5, 0.25, 0.5] } } } },
        { "op": "define_behavior", "name": "spinner", "def": { "rules": [ { "on": { "on_tick": { "every": 2 } }, "do": [ { "add_var": { "var": "turns", "delta": 1 } } ] } ] } },
        { "op": "attach_behavior", "id": "pad_c", "behavior": "spinner" },
        { "op": "reparent", "id": "goal_zone", "parent": "ledge_b" },
        { "op": "remove_component", "id": "lamp", "component": "light" },
        { "op": "remove_entity", "id": "pause_modal" }
    ]))
    .unwrap();
    let names: std::collections::BTreeSet<_> = ops.iter().map(ScenePatchOp::name).collect();
    assert_eq!(
        names,
        ScenePatchOp::NAMES.into_iter().collect(),
        "all seven ops exercised"
    );
    let r1 = history.apply(history.head(), "tune", &ops).unwrap();
    assert_ne!(r1.digest, d0);
    assert_eq!(r1.rev.0, 1);

    // INV-14: a rejected patch leaves the head unchanged.
    let bad = [ScenePatchOp::AttachBehavior {
        id: "actor".into(),
        behavior: "missing".into(),
    }];
    let rej = history.apply(history.head(), "bad", &bad).unwrap_err();
    assert_eq!(rej.head, r1.rev);
    assert_eq!(history.head(), r1.rev);
    let stale = history
        .apply(strata_world::RevisionId(0), "stale", &[])
        .unwrap_err();
    assert_eq!(
        stale.errors[0].kind,
        strata_world::SceneErrorKind::StaleRevision
    );

    let diff = history
        .diff_revisions(strata_world::RevisionId(0), r1.rev)
        .unwrap();
    assert!(!diff.is_empty());
    let back = history.revert_to(strata_world::RevisionId(0)).unwrap();
    assert_eq!(back.rev.0, 2, "history only grows");
    assert_eq!(back.digest, d0, "revert restores the exact document digest");
    assert_eq!(**history.head_doc(), course(0.14, false));
    assert!(history
        .diff_revisions(strata_world::RevisionId(0), back.rev)
        .unwrap()
        .is_empty());
}

#[test]
fn live_patch_keeps_ids() {
    let mut history = RevisionHistory::new(course(0.14, false)).unwrap();
    let mut world = World::from_history(&history);
    let (jump, _) = actions(&world);
    step_n(&mut world, 40, |t| run_toward_ledge(t, 30, jump));
    let ids: Vec<_> = [
        "actor",
        "ground",
        "ledge_b",
        "goal_zone",
        "pause_modal",
        "lamp",
    ]
    .iter()
    .map(|k| world.entity_by_key(k).unwrap())
    .collect();
    let actor = ids[0];
    let before = world.snapshot();
    let ops = [
        ScenePatchOp::SetComponent {
            id: "lamp".into(),
            component: "light".into(),
            value: serde_json::json!({ "intensity": 55.0 }),
            merge: true,
        },
        ScenePatchOp::AddEntity {
            id: "crate_a".into(),
            record: serde_json::from_value(
                serde_json::json!({ "components": { "transform": { "pos": [-3.0, 0.5, 0.0] },
                "collider": { "shape": "box", "half_extents": [0.5, 0.5, 0.5] } } }),
            )
            .unwrap(),
        },
    ];
    let out = history.apply(history.head(), "live", &ops).unwrap();
    assert_eq!(out.touched, vec!["crate_a".to_string(), "lamp".to_string()]);
    world
        .step(&TickInputs::new().edit(out.edit.clone()))
        .unwrap();
    assert_eq!(world.revision(), out.rev);
    for (k, id) in [
        "actor",
        "ground",
        "ledge_b",
        "goal_zone",
        "pause_modal",
        "lamp",
    ]
    .iter()
    .zip(&ids)
    {
        assert_eq!(
            world.entity_by_key(k),
            Some(*id),
            "INV-15: '{k}' kept its EntityId"
        );
    }
    assert!(world.entity_by_key("crate_a").unwrap() > ids[5]);
    // The airborne actor kept its runtime state; only motion advanced it.
    let rt_before = before
        .world()
        .get::<strata_world::CharacterRuntime>(actor)
        .unwrap();
    let rt_after = world.get::<strata_world::CharacterRuntime>(actor).unwrap();
    assert!(rt_before.jump.is_some() && rt_after.jump.is_some());
    assert_eq!(
        rt_before.jump.unwrap().launch_tick,
        rt_after.jump.unwrap().launch_tick
    );
    let changed: std::collections::BTreeSet<_> = diff_worlds(&before, &world)
        .into_iter()
        .filter_map(|d| d.key.map(|k| (k, d.component)))
        .collect();
    assert!(changed.contains(&("lamp".to_string(), "light")));
    assert!(
        changed
            .iter()
            .all(|(k, _)| k == "lamp" || k == "actor" || k == "crate_a"),
        "{changed:?}"
    );
    // A stale edit is refused and leaves the world unchanged.
    let snap = world.snapshot();
    assert!(matches!(
        world.step(&TickInputs::new().edit(out.edit)),
        Err(StepFault::StalePatch { .. })
    ));
    assert_eq!(world.state_hash(), snap.state_hash());
}

#[test]
fn modal_consumes_action_then_patch_unblocks_jump() {
    let mut history = RevisionHistory::new(course(0.14, true)).unwrap();
    let mut world = World::from_history(&history);
    let (jump, _) = actions(&world);
    let modal = world.entity_by_key("pause_modal").unwrap();
    let actor = world.entity_by_key("actor").unwrap();
    let mut ledger = InputFateLedger::new(64);
    for t in 0..12u64 {
        let mut i = TickInputs::new();
        if t == 5 || t == 10 {
            i = i.press(jump);
        }
        if t == 6 {
            let out = history
                .apply(
                    history.head(),
                    "close modal",
                    &[ScenePatchOp::SetComponent {
                        id: "pause_modal".into(),
                        component: "ui".into(),
                        value: serde_json::json!({ "visible": false }),
                        merge: true,
                    }],
                )
                .unwrap();
            i = i.edit(out.edit);
        }
        let r = world.step(&i).unwrap();
        ledger.extend(&r.fates);
    }
    let fates: Vec<_> = ledger.iter().collect();
    assert_eq!(fates.len(), 2, "exactly one terminal fate per input");
    assert_eq!(fates[0].tick, 5);
    assert_eq!(
        fates[0].fate,
        InputFate::ConsumedByUi {
            ui_entity: modal,
            layer: 10
        }
    );
    assert_eq!(fates[1].tick, 10);
    assert_eq!(
        fates[1].fate,
        InputFate::ConsumedByGameplay {
            entity: actor,
            handler_idx: 1
        }
    );
    assert!(
        !world
            .get::<strata_world::CharacterRuntime>(actor)
            .unwrap()
            .grounded,
        "jump launched"
    );
    assert_eq!(
        world.entity_by_key("pause_modal"),
        Some(modal),
        "patch kept the modal's id"
    );
}

#[test]
fn cancel_closes_modal_through_ui_behavior() {
    let mut world = World::from_scene(&course(0.14, true)).unwrap();
    let (jump, cancel) = actions(&world);
    let modal = world.entity_by_key("pause_modal").unwrap();
    let r = world.step(&TickInputs::new().press(cancel)).unwrap();
    assert_eq!(
        r.fates[0].fate,
        InputFate::ConsumedByUi {
            ui_entity: modal,
            layer: 10
        }
    );
    assert_eq!(r.firings.len(), 2, "modal close + actor move");
    assert!(
        !world
            .get::<strata_world::UiNodeComponent>(modal)
            .unwrap()
            .visible
    );
    step_n(&mut world, 3, |_| TickInputs::new());
    let r = world.step(&TickInputs::new().press(jump)).unwrap();
    assert!(matches!(
        r.fates[0].fate,
        InputFate::ConsumedByGameplay { .. }
    ));
}

#[test]
fn ledge_miss_reports_negative_140mm_margin() {
    let mut history = RevisionHistory::new(course(0.140, false)).unwrap();
    let mut world = World::from_history(&history);
    let (jump, _) = actions(&world);
    let actor = world.entity_by_key("actor").unwrap();
    let ledge = world.entity_by_key("ledge_b").unwrap();
    let reports = step_n(&mut world, 150, |t| run_toward_ledge(t, 30, jump));
    let jumps: Vec<_> = reports.iter().flat_map(|r| r.jumps.clone()).collect();
    assert_eq!(jumps.len(), 1, "{jumps:?}");
    let j = jumps[0];
    assert_eq!(j.actor, actor);
    assert_eq!(j.target_obstacle, Some(ledge));
    assert!(!j.cleared);
    assert!(
        (j.vertical_gap_mm + 140).abs() <= 2,
        "vertical gap {} mm",
        j.vertical_gap_mm
    );
    assert!(j.horizontal_gap_mm < 0, "foot never got over the ledge");
    assert_eq!(
        world
            .get::<strata_world::CharacterRuntime>(actor)
            .unwrap()
            .last_ledge_gap_mm,
        j.vertical_gap_mm
    );

    // Live patch: raise jump speed on the running world, jump again, clear it.
    let out = history
        .apply(
            history.head(),
            "higher jump",
            &[ScenePatchOp::SetComponent {
                id: "actor".into(),
                component: "character".into(),
                value: serde_json::json!({ "jump_speed": 6.0 }),
                merge: true,
            }],
        )
        .unwrap();
    world
        .step(&TickInputs::new().with_axes([1.0, 0.0, 0.0]).edit(out.edit))
        .unwrap();
    assert_eq!(world.entity_by_key("actor"), Some(actor));
    let start = world.tick();
    let reports = step_n(&mut world, 150, |t| run_toward_ledge(t, start + 5, jump));
    let j = reports
        .iter()
        .flat_map(|r| r.jumps.clone())
        .next()
        .expect("second jump");
    assert!(j.cleared, "{j:?}");
    assert!(j.vertical_gap_mm > 0);
    assert!(reports
        .iter()
        .any(|r| r.trigger_enters.iter().any(|e| e.event_tag == "goal")));
    let vars = world.get::<VarsComponent>(actor).unwrap();
    assert_eq!(
        vars.vars.get("goals"),
        Some(&1),
        "trigger enter delivered to behavior next tick"
    );
}

#[test]
fn builtin_character_handler_reports_grounded_margin() {
    let mut doc = course(0.14, false);
    doc.entities.get_mut("actor").unwrap().components.behavior = None;
    let mut world = World::from_scene(&doc).unwrap();
    let (jump, _) = actions(&world);
    let actor = world.entity_by_key("actor").unwrap();
    step_n(&mut world, 3, |_| TickInputs::new());
    let r = world.step(&TickInputs::new().press(jump)).unwrap();
    assert_eq!(
        r.fates[0].fate,
        InputFate::ConsumedByGameplay {
            entity: actor,
            handler_idx: BUILTIN_CHARACTER_HANDLER
        }
    );
    step_n(&mut world, 10, |_| TickInputs::new());
    let r = world.step(&TickInputs::new().press(jump)).unwrap();
    match r.fates[0].fate {
        InputFate::RejectedByGuard {
            entity,
            guard_code: GuardCode::Grounded,
            margin_mm,
        } => {
            assert_eq!(entity, actor);
            assert!(margin_mm < -100, "airborne foot gap {margin_mm} mm");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn input_fate_packs_into_12_bytes() {
    use strata_world::EntityId;
    let e = EntityId::new(0x00AB_CDEF, 0x0012_3456);
    let fates = [
        InputFate::Unhandled,
        InputFate::ConsumedByUi {
            ui_entity: e,
            layer: -7,
        },
        InputFate::ConsumedByGameplay {
            entity: e,
            handler_idx: 65535,
        },
        InputFate::RejectedByGuard {
            entity: e,
            guard_code: GuardCode::CooldownReady,
            margin_mm: i32::MIN,
        },
        InputFate::RejectedByGuard {
            entity: EntityId::new(3, 1),
            guard_code: GuardCode::Grounded,
            margin_mm: -140,
        },
    ];
    for f in fates {
        let b: [u8; 12] = f.to_bytes();
        assert_eq!(InputFate::from_bytes(b), Some(f), "INV-17");
    }
    assert_eq!(InputFate::from_bytes([9; 12]), None);
}

#[test]
fn behavior_bytecode_is_forward_only_and_state_hash_ignores_ledger() {
    let world = World::from_scene(&course(0.14, true)).unwrap();
    for p in world.programs().values() {
        assert!(p.verify_forward_only(), "INV-20 for {}", p.name);
    }
    let unknown: strata_world::BehaviorDef = serde_json::from_value(serde_json::json!({
        "rules": [ { "on": { "on_action": { "action": "fly" } }, "do": [] } ]
    }))
    .unwrap();
    assert!(strata_world::compile("x", &unknown, &["jump".into()]).is_err());
    // Two worlds with different ledgers share one hash (INV-19).
    let mut a = world.clone();
    let mut b = world.clone();
    let mut la = InputFateLedger::new(8);
    la.extend(&a.step(&TickInputs::new()).unwrap().fates);
    b.step(&TickInputs::new()).unwrap();
    assert_eq!(a.state_hash(), b.state_hash());
    let _ = Transform3D::default();
}
