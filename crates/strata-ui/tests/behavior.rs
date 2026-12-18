use std::time::Instant;

use strata_ui::behavior::{
    ABSENT_VALUE_LABEL, ButtonBehavior, DEFAULT_HOLD_DURATION_MS, DeltaBarBehavior, DeltaTrend,
    DialogBehavior, DrawerBehavior, FloatingPickerBehavior, HoldButtonBehavior, MIN_MODAL_LAYER_ID,
    MenuBehavior, ModalLayerBehavior, PopoverBehavior, ScrollAreaBehavior, SegmentedSwitchBehavior,
    SelectBehavior, SliderBehavior, SlotTileAction, SlotTileBehavior, SnapTarget,
    SplitPaneBehavior, StateFlags, SubpartNodeBehavior, TabsBehavior, TelemetryGaugeBehavior,
    ToastQueueBehavior, ToggleBehavior, TooltipBehavior, UiEvent, UiKey, VirtualListBehavior,
    build_state_mask, restore_focus_from_floating_picker, restore_focus_from_popover,
};
use strata_ui::fate::{UiFate, UiFateKind, UiFateLog};
use strata_ui::focus::{FocusAction, FocusLayer, FocusManager};
use strata_ui::hit::{
    MIN_HIT_SLOP_PX, TARGET_HIT_SLOP_PX, apply_resolved_hit_rects, expand_hit_rect, hit_test,
    hit_test_blocked_by_modal, hit_test_with_options, resolve_hit_rects,
};
use strata_ui::layout::{
    Align, Anchor, Axis, EdgeConstraints, Padding, StackItem, align_rect, inset, layout_anchored,
    layout_stack,
};
use strata_ui::{ResolvedUiNode, UiNodeId, UiRect, UiStateMask};

fn make_node(
    id: u32,
    rect: UiRect,
    layer: i32,
    modal: bool,
    has_close_escape: bool,
    state: UiStateMask,
) -> ResolvedUiNode {
    ResolvedUiNode {
        id: UiNodeId(id),
        visual_rect: rect,
        hit_rect: rect,
        layer,
        modal,
        has_close_escape,
        state,
    }
}

#[test]
fn ten_state_bitmask_transition_table() {
    let resting = build_state_mask(StateFlags::default());
    assert!(resting.contains(UiStateMask::RESTING));
    assert!(!resting.contains(UiStateMask::HOVERED));

    let hovered = build_state_mask(StateFlags {
        hovered: true,
        ..StateFlags::default()
    });
    assert!(hovered.contains(UiStateMask::HOVERED));
    assert!(!hovered.contains(UiStateMask::RESTING));

    let focused = build_state_mask(StateFlags {
        focus_visible: true,
        ..StateFlags::default()
    });
    assert!(focused.contains(UiStateMask::FOCUS_VISIBLE));
    assert!(focused.contains(UiStateMask::RESTING));

    let pressed = build_state_mask(StateFlags {
        hovered: true,
        pressed: true,
        ..StateFlags::default()
    });
    assert!(pressed.contains(UiStateMask::PRESSED));
    assert!(pressed.contains(UiStateMask::HOVERED));
    assert!(!pressed.contains(UiStateMask::RESTING));

    let selected_expanded = build_state_mask(StateFlags {
        selected: true,
        expanded: true,
        ..StateFlags::default()
    });
    assert!(selected_expanded.contains(UiStateMask::SELECTED));
    assert!(selected_expanded.contains(UiStateMask::EXPANDED));

    let disabled = build_state_mask(StateFlags {
        hovered: true,
        focus_visible: true,
        pressed: true,
        disabled: true,
        ..StateFlags::default()
    });
    assert!(disabled.contains(UiStateMask::DISABLED));
    assert!(!disabled.contains(UiStateMask::HOVERED));
    assert!(!disabled.contains(UiStateMask::FOCUS_VISIBLE));
    assert!(!disabled.contains(UiStateMask::PRESSED));
    assert!(!disabled.contains(UiStateMask::RESTING));

    let loading = build_state_mask(StateFlags {
        pressed: true,
        loading: true,
        ..StateFlags::default()
    });
    assert!(loading.contains(UiStateMask::LOADING));
    assert!(!loading.contains(UiStateMask::PRESSED));
    assert!(!loading.contains(UiStateMask::RESTING));

    let invalid_success = build_state_mask(StateFlags {
        invalid: true,
        success: true,
        ..StateFlags::default()
    });
    assert!(invalid_success.contains(UiStateMask::INVALID));
    assert!(invalid_success.contains(UiStateMask::SUCCESS));
}

#[test]
fn hit_slop_midpoint_clamp_has_zero_neighbor_overlap() {
    let small = UiRect::new(10.0, 10.0, 16.0, 16.0);
    let expanded = expand_hit_rect(small, TARGET_HIT_SLOP_PX);
    assert!((expanded.w - TARGET_HIT_SLOP_PX).abs() < 1e-4);
    assert!((expanded.h - TARGET_HIT_SLOP_PX).abs() < 1e-4);

    let mut rects = Vec::new();
    let mut layers = Vec::new();
    for row in 0..4 {
        for col in 0..4 {
            rects.push(UiRect::new(
                10.0 + (col as f32) * 24.0,
                10.0 + (row as f32) * 24.0,
                16.0,
                16.0,
            ));
            layers.push(0);
        }
    }
    let resolved = resolve_hit_rects(&rects, &layers, TARGET_HIT_SLOP_PX);
    assert_eq!(resolved.len(), rects.len());

    for (idx, (vis, hit)) in rects.iter().zip(resolved.iter()).enumerate() {
        assert!(hit.x <= vis.x + 1e-4, "node {idx} shrank left edge");
        assert!(hit.right() >= vis.right() - 1e-4, "node {idx} shrank right edge");
        assert!(hit.y <= vis.y + 1e-4, "node {idx} shrank top edge");
        assert!(hit.bottom() >= vis.bottom() - 1e-4, "node {idx} shrank bottom edge");
    }

    for i in 0..resolved.len() {
        for j in (i + 1)..resolved.len() {
            assert!(
                !resolved[i].intersects(resolved[j]),
                "hit rects {i} and {j} overlap: {:?} vs {:?}",
                resolved[i],
                resolved[j]
            );
        }
    }

    let pair = [
        UiRect::new(0.0, 0.0, 16.0, 16.0),
        UiRect::new(24.0, 0.0, 16.0, 16.0),
    ];
    let pair_resolved = resolve_hit_rects(&pair, &[0, 0], MIN_HIT_SLOP_PX);
    assert!((pair_resolved[0].right() - 20.0).abs() < 1e-4);
    assert!((pair_resolved[1].x - 20.0).abs() < 1e-4);
    assert!((pair_resolved[0].h - MIN_HIT_SLOP_PX).abs() < 1e-4);

    let diff_layers = resolve_hit_rects(&pair, &[0, 10], MIN_HIT_SLOP_PX);
    assert!((diff_layers[0].w - MIN_HIT_SLOP_PX).abs() < 1e-4);
    assert!((diff_layers[1].w - MIN_HIT_SLOP_PX).abs() < 1e-4);
}

