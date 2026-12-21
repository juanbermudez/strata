use std::time::Instant;
use strata_ui::a11y::{build_a11y_diff, build_a11y_nodes, UiA11yDiff, UiA11yPatch, UiA11yRole};
use strata_ui::fate::{UiFateKind, UiFateLog};
use strata_ui::layout_tree::{
    LayoutDirection, LayoutDisplay, LayoutError, LayoutStyle, UiLayoutTree,
};
use strata_ui::scene::{UiNodeKind, UiSceneNode};
use strata_ui::{UiNodeId, UiRect, UiScene};

fn sized(width: f32, height: f32) -> LayoutStyle {
    LayoutStyle {
        width_px: Some(width),
        height_px: Some(height),
        ..Default::default()
    }
}

#[test]
#[ignore = "release layout budget"]
fn layout_1000_nodes_under_50us() {
    let mut tree = UiLayoutTree::new();
    let root = tree.add_node(
        UiNodeId(0),
        LayoutStyle {
            display: LayoutDisplay::Grid,
            grid_columns: 3,
            grid_rows: 3,
            ..sized(1280.0, 720.0)
        },
    );
    let branches: Vec<_> = (1..=9)
        .map(|id| tree.add_node(UiNodeId(id), LayoutStyle::default()))
        .collect();
    tree.set_children(root, &branches).unwrap();
    for branch in branches {
        let start = 10 + (branch.0 - 1) * 110;
        let leaves: Vec<_> = (start..start + 110)
            .map(|id| {
                let leaf = tree.add_node(UiNodeId(id), LayoutStyle::default());
                tree.set_measured_size(leaf, [3.25, 5.5]).unwrap();
                leaf
            })
            .collect();
        tree.set_children(branch, &leaves).unwrap();
    }
    assert_eq!(tree.node_count(), 1000);
    let viewport = [1280.0, 720.0];
    tree.compute(root, viewport).unwrap();
    let mut samples = [0.0; 5];
    for sample in &mut samples {
        let start = Instant::now();
        tree.compute(root, viewport).unwrap();
        *sample = start.elapsed().as_secs_f64() * 1e6;
    }
    samples.sort_by(f64::total_cmp);
    let median_us = samples[2];
    println!("1000 nodes, warm layout median {median_us:.3} us, samples {samples:?}");
    for id in 0..1000 {
        let rect = tree.layout_rect(UiNodeId(id)).unwrap();
        assert!(rect.w > 0.0 && rect.h > 0.0);
    }
    assert!(median_us < 50.0);
}

fn check_golden(tree: &UiLayoutTree, ids: &[UiNodeId], json: &str) {
    let expected: Vec<UiRect> = serde_json::from_str(json).unwrap();
    let actual: Vec<_> = ids
        .iter()
        .map(|&id| tree.layout_rect(id).unwrap())
        .collect();
    assert_eq!(actual, expected);
}

