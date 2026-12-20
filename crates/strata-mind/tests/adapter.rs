//! Integration proofs for `strata_mind::adapter`.

use serde_json::json;
use strata_mind::*;
use strata_world::{SceneDoc, TickInputs, VarsComponent, World};

fn sample_scene() -> SceneDoc {
    let doc = json!({
        "version": 1,
        "name": "adapter_course",
        "seed": 42,
        "actions": ["use"],
        "behaviors": {
            "guide_behavior": {
                "vars": { "energy": 0, "steps": 0, "mode_changes": 0 },
                "rules": [
                    { "id": "on_wait", "on": { "on_external_event": { "channel": "wait" } },
                      "do": [ { "add_var": { "var": "steps", "delta": 1 } } ] },
                    { "id": "on_charge", "on": { "on_external_event": { "channel": "charge" } },
                      "do": [ { "add_var": { "var": "energy", "from_payload": true } } ] },
                    { "id": "on_move", "on": { "on_external_event": { "channel": "move_to" } },
                      "do": [
                          { "add_var": { "var": "steps", "from_payload": true } },
                          { "add_var": { "var": "mode_changes", "delta": 1 } }
                      ] },
                    { "id": "on_scan", "on": { "on_external_event": { "channel": "scan" } },
                      "do": [ { "add_var": { "var": "energy", "from_payload": true } } ] }
                ]
            }
        },
        "entities": {
            "agent_alpha": {
                "tags": ["actor"],
                "components": { "transform": { "pos": [0.0, 0.0, 0.0] }, "behavior": "guide_behavior" }
            },
            "node_a": {
                "tags": ["charger"],
                "components": { "transform": { "pos": [2.0, 0.0, 0.0] } }
            },
            "node_b": {
                "tags": ["marker"],
                "components": { "transform": { "pos": [0.0, 0.0, 3.0] } }
            },
            "node_c": {
                "tags": ["marker"],
                "components": { "transform": { "pos": [0.0, 0.0, 5.0] } }
            }
        }
    });
    serde_json::from_value(doc).expect("scene decodes")
}

fn alpha_spec() -> MindAgentSpec {
    MindAgentSpec {
        agent_id: "agent_alpha".into(),
        entity_name: "agent_alpha".into(),
        model_tier: "local_small".into(),
        perception_radius_m: 15.0,
        max_context_bytes: 4096,
        cooldown_ticks: 1,
        deadline_ticks: 2,
        allowed_actions: vec![
            "wait".into(),
            "charge".into(),
            "move_to".into(),
            "scan".into(),
        ],
    }
}

fn alpha_fallback() -> UtilityFallbackPolicy {
    UtilityFallbackPolicy {
        rules: vec![
            UtilityRule {
                action: "wait".into(),
                target_tag: None,
                value_i64: 1,
                utterance: "Holding.".into(),
                factors: vec![ScoreFactor::Constant { score: 10 }],
            },
            UtilityRule {
                action: "charge".into(),
                target_tag: Some("charger".into()),
                value_i64: 5,
                utterance: "Charging.".into(),
                factors: vec![ScoreFactor::Constant { score: 100 }],
            },
            UtilityRule {
                action: "move_to".into(),
                target_tag: Some("marker".into()),
                value_i64: 3,
                utterance: "Advancing.".into(),
                factors: vec![ScoreFactor::Constant { score: 50 }],
            },
        ],
    }
}

fn entry(
    bucket_key: &str,
    var_range: Option<(&str, i64, i64)>,
    action: &str,
    target_tag: Option<&str>,
    value_i64: i64,
    score_delta_milli: i64,
    utterance: &str,
) -> AdapterRuleEntry {
    let (var_name, min_value, max_value) = match var_range {
        Some((name, min_v, max_v)) => (Some(name.into()), min_v, max_v),
        None => (None, 0, 10),
    };
    AdapterRuleEntry {
        bucket_key: bucket_key.into(),
        var_name,
        min_value,
        max_value,
        action: action.into(),
        target_tag: target_tag.map(Into::into),
        value_i64,
        score_delta_milli,
        utterance: utterance.into(),
    }
}