#[test]
fn hit_test_layer_priority_modal_blocking_and_disabled() {
    let mut nodes = vec![
        make_node(1, UiRect::new(0.0, 0.0, 100.0, 40.0), 0, false, false, UiStateMask::RESTING),
        make_node(2, UiRect::new(10.0, 10.0, 40.0, 20.0), 5, false, false, UiStateMask::RESTING),
        make_node(3, UiRect::new(10.0, 10.0, 40.0, 20.0), 5, false, false, UiStateMask::DISABLED),
    ];
    apply_resolved_hit_rects(&mut nodes, MIN_HIT_SLOP_PX);
    assert_eq!(hit_test(&nodes, 20.0, 20.0), Some(UiNodeId(2)));
    assert_eq!(hit_test_with_options(&nodes, 20.0, 20.0, true), Some(UiNodeId(3)));

    nodes.push(make_node(
        10,
        UiRect::new(200.0, 200.0, 100.0, 100.0),
        20,
        true,
        true,
        UiStateMask::RESTING,
    ));
    assert_eq!(hit_test(&nodes, 20.0, 20.0), None);
    assert_eq!(
        hit_test_blocked_by_modal(&nodes, 20.0, 20.0),
        Some((UiNodeId(3), 20))
    );
    assert_eq!(hit_test(&nodes, 250.0, 250.0), Some(UiNodeId(10)));
    assert_eq!(hit_test(&nodes, f32::NAN, 10.0), None);
}

#[test]
fn layout_primitives_are_deterministic_and_finite() {
    let outer = UiRect::new(10.0, 20.0, 400.0, 200.0);
    let inner = inset(outer, Padding::xy(10.0, 20.0));
    assert_eq!(inner, UiRect::new(20.0, 40.0, 380.0, 160.0));

    let items = [
        StackItem::fixed(80.0, Some(40.0)),
        StackItem::flex(1.0, 50.0, None),
        StackItem::flex(2.0, 50.0, None),
    ];
    let laid = layout_stack(inner, Axis::Horizontal, Align::Center, 10.0, &items);
    assert_eq!(laid.len(), 3);
    assert!((laid[0].w - 80.0).abs() < 1e-4);
    assert!((laid[0].y - 100.0).abs() < 1e-4);
    assert!((laid[1].w - (280.0 / 3.0)).abs() < 1e-3);
    assert!((laid[2].w - (560.0 / 3.0)).abs() < 1e-3);

    let centered = align_rect(outer, [100.0, 50.0], Align::Center, Align::End);
    assert_eq!(centered, UiRect::new(160.0, 170.0, 100.0, 50.0));

    let constraints = EdgeConstraints {
        min_w: 40.0,
        max_w: 120.0,
        min_h: 20.0,
        max_h: 80.0,
    };
    let clamped = constraints.clamp_rect(UiRect::new(f32::NAN, 5.0, 10.0, 500.0));
    assert_eq!(clamped, UiRect::new(0.0, 5.0, 40.0, 80.0));

    let viewport = UiRect::new(0.0, 0.0, 800.0, 600.0);
    let bottom_anchor = UiRect::new(720.0, 540.0, 60.0, 30.0);
    let popup = layout_anchored(bottom_anchor, [160.0, 100.0], Anchor::BottomLeft, [0.0, 4.0], viewport, 8.0);
    assert!(popup.y + popup.h <= viewport.bottom() - 8.0 + 1e-4);
    assert!(popup.y < bottom_anchor.y);
    assert!(popup.right() <= viewport.right() - 8.0 + 1e-4);
}

#[test]
fn focus_traversal_pointer_vs_keyboard_modal_trap_and_escape_return() {
    let mut nodes = vec![
        make_node(1, UiRect::new(0.0, 0.0, 80.0, 30.0), 0, false, false, UiStateMask::RESTING),
        make_node(2, UiRect::new(100.0, 0.0, 80.0, 30.0), 0, false, false, UiStateMask::DISABLED),
        make_node(3, UiRect::new(200.0, 0.0, 80.0, 30.0), 0, false, false, UiStateMask::RESTING),
        make_node(4, UiRect::new(0.0, 80.0, 80.0, 30.0), 0, false, false, UiStateMask::RESTING),
    ];
    let mut focus = FocusManager::new();
    let mut fates = UiFateLog::default();

    assert_eq!(
        focus.focus_by_pointer(UiNodeId(1), &nodes, Some(&mut fates)),
        FocusAction::Moved(UiNodeId(1))
    );
    assert_eq!(focus.focused(), Some(UiNodeId(1)));
    assert!(!focus.is_focus_visible(UiNodeId(1)));

    assert_eq!(
        focus.focus_by_keyboard(UiNodeId(2), &nodes, Some(&mut fates)),
        FocusAction::RejectedDisabled(UiNodeId(2))
    );
    assert_eq!(fates.entries().last().unwrap().kind, UiFateKind::FocusRejectedDisabled);

    assert_eq!(
        focus.handle_key(UiKey::Tab, &nodes, Some(&mut fates)),
        FocusAction::Moved(UiNodeId(3))
    );
    assert!(focus.is_focus_visible(UiNodeId(3)));
    focus.apply_focus_mask(&mut nodes);
    assert!(nodes[2].state.contains(UiStateMask::FOCUS_VISIBLE));
    assert!(!nodes[0].state.contains(UiStateMask::FOCUS_VISIBLE));

    assert_eq!(
        focus.handle_key(UiKey::BackTab, &nodes, Some(&mut fates)),
        FocusAction::Moved(UiNodeId(1))
    );
    assert_eq!(
        focus.handle_key(UiKey::ArrowDown, &nodes, Some(&mut fates)),
        FocusAction::Moved(UiNodeId(4))
    );

    nodes.push(make_node(20, UiRect::new(50.0, 50.0, 120.0, 30.0), 20, true, true, UiStateMask::RESTING));
    nodes.push(make_node(21, UiRect::new(50.0, 90.0, 120.0, 30.0), 20, true, true, UiStateMask::RESTING));
    focus.push_layer(FocusLayer {
        layer_id: 20,
        modal: true,
        return_to: Some(UiNodeId(4)),
    });

    assert_eq!(
        focus.focus_by_pointer(UiNodeId(1), &nodes, Some(&mut fates)),
        FocusAction::BlockedByModal { layer_id: 20 }
    );
    assert_eq!(fates.entries().last().unwrap().kind, UiFateKind::TrapBlockedLowerLayer);

    assert_eq!(
        focus.handle_key(UiKey::Tab, &nodes, Some(&mut fates)),
        FocusAction::Moved(UiNodeId(20))
    );
    assert_eq!(
        focus.handle_key(UiKey::Tab, &nodes, Some(&mut fates)),
        FocusAction::Moved(UiNodeId(21))
    );
    assert_eq!(
        focus.handle_key(UiKey::Tab, &nodes, Some(&mut fates)),
        FocusAction::Moved(UiNodeId(20))
    );

    assert_eq!(
        focus.handle_key(UiKey::Escape, &nodes, Some(&mut fates)),
        FocusAction::DismissedModal {
            layer_id: 20,
            returned_to: Some(UiNodeId(4)),
        }
    );
    assert_eq!(focus.focused(), Some(UiNodeId(4)));
    assert!(focus.is_focus_visible(UiNodeId(4)));
    assert_eq!(fates.entries().last().unwrap().kind, UiFateKind::ModalDismissed);
}

