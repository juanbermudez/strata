//! Named proofs for `strata-mind`: budgeted perception, validation,
//! deadline fallback and the zero-model golden replay.

use serde_json::json;
use strata_mind::*;
use strata_world::{SceneDoc, TickInputs, VarsComponent, World};

fn scene() -> SceneDoc {
    let doc = json!({
        "version": 1,
        "name": "mind_course",
        "seed": 11,
        "actions": ["use"],
        "behaviors": {
            "guide_mind": {
                "vars": { "goal": 0, "interactions": 0, "idle": 0 },
                "rules": [
                    { "id": "patrol", "on": { "on_external_event": { "channel": "patrol_point" } },
                      "do": [ { "set_var": { "var": "goal", "from_payload": true } } ] },
                    { "id": "interact", "on": { "on_external_event": { "channel": "interact_station" } },
                      "do": [ { "add_var": { "var": "interactions", "from_payload": true } } ] },
                    { "id": "idle", "on": { "on_external_event": { "channel": "idle" } },
                      "do": [ { "add_var": { "var": "idle", "delta": 1 } } ] }
                ]
            },
            "director_mind": {
                "vars": { "tension": 0, "clock": 0 },
                "rules": [
                    { "id": "clock", "on": { "on_tick": {} },
                      "do": [ { "add_var": { "var": "clock", "delta": 1 } } ] },
                    { "id": "raise", "on": { "on_external_event": { "channel": "raise_tension" } },
                      "do": [ { "add_var": { "var": "tension", "from_payload": true } } ] },
                    { "id": "calm", "on": { "on_external_event": { "channel": "calm" } },
                      "do": [ { "set_var": { "var": "tension", "value": 0 } } ] }
                ]
            }
        },
        "entities": {
            "npc_guide": {
                "tags": ["companion"],
                "components": { "transform": { "pos": [0.0, 0.0, 0.0] }, "behavior": "guide_mind" }
            },
            "director_agent": {
                "components": { "transform": { "pos": [0.0, 10.0, 0.0] }, "behavior": "director_mind" }
            },
            "interact_station": {
                "tags": ["station"],
                "components": { "transform": { "pos": [2.0, 0.0, 0.0] } }
            },
            "patrol_point_a": {
                "tags": ["patrol"],
                "components": { "transform": { "pos": [0.0, 0.0, 3.0] } }
            },
            "patrol_point_b": {
                "tags": ["patrol"],
                "components": { "transform": { "pos": [-3.0, 0.0, 0.0] } }
            },
            "patrol_point_c": {
                "tags": ["patrol"],
                "components": { "transform": { "pos": [0.0, 0.0, -4.0] } }
            },
            "far_marker": {
                "tags": ["patrol"],
                "components": { "transform": { "pos": [90.0, 0.0, 0.0] } }
            }
        }
    });
    serde_json::from_value(doc).expect("scene decodes")
}

fn guide_spec() -> MindAgentSpec {
    MindAgentSpec {
        agent_id: "npc_guide".into(),
        entity_name: "npc_guide".into(),
        model_tier: "local_small".into(),
        perception_radius_m: 12.0,
        max_context_bytes: 4096,
        cooldown_ticks: 6,
        deadline_ticks: 4,
        allowed_actions: vec![
            "patrol_point".into(),
            "interact_station".into(),
            "idle".into(),
        ],
    }
}

fn director_spec() -> MindAgentSpec {
    MindAgentSpec {
        agent_id: "director_agent".into(),
        entity_name: "director_agent".into(),
        model_tier: "hosted_large".into(),
        perception_radius_m: 30.0,
        max_context_bytes: 2048,
        cooldown_ticks: 10,
        deadline_ticks: 3,
        allowed_actions: vec!["raise_tension".into(), "calm".into()],
    }
}

fn guide_fallback() -> UtilityFallbackPolicy {
    UtilityFallbackPolicy {
        rules: vec![
            UtilityRule {
                action: "idle".into(),
                target_tag: None,
                value_i64: 0,
                utterance: "Waiting here.".into(),
                factors: vec![ScoreFactor::Constant { score: 10 }],
            },
            UtilityRule {
                action: "interact_station".into(),
                target_tag: Some("station".into()),
                value_i64: 1,
                utterance: "Using the station.".into(),
                factors: vec![
                    ScoreFactor::Constant { score: 100 },
                    ScoreFactor::NearestTagDistance {
                        tag: "station".into(),
                        weight_milli: -10,
                        missing: 0,
                    },
                    // Prefer patrol once the station has been used a lot.
                    ScoreFactor::SelfVar {
                        var: "interactions".into(),
                        weight_milli: -20_000,
                    },
                ],
            },
            UtilityRule {
                action: "patrol_point".into(),
                target_tag: Some("patrol".into()),
                value_i64: 7,
                utterance: String::new(),
                factors: vec![ScoreFactor::Constant { score: 50 }],
            },
        ],
    }
}

