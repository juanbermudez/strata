//! Smart-object stations: deterministic claims, step release, observe query
//! and critic validation.

use serde_json::{json, Value};
use strata_observe::{check, DiagCode, Query, QueryEngine, Select};
use strata_world::{
    CuePhase, NameTag, SceneDoc, SlotClaimFailure, SmartObjectRuntime, TickInputs, World,
};

fn slot(id: &str, activity: &str, radius: i32) -> Value {
    json!({
        "slot_id": id, "activity_tag": activity, "claim_radius_mm": radius,
        "active_ticks": 10, "blocked_tag_prefix": "status.immobilized",
        "granted_tag": "status.repaired", "cue_tag": "cue.effect.spark"
    })
}

fn stations() -> SceneDoc {
    serde_json::from_value(json!({
        "version": 1, "name": "stations",
        "entities": {
            "ground": { "components": {
                "transform": { "pos": [0.0, -0.5, 0.0] },
                "collider": { "shape": "box", "half_extents": [100.0, 0.5, 100.0] } } },
            "user_a": { "tags": ["role.crew"], "components": {
                "transform": { "pos": [0.0, 0.9001, 0.0] },
                "collider": { "shape": "capsule", "radius": 0.3, "half_height": 0.9 },
                "character": {} } },
            "user_b": { "tags": ["role.crew"], "components": {
                "transform": { "pos": [0.0, 0.9001, 0.0] },
                "collider": { "shape": "capsule", "radius": 0.3, "half_height": 0.9 },
                "character": {} } },
            "user_frozen": { "tags": ["status.immobilized.frozen"], "components": {
                "transform": { "pos": [0.0, 0.9001, 0.0] } } },
            // Equidistant from the users: the lower EntityId wins the tie.
            "station_a": { "components": {
                "transform": { "pos": [3.0, 0.5, 0.0] },
                "smart_object": { "slots": [ slot("front", "interact.station.repair", 5000) ] } } },
            "station_b": { "components": {
                "transform": { "pos": [-3.0, 0.5, 0.0] },
                "smart_object": { "slots": [
                    slot("refuel", "interact.station.refuel", 5000),
                    slot("side", "interact.station.repair", 5000) ] } } },
            "station_far": { "components": {
                "transform": { "pos": [40.0, 0.5, 0.0] },
                "smart_object": { "slots": [ slot("far", "interact.station.repair", 5000) ] } } }
        }
    }))
    .expect("doc")
}