#[test]
fn button_toggle_and_hold_button_behaviors() {
    let bounds = UiRect::new(0.0, 0.0, 100.0, 40.0);
    let mut fates = UiFateLog::default();

    let mut btn = ButtonBehavior::new(UiNodeId(1), 0);
    assert!(btn.state_mask().contains(UiStateMask::RESTING));

    btn.handle_event(UiEvent::PointerMove { x: 20.0, y: 20.0 }, bounds, Some(&mut fates));
    assert!(btn.state_mask().contains(UiStateMask::HOVERED));

    let down = btn.handle_event(UiEvent::PointerDown { x: 20.0, y: 20.0, button: 0 }, bounds, Some(&mut fates));
    assert!(down.consumed);
    assert!(btn.state_mask().contains(UiStateMask::PRESSED));

    let slide_off = btn.handle_event(UiEvent::PointerUp { x: 250.0, y: 20.0, button: 0 }, bounds, Some(&mut fates));
    assert!(slide_off.consumed);
    assert!(slide_off.activated.is_empty());

    btn.handle_event(UiEvent::PointerDown { x: 20.0, y: 20.0, button: 0 }, bounds, Some(&mut fates));
    let up = btn.handle_event(UiEvent::PointerUp { x: 25.0, y: 25.0, button: 0 }, bounds, Some(&mut fates));
    assert_eq!(up.activated, vec![UiNodeId(1)]);

    btn.set_focused(true, true);
    let key_act = btn.handle_event(UiEvent::KeyDown(UiKey::Space), bounds, Some(&mut fates));
    assert_eq!(key_act.activated, vec![UiNodeId(1)]);
    btn.handle_event(UiEvent::KeyUp(UiKey::Space), bounds, Some(&mut fates));
    assert!(!btn.state_mask().contains(UiStateMask::PRESSED));

    btn.set_loading(true);
    let loading_act = btn.handle_event(UiEvent::KeyDown(UiKey::Enter), bounds, Some(&mut fates));
    assert!(loading_act.consumed);
    assert!(loading_act.activated.is_empty());
    assert!(btn.state_mask().contains(UiStateMask::LOADING));
    btn.set_loading(false);

    btn.set_disabled(true);
    let dis_act = btn.handle_event(UiEvent::PointerDown { x: 10.0, y: 10.0, button: 0 }, bounds, Some(&mut fates));
    assert!(dis_act.consumed);
    assert!(dis_act.activated.is_empty());
    assert!(btn.state_mask().contains(UiStateMask::DISABLED));
    assert_eq!(fates.entries().last().unwrap().kind, UiFateKind::FocusRejectedDisabled);

    let mut toggle = ToggleBehavior::new(UiNodeId(2), 0, false);
    assert!(!toggle.state_mask().contains(UiStateMask::SELECTED));
    toggle.handle_event(UiEvent::PointerDown { x: 10.0, y: 10.0, button: 0 }, bounds, Some(&mut fates));
    let t1 = toggle.handle_event(UiEvent::PointerUp { x: 10.0, y: 10.0, button: 0 }, bounds, Some(&mut fates));
    assert_eq!(t1.activated, vec![UiNodeId(2)]);
    assert!(toggle.selected);
    assert!(toggle.state_mask().contains(UiStateMask::SELECTED));

    toggle.set_focused(true, true);
    let t2 = toggle.handle_event(UiEvent::KeyDown(UiKey::Enter), bounds, Some(&mut fates));
    assert_eq!(t2.activated, vec![UiNodeId(2)]);
    assert!(!toggle.selected);

    let mut hold = HoldButtonBehavior::new(UiNodeId(3), 0, DEFAULT_HOLD_DURATION_MS);
    hold.handle_event(UiEvent::PointerDown { x: 10.0, y: 10.0, button: 0 }, bounds, Some(&mut fates));
    hold.handle_event(UiEvent::Tick { dt_ms: 200 }, bounds, Some(&mut fates));
    assert!(hold.progress() > 0.4);
    hold.handle_event(UiEvent::PointerMove { x: 500.0, y: 10.0 }, bounds, Some(&mut fates));
    assert_eq!(hold.elapsed_ms, 0);

    hold.button.set_focused(true, true);
    hold.handle_event(UiEvent::KeyDown(UiKey::Space), bounds, Some(&mut fates));
    let mid = hold.handle_event(UiEvent::Tick { dt_ms: 300 }, bounds, Some(&mut fates));
    assert!(mid.activated.is_empty());
    let done = hold.handle_event(UiEvent::Tick { dt_ms: 150 }, bounds, Some(&mut fates));
    assert_eq!(done.activated, vec![UiNodeId(3)]);
    assert!(hold.state_mask().contains(UiStateMask::SUCCESS));
}