fn make_table(entries: Vec<AdapterRuleEntry>) -> CalibrationAdapterTable {
    CalibrationAdapterTable {
        schema_version: ADAPTER_SCHEMA_VERSION,
        adapter_id: "calib-v1".into(),
        source_tape_digest: "0000000000000000".into(),
        entries,
        sha256: String::new(),
    }
    .seal()
}

fn read_var(world: &World, key: &str, name: &str) -> i64 {
    let e = world.entity_by_key(key).expect("entity exists");
    world.get::<VarsComponent>(e).expect("vars exist").vars[name]
}

#[test]
fn sha256_matches_nist_fips_180_4_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let multi_block = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
    assert_eq!(
        sha256_hex(multi_block),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
    let raw = sha256_bytes(b"abc");
    assert_eq!(raw[0], 0xba);
    assert_eq!(raw[31], 0xad);
}

#[test]
fn canonical_digest_is_permutation_invariant_and_sensitive_to_every_field() {
    let e1 = entry("*", None, "move_to", Some("marker"), 1, 20, "a");
    let e2 = entry("*", None, "move_to", Some("charger"), 1, 20, "a");
    let e3 = entry("*", None, "move_to", Some("marker"), 2, 20, "a");
    let e4 = entry("*", None, "move_to", Some("marker"), 1, 25, "a");
    let e5 = entry("*", None, "move_to", Some("marker"), 1, 20, "b");

    let forward = make_table(vec![
        e1.clone(),
        e2.clone(),
        e3.clone(),
        e4.clone(),
        e5.clone(),
    ]);
    let reversed = make_table(vec![e5, e4, e3, e2, e1]);
    assert_eq!(forward.sha256, reversed.sha256);
    assert_eq!(forward.canonical_bytes(), reversed.canonical_bytes());

    let parsed = CalibrationAdapterTable::from_json(&forward.to_json()).expect("valid json");
    assert_eq!(parsed.sha256, forward.sha256);
    assert!(parsed.verify_digest().is_ok());

    let mut tampered = forward.clone();
    tampered.entries[0].utterance.push('!');
    assert!(matches!(
        tampered.verify_digest(),
        Err(AdapterError::DigestMismatch { .. })
    ));

    let mut flipped_hex = forward.clone();
    let mut bytes = flipped_hex.sha256.into_bytes();
    bytes[63] = if bytes[63] == b'0' { b'1' } else { b'0' };
    flipped_hex.sha256 = String::from_utf8(bytes).expect("ascii hex");
    assert!(matches!(
        CalibrationAdapterTable::from_json(&flipped_hex.to_json()),
        Err(AdapterError::DigestMismatch { .. })
    ));

    let mut changed_value = forward.clone();
    changed_value.entries[0].value_i64 += 1;
    assert_ne!(changed_value.compute_digest(), forward.sha256);

    let mut changed_delta = forward.clone();
    changed_delta.entries[0].score_delta_milli += 1;
    assert_ne!(changed_delta.compute_digest(), forward.sha256);

    let mut changed_tag = forward.clone();
    changed_tag.entries[0].target_tag = None;
    assert_ne!(changed_tag.compute_digest(), forward.sha256);
}