#[test]
fn flex_spacing_absolute_and_hidden() {
    let mut tree = UiLayoutTree::new();
    let label = tree.add_node(
        UiNodeId(u32::MAX),
        LayoutStyle {
            margin_px: [3.0, 3.0, 4.0, 0.0],
            ..sized(20.0, 25.0)
        },
    );
    let root = tree.add_node(
        UiNodeId(10),
        LayoutStyle {
            padding_px: [4.0, 6.0, 8.0, 10.0],
            gap_px: 5.0,
            ..sized(120.0, 80.0)
        },
    );
    let column = tree.add_node(
        UiNodeId(9),
        LayoutStyle {
            direction: LayoutDirection::Column,
            padding_px: [2.0; 4],
            gap_px: 3.0,
            flex_grow: 1.0,
            ..Default::default()
        },
    );
    let first = tree.add_node(
        UiNodeId(1),
        LayoutStyle {
            height_px: Some(10.0),
            ..Default::default()
        },
    );
    let second = tree.add_node(
        UiNodeId(2),
        LayoutStyle {
            flex_grow: 1.0,
            ..Default::default()
        },
    );
    let overlay = tree.add_node(
        UiNodeId(3),
        LayoutStyle {
            absolute: true,
            margin_px: [7.0, 11.0, 0.0, 0.0],
            ..sized(13.0, 17.0)
        },
    );
    let hidden = tree.add_node(
        UiNodeId(4),
        LayoutStyle {
            display: LayoutDisplay::None,
            ..sized(90.0, 80.0)
        },
    );
    let nested = tree.add_node(UiNodeId(5), sized(20.0, 10.0));
    tree.set_children(root, &[label, hidden, column]).unwrap();
    tree.set_children(column, &[first, overlay, second])
        .unwrap();
    tree.set_children(hidden, &[nested]).unwrap();
    tree.compute(root, [120.0, 80.0]).unwrap();
    check_golden(
        &tree,
        &[root, label, column, first, second, overlay, hidden, nested],
        include_str!("fixtures/layout/flex.json"),
    );
    let mut scene = UiScene {
        nodes: vec![UiSceneNode {
            id: overlay,
            ..Default::default()
        }],
        ..Default::default()
    };
    scene.apply_layout_rects(&tree);
    assert_eq!(scene.nodes[0].rect_px, UiRect::new(45.0, 19.0, 13.0, 17.0));
    tree.add_node(
        column,
        LayoutStyle {
            display: LayoutDisplay::None,
            ..Default::default()
        },
    );
    tree.compute(root, [120.0, 80.0]).unwrap();
    assert_eq!(tree.layout_rect(overlay), Some(UiRect::default()));
}

#[test]
fn grid_repeats_round_shared_edges() {
    let mut tree = UiLayoutTree::new();
    let root = tree.add_node(
        UiNodeId(0),
        LayoutStyle {
            display: LayoutDisplay::Grid,
            grid_columns: 3,
            grid_rows: 2,
            gap_px: 3.0,
            padding_px: [2.0; 4],
            ..sized(105.0, 59.0)
        },
    );
    let mut ids = vec![root];
    ids.extend((1..=6).map(|id| tree.add_node(UiNodeId(id), LayoutStyle::default())));
    tree.set_children(root, &ids[1..]).unwrap();
    tree.compute(root, [105.0, 59.0]).unwrap();
    check_golden(&tree, &ids, include_str!("fixtures/layout/grid.json"));
}

#[test]
fn intrinsic_sizes_invalidate_ancestors_and_shrink() {
    let mut tree = UiLayoutTree::new();
    let root = tree.add_node(UiNodeId(5), sized(60.0, 30.0));
    let a = tree.add_node(UiNodeId(6), LayoutStyle::default());
    let b = tree.add_node(
        UiNodeId(7),
        LayoutStyle {
            flex_shrink: 0.0,
            ..sized(40.0, 30.0)
        },
    );
    tree.set_children(root, &[a, b]).unwrap();
    for (measured, width) in [(10.0, 10.0), (40.0, 20.0)] {
        tree.set_measured_size(a, [measured, 10.0]).unwrap();
        tree.compute(root, [60.0, 30.0]).unwrap();
        assert_eq!(tree.layout_rect(a).unwrap().w, width);
        assert_eq!(tree.layout_rect(b).unwrap().x, width);
    }
    tree.set_children(root, &[a]).unwrap();
    tree.compute(root, [60.0, 30.0]).unwrap();
    assert_eq!(tree.layout_rect(a).unwrap().w, 40.0);
}

