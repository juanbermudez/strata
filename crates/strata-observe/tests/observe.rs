//! Named proof tests for `strata-observe`.

#[path = "../../strata-world/tests/common/mod.rs"]
mod common;

use common::*;
use serde_json::json;
use strata_observe::{
    check, check_ui, codes, explain_code, play, profile_blame, Blame, BlameBy, DiagCode, GoalSpec,
    PlayScenario, Query, QueryEngine, ScriptedInput, Select, Severity,
};
use strata_world::{
    scene::SceneErrorKind, InputFate, RevisionHistory, ScenePatchOp, TickInputs, World,
};

fn ledge_scenario(max_ticks: u64) -> PlayScenario {
    PlayScenario {
        seed: Some(11),
        max_ticks,
        inputs: vec![
            ScriptedInput {
                tick: 0,
                axes: Some([1.0, 0.0, 0.0]),
                ..Default::default()
            },
            ScriptedInput {
                tick: 30,
                press: vec!["jump".into()],
                ..Default::default()
            },
        ],
        goals: vec![
            GoalSpec::ReachTrigger {
                entity: "actor".into(),
                trigger: "goal_zone".into(),
            },
            GoalSpec::NoRuntimeFaults,
        ],
    }
}

#[test]
fn explain_code_covers_codes_components_ops_and_guards() {
    let ids: std::collections::BTreeSet<_> = codes::all_codes().iter().map(|d| d.id).collect();
    assert_eq!(ids.len(), codes::all_codes().len(), "codes are unique");
    for d in codes::all_codes() {
        assert_eq!(d.code.id(), d.id);
        assert_eq!(explain_code(d.id).unwrap().title, d.name);
    }
    for kind in SceneErrorKind::ALL {
        assert!(
            codes::code_for_scene_error(kind).doc().is_some(),
            "INV-22 {kind:?}"
        );
    }
    let rule = explain_code("RULE_0001").unwrap();
    assert_eq!((rule.kind, rule.severity), ("code", Some(Severity::Error)));
    assert!(explain_code("rule_0062")
        .unwrap()
        .fix_hint
        .contains("jump_speed"));
    let comp = explain_code("component:character").unwrap();
    assert!(comp.schema.contains("jump_speed"));
    let op = explain_code("op:set_component").unwrap();
    assert!(op.schema.contains("\"merge\":true"));
    let guard = explain_code("guard:require_grounded").unwrap();
    assert_eq!(guard.id, "guard:require_grounded");
    assert!(guard.fix_hint.contains("mm"));
    assert_eq!(
        explain_code("guard:grounded").unwrap().id,
        "guard:require_grounded"
    );
    assert!(explain_code("RULE_9999").is_none());
    assert!(explain_code("component:nope").is_none());
    for topic in codes::explain_topics() {
        assert!(explain_code(&topic).is_some(), "{topic}");
    }
    for name in strata_world::COMPONENT_NAMES {
        assert!(
            explain_code(&format!("component:{name}")).is_some(),
            "{name}"
        );
    }
}

#[test]
fn critic_check_flags_gap_and_its_fix_patch_clears_it() {
    let doc = course(0.140, false);
    let findings = check(&doc);
    let gap = findings
        .iter()
        .find(|f| f.code == DiagCode::GAP_EXCEEDS_JUMP_ENVELOPE)
        .expect("RULE_0062");
    assert_eq!(gap.entity.as_deref(), Some("ledge_b"));
    assert!(gap.message.contains("(-140 mm)"), "{}", gap.message);
    let fix = gap.fix_hint.as_ref().unwrap();
    assert_eq!(gap.to_json()["code"], "RULE_0062");
    let mut history = RevisionHistory::new(doc).unwrap();
    history
        .apply(history.head(), "critic fix", &fix.patch)
        .unwrap();
    let after = check(history.head_doc());
    assert!(
        after
            .iter()
            .all(|f| f.code != DiagCode::GAP_EXCEEDS_JUMP_ENVELOPE),
        "{after:?}"
    );
    assert!(
        after.iter().all(|f| f.severity < Severity::Error),
        "{after:?}"
    );
}

