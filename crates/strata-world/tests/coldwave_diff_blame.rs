use serde_json::json;
use strata_world::{
    diff_blame::{explain_tick_divergence, trace_tick_writers, WriterCause},
    diff_worlds, BodyIntent, ExternalEvent, FiringCause, RevisionHistory, RevisionId, SceneDoc,
    ScenePatchOp, TickInputs, World,
};

fn scene() -> SceneDoc {
    serde_json::from_value(json!({
        "version": 1,
        "name": "diff_fixture",
        "entities": {
            "alpha": {"components": {"vars": {"count": 0}}},
            "omega": {"parent": "alpha", "components": {"transform": {"pos": [1, 2, 3]}}}
        }
    }))
    .unwrap()
}

#[test]
fn body_intent_diff_names_the_changed_field() {
    let mut left = World::from_scene(&scene()).unwrap();
    let mut right = left.clone();
    let entity = left.entity_by_key("alpha").unwrap();
    left.step(&TickInputs::new().with_body_intent(entity, BodyIntent::default()))
        .unwrap();
    right
        .step(&TickInputs::new().with_body_intent(
            entity,
            BodyIntent {
                buttons: 1,
                ..BodyIntent::default()
            },
        ))
        .unwrap();
    let rows = diff_worlds(&left, &right);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].component, "body_intent");
    assert_eq!(rows[0].field, "buttons");
    assert_eq!(rows[0].key.as_deref(), Some("alpha"));
}

#[test]
fn key_alignment_handles_insert_delete_and_shifted_parent_references() {
    let mut without = scene();
    without
        .entities
        .insert("zulu".into(), without.entities["omega"].clone());
    without.entities.get_mut("zulu").unwrap().parent = Some("omega".into());
    let mut with = without.clone();
    with.entities.insert("middle".into(), Default::default());
    let mut left = World::from_scene(&without).unwrap();
    let mut right = World::from_scene(&with).unwrap();
    assert_ne!(left.entity_by_key("omega"), right.entity_by_key("omega"));
    let intent = BodyIntent {
        buttons: 7,
        ..BodyIntent::default()
    };
    for world in [&mut left, &mut right] {
        let entity = world.entity_by_key("omega").unwrap();
        world
            .step(&TickInputs::new().with_body_intent(entity, intent))
            .unwrap();
    }
    for (a, b, present) in [(&left, &right, "false"), (&right, &left, "true")] {
        let rows = diff_worlds(a, b);
        let entities: Vec<_> = rows.iter().filter(|d| d.entity.is_some()).collect();
        assert_eq!(entities.len(), 1, "{rows:?}");
        assert_eq!(entities[0].key.as_deref(), Some("middle"));
        assert_eq!(entities[0].component, "entity");
        assert_eq!(entities[0].field, "<present>");
        assert_eq!(entities[0].left, present);
        assert_ne!(entities[0].right, present);
    }
}

#[test]
fn replay_blames_the_last_variable_opcode_without_growing_world() {
    #[cfg(target_pointer_width = "64")]
    assert_eq!(core::mem::size_of::<World>(), 1448);

    let mut doc = scene();
    doc.entities.get_mut("alpha").unwrap().components.behavior = Some("counter".into());
    doc.behaviors.insert(
        "counter".into(),
        serde_json::from_value(json!({
            "rules": [{
                "id": "update",
                "on": {"on_external_event": {"channel": "update"}},
                "do": [
                    {"set_var": {"var": "count", "from_payload": true}},
                    {"add_var": {"var": "count", "delta": 1}}
                ]
            }]
        }))
        .unwrap(),
    );
    let pre = World::from_scene(&doc).unwrap().snapshot();
    let input = TickInputs::new().event(ExternalEvent {
        channel: "update".into(),
        payload_i64: 9,
        ..ExternalEvent::default()
    });
    let expected = WriterCause::BehaviorRule {
        behavior: "counter".into(),
        rule: 0,
        pc: 1,
        cause: FiringCause::External(9),
    };
    let (report, trace) = trace_tick_writers(&pre, &input).unwrap();
    let writes: Vec<_> = trace.iter().filter(|r| r.component == "vars").collect();
    assert_eq!(writes.len(), 2);
    assert!(matches!(
        writes[0].writer,
        WriterCause::BehaviorRule { pc: 0, .. }
    ));
    assert_eq!(writes[1].writer, expected);
    let rows = explain_tick_divergence(&pre, &TickInputs::new(), &pre, &input).unwrap();
    let row = rows
        .iter()
        .find(|r| r.divergence.component == "vars")
        .unwrap();
    assert_eq!(row.left_writer, None);
    assert_eq!(row.right_writer, Some(expected));
    let mut normal = pre.to_world();
    assert_eq!(normal.step(&input).unwrap().state_hash, report.state_hash);
}

fn set(id: &str, component: &str, value: serde_json::Value) -> ScenePatchOp {
    ScenePatchOp::SetComponent {
        id: id.into(),
        component: component.into(),
        value,
        merge: false,
    }
}

#[test]
fn inversion_preserves_independent_components_and_rejects_later_overlaps() {
    let mut history = RevisionHistory::new(scene()).unwrap();
    assert!(history.invert_revision(RevisionId(0)).is_err());
    assert!(history.invert_revision(RevisionId(1 << 32)).is_err());
    let first = history
        .apply(
            history.head(),
            "counter",
            &[set("alpha", "vars", json!({"count": 1}))],
        )
        .unwrap();
    let second = history
        .apply(
            history.head(),
            "tags",
            &[set("alpha", "tags", json!(["selected"]))],
        )
        .unwrap();
    let mut conflict = history.clone();
    for count in [2, 1] {
        conflict
            .apply(
                conflict.head(),
                "counter again",
                &[set("alpha", "vars", json!({"count": count}))],
            )
            .unwrap();
    }
    let head = conflict.head();
    assert!(conflict.invert_revision(first.rev).is_err());
    assert_eq!(conflict.head(), head);

    let outcome = history.invert_revision(first.rev).unwrap();
    assert_eq!(outcome.rev.0, second.rev.0 + 1);
    assert_eq!(
        history.entry(outcome.rev).unwrap().label,
        format!("invert {}", first.rev)
    );
    assert_eq!(
        history.head_doc().entities["alpha"].component_json("vars"),
        Some(json!({"count": 0}))
    );
    assert_eq!(history.head_doc().entities["alpha"].tags, ["selected"]);
}

#[test]
fn fresh_candidate_shares_pages_and_matches_standalone_instantiation() {
    let mut doc = scene();
    doc.entities.get_mut("alpha").unwrap().components.behavior = Some("counter".into());
    doc.behaviors.insert(
        "counter".into(),
        serde_json::from_value(json!({
            "vars": {"inherited": 4}, "rules": []
        }))
        .unwrap(),
    );
    let history = RevisionHistory::new(doc).unwrap();
    let mut candidate = history.clone();
    candidate
        .apply(
            candidate.head(),
            "vars",
            &[
                set("alpha", "vars", json!({"replacement": 2})),
                ScenePatchOp::DefineBehavior {
                    name: "counter".into(),
                    def: Some(
                        serde_json::from_value(json!({"vars": {"inherited": 5}, "rules": []}))
                            .unwrap(),
                    ),
                },
            ],
        )
        .unwrap();
    let (base, shared) = World::pair_from_histories(&history, &candidate);
    let fresh = World::from_history(&candidate);
    assert!(base.shared_pages(&shared) > 0);
    assert_eq!(shared.state_hash(), fresh.state_hash());
    assert!(diff_worlds(&shared, &fresh).is_empty());
}