#[test]
fn slider_and_split_pane_behaviors() {
    let mut fates = UiFateLog::default();
    let h_bounds = UiRect::new(100.0, 10.0, 200.0, 24.0);
    let mut slider = SliderBehavior::new(UiNodeId(10), 0, Axis::Horizontal, 0.0, 100.0, 5.0);

    slider.handle_event(UiEvent::PointerDown { x: 152.0, y: 20.0, button: 0 }, h_bounds, Some(&mut fates));
    assert!((slider.value - 25.0).abs() < 1e-4);

    slider.handle_event(UiEvent::PointerMove { x: 250.0, y: 20.0 }, h_bounds, Some(&mut fates));
    assert!((slider.value - 75.0).abs() < 1e-4);
    slider.handle_event(UiEvent::PointerUp { x: 250.0, y: 20.0, button: 0 }, h_bounds, Some(&mut fates));
    assert!(!slider.dragging);

    slider.handle_event(UiEvent::KeyDown(UiKey::ArrowRight), h_bounds, Some(&mut fates));
    assert!((slider.value - 80.0).abs() < 1e-4);
    slider.handle_event(UiEvent::KeyDown(UiKey::BumperLeft), h_bounds, Some(&mut fates));
    assert!((slider.value - 30.0).abs() < 1e-4);
    slider.handle_event(UiEvent::KeyDown(UiKey::BumperLeft), h_bounds, Some(&mut fates));
    assert!((slider.value - 0.0).abs() < 1e-4);

    let v_bounds = UiRect::new(0.0, 0.0, 24.0, 100.0);
    let mut v_slider = SliderBehavior::new(UiNodeId(11), 0, Axis::Vertical, 0.0, 10.0, 1.0);
    v_slider.handle_event(UiEvent::PointerDown { x: 12.0, y: 20.0, button: 0 }, v_bounds, None);
    assert!((v_slider.value - 8.0).abs() < 1e-4);

    let pane_bounds = UiRect::new(0.0, 0.0, 508.0, 300.0);
    let mut split = SplitPaneBehavior::new(UiNodeId(12), 0, Axis::Horizontal, 0.5, 100.0, 150.0);
    let initial = split.layout(pane_bounds);
    assert!((initial.first.w - 250.0).abs() < 1e-3);

    split.handle_event(
        UiEvent::PointerDown { x: 254.0, y: 100.0, button: 0 },
        pane_bounds,
        Some(&mut fates),
    );
    split.handle_event(
        UiEvent::PointerMove { x: 20.0, y: 100.0 },
        pane_bounds,
        Some(&mut fates),
    );
    assert!((split.layout(pane_bounds).first.w - 100.0).abs() < 1e-3);

    split.handle_event(
        UiEvent::PointerMove { x: 490.0, y: 100.0 },
        pane_bounds,
        Some(&mut fates),
    );
    assert!((split.layout(pane_bounds).first.w - 350.0).abs() < 1e-3);
    split.handle_event(UiEvent::PointerUp { x: 490.0, y: 100.0, button: 0 }, pane_bounds, None);

    split.handle_event(UiEvent::KeyDown(UiKey::ArrowLeft), pane_bounds, Some(&mut fates));
    assert!((split.layout(pane_bounds).first.w - 334.0).abs() < 1e-3);
}

#[test]
fn tabs_segmented_select_menu_and_slot_tile_behaviors() {
    let mut fates = UiFateLog::default();
    let tab_rects = [
        UiRect::new(0.0, 0.0, 80.0, 32.0),
        UiRect::new(80.0, 0.0, 80.0, 32.0),
        UiRect::new(160.0, 0.0, 80.0, 32.0),
    ];

    let mut tabs = TabsBehavior::new(UiNodeId(20), 0, 3, true);
    tabs.set_focused(true, true);
    tabs.handle_event(UiEvent::KeyDown(UiKey::ArrowLeft), &tab_rects, Some(&mut fates));
    assert_eq!(tabs.selected, 2);
    assert!(tabs.tab_state_mask(2).contains(UiStateMask::SELECTED));
    assert!(!tabs.tab_state_mask(0).contains(UiStateMask::SELECTED));

    let mut clamped_tabs = TabsBehavior::new(UiNodeId(21), 0, 3, false);
    clamped_tabs.set_focused(true, true);
    clamped_tabs.handle_event(UiEvent::KeyDown(UiKey::ArrowLeft), &tab_rects, None);
    assert_eq!(clamped_tabs.selected, 0);

    let mut seg = SegmentedSwitchBehavior::new(UiNodeId(22), 0, 2);
    seg.handle_event(UiEvent::PointerDown { x: 90.0, y: 10.0, button: 0 }, &tab_rects[..2], None);
    assert_eq!(seg.selected(), 1);
    assert!(seg.segment_state_mask(1).contains(UiStateMask::SELECTED));

    let trigger = UiRect::new(0.0, 0.0, 120.0, 32.0);
    let options = [
        UiRect::new(0.0, 36.0, 120.0, 28.0),
        UiRect::new(0.0, 64.0, 120.0, 28.0),
        UiRect::new(0.0, 92.0, 120.0, 28.0),
    ];
    let mut select = SelectBehavior::new(UiNodeId(23), 5, 3);
    select.set_focused(true, true);
    select.handle_event(UiEvent::KeyDown(UiKey::Enter), trigger, &options, Some(&mut fates));
    assert!(select.expanded);
    assert!(select.state_mask().contains(UiStateMask::EXPANDED));
    select.handle_event(UiEvent::KeyDown(UiKey::ArrowDown), trigger, &options, None);
    select.handle_event(UiEvent::KeyDown(UiKey::Enter), trigger, &options, Some(&mut fates));
    assert_eq!(select.selected, Some(1));
    assert!(!select.expanded);

    select.handle_event(UiEvent::KeyDown(UiKey::Space), trigger, &options, None);
    select.handle_event(UiEvent::KeyDown(UiKey::ArrowDown), trigger, &options, None);
    select.handle_event(UiEvent::KeyDown(UiKey::Escape), trigger, &options, Some(&mut fates));
    assert!(!select.expanded);
    assert_eq!(select.selected, Some(1));
    assert_eq!(fates.entries().last().unwrap().kind, UiFateKind::MenuCanceled);

    let mut menu = MenuBehavior::new(
        UiNodeId(24),
        10,
        vec![UiNodeId(100), UiNodeId(101), UiNodeId(102)],
    );
    menu.set_item_disabled(1, true);
    menu.open();
    assert_eq!(menu.focused_index, Some(0));
    menu.handle_event(UiEvent::KeyDown(UiKey::ArrowDown), &options, Some(&mut fates));
    assert_eq!(menu.focused_index, Some(2));
    let act = menu.handle_event(UiEvent::KeyDown(UiKey::Enter), &options, Some(&mut fates));
    assert_eq!(act.activated, vec![UiNodeId(102)]);
    assert!(!menu.expanded);

    menu.open();
    let bad = menu.handle_event(UiEvent::PointerDown { x: 10.0, y: 70.0, button: 0 }, &options, Some(&mut fates));
    assert!(bad.activated.is_empty());
    assert!(menu.expanded);
    assert_eq!(fates.entries().last().unwrap().kind, UiFateKind::FocusRejectedDisabled);
    menu.handle_event(UiEvent::KeyDown(UiKey::Escape), &options, Some(&mut fates));
    assert!(!menu.expanded);

    let mut tile = SlotTileBehavior::new(UiNodeId(25), 0);
    let tile_rect = UiRect::new(0.0, 0.0, 64.0, 64.0);
    let (_, hover_act) = tile.handle_event(UiEvent::PointerMove { x: 20.0, y: 20.0 }, tile_rect, None);
    assert_eq!(hover_act, SlotTileAction::HoverPreview);
    tile.handle_event(UiEvent::PointerDown { x: 20.0, y: 20.0, button: 0 }, tile_rect, None);
    let (_, click1) = tile.handle_event(UiEvent::PointerUp { x: 20.0, y: 20.0, button: 0 }, tile_rect, None);
    assert_eq!(click1, SlotTileAction::Select);
    tile.handle_event(UiEvent::Tick { dt_ms: 100 }, tile_rect, None);
    tile.handle_event(UiEvent::PointerDown { x: 20.0, y: 20.0, button: 0 }, tile_rect, None);
    let (_, click2) = tile.handle_event(UiEvent::PointerUp { x: 20.0, y: 20.0, button: 0 }, tile_rect, None);
    assert_eq!(click2, SlotTileAction::DrillIn);
}