#[test]
fn critic_check_reports_contract_link_placement_and_budget_codes() {
    let mut doc = course(0.5, true);
    let v = serde_json::to_value(&doc).unwrap();
    let mut v2 = v.clone();
    v2["entities"]["crate_a"] = json!({ "components": {
        "transform": { "pos": [0.0, 0.0, 0.0] }, "collider": { "shape": "box", "half_extents": [0.5, 0.5, 0.5] } } });
    v2["entities"]["floater"] = json!({ "components": { "transform": { "pos": [50.0, 5.0, 50.0] },
        "character": {}, "behavior": "ghost" } });
    v2["behaviors"]["mover"] =
        json!({ "rules": [ { "on": { "on_action": { "action": "fly" } }, "do": [] } ] });
    for i in 0..9 {
        v2["entities"][format!("lamp_{i}")] = json!({ "components": { "transform": { "pos": [0.0, 3.0, i as f32] },
            "light": { "kind": "spot", "intensity": 5.0, "range": 4.0, "cone_deg": 30.0, "shadows": true } } });
    }
    doc = serde_json::from_value(v2).unwrap();
    let codes: std::collections::BTreeSet<_> =
        check(&doc).into_iter().map(|f| f.code.id()).collect();
    for expected in [
        "RULE_0030",
        "RULE_0040",
        "RULE_0042",
        "RULE_0052",
        "RULE_0053",
        "RULE_0071",
        "RULE_0041",
    ] {
        assert!(
            codes.contains(expected),
            "{expected} missing from {codes:?}"
        );
    }
    let findings = check(&doc);
    assert!(
        findings.windows(2).all(|w| w[0].severity >= w[1].severity),
        "errors first"
    );
}

#[test]
fn critic_check_ui_reports_offscreen_zero_area_and_modal_without_exit() {
    let mut doc = course(0.5, true);
    assert!(
        check_ui(&doc, [1280, 720]).is_empty(),
        "{:?}",
        check_ui(&doc, [1280, 720])
    );
    assert_eq!(check_ui(&doc, [640, 360])[0].code, DiagCode::UI_OFFSCREEN);
    let mut v = serde_json::to_value(&doc).unwrap();
    v["entities"]["badge"] =
        json!({ "components": { "ui": { "node_id": "badge", "rect_px": [2000, 10, 50, 50] } } });
    v["entities"]["dot"] =
        json!({ "components": { "ui": { "node_id": "dot", "rect_px": [10, 10, 0, 8] } } });
    doc = serde_json::from_value(v).unwrap();
    doc.entities
        .get_mut("pause_modal")
        .unwrap()
        .components
        .behavior = None;
    doc.behaviors.remove("modal_close");
    let f = check_ui(&doc, [1280, 720]);
    let codes: Vec<_> = f.iter().map(|f| f.code).collect();
    assert_eq!(
        codes,
        vec![
            DiagCode::UI_MODAL_WITHOUT_EXIT,
            DiagCode::UI_OFFSCREEN,
            DiagCode::UI_ZERO_AREA
        ]
    );
    let fix = f[0].fix_hint.as_ref().unwrap();
    let mut history = RevisionHistory::new(doc).unwrap();
    history
        .apply(history.head(), "close path", &fix.patch)
        .unwrap();
    assert!(check_ui(history.head_doc(), [1280, 720])
        .iter()
        .all(|f| f.code != DiagCode::UI_MODAL_WITHOUT_EXIT));
}