fn director_fallback() -> UtilityFallbackPolicy {
    UtilityFallbackPolicy {
        rules: vec![
            UtilityRule {
                action: "raise_tension".into(),
                target_tag: None,
                value_i64: 2,
                utterance: String::new(),
                factors: vec![ScoreFactor::Constant { score: 5 }],
            },
            UtilityRule {
                action: "calm".into(),
                target_tag: None,
                value_i64: 0,
                utterance: String::new(),
                factors: vec![ScoreFactor::VarAtLeast {
                    var: "tension".into(),
                    threshold: 6,
                    bonus: 50,
                }],
            },
        ],
    }
}

fn var(world: &World, key: &str, name: &str) -> i64 {
    let e = world.entity_by_key(key).unwrap();
    world.get::<VarsComponent>(e).unwrap().vars[name]
}

#[test]
fn perception_respects_budget_and_hash_is_stable() {
    let full = extract_perception(&World::from_scene(&scene()).unwrap(), &guide_spec());
    assert!(!full.truncated());
    assert!(full.knows("npc_guide") && full.knows("interact_station"));
    assert!(!full.knows("far_marker"), "outside the radius");
    let order: Vec<&str> = full.nearby.iter().map(|e| e.key.as_str()).collect();
    assert_eq!(
        order,
        [
            "interact_station",
            "patrol_point_a",
            "patrol_point_b",
            "patrol_point_c",
            "director_agent"
        ]
    );
    assert_eq!(full.nearby[0].distance_mm, 2000);

    for budget in [0, 40, 120, 200, 333, full.context.len() - 1] {
        let spec = MindAgentSpec {
            max_context_bytes: budget,
            ..guide_spec()
        };
        let a = extract_perception(&World::from_scene(&scene()).unwrap(), &spec);
        let b = extract_perception(&World::from_scene(&scene()).unwrap(), &spec);
        assert!(
            a.context.len() <= budget,
            "budget {budget}: {}",
            a.context.len()
        );
        assert!(a.truncated(), "budget {budget} must cut something");
        assert!(
            a.context.is_empty() || a.context.ends_with('\n'),
            "whole lines only"
        );
        assert_eq!(a.context_hash, b.context_hash);
        assert_eq!(a, b);
        // Truncation keeps the nearest entities.
        assert_eq!(a.nearby[..], full.nearby[..a.nearby.len()]);
    }

    let events = [
        PerceivedEvent {
            tick: 1,
            channel: "calm".into(),
            source: None,
            payload: 0,
        },
        PerceivedEvent {
            tick: 2,
            channel: "raise_tension".into(),
            source: None,
            payload: 3,
        },
    ];
    let with_events = extract_perception_with_events(
        &World::from_scene(&scene()).unwrap(),
        &guide_spec(),
        &events,
    );
    assert_eq!(with_events.events[0].tick, 2, "newest first");
    assert_ne!(with_events.context_hash, full.context_hash);
}

