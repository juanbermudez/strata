use serde_json::json;
use strata_mind::*;
use strata_world::{
    input::{MAX_COMPACT_PAYLOAD_LEN as WORLD_MAX_LEN, MIN_COMPACT_PAYLOAD_LEN as WORLD_MIN_LEN},
    ExternalEvent, SceneDoc, TickInputs, VarsComponent, World,
};

fn test_scene() -> SceneDoc {
    let doc = json!({
        "version": 1,
        "name": "legality_course",
        "seed": 7,
        "actions": [],
        "behaviors": {
            "agent_logic": {
                "vars": { "steps": 0, "score": 0 },
                "rules": [
                    {
                        "id": "advance",
                        "on": { "on_external_event": { "channel": "advance" } },
                        "do": [ { "add_var": { "var": "steps", "from_payload": true } } ]
                    },
                    {
                        "id": "score_op",
                        "on": { "on_external_event": { "channel": "score_op" } },
                        "do": [ { "add_var": { "var": "score", "from_payload": true } } ]
                    },
                    {
                        "id": "hold",
                        "on": { "on_external_event": { "channel": "hold" } },
                        "do": [ { "add_var": { "var": "steps", "delta": 0 } } ]
                    }
                ]
            }
        },
        "entities": {
            "actor_a": {
                "tags": ["unit"],
                "components": { "transform": { "pos": [0.0, 0.0, 0.0] }, "behavior": "agent_logic" }
            },
            "node_1": {
                "tags": ["node"],
                "components": { "transform": { "pos": [2.0, 0.0, 0.0] } }
            }
        }
    });
    serde_json::from_value(doc).expect("scene decodes")
}

fn agent_spec(cooldown_ticks: u32, deadline_ticks: u32) -> MindAgentSpec {
    MindAgentSpec {
        agent_id: "actor_a".into(),
        entity_name: "actor_a".into(),
        model_tier: "local".into(),
        perception_radius_m: 15.0,
        max_context_bytes: 2048,
        cooldown_ticks,
        deadline_ticks,
        allowed_actions: vec!["advance".into(), "score_op".into(), "hold".into()],
    }
}

fn fallback_action(action: &str, value_i64: i64) -> UtilityFallbackPolicy {
    UtilityFallbackPolicy {
        rules: vec![UtilityRule {
            action: action.into(),
            target_tag: None,
            value_i64,
            utterance: String::new(),
            factors: vec![ScoreFactor::Constant { score: 10 }],
        }],
    }
}

fn var(world: &World, key: &str, name: &str) -> i64 {
    let e = world.entity_by_key(key).unwrap();
    world.get::<VarsComponent>(e).unwrap().vars[name]
}

struct StrictRuleGate;

impl MindLegalityGate for StrictRuleGate {
    fn check(
        &self,
        world: &World,
        _agent_id: &str,
        decision: &ValidatedDecision,
    ) -> Result<CompactCommandPayload, LegalityReject> {
        if decision.action == "score_op" && decision.value_i64 < 0 {
            return Err(LegalityReject::new(401, "negative score delta forbidden"));
        }
        if decision.action == "hold" {
            return Err(LegalityReject::new(402, "hold disallowed by rule gate"));
        }
        if decision.action == "score_op" {
            let mut buf = [0u8; 16];
            buf[..8].copy_from_slice(&world.tick().to_le_bytes());
            buf[8..16].copy_from_slice(&decision.value_i64.to_le_bytes());
            Ok(CompactCommandPayload::from_slice(&buf).expect("16-byte payload"))
        } else {
            let mut buf = [0u8; 8];
            buf[..4].copy_from_slice(&(world.tick() as u32).to_le_bytes());
            buf[4..8].copy_from_slice(&(decision.value_i64 as i32).to_le_bytes());
            Ok(CompactCommandPayload::from_slice(&buf).expect("8-byte payload"))
        }
    }
}

struct PanicGate;

impl MindLegalityGate for PanicGate {
    fn check(
        &self,
        _world: &World,
        _agent_id: &str,
        _decision: &ValidatedDecision,
    ) -> Result<CompactCommandPayload, LegalityReject> {
        panic!("gate must not be called in RecordedOnly replay");
    }
}