#[test]
fn rejects_invalid_json_schema_empty_keys_ranges_and_disallowed_actions() {
    let base = make_table(vec![entry("*", None, "wait", None, 0, 5, "ok")]);
    let mut val: serde_json::Value = serde_json::from_str(&base.to_json()).expect("json");
    val["unknown_field"] = json!(true);
    assert_eq!(
        CalibrationAdapterTable::from_json(&val.to_string()),
        Err(AdapterError::InvalidJson)
    );

    let mut bad_schema = base.clone();
    bad_schema.schema_version = 99;
    assert_eq!(
        CalibrationAdapterTable::from_json(&bad_schema.to_json()),
        Err(AdapterError::InvalidSchema(99))
    );

    let empty = CalibrationAdapterTable {
        schema_version: ADAPTER_SCHEMA_VERSION,
        adapter_id: "empty-v1".into(),
        source_tape_digest: String::new(),
        entries: Vec::new(),
        sha256: String::new(),
    }
    .seal();
    assert_eq!(
        CalibrationAdapterTable::from_json(&empty.to_json()),
        Err(AdapterError::EmptyTable)
    );

    let bad_adapter_id = CalibrationAdapterTable {
        adapter_id: String::new(),
        ..base.clone()
    }
    .seal();
    assert!(matches!(
        bad_adapter_id.verify_digest(),
        Err(AdapterError::InvalidKey(_))
    ));

    let bad_bucket = make_table(vec![entry("bad key!", None, "wait", None, 0, 5, "")]);
    assert!(matches!(
        bad_bucket.verify_digest(),
        Err(AdapterError::InvalidKey(_))
    ));

    let bad_range = make_table(vec![entry(
        "*",
        Some(("energy", 20, 10)),
        "wait",
        None,
        0,
        5,
        "",
    )]);
    assert!(matches!(
        bad_range.verify_digest(),
        Err(AdapterError::InvalidKey(_))
    ));

    let bad_action = make_table(vec![entry("*", None, "bad action!", None, 0, 5, "")]);
    assert!(matches!(
        bad_action.verify_digest(),
        Err(AdapterError::DisallowedAction(_))
    ));

    let spec = alpha_spec();
    let unknown_action = make_table(vec![entry("*", None, "teleport", None, 0, 5, "")]);
    assert_eq!(
        unknown_action.validate_for_spec(&spec),
        Err(AdapterError::DisallowedAction("teleport".into()))
    );
    assert!(base.validate_for_spec(&spec).is_ok());
}

#[test]
fn adapter_lookup_overrides_fallback_with_pure_integer_rules() {
    let spec = alpha_spec();
    let mut world = World::from_scene(&sample_scene()).expect("world builds");
    let table = make_table(vec![
        entry(
            "*",
            Some(("energy", 10, 100)),
            "move_to",
            Some("marker"),
            4,
            80,
            "Shift\nto marker.",
        ),
        entry(
            "charger",
            Some(("energy", 0, 9)),
            "scan",
            Some("missing_tag"),
            99,
            500,
            "Skip me.",
        ),
        entry(
            "node_a",
            Some(("energy", 0, 9)),
            "wait",
            None,
            5_000_000,
            120,
            "Boost wait.",
        ),
        entry(
            "nonexistent_bucket",
            None,
            "scan",
            None,
            1,
            9999,
            "Never matches.",
        ),
    ]);

    let policy = AdapterLookupPolicy::new(table.clone(), alpha_fallback()).expect("policy builds");
    assert_eq!(policy.table_digest(), table.sha256);
    assert_eq!(policy.lookup_count(), 0);

    let packet_low = extract_perception(&world, &spec);
    let d1 = policy.decide(1, &spec, &packet_low).expect("decision 1");
    assert_eq!(policy.lookup_count(), 1);
    assert_eq!(d1.action, "wait");
    assert_eq!(d1.value_i64, DecisionLimits::default().value_max);
    assert!(d1.clamped);
    assert_eq!(d1.utterance, "Boost wait.");
    assert_eq!(d1.source, DecisionSource::Fallback);

    let mut charge_inputs = TickInputs::new();
    charge_inputs.external.push(strata_world::ExternalEvent {
        channel: "charge".into(),
        target: Some("agent_alpha".into()),
        payload_i64: 12,
        label: String::new(),
        payload_bytes: Vec::new(),
    });
    world.step(&charge_inputs).expect("step charge");
    assert_eq!(read_var(&world, "agent_alpha", "energy"), 12);
    let packet_high = extract_perception(&world, &spec);
    let d2 = policy.decide(2, &spec, &packet_high).expect("decision 2");
    assert_eq!(policy.lookup_count(), 2);
    assert_eq!(d2.action, "move_to");
    assert_eq!(d2.target.as_deref(), Some("node_b"));
    assert_eq!(d2.value_i64, 4);
    assert!(!d2.clamped);
    assert_eq!(d2.utterance, "Shiftto marker.");
}

