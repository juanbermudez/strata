#[test]
fn ships_chromium_three_clause_notice() {
    let bundle = include_str!("../THIRD-PARTY-NOTICES.accesskit.txt");
    let (_, notice) = bundle.split_once("LICENSE.chromium\n").unwrap();
    for clause in [
        "Copyright 2015 The Chromium Authors. All rights reserved.",
        "Redistributions of source code must retain the above copyright",
        "Redistributions in binary form must reproduce the above",
        "Neither the name of Google Inc. nor the names of its",
        "THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS",
        "EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.",
    ] {
        assert!(notice.contains(clause), "missing {clause}");
    }
}

#[cfg(feature = "a11y-native")]
mod native {
    use accesskit::{Live, Node, NodeId, Rect, Role, TreeUpdate};
    use strata_app::a11y::A11yBridge;
    use strata_ui::{
        a11y::{build_a11y_diff, UiA11yDiff, UiA11yNode, UiA11yPatch, UiA11yRole},
        UiNodeId, UiRect,
    };

    fn node(update: &TreeUpdate, id: NodeId) -> &Node {
        &update.nodes.iter().find(|pair| pair.0 == id).unwrap().1
    }

    #[test]
    fn incremental_upsert_focus_and_subtree_removal() {
        let mut bridge = A11yBridge::default();
        let mut nodes = [
            UiA11yNode {
                id: UiNodeId(0),
                role: UiA11yRole::Dialog,
                modal: true,
                children: vec![UiNodeId(2)],
                ..Default::default()
            },
            UiA11yNode {
                id: UiNodeId(2),
                parent: Some(UiNodeId(0)),
                role: UiA11yRole::TextInput,
                name: "Field".into(),
                value: Some("A".into()),
                rect_px: UiRect::new(4., 5., 8., 9.),
                focused: true,
                ..Default::default()
            },
        ];
        let init = bridge.apply(&build_a11y_diff(&[], &nodes, Some(UiNodeId(2)), 1));
        let root = init.tree.as_ref().unwrap().root;
        assert_eq!(node(&init, root).children(), &[NodeId(0)]);
        assert!(node(&init, NodeId(0)).is_modal());
        assert_eq!(node(&init, NodeId(0)).children(), &[NodeId(2)]);
        assert_eq!(init.focus, NodeId(2));
        let field = node(&init, init.focus);
        assert_eq!(field.label(), Some("Field"));
        assert_eq!(field.value(), Some("A"));
        assert_eq!(field.bounds(), Some(Rect::new(4., 5., 12., 14.)));

        let old = nodes.clone();
        nodes[1].disabled = true;
        nodes[1].focused = false;
        let edit = bridge.apply(&build_a11y_diff(&old, &nodes, None, 2));
        assert!(edit.tree.is_none());
        assert_eq!(edit.nodes.len(), 1);
        assert!(node(&edit, NodeId(2)).is_disabled());
        assert_eq!(edit.focus, root);
        let focus = bridge.apply(&UiA11yDiff {
            revision: 3,
            patches: vec![UiA11yPatch::Focus {
                id: Some(UiNodeId(0)),
            }],
        });
        assert!(focus.nodes.is_empty());
        assert_eq!(focus.focus, NodeId(0));
        let remove = bridge.apply(&UiA11yDiff {
            revision: 4,
            patches: vec![UiA11yPatch::Remove { id: UiNodeId(2) }],
        });
        assert_eq!(remove.nodes.len(), 1);
        assert!(node(&remove, NodeId(0)).children().is_empty());
        assert_eq!(remove.focus, NodeId(0));
        assert_eq!(bridge.full_tree().nodes.len(), 2);
        let clear = bridge.apply(&build_a11y_diff(&nodes[..1], &[], None, 5));
        assert_eq!(clear.focus, root);
        assert!(node(&clear, root).children().is_empty());
    }

    #[test]
    fn child_only_updates_reparent_and_prune_focused_descendants() {
        let mut bridge = A11yBridge::default();
        let panel = UiA11yNode {
            id: UiNodeId(1),
            role: UiA11yRole::Region,
            ..Default::default()
        };
        let mut button = UiA11yNode {
            id: UiNodeId(2),
            role: UiA11yRole::Button,
            focused: true,
            ..Default::default()
        };
        let initial = bridge.apply(&build_a11y_diff(
            &[],
            &[panel, button.clone()],
            Some(button.id),
            1,
        ));
        let root = initial.tree.unwrap().root;
        button.parent = Some(UiNodeId(1));
        let moved = bridge.apply(&UiA11yDiff {
            revision: 2,
            patches: vec![UiA11yPatch::Upsert { node: button }],
        });
        assert_eq!(node(&moved, root).children(), &[NodeId(1)]);
        assert_eq!(node(&moved, NodeId(1)).children(), &[NodeId(2)]);
        assert_eq!(moved.focus, NodeId(2));
        let cleared = bridge.apply(&UiA11yDiff {
            revision: 3,
            patches: vec![UiA11yPatch::Remove { id: UiNodeId(1) }],
        });
        assert_eq!(cleared.focus, root);
        assert_eq!(bridge.full_tree().nodes.len(), 1);
    }

    #[test]
    fn maps_roles_and_table_contents_and_announces_live_changes() {
        use UiA11yRole::*;
        let roles = [
            (GenericContainer, Role::GenericContainer),
            (Window, Role::Window),
            (Region, Role::Region),
            (Button, Role::Button),
            (StaticText, Role::Label),
            (TextInput, Role::TextInput),
            (Table, Role::Table),
            (Row, Role::Row),
            (Cell, Role::Cell),
            (Image, Role::Image),
            (Dialog, Role::Dialog),
            (LiveRegion, Role::Status),
        ];
        let mut nodes: Vec<_> = roles
            .iter()
            .enumerate()
            .map(|(i, &(role, _))| UiA11yNode {
                id: UiNodeId(i as u32),
                role,
                name: "Name".into(),
                live_polite: role == LiveRegion,
                ..Default::default()
            })
            .collect();
        nodes[6].table_rows = vec![vec!["a".into(), "b".into()], vec!["c".into()]];
        let mut bridge = A11yBridge::default();
        let init = bridge.apply(&build_a11y_diff(&[], &nodes, None, 1));
        for (i, (_, expected)) in roles.into_iter().enumerate() {
            assert_eq!(node(&init, NodeId(i as u64)).role(), expected);
        }
        assert_eq!(node(&init, NodeId(4)).value(), Some("Name"));
        assert_eq!(node(&init, NodeId(11)).live(), Some(Live::Polite));
        let table = node(&init, NodeId(6));
        assert_eq!(table.row_count(), Some(2));
        assert_eq!(table.column_count(), Some(2));
        let row = node(&init, table.children()[0]);
        assert_eq!(row.role(), Role::Row);
        let cell = node(&init, row.children()[1]);
        assert_eq!(cell.role(), Role::Cell);
        assert_eq!(cell.value(), Some("b"));
        assert_eq!(cell.column_index(), Some(1));
        let announce = bridge.apply(&UiA11yDiff {
            revision: 2,
            patches: vec![UiA11yPatch::Announce {
                text: "Changed".into(),
                assertive: true,
            }],
        });
        assert!(announce
            .nodes
            .iter()
            .any(|(_, n)| n.live() == Some(Live::Assertive) && n.label() == Some("Changed")));
    }
}