#[test]
fn dialog_drawer_popover_tooltip_and_toast_behaviors() {
    let mut fates = UiFateLog::default();
    let mut focus = FocusManager::new();
    let nodes = vec![
        make_node(1, UiRect::new(0.0, 0.0, 80.0, 30.0), 0, false, false, UiStateMask::RESTING),
        make_node(30, UiRect::new(100.0, 100.0, 200.0, 150.0), 20, true, true, UiStateMask::RESTING),
        make_node(31, UiRect::new(120.0, 180.0, 80.0, 30.0), 20, true, true, UiStateMask::RESTING),
    ];
    focus.focus_by_keyboard(UiNodeId(1), &nodes[..1], None);

    let mut dialog = DialogBehavior::new(UiNodeId(30), 20, true);
    let dialog_bounds = UiRect::new(100.0, 100.0, 200.0, 150.0);
    dialog.open(&mut focus);
    assert!(dialog.open);
    assert!(dialog.state_mask().contains(UiStateMask::EXPANDED));

    dialog.handle_event(UiEvent::KeyDown(UiKey::Tab), dialog_bounds, &mut focus, &nodes, Some(&mut fates));
    assert_eq!(focus.focused(), Some(UiNodeId(30)));
    dialog.handle_event(UiEvent::KeyDown(UiKey::Tab), dialog_bounds, &mut focus, &nodes, Some(&mut fates));
    assert_eq!(focus.focused(), Some(UiNodeId(31)));
    dialog.handle_event(UiEvent::PointerDown { x: 5.0, y: 5.0, button: 0 }, dialog_bounds, &mut focus, &nodes, Some(&mut fates));
    assert_eq!(fates.entries().last().unwrap().kind, UiFateKind::TrapBlockedLowerLayer);

    dialog.handle_event(UiEvent::KeyDown(UiKey::Escape), dialog_bounds, &mut focus, &nodes, Some(&mut fates));
    assert!(!dialog.open);
    assert_eq!(focus.focused(), Some(UiNodeId(1)));
    assert_eq!(fates.entries().last().unwrap().kind, UiFateKind::ModalDismissed);

    let mut locked_dialog = DialogBehavior::new(UiNodeId(32), 20, false);
    locked_dialog.open(&mut focus);
    locked_dialog.handle_event(UiEvent::KeyDown(UiKey::Escape), dialog_bounds, &mut focus, &nodes, Some(&mut fates));
    assert!(locked_dialog.open);
    locked_dialog.close(&mut focus, None);

    let mut drawer = DrawerBehavior::new(UiNodeId(33), 25, true);
    drawer.handle_event(UiEvent::KeyDown(UiKey::CommandPalette), dialog_bounds, &mut focus, &nodes, None);
    assert!(drawer.dialog.open);
    drawer.handle_event(UiEvent::KeyDown(UiKey::CommandPalette), dialog_bounds, &mut focus, &nodes, None);
    assert!(!drawer.dialog.open);

    let mut popover = PopoverBehavior::new(UiNodeId(34), 15, Anchor::BottomLeft);
    popover.open(Some(UiNodeId(1)));
    let pop_rect = popover.compute_rect(
        UiRect::new(20.0, 20.0, 60.0, 24.0),
        [140.0, 80.0],
        UiRect::new(0.0, 0.0, 800.0, 600.0),
        8.0,
    );
    popover.handle_event(UiEvent::PointerDown { x: 500.0, y: 500.0, button: 0 }, pop_rect, Some(&mut fates));
    assert!(!popover.open);

    popover.open(Some(UiNodeId(1)));
    assert_eq!(
        restore_focus_from_popover(&mut popover, &mut focus, &nodes[..1], Some(&mut fates)),
        FocusAction::Moved(UiNodeId(1))
    );

    let mut tip = TooltipBehavior::new(UiNodeId(35), 30, 400);
    let anchor = UiRect::new(10.0, 10.0, 40.0, 40.0);
    tip.handle_event(UiEvent::PointerMove { x: 20.0, y: 20.0 }, anchor);
    tip.handle_event(UiEvent::Tick { dt_ms: 250 }, anchor);
    assert!(!tip.visible);
    tip.handle_event(UiEvent::Tick { dt_ms: 150 }, anchor);
    assert!(tip.visible);
    tip.handle_event(UiEvent::PointerDown { x: 20.0, y: 20.0, button: 0 }, anchor);
    assert!(!tip.visible);

    tip.set_focused(true);
    tip.handle_event(UiEvent::Tick { dt_ms: 400 }, anchor);
    assert!(tip.visible);
    tip.set_focused(false);
    assert!(!tip.visible);

    let mut toasts = ToastQueueBehavior::new(40, 2);
    assert_eq!(toasts.push(UiNodeId(201), 1000, UiStateMask::SUCCESS), None);
    assert_eq!(toasts.push(UiNodeId(202), 500, UiStateMask::RESTING), None);
    assert_eq!(toasts.push(UiNodeId(203), 1500, UiStateMask::INVALID), Some(UiNodeId(201)));
    assert_eq!(toasts.len(), 2);

    toasts.handle_event(UiEvent::Tick { dt_ms: 500 }, Some(&mut fates));
    assert_eq!(toasts.len(), 1);
    assert_eq!(toasts.items()[0].id, UiNodeId(203));
    assert_eq!(fates.entries().last().unwrap().kind, UiFateKind::ToastExpired);
    assert_eq!(fates.entries().last().unwrap().fate, UiFate::new(UiNodeId(202), 40));

    assert!(toasts.dismiss(UiNodeId(203), Some(&mut fates)));
    assert!(toasts.is_empty());
}