#[test]
fn payload_length_boundaries_and_serde_compat() {
    assert_eq!(MIN_COMPACT_PAYLOAD_LEN, 8);
    assert_eq!(MAX_COMPACT_PAYLOAD_LEN, 16);
    assert_eq!(WORLD_MIN_LEN, 8);
    assert_eq!(WORLD_MAX_LEN, 16);

    assert!(CompactCommandPayload::from_slice(&[0u8; 0]).is_none());
    assert!(CompactCommandPayload::from_slice(&[0u8; 7]).is_none());
    assert!(CompactCommandPayload::from_slice(&[0u8; 17]).is_none());

    let p8 = CompactCommandPayload::from_slice(&[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
    assert_eq!(p8.len(), 8);
    assert!(!p8.is_empty());
    assert_eq!(p8.as_slice(), &[1, 2, 3, 4, 5, 6, 7, 8]);

    let p16 = CompactCommandPayload::from_slice(&[9u8; 16]).unwrap();
    assert_eq!(p16.len(), 16);
    assert_eq!(p16.as_slice(), &[9u8; 16]);

    let base = ExternalEvent {
        channel: "advance".into(),
        target: Some("actor_a".into()),
        payload_i64: 5,
        label: String::new(),
        payload_bytes: Vec::new(),
    };
    assert_eq!(base.compact_payload(), None);
    assert!(base.clone().with_compact_payload(&[0u8; 7]).is_none());
    assert!(base.clone().with_compact_payload(&[0u8; 17]).is_none());

    let ev8 = base.clone().with_compact_payload(p8.as_slice()).unwrap();
    assert_eq!(ev8.compact_payload(), Some(p8.as_slice()));
    let ev16 = base.clone().with_compact_payload(p16.as_slice()).unwrap();
    assert_eq!(ev16.compact_payload(), Some(p16.as_slice()));

    let legacy_json = serde_json::to_string(&base).unwrap();
    assert!(!legacy_json.contains("payload_bytes"));
    let decoded_legacy: ExternalEvent = serde_json::from_str(&legacy_json).unwrap();
    assert_eq!(decoded_legacy, base);

    let wire = serde_json::to_string(&ev16).unwrap();
    let decoded_ev16: ExternalEvent = serde_json::from_str(&wire).unwrap();
    assert_eq!(decoded_ev16, ev16);
    assert_eq!(decoded_ev16.compact_payload(), Some(p16.as_slice()));
}

#[test]
fn legal_decisions_stamp_exact_compact_payload_on_commit_tick() {
    let mut world = World::from_scene(&test_scene()).unwrap();
    let mut coord = MindCoordinator::new(ReplayMode::Live);
    coord
        .add_agent(agent_spec(3, 2), fallback_action("advance", 1))
        .unwrap();

    let mut provider = ScriptedProvider::new(1, |req| {
        let body = if req.request_id == 1 {
            json!({"request_id": req.request_id, "action": "advance", "value_i64": 3})
        } else {
            json!({"request_id": req.request_id, "action": "score_op", "value_i64": 42})
        };
        Some(body.to_string())
    });

    let mut stamped: Vec<(u64, String, Vec<u8>)> = Vec::new();
    for _ in 0..8 {
        let tick = world.tick();
        let mut inputs = TickInputs::new();
        coord.prepare_tick_with_legality(&world, Some(&mut provider), &StrictRuleGate, &mut inputs);
        for ev in &inputs.external {
            let compact = ev
                .compact_payload()
                .expect("committed mind event must carry 8..=16 B payload");
            stamped.push((tick, ev.channel.clone(), compact.to_vec()));
        }
        world.step(&inputs).unwrap();
    }

    assert_eq!(coord.stats().legality_rejections, 0);
    assert!(coord.legality_rejections().is_empty());
    assert_eq!(stamped.len(), 2);

    assert_eq!(stamped[0].0, 1);
    assert_eq!(stamped[0].1, "advance");
    let mut expected_8 = [0u8; 8];
    expected_8[..4].copy_from_slice(&1u32.to_le_bytes());
    expected_8[4..8].copy_from_slice(&3i32.to_le_bytes());
    assert_eq!(stamped[0].2, expected_8);

    assert_eq!(stamped[1].0, 5);
    assert_eq!(stamped[1].1, "score_op");
    let mut expected_16 = [0u8; 16];
    expected_16[..8].copy_from_slice(&5u64.to_le_bytes());
    expected_16[8..16].copy_from_slice(&42i64.to_le_bytes());
    assert_eq!(stamped[1].2, expected_16);

    assert_eq!(var(&world, "actor_a", "steps"), 3);
    assert_eq!(var(&world, "actor_a", "score"), 42);
}

#[test]
fn illegal_decisions_are_rejected_without_emitting_and_cooldown_resumes() {
    let mut world = World::from_scene(&test_scene()).unwrap();
    let mut coord = MindCoordinator::new(ReplayMode::Live);
    coord
        .add_agent(agent_spec(2, 2), fallback_action("hold", 0))
        .unwrap();

    let mut provider = ScriptedProvider::new(1, |req| match req.request_id {
        1 => Some(json!({"request_id": 1, "action": "score_op", "value_i64": -9}).to_string()),
        2 => None,
        _ => Some(
            json!({"request_id": req.request_id, "action": "advance", "value_i64": 7}).to_string(),
        ),
    });

    let mut emitted_ticks = Vec::new();
    for _ in 0..10 {
        let tick = world.tick();
        let mut inputs = TickInputs::new();
        let count = coord.prepare_tick_with_legality(
            &world,
            Some(&mut provider),
            &StrictRuleGate,
            &mut inputs,
        );
        assert_eq!(count, inputs.external.len());
        if count > 0 {
            emitted_ticks.push(tick);
            for ev in &inputs.external {
                assert_ne!(ev.channel, "hold");
                assert!(ev.payload_i64 >= 0);
            }
        }
        world.step(&inputs).unwrap();
    }

    assert_eq!(coord.stats().legality_rejections, 2);
    assert_eq!(coord.legality_rejections().len(), 2);

    assert_eq!(
        coord.legality_rejections()[0],
        LegalityRejectionRecord {
            tick: 1,
            agent_id: "actor_a".into(),
            action: "score_op".into(),
            code: 401,
            reason: "negative score delta forbidden".into(),
        }
    );
    assert_eq!(
        coord.legality_rejections()[1],
        LegalityRejectionRecord {
            tick: 5,
            agent_id: "actor_a".into(),
            action: "hold".into(),
            code: 402,
            reason: "hold disallowed by rule gate".into(),
        }
    );

    assert_eq!(emitted_ticks, vec![8]);
    assert_eq!(var(&world, "actor_a", "score"), 0);
    assert_eq!(var(&world, "actor_a", "steps"), 7);
    assert_eq!(coord.stats().model_decisions, 1);
}

#[test]
fn recorded_only_replay_reproduces_payloads_with_zero_provider_and_gate_calls() {
    const TICKS: u64 = 24;
    let doc = test_scene();

    let mut live_world = World::from_scene(&doc).unwrap();
    let mut live_coord = MindCoordinator::new(ReplayMode::Live);
    live_coord
        .add_agent(agent_spec(3, 2), fallback_action("advance", 2))
        .unwrap();

    let mut provider = ScriptedProvider::new(1, |req| match req.request_id % 3 {
        1 => Some(
            json!({"request_id": req.request_id, "action": "score_op", "value_i64": 5}).to_string(),
        ),
        2 => Some(
            json!({"request_id": req.request_id, "action": "score_op", "value_i64": -1})
                .to_string(),
        ),
        _ => None,
    });

    let mut tape: Vec<TickInputs> = Vec::new();
    let mut live_hashes = Vec::new();
    for _ in 0..TICKS {
        let mut inputs = TickInputs::new();
        live_coord.prepare_tick_with_legality(
            &live_world,
            Some(&mut provider),
            &StrictRuleGate,
            &mut inputs,
        );
        live_world.step(&inputs).unwrap();
        live_hashes.push(live_world.state_hash());
        tape.push(inputs);
    }

    assert!(live_coord.stats().legality_rejections >= 1);
    assert!(live_coord.committed_events().len() >= 2);
    for (_, ev) in live_coord.committed_events() {
        assert!(ev.compact_payload().is_some());
    }

    let mut replay_world = World::from_scene(&doc).unwrap();
    let mut replay_coord = MindCoordinator::new(ReplayMode::RecordedOnly);
    replay_coord
        .add_agent(agent_spec(3, 2), fallback_action("advance", 2))
        .unwrap();
    let mut panic_provider = ScriptedProvider::new(0, |_| panic!("provider called in replay"));

    for (idx, frame) in tape.iter().enumerate() {
        let mut inputs = frame.clone();
        let added = replay_coord.prepare_tick_with_legality(
            &replay_world,
            Some(&mut panic_provider),
            &PanicGate,
            &mut inputs,
        );
        assert_eq!(added, 0);
        assert_eq!(inputs.external, frame.external);
        replay_world.step(&inputs).unwrap();
        assert_eq!(replay_world.state_hash(), live_hashes[idx]);
    }

    assert_eq!(panic_provider.calls(), 0);
    assert_eq!(replay_coord.stats().model_calls, 0);
    assert_eq!(replay_coord.stats().legality_rejections, 0);
    assert!(replay_coord.legality_rejections().is_empty());
    assert_eq!(
        replay_coord.committed_events(),
        live_coord.committed_events()
    );
}
