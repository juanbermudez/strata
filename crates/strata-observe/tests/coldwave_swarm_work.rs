#![cfg(feature = "std")]

use std::sync::Arc;

use serde_json::json;
use strata_observe::{
    critic::{play_with_hash_mode, play_world_with_hash_mode},
    profile::summarize_work,
    run_swarm_scenarios, verify_tape_parallel, GoalSpec, PlayScenario, ScriptedInput, SwarmJob,
    TickProfileRing,
};
use strata_world::{diff_worlds, ExternalEvent, HashMode, ReplayTape, SceneDoc, TickInputs, World};

fn scene() -> SceneDoc {
    serde_json::from_value(json!({
        "version": 1,
        "name": "work_fixture",
        "actions": ["interact"],
        "entities": {"counter": {"components": {"behavior": "counter_logic"}}},
        "behaviors": {
            "counter_logic": {
                "vars": {"value": 0},
                "rules": [{
                    "on": {"on_external_event": {"channel": "update"}},
                    "do": [{"set_var": {"var": "value", "from_payload": true}}]
                }]
            }
        }
    }))
    .unwrap()
}

fn update(value: i64) -> ExternalEvent {
    ExternalEvent {
        channel: "update".into(),
        target: Some("counter".into()),
        payload_i64: value,
        ..ExternalEvent::default()
    }
}

fn record(ticks: u64) -> ReplayTape {
    let mut world = World::from_scene(&scene()).unwrap();
    let mut tape = ReplayTape::start(&world, 60);
    for t in 0..ticks {
        let inputs = if t == 64 {
            TickInputs::new().event(update(0))
        } else {
            TickInputs::new()
        };
        let mode = if t % 2 == 0 {
            HashMode::EveryTick
        } else {
            HashMode::EndOnly
        };
        let report = world.step_with_hash_mode(&inputs, mode).unwrap();
        tape.record_step(&inputs, &world, &report);
    }
    tape.finish(&world);
    tape
}

#[test]
fn pull_queue_preserves_job_and_segment_order() {
    let doc = Arc::new(scene());
    let jobs: Vec<_> = [1, 120, 3, 64, 240, 2, 12, 70, 6]
        .into_iter()
        .map(|max_ticks| {
            SwarmJob::scene(
                doc.clone(),
                PlayScenario {
                    max_ticks,
                    ..PlayScenario::default()
                },
            )
        })
        .collect();
    let expected: Vec<_> = jobs.iter().map(SwarmJob::run).collect();
    let mut tape = record(487);
    *tape.frame_mut(123).unwrap() = TickInputs::new().press(0);
    *tape.frame_mut(305).unwrap() = TickInputs::new().press(0);
    let serial = tape.verify();
    assert_eq!(serial.first_mismatch.as_ref().unwrap().tick, 124);
    for workers in [1, 2, 4, 8] {
        assert_eq!(run_swarm_scenarios(&jobs, workers), expected);
        assert_eq!(verify_tape_parallel(&tape, workers), serial);
    }
}

#[test]
fn hash_modes_return_the_same_verdict() {
    let doc = scene();
    let scenario = PlayScenario {
        seed: Some(8),
        max_ticks: 20,
        inputs: vec![ScriptedInput {
            tick: 2,
            press: vec!["interact".into()],
            external: vec![update(9)],
            ..ScriptedInput::default()
        }],
        goals: vec![
            GoalSpec::VarAtLeast {
                entity: "counter".into(),
                var: "value".into(),
                value: 9,
            },
            GoalSpec::ActionConsumedByGameplay {
                action: "interact".into(),
                tick: None,
            },
        ],
    };
    let every_tick = play_with_hash_mode(&doc, &scenario, HashMode::EveryTick);
    assert_eq!(every_tick.final_tick, 20);
    assert_eq!(every_tick.goals[0].pass_tick, Some(2));
    assert_eq!(every_tick.fates.len(), 1);
    assert_eq!(
        play_with_hash_mode(&doc, &scenario, HashMode::EndOnly),
        every_tick
    );
    let mut world = World::from_scene(&doc).unwrap();
    world.step(&TickInputs::new()).unwrap();
    assert_eq!(
        play_world_with_hash_mode(world.clone(), &scenario, HashMode::EndOnly),
        play_world_with_hash_mode(world, &scenario, HashMode::EveryTick)
    );
}