#[test]
fn scroll_area_and_virtual_list_100k_rows_sub_millisecond() {
    let mut fates = UiFateLog::default();
    let bounds = UiRect::new(0.0, 0.0, 300.0, 200.0);
    let mut scroll = ScrollAreaBehavior::new(UiNodeId(40), 0, 200.0, 1000.0);
    assert!((scroll.max_scroll() - 800.0).abs() < 1e-4);
    assert!((scroll.thumb_ratio() - 0.2).abs() < 1e-4);

    scroll.handle_event(UiEvent::PointerMove { x: 50.0, y: 50.0 }, bounds);
    scroll.handle_event(UiEvent::Wheel { dx: 0.0, dy: 250.0 }, bounds);
    assert!((scroll.offset_y - 250.0).abs() < 1e-4);
    scroll.handle_event(UiEvent::Wheel { dx: 0.0, dy: 9999.0 }, bounds);
    assert!((scroll.offset_y - 800.0).abs() < 1e-4);
    scroll.handle_event(UiEvent::Wheel { dx: 0.0, dy: -9999.0 }, bounds);
    assert!((scroll.offset_y - 0.0).abs() < 1e-4);

    let thumb = scroll.thumb_rect(UiRect::new(292.0, 0.0, 8.0, 200.0), 20.0);
    assert!((thumb.h - 40.0).abs() < 1e-4);
    assert!((thumb.y - 0.0).abs() < 1e-4);

    let mut vlist = VirtualListBehavior::new(UiNodeId(41), 0, 100_000, 24.0, 240.0, 2);
    vlist.set_focused(true, true);
    vlist.scroll.set_offset(50_000.0 * 24.0);

    let start = Instant::now();
    let mut total_visible = 0usize;
    for step in 0..1000 {
        vlist.scroll.set_offset(((50_000 + step) as f32) * 24.0);
        let range = vlist.visible_range();
        total_visible += range.len();
    }
    let elapsed_us = start.elapsed().as_micros();
    assert_eq!(total_visible, 1000 * 14);
    assert!(
        elapsed_us < 10_000,
        "1000 virtual range evaluations took {elapsed_us} us"
    );

    vlist.scroll.set_offset(0.0);
    assert_eq!(vlist.visible_range(), 0..12);
    for _ in 0..15 {
        vlist.handle_event(UiEvent::KeyDown(UiKey::ArrowDown), bounds, Some(&mut fates));
    }
    assert_eq!(vlist.selected, Some(14));
    assert!(vlist.visible_range().contains(&14));
    assert!((vlist.scroll.offset_y - (15.0 * 24.0 - 240.0)).abs() < 1e-3);

    let act = vlist.handle_event(UiEvent::KeyDown(UiKey::Enter), bounds, Some(&mut fates));
    assert_eq!(act.activated, vec![UiNodeId(41)]);
    assert_eq!(fates.entries().last().unwrap().kind, UiFateKind::ActionActivated);
}

#[test]
fn telemetry_and_fate_log_ring_behavior() {
    assert_eq!(ABSENT_VALUE_LABEL, "\u{2014}");

    let mut gauge = TelemetryGaugeBehavior::new(0.0, 100.0, 80.0);
    assert_eq!(gauge.normalized(), None);
    gauge.value = Some(110.0);
    assert!(gauge.is_over_limit());
    assert!(gauge.is_warning());
    assert!(gauge.state_mask().contains(UiStateMask::INVALID));

    let mut delta = DeltaBarBehavior::new(0.0, 100.0, true);
    assert_eq!(delta.trend(), DeltaTrend::Absent);
    delta.baseline = Some(40.0);
    delta.staged = Some(65.0);
    assert_eq!(delta.trend(), DeltaTrend::Improved);
    assert!(delta.state_mask().contains(UiStateMask::SUCCESS));
    delta.staged = Some(105.0);
    assert_eq!(delta.trend(), DeltaTrend::OverLimit);
    assert!(delta.state_mask().contains(UiStateMask::INVALID));

    let mut log = UiFateLog::with_capacity(2);
    log.push(UiNodeId(1), 0, UiFateKind::ActionActivated);
    log.push(UiNodeId(2), 5, UiFateKind::MenuCanceled);
    log.push(UiNodeId(3), 20, UiFateKind::ModalDismissed);
    assert_eq!(log.len(), 2);
    assert_eq!(log.dropped_count(), 1);
    assert_eq!(
        log.fates(),
        vec![UiFate::new(UiNodeId(2), 5), UiFate::new(UiNodeId(3), 20)]
    );
}

#[test]
fn subpart_node_and_slot_tile_snap_target_drag_drop_and_inspect() {
    let mut fates = UiFateLog::default();
    let bounds = UiRect::new(0.0, 0.0, 64.0, 64.0);
    let targets = [
        SnapTarget {
            node: UiNodeId(200),
            rect: bounds,
            snap_radius_px: 12.0,
        },
        SnapTarget {
            node: UiNodeId(201),
            rect: UiRect::new(100.0, 0.0, 64.0, 64.0),
            snap_radius_px: 12.0,
        },
        SnapTarget {
            node: UiNodeId(202),
            rect: UiRect::new(220.0, 0.0, 64.0, 64.0),
            snap_radius_px: 12.0,
        },
    ];

    let mut subpart = SubpartNodeBehavior::new(UiNodeId(200), 2).with_parent(UiNodeId(50));
    assert_eq!(subpart.parent, Some(UiNodeId(50)));
    assert!(!subpart.slot.selected);
    assert!(!subpart.inspecting);

    let (hover_d, hover_act) = subpart.handle_event(
        UiEvent::PointerMove { x: 20.0, y: 20.0 },
        bounds,
        &targets,
        Some(&mut fates),
    );
    assert!(!hover_d.consumed);
    assert_eq!(hover_act, SlotTileAction::HoverPreview);
    assert!(subpart.inspecting);
    assert!(!subpart.slot.selected);

    subpart.handle_event(
        UiEvent::PointerMove { x: 400.0, y: 400.0 },
        bounds,
        &targets,
        None,
    );
    assert!(!subpart.inspecting);
    assert!(!subpart.slot.selected);

    subpart.handle_event(
        UiEvent::PointerDown { x: 20.0, y: 20.0, button: 0 },
        bounds,
        &targets,
        Some(&mut fates),
    );
    let (sel_d, sel_act) = subpart.handle_event(
        UiEvent::PointerUp { x: 20.0, y: 20.0, button: 0 },
        bounds,
        &targets,
        Some(&mut fates),
    );
    assert_eq!(sel_d.activated, vec![UiNodeId(200)]);
    assert_eq!(sel_act, SlotTileAction::Select);
    assert!(subpart.slot.selected);

    subpart.handle_event(UiEvent::Tick { dt_ms: 80 }, bounds, &targets, None);
    subpart.handle_event(
        UiEvent::PointerDown { x: 20.0, y: 20.0, button: 0 },
        bounds,
        &targets,
        None,
    );
    let (_, dbl_act) = subpart.handle_event(
        UiEvent::PointerUp { x: 20.0, y: 20.0, button: 0 },
        bounds,
        &targets,
        None,
    );
    assert_eq!(dbl_act, SlotTileAction::DrillIn);

    subpart.set_focused(true, true);
    let (key_d, key_act) = subpart.handle_event(
        UiEvent::KeyDown(UiKey::Enter),
        bounds,
        &targets,
        Some(&mut fates),
    );
    assert_eq!(key_d.activated, vec![UiNodeId(200)]);
    assert_eq!(key_act, SlotTileAction::DrillIn);
    assert!(subpart.state_mask().contains(UiStateMask::FOCUS_VISIBLE));

    subpart.handle_event(
        UiEvent::PointerDown { x: 20.0, y: 20.0, button: 0 },
        bounds,
        &targets,
        None,
    );
    let (_, start_act) = subpart.handle_event(
        UiEvent::PointerMove { x: 92.0, y: 32.0 },
        bounds,
        &targets,
        None,
    );
    assert_eq!(start_act, SlotTileAction::DragStart);
    assert_eq!(subpart.active_snap_target(), Some(UiNodeId(201)));
    let (drop_d, drop_act) = subpart.handle_event(
        UiEvent::PointerUp { x: 92.0, y: 32.0, button: 0 },
        bounds,
        &targets,
        Some(&mut fates),
    );
    assert_eq!(drop_d.activated, vec![UiNodeId(200)]);
    assert_eq!(
        drop_act,
        SlotTileAction::DropCommit {
            source: UiNodeId(200),
            target: UiNodeId(201),
        }
    );

    subpart.handle_event(
        UiEvent::PointerDown { x: 20.0, y: 20.0, button: 0 },
        bounds,
        &targets,
        None,
    );
    subpart.handle_event(
        UiEvent::PointerMove { x: 500.0, y: 500.0 },
        bounds,
        &targets,
        None,
    );
    assert_eq!(subpart.active_snap_target(), None);
    let (cancel_d, cancel_act) = subpart.handle_event(
        UiEvent::PointerUp { x: 500.0, y: 500.0, button: 0 },
        bounds,
        &targets,
        Some(&mut fates),
    );
    assert!(cancel_d.consumed);
    assert!(cancel_d.activated.is_empty());
    assert_eq!(cancel_act, SlotTileAction::DropCanceled);

    subpart.handle_event(
        UiEvent::PointerDown { x: 20.0, y: 20.0, button: 0 },
        bounds,
        &targets,
        None,
    );
    subpart.handle_event(
        UiEvent::PointerMove { x: 110.0, y: 20.0 },
        bounds,
        &targets,
        None,
    );
    let (_, self_drop) = subpart.handle_event(
        UiEvent::PointerUp { x: 20.0, y: 20.0, button: 0 },
        bounds,
        &targets,
        None,
    );
    assert_eq!(self_drop, SlotTileAction::DropCanceled);

    let mut tile = SlotTileBehavior::new(UiNodeId(25), 0);
    tile.handle_event(
        UiEvent::PointerDown { x: 20.0, y: 20.0, button: 0 },
        bounds,
        None,
    );
    tile.handle_event(UiEvent::PointerMove { x: 120.0, y: 20.0 }, bounds, None);
    let (no_target_d, no_target_act) = tile.handle_event(
        UiEvent::PointerUp { x: 120.0, y: 20.0, button: 0 },
        bounds,
        None,
    );
    assert!(no_target_d.consumed);
    assert!(no_target_d.activated.is_empty());
    assert_eq!(no_target_act, SlotTileAction::DropCanceled);

    tile.handle_event_with_targets(
        UiEvent::PointerDown { x: 20.0, y: 20.0, button: 0 },
        bounds,
        &targets,
        None,
    );
    tile.handle_event_with_targets(
        UiEvent::PointerMove { x: 230.0, y: 20.0 },
        bounds,
        &targets,
        None,
    );
    let (snap_d, snap_act) = tile.handle_event_with_targets(
        UiEvent::PointerUp { x: 230.0, y: 20.0, button: 0 },
        bounds,
        &targets,
        Some(&mut fates),
    );
    assert_eq!(snap_d.activated, vec![UiNodeId(25)]);
    assert_eq!(
        snap_act,
        SlotTileAction::DropCommit {
            source: UiNodeId(25),
            target: UiNodeId(202),
        }
    );
}