#[test]
fn nonfinite_and_negative_extents_are_zero() {
    let mut tree = UiLayoutTree::new();
    let root = tree.add_node(
        UiNodeId(9),
        LayoutStyle {
            flex_grow: f32::NAN,
            flex_shrink: f32::INFINITY,
            gap_px: -2.0,
            padding_px: [f32::NAN, f32::INFINITY, -1.0, f32::NEG_INFINITY],
            margin_px: [f32::NAN; 4],
            ..sized(60.0, 30.0)
        },
    );
    let child = tree.add_node(
        UiNodeId(10),
        LayoutStyle {
            min_width_px: f32::INFINITY,
            min_height_px: -10.0,
            ..sized(f32::NAN, -1.0)
        },
    );
    let other = tree.add_node(UiNodeId(11), sized(10.0, 10.0));
    tree.set_children(root, &[child, other]).unwrap();
    tree.set_measured_size(child, [f32::INFINITY, f32::NAN])
        .unwrap();
    tree.compute(root, [f32::INFINITY, f32::NAN]).unwrap();
    assert_eq!(
        tree.layout_rect(root),
        Some(UiRect::new(0.0, 0.0, 60.0, 30.0))
    );
    assert_eq!(tree.layout_rect(child), Some(UiRect::default()));
    assert_eq!(
        tree.layout_rect(other),
        Some(UiRect::new(0.0, 0.0, 10.0, 10.0))
    );
}

#[test]
fn invalid_links_preserve_the_previous_tree() {
    let mut tree = UiLayoutTree::new();
    let unknown = UiNodeId(0);
    assert_eq!(tree.compute(unknown, [1.0; 2]), Err(LayoutError::EmptyTree));
    let parent = tree.add_node(UiNodeId(1), sized(30.0, 30.0));
    let child = tree.add_node(UiNodeId(2), sized(10.0, 10.0));
    tree.set_children(parent, &[child]).unwrap();
    assert_eq!(
        tree.compute(unknown, [1.0; 2]),
        Err(LayoutError::InvalidNode(unknown))
    );
    assert!(tree.set_children(parent, &[unknown]).is_err());
    assert!(tree.set_children(parent, &[child, child]).is_err());
    assert!(tree.set_children(child, &[parent]).is_err());
    tree.compute(parent, [30.0; 2]).unwrap();
    assert_eq!(tree.layout_rect(child).unwrap().w, 10.0);
}

fn scene_node(id: u32, kind: UiNodeKind, layer: i32) -> UiSceneNode {
    UiSceneNode {
        id: UiNodeId(id),
        kind,
        layer,
        rect_px: UiRect::new(16.0, 24.0, 20.0, 12.0),
        ..Default::default()
    }
}

#[test]
fn snapshot_order_modal_focus_and_admissions() {
    let mut scene = UiScene::empty();
    scene.resolve_snapshot(None, &[]);
    assert_eq!(scene.resolved_snapshot().modal_floor, i32::MIN);
    let mut modal = scene_node(8, UiNodeKind::Panel, -2);
    modal.modal = true;
    let mut button = scene_node(2, UiNodeKind::Button, -2);
    button.parent = Some(modal.id);
    let hidden = UiSceneNode {
        rect_px: UiRect::default(),
        ..scene_node(10, UiNodeKind::Modal, 12)
    };
    scene.nodes = vec![modal, scene_node(4, UiNodeKind::Modal, -3), button, hidden];
    let admissions = [(UiNodeId(2), 3), (UiNodeId(8), 5), (UiNodeId(2), 7)];
    scene.resolve_snapshot(Some(UiNodeId(2)), &admissions);
    let snapshot = scene.resolved_snapshot().clone();
    assert_eq!(snapshot.modal_floor, -2);
    assert!(snapshot.nodes.iter().all(|node| node.modal_floor == -2));
    assert_eq!(snapshot.focused_node, Some(UiNodeId(2)));
    assert_eq!(
        snapshot
            .nodes
            .iter()
            .map(|n| (n.id.0, n.focused, n.fate_ordinal))
            .collect::<Vec<_>>(),
        [
            (10, false, None),
            (2, true, Some(7)),
            (8, false, Some(5)),
            (4, false, None)
        ]
    );
    assert_eq!(
        snapshot.nodes[1].visual_rect,
        UiRect::new(16.0, 24.0, 20.0, 12.0)
    );
    assert_eq!(
        snapshot.nodes[1].hit_rect,
        UiRect::new(8.0, 12.0, 36.0, 36.0)
    );
    assert_eq!(snapshot.nodes[2].hit_rect, snapshot.nodes[2].visual_rect);
    let accessible = build_a11y_nodes(&scene);
    assert_eq!(accessible.len(), 2);
    assert_eq!(accessible[0].role, UiA11yRole::Dialog);
    assert_eq!(accessible[0].children, [UiNodeId(2)]);
    assert!(accessible[1].focused);
    scene.nodes.reverse();
    scene.resolve_snapshot(Some(UiNodeId(2)), &admissions);
    assert_eq!(scene.resolved_snapshot(), &snapshot);
    scene.nodes.last_mut().unwrap().modal = false;
    scene.resolve_snapshot(None, &[]);
    assert_eq!(scene.resolved_snapshot().modal_floor, -3);
    assert!(scene
        .resolved_snapshot()
        .nodes
        .iter()
        .all(|node| !node.focused && node.fate_ordinal.is_none()));
}