#[test]
fn smart_object_claims_nearest_valid_station_deterministically_and_queries_via_observe() {
    let doc = stations();
    assert!(
        check(&doc)
            .iter()
            .all(|f| f.code != DiagCode::SMART_OBJECT_INVALID),
        "authored stations are valid"
    );
    let mut world = World::from_scene(&doc).expect("valid");
    let id = |w: &World, k: &str| w.entity_by_key(k).unwrap();
    let (a, b, frozen) = (
        id(&world, "user_a"),
        id(&world, "user_b"),
        id(&world, "user_frozen"),
    );
    let (sa, sb) = (id(&world, "station_a"), id(&world, "station_b"));
    let mut replica = world.clone();

    // Dot-segment boundary: a partial segment matches nothing.
    assert_eq!(
        world.try_claim_nearest_smart_slot(a, "interact.station.rep"),
        Err(SlotClaimFailure::NoMatchingActivity)
    );
    let first = world
        .try_claim_nearest_smart_slot(a, "interact.station")
        .expect("claim");
    // station_b's `refuel` slot is equally near but station_a has the lower id.
    assert_eq!((first.station, first.slot_index), (sa, 0));
    assert_eq!(first.entry_mm, [3000, 500, 0]);
    assert_eq!(first.dist_sq_mm2, 3000 * 3000 + 400 * 400);
    let second = world
        .try_claim_nearest_smart_slot(b, "interact.station.repair")
        .expect("claim");
    assert_eq!(
        (second.station, second.slot_index, second.slot_id.as_str()),
        (sb, 1, "side")
    );
    assert!(matches!(
        world.try_claim_nearest_smart_slot(a, "interact"),
        Err(SlotClaimFailure::AlreadyClaiming { station, slot_index: 0 }) if station == sa
    ));
    assert_eq!(
        world.try_claim_nearest_smart_slot(frozen, "interact.station.repair"),
        Err(SlotClaimFailure::TagRequirementUnmet)
    );

    // The same calls on a clone produce the same claims and state hash.
    assert_eq!(
        replica.try_claim_nearest_smart_slot(a, "interact.station"),
        Ok(first.clone())
    );
    assert_eq!(
        replica.try_claim_nearest_smart_slot(b, "interact.station.repair"),
        Ok(second.clone())
    );
    assert_eq!(replica.state_hash(), world.state_hash());

    // Observe: one row per slot, with the claimant's key.
    let mut engine = QueryEngine::new(64);
    engine.observe(&world);
    let table = engine.run(&Query::new(Select::SmartSlots)).expect("query");
    assert_eq!(table.total, 4);
    let col = |n: &str| table.column(n).unwrap();
    let row_a = &table.rows[0];
    assert_eq!(row_a[col("id")], json!("station_a"));
    assert_eq!(row_a[col("claimed_by")], json!("user_a"));
    assert_eq!(row_a[col("expires_tick")], json!(first.expires_tick));
    assert_eq!(row_a[col("entry_mm")], json!([3000, 500, 0]));
    let refuel = table
        .rows
        .iter()
        .find(|r| r[col("slot_id")] == json!("refuel"))
        .unwrap();
    assert_eq!(refuel[col("claimed_by")], Value::Null);

    // The step releases expired claims, grants the tag and emits the cue.
    let mut released = Vec::new();
    for _ in 0..first.expires_tick + 1 {
        let r = world.step(&TickInputs::new()).unwrap();
        engine.commit(&world, &r);
        released.extend(r.cues);
    }
    assert_eq!(released.len(), 2);
    assert!(released
        .iter()
        .all(|c| c.phase == CuePhase::Removed && c.cue_name == "cue.effect.spark"));
    assert_eq!(released[0].source, sa);
    assert!(world
        .get::<NameTag>(a)
        .unwrap()
        .tags
        .contains(&"status.repaired".to_string()));
    assert!(world
        .get::<SmartObjectRuntime>(sa)
        .unwrap()
        .slots
        .iter()
        .all(|s| s.claimed_by.is_none()));
    let after = engine
        .run(&Query::new(Select::SmartSlots).ids(&["station_a"]))
        .unwrap();
    assert_eq!(
        after.rows[0][after.column("claimed_by").unwrap()],
        Value::Null
    );

    // Out of range reports the nearest squared distance.
    let mut far_doc = stations();
    for k in ["station_a", "station_b"] {
        far_doc.entities.remove(k);
    }
    let mut far = World::from_scene(&far_doc).unwrap();
    let ua = far.entity_by_key("user_a").unwrap();
    assert!(matches!(
        far.try_claim_nearest_smart_slot(ua, "interact.station"),
        Err(SlotClaimFailure::OutOfRange { nearest_dist_sq_mm2 }) if nearest_dist_sq_mm2 > 5000 * 5000
    ));
}

#[test]
fn critic_flags_invalid_smart_object_slots() {
    let doc: SceneDoc = serde_json::from_value(json!({
        "version": 1, "name": "bad_stations",
        "entities": {
            "console": { "components": {
                "transform": { "pos": [0.0, 0.5, 0.0] },
                "smart_object": { "slots": [
                    { "slot_id": "a", "activity_tag": "interact.station", "claim_radius_mm": 0 },
                    { "slot_id": "b", "activity_tag": "", "claim_radius_mm": 500 },
                    { "slot_id": "b", "activity_tag": "interact.station", "claim_radius_mm": 500 }
                ] } } },
            "floating": { "components": {
                "smart_object": { "slots": [
                    { "slot_id": "x", "activity_tag": "interact.station", "claim_radius_mm": 500 }
                ] } } }
        }
    }))
    .unwrap();
    let findings = check(&doc);
    let invalid: Vec<_> = findings
        .iter()
        .filter(|f| f.code == DiagCode::SMART_OBJECT_INVALID)
        .map(|f| f.path.as_str())
        .collect();
    assert_eq!(
        invalid,
        [
            "/entities/console/components/smart_object/slots/0",
            "/entities/console/components/smart_object/slots/1",
            "/entities/console/components/smart_object/slots/2",
        ]
    );
    assert!(findings
        .iter()
        .any(|f| f.code == DiagCode::SMART_OBJECT_MISSING_TRANSFORM
            && f.entity.as_deref() == Some("floating")));
    assert!(strata_observe::explain_code("component:smart_object").is_some());
    assert!(strata_observe::explain_code("guard:block_tag_prefix").is_some());
}