#[test]
fn popover_and_floating_picker_escape_and_outside_click_restore_focus() {
    let mut fates = UiFateLog::default();
    let mut focus = FocusManager::new();
    let origin = UiNodeId(25);
    let mut nodes = vec![
        make_node(
            origin.0,
            UiRect::new(20.0, 20.0, 64.0, 64.0),
            0,
            false,
            false,
            UiStateMask::RESTING,
        ),
        make_node(
            34,
            UiRect::new(20.0, 90.0, 140.0, 80.0),
            15,
            false,
            true,
            UiStateMask::RESTING,
        ),
    ];
    let viewport = UiRect::new(0.0, 0.0, 800.0, 600.0);

    let mut picker = FloatingPickerBehavior::new(UiNodeId(34), 15, Anchor::BottomLeft);
    let picker_rect = picker.compute_rect(nodes[0].visual_rect, [140.0, 80.0], viewport, 8.0);

    focus.focus_by_pointer(origin, &nodes, None);
    picker.open(Some(origin));
    focus.focus_by_pointer(UiNodeId(34), &nodes, None);
    assert_eq!(focus.focused(), Some(UiNodeId(34)));

    let esc_d = picker.handle_event_with_focus(
        UiEvent::KeyDown(UiKey::Escape),
        picker_rect,
        &mut focus,
        &mut fates,
    );
    assert!(esc_d.consumed);
    assert!(!picker.is_open());
    assert_eq!(focus.focused(), Some(origin));
    assert!(focus.is_focus_visible(origin));
    focus.apply_focus_mask(&mut nodes);
    assert!(nodes[0].state.contains(UiStateMask::FOCUS_VISIBLE));
    assert_eq!(fates.entries().last().unwrap().kind, UiFateKind::ModalDismissed);

    picker.open(Some(origin));
    focus.clear_focus();
    let outside_d = picker.handle_event_with_focus(
        UiEvent::PointerDown { x: 600.0, y: 500.0, button: 0 },
        picker_rect,
        &mut focus,
        &mut fates,
    );
    assert!(outside_d.consumed);
    assert!(!picker.is_open());
    assert_eq!(focus.focused(), Some(origin));
    assert!(focus.is_focus_visible(origin));
    focus.apply_focus_mask(&mut nodes);
    assert!(nodes[0].state.contains(UiStateMask::FOCUS_VISIBLE));

    let mut popover = PopoverBehavior::new(UiNodeId(34), 15, Anchor::BottomLeft);
    popover.open(Some(origin));
    focus.clear_focus();
    let esc_plain = popover.handle_event(
        UiEvent::KeyDown(UiKey::Escape),
        picker_rect,
        Some(&mut fates),
    );
    assert!(esc_plain.consumed);
    assert!(!popover.open);
    assert_eq!(popover.last_return_to, Some(origin));
    assert_eq!(
        restore_focus_from_popover(&mut popover, &mut focus, &nodes, Some(&mut fates)),
        FocusAction::Moved(origin)
    );
    assert_eq!(focus.focused(), Some(origin));
    assert!(focus.is_focus_visible(origin));
    assert_eq!(popover.last_return_to, None);
    assert_eq!(
        restore_focus_from_popover(&mut popover, &mut focus, &nodes, Some(&mut fates)),
        FocusAction::None
    );

    picker.open(Some(origin));
    focus.clear_focus();
    let out_plain = picker.handle_event(
        UiEvent::PointerDown { x: 600.0, y: 500.0, button: 0 },
        picker_rect,
        Some(&mut fates),
    );
    assert!(out_plain.consumed);
    assert!(!picker.is_open());
    assert_eq!(picker.last_return_to(), Some(origin));
    assert_eq!(
        restore_focus_from_floating_picker(&mut picker, &mut focus, &nodes, Some(&mut fates)),
        FocusAction::Moved(origin)
    );
    assert_eq!(focus.focused(), Some(origin));
    assert!(focus.is_focus_visible(origin));
}