#[test]
fn reconvergent_replay_reports_fields_at_the_first_bad_tick() {
    let reference = record(121);
    let mut tape = reference.clone();
    *tape.frame_mut(63).unwrap() = TickInputs::new().event(update(17));

    let standalone = tape.verify_segment(1).mismatch.unwrap();
    assert_eq!(standalone.tick, 64);
    assert_eq!(standalone.divergences.len(), 1);
    let witness = &standalone.divergences[0];
    assert_eq!(witness.field, "transient_hash");
    assert_eq!(witness.left, format!("{:016x}", standalone.actual));
    assert_eq!(witness.right, format!("{:016x}", standalone.expected));

    let expected = reference.seek(64).unwrap().snapshot();
    let mut actual = reference.seek(63).unwrap();
    actual.step(tape.frame(63).unwrap()).unwrap();
    let rows = diff_worlds(&actual, &expected);
    assert!(rows.iter().any(|d| d.key.as_deref() == Some("counter")));
    assert_eq!(
        actual.step(tape.frame(64).unwrap()).unwrap().state_hash,
        reference.hash_at(65).unwrap()
    );

    let exact = tape.verify_segment_against(1, &reference);
    assert_eq!(
        exact,
        tape.verify_segment_with_snapshots(1, |t| (t == 64).then(|| expected.clone()))
    );
    let first = exact.mismatch.unwrap();
    assert_eq!(first.tick, 64);
    assert_eq!(first.divergences, rows);
    assert_eq!(tape.verify_against(&reference).first_mismatch, Some(first));
}

#[test]
fn work_verification_detects_fuel_and_preserves_unknown_legacy_samples() {
    let mut extra_work = record(121);
    extra_work.frame_mut(64).unwrap().external.push(update(0));
    assert!(extra_work.verify().ok);
    let work_mismatch = extra_work
        .verify_with_work(true)
        .first_work_mismatch
        .unwrap();
    assert_eq!(work_mismatch.tick, 120);
    assert!(work_mismatch.actual > work_mismatch.expected);

    let mut world = World::from_scene(&scene()).unwrap();
    let mut tape = ReplayTape::start(&world, 2);
    let mut legacy = tape.clone();
    let mut ring = TickProfileRing::new(3);
    for t in 0..3 {
        let inputs = TickInputs::new().event(update(t));
        let report = world.step(&inputs).unwrap();
        tape.record_step_with_fuel(&inputs, &world, &report, if t == 2 { 71 } else { 0 });
        legacy.record(&inputs, &world);
        ring.push(report.profile);
    }
    tape.finish(&world);
    legacy.finish(&world);
    let first_two = summarize_work(&ring, 0, 1);
    let all = summarize_work(&ring, 0, 2);
    assert_eq!(all.ticks, 3);
    assert!(all.total_dirty_pages > 0);
    assert!(all.peak_tick_units > 0);
    let peak = ring
        .iter()
        .max_by_key(|p| {
            let units = p.phase_units.into_iter().map(u64::from).sum::<u64>();
            (units, core::cmp::Reverse(p.tick))
        })
        .unwrap();
    assert_eq!(all.peak_tick, peak.tick);
    assert_eq!(
        tape.work_at_keyframe(),
        &[
            Some(0),
            Some(first_two.total_phase_units),
            Some(all.total_phase_units + 71)
        ]
    );
    assert_eq!(tape.verify(), legacy.verify());
    assert!(tape.verify().ok);
    assert!(tape.verify_segment_with_work(0, true).ok);
    let checked = tape.verify_with_work(true);
    assert!(!checked.ok);
    assert_eq!(checked.work_ok, Some(false));
    assert!(checked.first_mismatch.is_none());
    let mismatch = checked.first_work_mismatch.unwrap();
    assert_eq!(mismatch.tick, 3);
    assert_eq!(mismatch.expected - mismatch.actual, 71);
    assert_eq!(legacy.work_at_keyframe(), &[Some(0), None, None]);
    assert_eq!(legacy.verify_with_work(true).work_ok, None);
}
