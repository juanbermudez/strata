use strata_ui::{
    fate::{UiFateKind, UiFateLog},
    UiNodeId,
};
use strata_world::{
    scene::{EntityRecord, UiNodeDoc},
    ui_fate_adapter::{
        emit_single_ui_edge, UiActivation, UiActivationEdge, UiEdgeDeduplicator, UiEdgeSource,
        UiEdgeSource::*,
    },
    InputFate, SceneDoc, TickInputs, World,
};

fn activation(source: UiEdgeSource) -> UiActivationEdge {
    UiActivationEdge {
        control_id: UiNodeId(9),
        layer: 4,
        tick: 1,
        source,
        action: UiActivation::Activate(1),
    }
}

#[test]
fn scrub_and_zoom_are_local_even_on_the_same_control() {
    let mut inputs = TickInputs::new();
    let mut log = UiFateLog::default();
    let mut dedup = UiEdgeDeduplicator::default();
    for action in [UiActivation::Scrub, UiActivation::Zoom] {
        let edge = UiActivationEdge {
            action,
            ..activation(Pointer)
        };
        assert_eq!(
            emit_single_ui_edge(edge, &mut inputs, &mut log, &mut dedup),
            None
        );
    }
    assert!(inputs.edges.is_empty());
    assert_eq!(log.len(), 2);
    assert!(log
        .entries()
        .iter()
        .all(|entry| entry.kind == UiFateKind::ActionActivated
            && entry.fate.node == 9
            && entry.fate.layer == 4));
    assert!(log.fate_ordinals().is_empty());
    assert_eq!(
        emit_single_ui_edge(activation(Pointer), &mut inputs, &mut log, &mut dedup),
        Some(0)
    );
}

#[test]
fn admission_joins_the_world_report_after_unrelated_inputs() {
    let mut doc = SceneDoc::new("ui");
    doc.actions = vec!["other".into(), "accept".into()];
    let mut record = EntityRecord::default();
    record.components.ui = Some(UiNodeDoc {
        node_id: "button".into(),
        rect_px: [0, 0, 40, 40],
        z_layer: 4,
        visible: true,
        modal: false,
        captures: vec!["accept".into()],
    });
    doc.entities.insert("control".into(), record);
    let mut world = World::from_scene(&doc).unwrap();
    world.step(&TickInputs::new().press(0)).unwrap();
    let mut inputs = TickInputs::new().release(0);
    let mut log = UiFateLog::default();
    let mut dedup = UiEdgeDeduplicator::default();
    for source in [Keyboard, ScreenReader, Ime] {
        emit_single_ui_edge(activation(source), &mut inputs, &mut log, &mut dedup);
    }
    assert_eq!(inputs.edges.len(), 2);
    assert_eq!(log.len(), 1);
    assert_eq!(log.fate_ordinals(), [(UiNodeId(9), 1)]);
    let report = world.step(&inputs).unwrap();
    assert_eq!(report.fates.len(), 2);
    let fate = &report.fates[log.fate_ordinals()[0].1 as usize];
    assert_eq!(
        (fate.tick, fate.seq, fate.action, fate.pressed),
        (1, 2, 1, true)
    );
    assert_eq!(
        fate.fate,
        InputFate::ConsumedByUi {
            ui_entity: world.entity_by_key("control").unwrap(),
            layer: 4
        }
    );
    assert_eq!(fate.fate.to_bytes().len(), 12);
}

#[test]
fn synthetic_duplicates_collapse_in_either_order_per_control_and_tick() {
    for (first, second) in [
        (Pointer, ScreenReader),
        (Ime, Keyboard),
        (ScreenReader, Pointer),
        (Keyboard, Ime),
        (Ime, Ime),
    ] {
        let mut inputs = TickInputs::new();
        let mut log = UiFateLog::default();
        let mut dedup = UiEdgeDeduplicator::default();
        for edge in [
            activation(first),
            activation(second),
            UiActivationEdge {
                control_id: UiNodeId(10),
                ..activation(second)
            },
        ] {
            emit_single_ui_edge(edge, &mut inputs, &mut log, &mut dedup);
        }
        assert_eq!(inputs.edges.len(), 2);
        assert_eq!(log.fate_ordinals(), [(UiNodeId(9), 0), (UiNodeId(10), 1)]);
        let next = UiActivationEdge {
            tick: 2,
            ..activation(second)
        };
        assert_eq!(
            emit_single_ui_edge(next, &mut TickInputs::new(), &mut log, &mut dedup),
            Some(0)
        );
    }
}