#[test]
fn adapter_lookup_tie_breaks_deterministically_and_supports_direct_candidates() {
    let spec = alpha_spec();
    let world = World::from_scene(&sample_scene()).expect("world builds");
    let packet = extract_perception(&world, &spec);

    let fallback = UtilityFallbackPolicy { rules: Vec::new() };
    let e_scan = entry("agent_alpha", None, "scan", Some("marker"), 2, 100, "scan");
    let e_charge = entry(
        "agent_alpha",
        None,
        "charge",
        Some("charger"),
        2,
        100,
        "charge",
    );
    let policy_a = AdapterLookupPolicy::new(
        make_table(vec![e_scan.clone(), e_charge.clone()]),
        fallback.clone(),
    )
    .expect("policy a");
    let policy_b =
        AdapterLookupPolicy::new(make_table(vec![e_charge, e_scan]), fallback).expect("policy b");

    let da = policy_a.decide(7, &spec, &packet).expect("da");
    let db = policy_b.decide(7, &spec, &packet).expect("db");
    assert_eq!(da, db);
    assert_eq!(da.action, "charge");
    assert_eq!(da.target.as_deref(), Some("node_a"));
}

#[test]
fn recorded_only_replay_uses_zero_model_calls_and_matches_across_runs() {
    const TICKS: u64 = 24;
    let doc = sample_scene();
    let spec = alpha_spec();
    let fallback = alpha_fallback();
    let table = make_table(vec![
        entry(
            "*",
            Some(("energy", 0, 9)),
            "charge",
            Some("charger"),
            5,
            10,
            "Charge up.",
        ),
        entry(
            "*",
            Some(("energy", 10, 1000)),
            "move_to",
            Some("marker"),
            2,
            200,
            "Move out.",
        ),
    ]);
    let policy = AdapterLookupPolicy::new(table, fallback.clone()).expect("policy builds");

    let mut live_world = World::from_scene(&doc).expect("live world");
    let mut tape: Vec<TickInputs> = Vec::with_capacity(TICKS as usize);
    for tick in 0..TICKS {
        let packet = extract_perception(&live_world, &spec);
        let decision = policy
            .decide(tick + 1, &spec, &packet)
            .expect("adapter decides offline");
        let mut inputs = TickInputs::new();
        inputs.external.push(decision.to_external_event(&spec));
        inputs.external.sort_by(|a, b| a.channel.cmp(&b.channel));
        live_world.step(&inputs).expect("live step");
        tape.push(inputs);
    }
    assert_eq!(policy.lookup_count(), TICKS);
    assert!(policy.lookup_count() > 0);
    assert_eq!(read_var(&live_world, "agent_alpha", "energy"), 10);
    assert!(read_var(&live_world, "agent_alpha", "mode_changes") > 0);

    let run_replay = || {
        let mut world = World::from_scene(&doc).expect("replay world");
        let mut coord = MindCoordinator::new(ReplayMode::RecordedOnly);
        coord
            .add_agent(spec.clone(), fallback.clone())
            .expect("add agent");
        let mut untouched = ScriptedProvider::new(0, |_| panic!("replay must not call model"));
        for frame in &tape {
            let mut inputs = frame.clone();
            assert_eq!(
                coord.prepare_tick(&world, Some(&mut untouched), &mut inputs),
                0
            );
            world.step(&inputs).expect("replay step");
        }
        assert_eq!(untouched.calls(), 0);
        assert_eq!(coord.stats().model_calls, 0);
        assert_eq!(coord.stats().replayed_events, TICKS);
        world.state_hash()
    };

    let replay_hash_1 = run_replay();
    let replay_hash_2 = run_replay();
    assert_eq!(replay_hash_1, live_world.state_hash());
    assert_eq!(replay_hash_2, live_world.state_hash());

    let mut plain_world = World::from_scene(&doc).expect("plain world");
    for tick in 0..TICKS {
        let packet = extract_perception(&plain_world, &spec);
        let decision = fallback.decide(tick + 1, &spec, &packet).expect("fallback");
        let mut inputs = TickInputs::new();
        inputs.external.push(decision.to_external_event(&spec));
        plain_world.step(&inputs).expect("plain step");
    }
    assert_ne!(plain_world.state_hash(), live_world.state_hash());
}