#[test]
fn modal_layer_and_dialog_enforce_min_layer_and_consume_background_hotkeys() {
    assert_eq!(MIN_MODAL_LAYER_ID, 20);
    assert_eq!(ModalLayerBehavior::try_new(UiNodeId(50), 19, true), None);
    assert!(ModalLayerBehavior::try_new(UiNodeId(50), 20, true).is_some());

    let mut clamped_modal = ModalLayerBehavior::new(UiNodeId(50), 5, true);
    assert_eq!(clamped_modal.layer_id(), MIN_MODAL_LAYER_ID);

    let mut dialog = DialogBehavior::new(UiNodeId(51), 4, true);
    assert_eq!(dialog.layer_id, MIN_MODAL_LAYER_ID);
    dialog.layer_id = 3;

    let mut focus = FocusManager::new();
    let mut fates = UiFateLog::default();
    let nodes = vec![
        make_node(1, UiRect::new(0.0, 0.0, 80.0, 30.0), 0, false, false, UiStateMask::RESTING),
        make_node(50, UiRect::new(100.0, 100.0, 240.0, 160.0), 20, true, true, UiStateMask::RESTING),
    ];
    let modal_bounds = UiRect::new(100.0, 100.0, 240.0, 160.0);

    focus.focus_by_keyboard(UiNodeId(1), &nodes[..1], None);
    dialog.open(&mut focus);
    assert_eq!(dialog.layer_id, MIN_MODAL_LAYER_ID);
    assert_eq!(focus.active_modal_layer().unwrap().layer_id, MIN_MODAL_LAYER_ID);
    dialog.close(&mut focus, None);

    clamped_modal.open(&mut focus);
    assert!(clamped_modal.is_open());

    let blocked_events = [
        UiEvent::KeyDown(UiKey::CommandPalette),
        UiEvent::KeyDown(UiKey::ArrowLeft),
        UiEvent::KeyDown(UiKey::BumperRight),
        UiEvent::KeyDown(UiKey::Space),
        UiEvent::KeyUp(UiKey::Enter),
    ];
    for ev in blocked_events {
        let count_before = fates.len();
        let d = clamped_modal.handle_event(ev, modal_bounds, &mut focus, &nodes, Some(&mut fates));
        assert!(d.consumed, "modal must consume background key {ev:?}");
        assert_eq!(fates.len(), count_before + 1);
        assert_eq!(
            fates.entries().last().unwrap().kind,
            UiFateKind::TrapBlockedLowerLayer
        );
    }

    let esc = clamped_modal.handle_event(
        UiEvent::KeyDown(UiKey::Escape),
        modal_bounds,
        &mut focus,
        &nodes,
        Some(&mut fates),
    );
    assert!(esc.consumed);
    assert!(!clamped_modal.is_open());
    assert_eq!(focus.focused(), Some(UiNodeId(1)));
    assert!(focus.is_focus_visible(UiNodeId(1)));

    let after_close = clamped_modal.handle_event(
        UiEvent::KeyDown(UiKey::ArrowLeft),
        modal_bounds,
        &mut focus,
        &nodes,
        Some(&mut fates),
    );
    assert!(!after_close.consumed);
}

#[test]
fn scroll_area_inertia_edge_fade_and_preserved_offsets() {
    let bounds = UiRect::new(0.0, 0.0, 300.0, 200.0);
    let non_scrollable = ScrollAreaBehavior::new(UiNodeId(60), 0, 200.0, 150.0);
    assert_eq!(non_scrollable.edge_fade(), (0.0, 0.0));

    let mut scroll = ScrollAreaBehavior::new(UiNodeId(61), 0, 200.0, 1000.0);
    assert_eq!(scroll.edge_fade(), (0.0, 1.0));
    scroll.set_offset(16.0);
    let (top_half, bot_full) = scroll.edge_fade();
    assert!((top_half - 0.5).abs() < 1e-4);
    assert!((bot_full - 1.0).abs() < 1e-4);
    scroll.set_offset(400.0);
    assert_eq!(scroll.edge_fade(), (1.0, 1.0));
    scroll.set_offset(784.0);
    let (top_full, bot_half) = scroll.edge_fade();
    assert!((top_full - 1.0).abs() < 1e-4);
    assert!((bot_half - 0.5).abs() < 1e-4);
    scroll.set_offset(800.0);
    assert_eq!(scroll.edge_fade(), (1.0, 0.0));

    scroll.set_offset(0.0);
    scroll.handle_event(UiEvent::PointerMove { x: 50.0, y: 50.0 }, bounds);
    scroll.handle_event(UiEvent::Wheel { dx: 0.0, dy: 40.0 }, bounds);
    assert!((scroll.offset_y - 40.0).abs() < 1e-4);
    let v0 = scroll.velocity_y;
    assert!(v0 > 0.0);

    let tick1 = scroll.handle_event(UiEvent::Tick { dt_ms: 16 }, bounds);
    assert!(tick1.consumed);
    assert!(scroll.offset_y > 40.0);
    let v1 = scroll.velocity_y;
    assert!(v1 > 0.0 && v1 < v0);

    for _ in 0..80 {
        scroll.handle_event(UiEvent::Tick { dt_ms: 16 }, bounds);
    }
    assert_eq!(scroll.velocity_y, 0.0);
    assert!(scroll.offset_y > 40.0 && scroll.offset_y <= scroll.max_scroll());

    scroll.set_offset(100.0);
    scroll.handle_event(UiEvent::PointerDown { x: 50.0, y: 150.0, button: 0 }, bounds);
    scroll.handle_event(UiEvent::PointerMove { x: 50.0, y: 110.0 }, bounds);
    assert!((scroll.offset_y - 140.0).abs() < 1e-4);
    scroll.handle_event(UiEvent::PointerUp { x: 50.0, y: 110.0, button: 0 }, bounds);
    assert!(scroll.velocity_y > 0.0);
    let pre_coast = scroll.offset_y;
    scroll.handle_event(UiEvent::Tick { dt_ms: 16 }, bounds);
    assert!(scroll.offset_y > pre_coast);

    scroll.set_offset(320.0);
    scroll.save_scroll_offset(1);
    scroll.set_offset(0.0);
    scroll.set_offset(145.0);
    scroll.save_scroll_offset(2);
    assert_eq!(scroll.saved_scroll_offset(1), Some(320.0));
    assert_eq!(scroll.saved_scroll_offset(2), Some(145.0));

    assert!(scroll.restore_scroll_offset(1));
    assert!((scroll.offset_y - 320.0).abs() < 1e-4);
    assert_eq!(scroll.velocity_y, 0.0);
    assert!(scroll.restore_scroll_offset(2));
    assert!((scroll.offset_y - 145.0).abs() < 1e-4);
    assert!(!scroll.restore_scroll_offset(99));
    assert!(scroll.clear_saved_scroll_offset(1));
    assert!(!scroll.restore_scroll_offset(1));
}