#[test]
fn hallucinated_action_is_rejected() {
    let spec = guide_spec();
    let packet = extract_perception(&World::from_scene(&scene()).unwrap(), &spec);
    let bad = decode_proposal(
        r#"{"request_id":9,"action":"open_portal","target":"interact_station","value_i64":1,"utterance":"hi"}"#,
    )
    .unwrap();
    assert_eq!(
        validate_proposal(&bad, &spec),
        Err(MindRejectReason::DisallowedAction)
    );

    let ghost = AiDecisionProposal {
        request_id: 9,
        action: "interact_station".into(),
        target: Some("missing_entity".into()),
        ..Default::default()
    };
    assert!(
        validate_proposal(&ghost, &spec).is_ok(),
        "structurally fine"
    );
    assert_eq!(
        validate_proposal_with(&ghost, &spec, Some(&packet), &DecisionLimits::default()),
        Err(MindRejectReason::UnknownTarget)
    );
    let injected = AiDecisionProposal {
        target: Some("a b\n".into()),
        ..ghost.clone()
    };
    assert_eq!(
        validate_proposal(&injected, &spec),
        Err(MindRejectReason::InvalidTarget)
    );
    assert_eq!(
        decode_proposal(r#"{"request_id":1,"action":"idle","sudo":true}"#),
        Err(MindRejectReason::MalformedJson)
    );

    let loud = AiDecisionProposal {
        request_id: 3,
        action: "patrol_point".into(),
        target: Some("patrol_point_a".into()),
        value_i64: i64::MAX,
        utterance: "x\u{7}".repeat(500),
    };
    let ok =
        validate_proposal_with(&loud, &spec, Some(&packet), &DecisionLimits::default()).unwrap();
    assert!(ok.clamped);
    assert_eq!(ok.value_i64, DecisionLimits::default().value_max);
    assert_eq!(
        ok.utterance.len(),
        DecisionLimits::default().max_utterance_bytes
    );
    assert!(!ok.utterance.contains('\u{7}'));
}

#[test]
fn deadline_timeout_falls_back_on_exact_due_tick() {
    let mut world = World::from_scene(&scene()).unwrap();
    let mut coord = MindCoordinator::new(ReplayMode::Live);
    let spec = MindAgentSpec {
        deadline_ticks: 5,
        cooldown_ticks: 1000,
        ..guide_spec()
    };
    coord.add_agent(spec, guide_fallback()).unwrap();
    let mut provider = ScriptedProvider::new(0, |_| None);
    for t in 0..12u64 {
        let mut inputs = TickInputs::new();
        let n = coord.prepare_tick(&world, Some(&mut provider), &mut inputs);
        if t == 0 {
            assert_eq!(coord.pending_requests().collect::<Vec<_>>(), [(1, 0, 5)]);
        }
        assert_eq!(n, usize::from(t == 5), "tick {t}");
        if t == 5 {
            let event = &inputs.external[0];
            assert_eq!(event.channel, "interact_station");
            assert_eq!(event.target.as_deref(), Some("npc_guide"));
            let label = decode_label(event).unwrap();
            assert_eq!(label.src, Some(DecisionSource::Fallback));
            assert_eq!(label.target.as_deref(), Some("interact_station"));
        }
        world.step(&inputs).unwrap();
    }
    assert_eq!(var(&world, "npc_guide", "interactions"), 1);
    assert_eq!(coord.stats().fallback_timeouts, 1);
    assert_eq!(coord.log()[0].fallback, Some(FallbackCause::Timeout));

    // An offline model answers through the fallback on the issue tick.
    let mut offline = MindCoordinator::new(ReplayMode::Live);
    offline
        .add_agent(director_spec(), director_fallback())
        .unwrap();
    let mut inputs = TickInputs::new();
    assert_eq!(offline.prepare_tick(&world, None, &mut inputs), 1);
    assert_eq!(inputs.external[0].channel, "raise_tension");
    assert_eq!(offline.stats().fallback_offline, 1);
}

/// Model script: the guide alternates valid choices with one hallucination;
/// the director answers only every other request and late otherwise.
fn mock_model(request: &ModelInferenceRequest) -> Option<String> {
    let id = request.request_id;
    let body = match request.agent_id.as_str() {
        "npc_guide" => match id % 4 {
            0 => json!({"request_id": id, "action": "open_portal", "utterance": "?"}),
            1 => json!({"request_id": id, "action": "interact_station",
                        "target": "interact_station", "value_i64": 2,
                        "utterance": "Let me check this."}),
            2 => json!({"request_id": id, "action": "patrol_point",
                        "target": "patrol_point_b", "value_i64": 2}),
            _ => json!({"request_id": id, "action": "patrol_point",
                        "target": "patrol_point_c", "value_i64": 3}),
        },
        _ if id % 2 == 0 => return None,
        _ => json!({"request_id": id, "action": "raise_tension", "value_i64": 4}),
    };
    Some(body.to_string())
}

#[test]
fn golden_replay_without_model_matches_every_tick() {
    const TICKS: u64 = 120;
    let doc = scene();

    // Live session: perception -> mocked model -> validated events.
    let mut world = World::from_scene(&doc).unwrap();
    let mut coord = MindCoordinator::new(ReplayMode::Live);
    coord.add_agent(guide_spec(), guide_fallback()).unwrap();
    coord
        .add_agent(director_spec(), director_fallback())
        .unwrap();
    let mut provider = ScriptedProvider::new(2, mock_model);
    let mut tape: Vec<TickInputs> = Vec::new();
    let mut live_hashes = Vec::new();
    for _ in 0..TICKS {
        let mut inputs = TickInputs::new();
        coord.prepare_tick(&world, Some(&mut provider), &mut inputs);
        let report = world.step(&inputs).unwrap();
        assert_eq!(report.state_hash, world.state_hash());
        live_hashes.push((world.tick(), world.state_hash()));
        tape.push(inputs);
    }
    let stats = coord.stats();
    assert!(stats.model_decisions >= 5, "{stats:?}");
    assert!(stats.fallback_rejects >= 1, "{stats:?}");
    assert!(stats.fallback_timeouts >= 1, "{stats:?}");
    assert_eq!(stats.model_calls, provider.calls());
    assert!(var(&world, "npc_guide", "interactions") > 0);
    assert!(var(&world, "npc_guide", "goal") > 0);
    assert_eq!(var(&world, "director_agent", "clock"), TICKS as i64);
    let committed = tape.iter().map(|i| i.external.len()).sum::<usize>();
    assert_eq!(committed as u64, coord.log().len() as u64);

    // Replay: same tape, provider attached but never called.
    let mut replay = World::from_scene(&doc).unwrap();
    let mut recorded = MindCoordinator::new(ReplayMode::RecordedOnly);
    recorded.add_agent(guide_spec(), guide_fallback()).unwrap();
    recorded
        .add_agent(director_spec(), director_fallback())
        .unwrap();
    let mut untouched = ScriptedProvider::new(0, |_| panic!("replay must not call a model"));
    for (i, frame) in tape.iter().enumerate() {
        let mut inputs = frame.clone();
        assert_eq!(
            recorded.prepare_tick(&replay, Some(&mut untouched), &mut inputs),
            0
        );
        assert_eq!(inputs.external, frame.external, "replay adds no events");
        replay.step(&inputs).unwrap();
        assert_eq!(
            (replay.tick(), replay.state_hash()),
            live_hashes[i],
            "diverged at tick {}",
            i + 1
        );
    }
    assert_eq!(live_hashes.last().unwrap().0, TICKS);
    assert_eq!(untouched.calls(), 0);
    assert_eq!(recorded.stats().model_calls, 0);
    assert_eq!(recorded.stats().replayed_events, committed as u64);
    let utterances = |c: &MindCoordinator| {
        c.log()
            .iter()
            .map(|r| {
                (
                    r.tick,
                    r.decision.action.clone(),
                    r.decision.utterance.clone(),
                )
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(utterances(&recorded), utterances(&coord));

    // A diverging live model changes the outcome, so the proof is not vacuous.
    let mut other = World::from_scene(&doc).unwrap();
    let mut coord2 = MindCoordinator::new(ReplayMode::Live);
    coord2.add_agent(guide_spec(), guide_fallback()).unwrap();
    coord2
        .add_agent(director_spec(), director_fallback())
        .unwrap();
    for _ in 0..TICKS {
        let mut inputs = TickInputs::new();
        coord2.prepare_tick(&other, None, &mut inputs);
        other.step(&inputs).unwrap();
    }
    assert_ne!(other.state_hash(), world.state_hash());
}

#[cfg(feature = "std")]
#[test]
fn threaded_provider_answers_at_tick_boundaries() {
    let (mut provider, worker) = ChannelProvider::pair();
    let handle = std::thread::spawn(move || worker.serve(mock_model));
    let mut world = World::from_scene(&scene()).unwrap();
    let mut coord = MindCoordinator::new(ReplayMode::Live);
    let spec = MindAgentSpec {
        deadline_ticks: 1000,
        ..director_spec()
    };
    coord.add_agent(spec, director_fallback()).unwrap();
    let mut inputs = TickInputs::new();
    coord.prepare_tick(&world, Some(&mut provider), &mut inputs);
    world.step(&inputs).unwrap();
    // Wait for the worker without stepping: nothing commits mid-tick.
    let start = std::time::Instant::now();
    loop {
        let mut inputs = TickInputs::new();
        if coord.prepare_tick(&world, Some(&mut provider), &mut inputs) == 1 {
            assert_eq!(inputs.external[0].channel, "raise_tension");
            assert_eq!(inputs.external[0].payload_i64, 4);
            break;
        }
        assert!(start.elapsed().as_secs() < 5, "worker never answered");
        std::thread::yield_now();
    }
    assert_eq!(coord.stats().model_decisions, 1);
    drop(provider);
    handle.join().unwrap();
}