#[test]
fn ledge_miss_reports_negative_140mm_margin_and_critic_play_blames_it() {
    let mut history = RevisionHistory::new(course(0.140, false)).unwrap();

    // The raw trace on a live world.
    let mut world = World::from_history(&history);
    let jump = world.action_id("jump").unwrap();
    let reports = step_n(&mut world, 150, |t| run_toward_ledge(t, 30, jump));
    let trace = reports.iter().flat_map(|r| r.jumps.clone()).next().unwrap();
    assert!((trace.vertical_gap_mm + 140).abs() <= 2, "{trace:?}");

    // The playtester blames that exact gap.
    let verdict = play(history.head_doc(), &ledge_scenario(240));
    assert!(!verdict.pass);
    let reach = &verdict.goals[0];
    assert!(!reach.pass);
    match reach.blame.as_ref().unwrap() {
        Blame::JumpMiss {
            actor,
            target,
            vertical_gap_mm,
            ..
        } => {
            assert_eq!(actor, "actor");
            assert_eq!(target.as_deref(), Some("ledge_b"));
            assert!((vertical_gap_mm + 140).abs() <= 2);
        }
        other => panic!("unexpected blame {other:?}"),
    }
    assert_eq!(
        verdict.blame[0],
        format!(
            "Jump from 'actor' missed 'ledge_b' top by {} mm vertical",
            trace.vertical_gap_mm
        )
    );
    assert_eq!(
        verdict.blame[0],
        "Jump from 'actor' missed 'ledge_b' top by -140 mm vertical"
    );
    assert!(verdict.goals[1].pass, "no runtime faults");
    let wire = verdict.to_json();
    assert_eq!(wire["pass"], false);

    // Live patch: raise jump_speed; the same scenario now passes.
    let out = history
        .apply(
            history.head(),
            "raise jump",
            &[ScenePatchOp::SetComponent {
                id: "actor".into(),
                component: "character".into(),
                value: json!({ "jump_speed": 6.0 }),
                merge: true,
            }],
        )
        .unwrap();
    let verdict = play(history.head_doc(), &ledge_scenario(240));
    assert!(verdict.pass, "{:?}", verdict.blame);
    assert!(verdict.goals[0].pass_tick.unwrap() < 240);
    assert!(verdict.blame.is_empty());

    // The same edit reaches the running world through TickInputs::edits.
    let actor = world.entity_by_key("actor").unwrap();
    world.step(&TickInputs::new().edit(out.edit)).unwrap();
    assert_eq!(world.entity_by_key("actor"), Some(actor));
    assert_eq!(world.doc_digest(), out.digest);
}

#[test]
fn modal_blame_names_the_consuming_ui_layer() {
    let mut history = RevisionHistory::new(course(0.14, true)).unwrap();
    let scenario = PlayScenario {
        seed: None,
        max_ticks: 20,
        inputs: vec![ScriptedInput {
            tick: 5,
            press: vec!["jump".into()],
            ..Default::default()
        }],
        goals: vec![GoalSpec::ActionConsumedByGameplay {
            action: "jump".into(),
            tick: Some(5),
        }],
    };
    let verdict = play(history.head_doc(), &scenario);
    assert!(!verdict.pass);
    assert_eq!(
        verdict.blame,
        vec!["Action 'jump' at tick 5 was ConsumedByUi('pause_modal', layer=10)".to_string()]
    );
    assert!(matches!(
        verdict.fates[0].fate,
        InputFate::ConsumedByUi { layer: 10, .. }
    ));
    history
        .apply(
            history.head(),
            "hide modal",
            &[ScenePatchOp::SetComponent {
                id: "pause_modal".into(),
                component: "ui".into(),
                value: json!({ "visible": false }),
                merge: true,
            }],
        )
        .unwrap();
    let verdict = play(history.head_doc(), &scenario);
    assert!(verdict.pass, "{:?}", verdict.blame);
    assert_eq!(verdict.goals[0].pass_tick, Some(5));
}