#[test]
fn ordinals_follow_eviction_clear_drain_and_legacy_entries() {
    let kind = UiFateKind::ActionActivated;
    let id = UiNodeId(7);
    let mut log: UiFateLog =
        serde_json::from_str(r#"{"entries":[],"capacity":2,"dropped":0}"#).unwrap();
    log.push_with_ordinal(id, 0, kind, Some(0));
    log.push_with_ordinal(id, 0, kind, None);
    assert_eq!(log.fate_ordinals(), [(id, 0)]);
    log.push_with_ordinal(id, 0, kind, Some(9));
    log.push(UiNodeId(8), 0, kind);
    assert_eq!(log.fate_ordinals(), [(id, 9)]);
    assert_eq!(log.dropped_count(), 2);
    let wire = serde_json::to_string(&log).unwrap();
    assert_eq!(serde_json::from_str::<UiFateLog>(&wire).unwrap(), log);
    assert_eq!(log.drain_all().len(), 2);
    assert!(log.fate_ordinals().is_empty());
    log.push_with_ordinal(id, 0, kind, Some(10));
    log.clear();
    assert!(log.fate_ordinals().is_empty());
}

#[test]
fn accessibility_wire_and_minimal_transitions() {
    let mut scene = UiScene::empty();
    let id = UiNodeId(7);
    scene.nodes.push(UiSceneNode {
        label: "Run".into(),
        rect_px: UiRect::new(16.0, 24.0, 120.0, 36.0),
        ..scene_node(id.0, UiNodeKind::Button, 10)
    });
    scene.resolve_snapshot(Some(id), &[]);
    let nodes = build_a11y_nodes(&scene);
    let diff = build_a11y_diff(&[], &nodes, Some(id), 1);
    let wire = serde_json::json!({
        "revision":1,
        "patches":[
            {"op":"upsert","node":{
                "id":7,"parent":null,"role":"button","name":"Run","value":null,
                "rect_px":{"x":16.0,"y":24.0,"w":120.0,"h":36.0},
                "layer":10,"disabled":false,"focused":true,"modal":false,
                "live_polite":false,"children":[],"table_rows":[]
            }},
            {"op":"focus","id":7}
        ]
    });
    assert_eq!(serde_json::to_value(&diff).unwrap(), wire);
    assert_eq!(serde_json::from_value::<UiA11yDiff>(wire).unwrap(), diff);
    assert!(build_a11y_diff(&nodes, &nodes, Some(id), 2).is_empty());
    let mut changed = nodes.clone();
    changed[0].disabled = true;
    assert_eq!(
        build_a11y_diff(&nodes, &changed, Some(id), 3).patches,
        [UiA11yPatch::Upsert {
            node: changed[0].clone()
        }]
    );
    let removed = build_a11y_diff(&changed, &[], None, 4);
    assert_eq!(
        serde_json::to_value(removed).unwrap(),
        serde_json::json!({
            "revision":4,"patches":[{"op":"remove","id":7},{"op":"focus","id":null}]
        })
    );
}