#[test]
fn other_goals_report_counter_and_closest_blame() {
    let doc = course(0.14, false);
    let scenario = PlayScenario {
        seed: None,
        max_ticks: 30,
        inputs: vec![ScriptedInput {
            tick: 2,
            external: vec![strata_world::ExternalEvent {
                channel: "decision".into(),
                target: Some("actor".into()),
                payload_i64: 3,
                label: "model".into(),
                payload_bytes: Vec::new(),
            }],
            ..Default::default()
        }],
        goals: vec![
            GoalSpec::VarAtLeast {
                entity: "actor".into(),
                var: "score".into(),
                value: 3,
            },
            GoalSpec::VarAtLeast {
                entity: "actor".into(),
                var: "score".into(),
                value: 5,
            },
            GoalSpec::EntityNear {
                entity: "actor".into(),
                target: "lamp".into(),
                within_mm: 3200,
            },
            GoalSpec::EntityNear {
                entity: "actor".into(),
                target: "goal_zone".into(),
                within_mm: 100,
            },
        ],
    };
    let v = play(&doc, &scenario);
    assert_eq!(
        v.goals.iter().map(|g| g.pass).collect::<Vec<_>>(),
        vec![true, false, true, false]
    );
    assert_eq!(v.goals[0].pass_tick, Some(2));
    assert_eq!(
        v.goals[1].blame,
        Some(Blame::Counter {
            entity: "actor".into(),
            var: "score".into(),
            value: 3,
            needed: 5
        })
    );
    assert!(matches!(v.goals[3].blame, Some(Blame::Closest { .. })));
}

#[test]
fn past_tick_query_and_delta_query() {
    let mut world = World::from_scene(&course(0.14, false)).unwrap();
    let jump = world.action_id("jump").unwrap();
    let mut engine = QueryEngine::new(64);
    engine.observe(&world);
    let mut stamps = Vec::new();
    for t in 0..100u64 {
        let mut inputs = run_toward_ledge(t, 30, jump);
        if t == 80 {
            inputs = inputs.press(jump);
        }
        let r = world.step(&inputs).unwrap();
        engine.commit(&world, &r);
        stamps.push(world.stamp());
    }
    let latest = engine.run(&Query::new(Select::Entities)).unwrap();
    assert_eq!(latest.stamp, world.stamp());
    assert_eq!(latest.total, world.entity_count());

    // Exact past read: stamp and actor position match the tick-60 state.
    let past = engine
        .run(&Query::new(Select::Entities).at(60).ids(&["actor"]))
        .unwrap();
    assert_eq!(past.stamp, stamps[59]);
    let snap = engine.history().get(60).unwrap();
    let actor = snap.world().entity_by_key("actor").unwrap();
    let pos = snap
        .world()
        .get::<strata_world::Transform3D>(actor)
        .unwrap()
        .pos;
    assert_eq!(past.rows[0][4], json!([pos.x, pos.y, pos.z]));
    assert!(past.expired.is_none());

    // Too old: no error, an explicit `expired` marker.
    let old = engine.run(&Query::new(Select::Entities).at(10)).unwrap();
    assert_eq!(old.expired, Some(engine.history().oldest_tick().unwrap()));
    assert!(old.rows.is_empty());

    // Delta: only the moving actor changed since tick 90.
    let delta = engine.run(&Query::new(Select::Entities).since(90)).unwrap();
    let keys: Vec<_> = delta
        .rows
        .iter()
        .map(|r| r[0].as_str().unwrap().to_string())
        .collect();
    assert_eq!(keys, vec!["actor".to_string()]);
    // Delta equals the difference of two full reads.
    let full_then = engine.run(&Query::new(Select::Entities).at(90)).unwrap();
    let full_now = engine.run(&Query::new(Select::Entities)).unwrap();
    let differing: Vec<_> = full_now
        .rows
        .iter()
        .filter(|r| !full_then.rows.contains(r))
        .map(|r| r[0].as_str().unwrap().to_string())
        .collect();
    assert_eq!(differing, keys);

    // Event tables: fates at a past tick and jumps since a tick.
    let fates = engine.run(&Query::new(Select::Fates).at(81)).unwrap();
    assert_eq!(fates.rows.len(), 1, "{}", fates.to_json());
    assert_eq!(fates.rows[0][0], 80);
    assert_eq!(fates.rows[0][4], "rejected_by_guard");
    assert_eq!(fates.rows[0][5], "actor");
    assert_eq!(fates.rows[0][6]["guard"], "require_grounded");
    assert!(
        fates.rows[0][6]["margin"].as_i64().unwrap() < 0,
        "airborne at tick 80"
    );
    let all_fates = engine.run(&Query::new(Select::Fates)).unwrap();
    assert_eq!(all_fates.rows[0][4], "consumed_by_gameplay");
    let jumps = engine.run(&Query::new(Select::Jumps).since(40)).unwrap();
    assert_eq!(jumps.rows.len(), 1);
    assert_eq!(jumps.rows[0][1], "ledge_b");
    assert_eq!(jumps.rows[0][6], false);
    let vars = engine
        .run(&Query::new(Select::Vars).ids(&["actor"]))
        .unwrap();
    assert_eq!(
        vars.rows,
        vec![vec![json!("actor"), json!("score"), json!(0)]]
    );
    let ui = engine.run(&Query::new(Select::Ui)).unwrap();
    assert_eq!(ui.rows[0][1], "pause_modal");

    // INV-23: identical queries on one stamp return identical bytes.
    let a = engine
        .run(&Query::new(Select::Entities).at(70))
        .unwrap()
        .to_json();
    let b = engine
        .run(&Query::new(Select::Entities).at(70))
        .unwrap()
        .to_json();
    assert_eq!(a, b);
    assert!(a.starts_with("{\"cols\""));

    // Profiles are deterministic work units.
    let rows = profile_blame(engine.profile(), 0, 100, BlameBy::Entity, Some(&world), 3);
    assert_eq!(rows[0].key, "actor");
    let phases = profile_blame(engine.profile(), 0, 100, BlameBy::Phase, None, 5);
    assert_eq!(phases.len(), 5);
}

#[cfg(feature = "std")]
#[test]
fn parallel_swarm_determinism() {
    use std::sync::Arc;
    use strata_observe::{run_swarm_scenarios, verify_tape_parallel, SwarmJob, SwarmStart};

    let base = Arc::new(course(0.14, false));
    let mut jobs = Vec::new();
    for i in 0..8u64 {
        let mut scenario = ledge_scenario(240);
        scenario.seed = Some(100 + i);
        scenario.inputs[1].tick = 20 + i;
        if i % 2 == 0 {
            let mut doc = (*base).clone();
            doc.entities
                .get_mut("actor")
                .unwrap()
                .components
                .character
                .as_mut()
                .unwrap()
                .jump_speed = 6.0;
            jobs.push(SwarmJob::scene(Arc::new(doc), scenario));
        } else {
            jobs.push(SwarmJob::scene(base.clone(), scenario));
        }
    }
    // A job that starts from a shared snapshot.
    let snap = World::from_scene(&base).unwrap().snapshot();
    jobs.push(SwarmJob {
        start: SwarmStart::Snapshot(Box::new(snap)),
        scenario: ledge_scenario(60),
    });

    let serial: Vec<_> = jobs.iter().map(SwarmJob::run).collect();
    for workers in [1, 3, 8] {
        let parallel = run_swarm_scenarios(&jobs, workers);
        assert_eq!(parallel, serial, "workers={workers}");
    }
    let hashes: Vec<_> = serial.iter().map(|v| v.final_hash).collect();
    let passes: Vec<_> = serial.iter().map(|v| v.pass).collect();
    assert_eq!(
        passes,
        vec![true, false, true, false, true, false, true, false, false]
    );
    assert_eq!(hashes.len(), 9);
    assert_ne!(
        hashes[0], hashes[2],
        "different seeds and timings give different end states"
    );

    // Parallel tape verification equals serial verification (INV-12).
    let mut world = World::from_scene(&base).unwrap();
    let jump = world.action_id("jump").unwrap();
    let mut tape = strata_world::ReplayTape::start(&world, 32);
    for t in 0..200 {
        let i = run_toward_ledge(t, 30, jump);
        world.step(&i).unwrap();
        tape.record(&i, &world);
    }
    tape.finish(&world);
    let serial = tape.verify();
    assert!(serial.ok);
    for w in [1, 2, 4, 8] {
        assert_eq!(verify_tape_parallel(&tape, w), serial);
    }
    tape.frame_mut(100).unwrap().axes = [0.0, 0.0, 0.0];
    let serial = tape.verify();
    assert!(!serial.ok);
    for w in [1, 2, 4, 8] {
        assert_eq!(verify_tape_parallel(&tape, w), serial);
    }
}
