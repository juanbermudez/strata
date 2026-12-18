use core::f32::consts::{PI, TAU};
use glam::{Mat4, Vec3, Vec4};
use strata_core::math::{abs_f32, cos_f32, pow_f32, sin_f32, sqrt_f32};
use strata_core::Pcg32;

use strata_ui::behavior::{
    ABSENT_VALUE_LABEL, ButtonBehavior, DEFAULT_HOLD_DURATION_MS, DeltaBarBehavior, DeltaTrend,
    DrawerBehavior, FloatingPickerBehavior, HoldButtonBehavior, MIN_MODAL_LAYER_ID,
    ModalLayerBehavior, PopoverBehavior, ScrollAreaBehavior, SegmentedSwitchBehavior,
    SlotTileBehavior, SubpartNodeBehavior, TabsBehavior, TelemetryGaugeBehavior, UiEvent,
    VirtualListBehavior,
};
use strata_ui::components::{
    ButtonProps, ComponentFrame, ComponentPalette, ComponentStyle, DeltaBarProps, DrawerEdge,
    DrawerProps, FloatingPickerProps, HoldButtonProps, HoldIndicatorMode, ModalLayerProps,
    PopoverProps, ScrollAreaProps, SlotTileProps, SubpartNodeProps, TelemetryGaugeProps,
    VirtualListRow, blend_rgba, push_button, push_delta_bar, push_drawer, push_floating_picker,
    push_hold_button, push_modal_layer, push_panel, push_popover, push_scroll_area,
    push_segmented_switch, push_slot_tile, push_subpart_node, push_tabs, push_telemetry_gauge,
    push_virtual_list, resolve_slot_tile_group, resolve_subpart_group,
};
use strata_ui::focus::FocusManager;
use strata_ui::hit::MIN_HIT_SLOP_PX;
use strata_ui::layout::Anchor;
use strata_ui::radial::{
    RadialCalloutPlacement, RadialCalloutStyle, RadialLeaderCluster, SocketAnchor3D,
    callout_attach_point, push_radial_callouts, push_radial_callouts_labeled,
};
use strata_ui::tokens::UiThemeTokens;
use strata_ui::{
    ControlVariant, StateAttr, SurfaceRole, UiDrawCmd, UiDrawList, UiNodeId, UiRect, UiStateMask,
};

fn sub2(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

fn cross2(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[1] - a[1] * b[0]
}

fn dist_sq2(a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    dx * dx + dy * dy
}

fn test_point_on_seg(p: [f32; 2], a: [f32; 2], b: [f32; 2], eps: f32) -> bool {
    let ab = sub2(b, a);
    let ap = sub2(p, a);
    let len_sq = ab[0] * ab[0] + ab[1] * ab[1];
    if len_sq <= eps * eps {
        return dist_sq2(p, a) <= eps * eps;
    }
    let len = sqrt_f32(len_sq);
    if abs_f32(cross2(ab, ap)) > eps * len {
        return false;
    }
    let dot = ap[0] * ab[0] + ap[1] * ab[1];
    dot >= -eps * len && dot <= len_sq + eps * len
}

fn test_segments_cross(
    a: [f32; 2],
    b: [f32; 2],
    c: [f32; 2],
    d: [f32; 2],
    allow_shared_ac: bool,
) -> bool {
    let eps = 1e-3_f32;
    if allow_shared_ac && dist_sq2(a, c) <= eps * eps {
        let ab = sub2(b, a);
        let cd = sub2(d, c);
        let ab_len = sqrt_f32(ab[0] * ab[0] + ab[1] * ab[1]);
        let cd_len = sqrt_f32(cd[0] * cd[0] + cd[1] * cd[1]);
        if ab_len <= eps || cd_len <= eps {
            return false;
        }
        let cross = abs_f32(cross2(ab, cd));
        let dot = ab[0] * cd[0] + ab[1] * cd[1];
        return cross <= eps * ab_len.max(cd_len) && dot > 0.0;
    }

    if a[0].max(b[0]) + eps < c[0].min(d[0])
        || c[0].max(d[0]) + eps < a[0].min(b[0])
        || a[1].max(b[1]) + eps < c[1].min(d[1])
        || c[1].max(d[1]) + eps < a[1].min(b[1])
    {
        return false;
    }

    let ab = sub2(b, a);
    let cd = sub2(d, c);
    let o1 = cross2(ab, sub2(c, a));
    let o2 = cross2(ab, sub2(d, a));
    let o3 = cross2(cd, sub2(a, c));
    let o4 = cross2(cd, sub2(b, c));
    let tol_ab = eps * sqrt_f32(ab[0] * ab[0] + ab[1] * ab[1]).max(1.0);
    let tol_cd = eps * sqrt_f32(cd[0] * cd[0] + cd[1] * cd[1]).max(1.0);

    let straddle_ab = (o1 > tol_ab && o2 < -tol_ab) || (o1 < -tol_ab && o2 > tol_ab);
    let straddle_cd = (o3 > tol_cd && o4 < -tol_cd) || (o3 < -tol_cd && o4 > tol_cd);
    if straddle_ab && straddle_cd {
        return true;
    }

    test_point_on_seg(c, a, b, eps)
        || test_point_on_seg(d, a, b, eps)
        || test_point_on_seg(a, c, d, eps)
        || test_point_on_seg(b, c, d, eps)
}

fn test_leaders_cross(p1: &RadialCalloutPlacement, p2: &RadialCalloutPlacement) -> bool {
    let e1 = callout_attach_point(p1);
    let e2 = callout_attach_point(p2);
    test_segments_cross(p1.anchor_px, p1.elbow_px, p2.anchor_px, p2.elbow_px, true)
        || test_segments_cross(p1.anchor_px, p1.elbow_px, p2.elbow_px, e2, false)
        || test_segments_cross(p1.elbow_px, e1, p2.anchor_px, p2.elbow_px, false)
        || test_segments_cross(p1.elbow_px, e1, p2.elbow_px, e2, false)
}

fn aabb_overlaps_strict(a: UiRect, b: UiRect) -> bool {
    let eps = 1e-3_f32;
    a.x + eps < b.right()
        && a.right() > b.x + eps
        && a.y + eps < b.bottom()
        && a.bottom() > b.y + eps
}

fn project_point_screen(view_proj: Mat4, viewport: [f32; 2], p: Vec3) -> [f32; 2] {
    let c = view_proj * Vec4::new(p.x, p.y, p.z, 1.0);
    let nx = (c.x / c.w).clamp(-1.0, 1.0);
    let ny = (c.y / c.w).clamp(-1.0, 1.0);
    [(nx * 0.5 + 0.5) * viewport[0], (0.5 - ny * 0.5) * viewport[1]]
}

#[test]
fn radial_cluster_1000_seeded_camera_poses_zero_crossings_zero_overlaps() {
    let viewports = [[1280.0_f32, 720.0], [1440.0, 900.0], [1920.0, 1080.0]];

    for seed in 0_u64..1000 {
        let mut rng = Pcg32::from_seed(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(17));
        let viewport = viewports[(seed as usize) % viewports.len()];
        let aspect = viewport[0] / viewport[1];

        let az = rng.range_f32(0.0, TAU);
        let el = rng.range_f32(-0.62, 0.62);
        let dist = rng.range_f32(5.2, 10.5);
        let eye = Vec3::new(
            dist * cos_f32(el) * cos_f32(az),
            dist * sin_f32(el),
            dist * cos_f32(el) * sin_f32(az),
        );
        let target = Vec3::new(
            rng.range_f32(-0.25, 0.25),
            rng.range_f32(-0.25, 0.25),
            rng.range_f32(-0.25, 0.25),
        );
        let fov_rad = rng.range_f32(38.0, 58.0) * (PI / 180.0);
        let view = Mat4::look_at_rh(eye, target, Vec3::Y);
        let proj = Mat4::perspective_rh(fov_rad, aspect, 0.1, 100.0);
        let view_proj = proj * view;

        let count = 4 + (rng.range_u32(11) as usize);
        let mut sockets = Vec::with_capacity(count);
        let mut min_x = f32::MAX;
        let mut max_x = f32::MIN;
        let mut min_y = f32::MAX;
        let mut max_y = f32::MIN;

        for idx in 0..count {
            let world_pos = Vec3::new(
                rng.range_f32(-1.35, 1.35),
                rng.range_f32(-1.35, 1.35),
                rng.range_f32(-1.35, 1.35),
            );
            let sc = project_point_screen(view_proj, viewport, world_pos);
            min_x = min_x.min(sc[0]);
            max_x = max_x.max(sc[0]);
            min_y = min_y.min(sc[1]);
            max_y = max_y.max(sc[1]);

            let bw = rng.range_f32(108.0, 168.0);
            let bh = rng.range_f32(24.0, 36.0);
            sockets.push(SocketAnchor3D {
                id: 100 + idx as u32,
                world_pos,
                callout_size: [bw, bh],
            });
        }

        let pad = 12.0_f32;
        let sil_x = (min_x - pad).clamp(210.0, viewport[0] - 250.0);
        let sil_r = (max_x + pad).clamp(sil_x + 40.0, viewport[0] - 210.0);
        let sil_y = (min_y - pad).clamp(48.0, viewport[1] - 96.0);
        let sil_b = (max_y + pad).clamp(sil_y + 40.0, viewport[1] - 48.0);
        let silhouette = UiRect::new(sil_x, sil_y, sil_r - sil_x, sil_b - sil_y);

        let placements = RadialLeaderCluster::solve(view_proj, viewport, silhouette, &sockets);
        assert_eq!(placements.len(), sockets.len(), "seed {seed}: placement count mismatch");

        for (i, p) in placements.iter().enumerate() {
            assert_eq!(p.id, sockets[i].id, "seed {seed}: id order mismatch at {i}");
            assert!(p.anchor_px[0].is_finite() && p.anchor_px[1].is_finite(), "seed {seed}: non-finite anchor");
            assert!(p.elbow_px[0].is_finite() && p.elbow_px[1].is_finite(), "seed {seed}: non-finite elbow");
            assert!(
                p.box_rect.x.is_finite()
                    && p.box_rect.y.is_finite()
                    && p.box_rect.w.is_finite()
                    && p.box_rect.h.is_finite(),
                "seed {seed}: non-finite box_rect"
            );
            assert!(
                p.box_rect.x >= 11.5
                    && p.box_rect.y >= 11.5
                    && p.box_rect.right() <= viewport[0] - 11.5
                    && p.box_rect.bottom() <= viewport[1] - 11.5,
                "seed {seed}: box out of viewport safe bounds: {:?}",
                p.box_rect
            );
            assert!(
                !aabb_overlaps_strict(p.box_rect, silhouette),
                "seed {seed}: box {:?} overlapped silhouette {:?}",
                p.box_rect,
                silhouette
            );
        }

        for i in 0..placements.len() {
            for j in (i + 1)..placements.len() {
                assert!(
                    !aabb_overlaps_strict(placements[i].box_rect, placements[j].box_rect),
                    "seed {seed}: box overlap between {} ({:?}) and {} ({:?})",
                    placements[i].id,
                    placements[i].box_rect,
                    placements[j].id,
                    placements[j].box_rect
                );
                assert!(
                    !test_leaders_cross(&placements[i], &placements[j]),
                    "seed {seed}: leader crossing between {} ({:?}->{:?}->{:?}) and {} ({:?}->{:?}->{:?})",
                    placements[i].id,
                    placements[i].anchor_px,
                    placements[i].elbow_px,
                    callout_attach_point(&placements[i]),
                    placements[j].id,
                    placements[j].anchor_px,
                    placements[j].elbow_px,
                    callout_attach_point(&placements[j])
                );
            }
        }
    }
}

#[test]
fn radial_cluster_degenerate_behind_camera_coincident_and_edge_clamping() {
    let viewport = [1280.0_f32, 720.0];
    let view = Mat4::look_at_rh(Vec3::new(0.0, 1.0, 5.0), Vec3::ZERO, Vec3::Y);
    let proj = Mat4::perspective_rh(50.0 * (PI / 180.0), 1280.0 / 720.0, 0.1, 100.0);
    let view_proj = proj * view;
    let silhouette = UiRect::new(440.0, 160.0, 400.0, 400.0);

    let sockets = [
        SocketAnchor3D {
            id: 1,
            world_pos: Vec3::new(0.0, 1.0, 8.0),
            callout_size: [140.0, 32.0],
        },
        SocketAnchor3D {
            id: 2,
            world_pos: Vec3::new(1.5, 1.0, 5.0),
            callout_size: [140.0, 32.0],
        },
        SocketAnchor3D {
            id: 3,
            world_pos: Vec3::new(-2.0, 1.0, 9.0),
            callout_size: [140.0, 32.0],
        },
        SocketAnchor3D {
            id: 4,
            world_pos: Vec3::new(0.3, 0.2, 0.0),
            callout_size: [140.0, 32.0],
        },
        SocketAnchor3D {
            id: 5,
            world_pos: Vec3::new(0.3, 0.2, 0.0),
            callout_size: [140.0, 32.0],
        },
        SocketAnchor3D {
            id: 6,
            world_pos: Vec3::new(0.3, 0.2, 0.0),
            callout_size: [140.0, 32.0],
        },
        SocketAnchor3D {
            id: 7,
            world_pos: Vec3::new(40.0, 25.0, -2.0),
            callout_size: [140.0, 32.0],
        },
        SocketAnchor3D {
            id: 8,
            world_pos: Vec3::new(-40.0, -25.0, -2.0),
            callout_size: [140.0, 32.0],
        },
    ];

    let placements = RadialLeaderCluster::solve(view_proj, viewport, silhouette, &sockets);
    assert_eq!(placements.len(), sockets.len());

    for p in &placements {
        assert!(p.anchor_px[0].is_finite() && p.anchor_px[1].is_finite());
        assert!(p.elbow_px[0].is_finite() && p.elbow_px[1].is_finite());
        assert!(p.anchor_px[0] >= 0.0 && p.anchor_px[0] <= viewport[0]);
        assert!(p.anchor_px[1] >= 0.0 && p.anchor_px[1] <= viewport[1]);
        assert!(p.box_rect.x >= 11.5 && p.box_rect.right() <= viewport[0] - 11.5);
        assert!(p.box_rect.y >= 11.5 && p.box_rect.bottom() <= viewport[1] - 11.5);
        assert!(!aabb_overlaps_strict(p.box_rect, silhouette));
    }

    for i in 0..placements.len() {
        for j in (i + 1)..placements.len() {
            assert!(!aabb_overlaps_strict(
                placements[i].box_rect,
                placements[j].box_rect
            ));
        }
    }

    assert!(!test_leaders_cross(&placements[3], &placements[4]));
    assert!(!test_leaders_cross(&placements[3], &placements[5]));
    assert!(!test_leaders_cross(&placements[4], &placements[5]));

    let mut draw_list = UiDrawList {
        canvas_size: viewport,
        commands: Vec::new(),
    };
    let style = RadialCalloutStyle::dark();
    push_radial_callouts(&placements, &style, &mut draw_list);
    assert_eq!(draw_list.commands.len(), placements.len() * 4);

    let labels = ["A", "B", "C", "D", "E", "F", "G", "H"];
    let mut labeled_list = UiDrawList {
        canvas_size: viewport,
        commands: Vec::new(),
    };
    push_radial_callouts_labeled(
        &placements,
        &labels,
        &RadialCalloutStyle::light(),
        [0.1, 0.1, 0.1, 1.0],
        12.0,
        &mut labeled_list,
    );
    assert_eq!(labeled_list.commands.len(), placements.len() * 5);
}

#[test]
fn radial_cluster_wide_silhouette_uses_top_bottom_rails_without_overlap() {
    let viewport = [1280.0_f32, 720.0];
    let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 6.0), Vec3::ZERO, Vec3::Y);
    let proj = Mat4::perspective_rh(50.0 * (PI / 180.0), 1280.0 / 720.0, 0.1, 100.0);
    let view_proj = proj * view;
    let wide_silhouette = UiRect::new(24.0, 220.0, 1232.0, 280.0);

    let sockets = [
        SocketAnchor3D {
            id: 1,
            world_pos: Vec3::new(-1.5, 0.8, 0.0),
            callout_size: [140.0, 32.0],
        },
        SocketAnchor3D {
            id: 2,
            world_pos: Vec3::new(0.0, 0.6, 0.0),
            callout_size: [140.0, 32.0],
        },
        SocketAnchor3D {
            id: 3,
            world_pos: Vec3::new(1.5, 0.9, 0.0),
            callout_size: [140.0, 32.0],
        },
        SocketAnchor3D {
            id: 4,
            world_pos: Vec3::new(-1.2, -0.7, 0.0),
            callout_size: [140.0, 32.0],
        },
        SocketAnchor3D {
            id: 5,
            world_pos: Vec3::new(1.2, -0.8, 0.0),
            callout_size: [140.0, 32.0],
        },
    ];

    let placements = RadialLeaderCluster::solve(view_proj, viewport, wide_silhouette, &sockets);
    assert_eq!(placements.len(), sockets.len());
    for i in 0..placements.len() {
        assert!(!aabb_overlaps_strict(placements[i].box_rect, wide_silhouette));
        for j in (i + 1)..placements.len() {
            assert!(!aabb_overlaps_strict(
                placements[i].box_rect,
                placements[j].box_rect
            ));
            assert!(!test_leaders_cross(&placements[i], &placements[j]));
        }
    }
}

#[test]
fn button_and_hold_button_emit_press_scale_and_hold_arc_progress() {
    let tokens_motion = UiThemeTokens::default();
    let tokens_reduced = UiThemeTokens::default().with_reduced_motion(true);
    let style = ComponentStyle::dark();
    let rect = UiRect::new(40.0, 40.0, 180.0, 40.0);

    let mut btn = ButtonBehavior::new(UiNodeId(1), 0);
    btn.pressed = true;
    btn.focus_visible = true;

    let mut list_motion = UiDrawList::default();
    push_button(
        rect,
        &btn,
        &ButtonProps::new("Deploy", ControlVariant::Primary),
        &tokens_motion,
        &style,
        &mut list_motion,
    );
    let quad_motion = match list_motion.commands[0] {
        UiDrawCmd::Quad { rect: r, .. } => r,
        _ => panic!("expected Quad first"),
    };
    assert!(quad_motion.w < rect.w);
    assert!(quad_motion.h < rect.h);

    let mut list_reduced = UiDrawList::default();
    push_button(
        rect,
        &btn,
        &ButtonProps::new("Deploy", ControlVariant::Primary),
        &tokens_reduced,
        &style,
        &mut list_reduced,
    );
    let quad_reduced = match list_reduced.commands[0] {
        UiDrawCmd::Quad { rect: r, .. } => r,
        _ => panic!("expected Quad first"),
    };
    assert_eq!(quad_reduced, rect);

    let mut hold = HoldButtonBehavior::new(UiNodeId(2), 0, DEFAULT_HOLD_DURATION_MS);
    let _ = hold.handle_event(
        UiEvent::PointerDown {
            x: 80.0,
            y: 60.0,
            button: 0,
        },
        rect,
        None,
    );
    let _ = hold.handle_event(UiEvent::Tick { dt_ms: 225 }, rect, None);

    let mut hold_list = UiDrawList::default();
    let mut hold_props = HoldButtonProps::new("Hold Reset", ControlVariant::Danger);
    hold_props.indicator = HoldIndicatorMode::Both;
    push_hold_button(
        rect,
        &hold,
        &hold_props,
        &tokens_motion,
        &style,
        &mut hold_list,
    );

    let arc_sweep = hold_list.commands.iter().find_map(|cmd| match cmd {
        UiDrawCmd::Arc { sweep_rad, .. } => Some(*sweep_rad),
        _ => None,
    });
    let bar_prog = hold_list.commands.iter().find_map(|cmd| match cmd {
        UiDrawCmd::Bar { progress, .. } => Some(*progress),
        _ => None,
    });
    assert!(arc_sweep.is_some(), "expected Arc for hold progress");
    assert!(abs_f32(arc_sweep.unwrap() - PI) < 0.02);
    assert!(bar_prog.is_some(), "expected Bar for hold progress");
    assert!(abs_f32(bar_prog.unwrap() - 0.5) < 0.01);
}

#[test]
fn segmented_switch_and_tabs_have_zero_px_geometry_shift_on_selection_change() {
    let tokens = UiThemeTokens::default();
    let style = ComponentStyle::light();
    let container = UiRect::new(20.0, 20.0, 360.0, 36.0);

    let mut seg = SegmentedSwitchBehavior::new(UiNodeId(10), 0, 3);
    let seg_labels = ["SIMPLE", "STANDARD", "PRO"];
    let mut seg_out_0 = UiDrawList::default();
    let rects_0 = push_segmented_switch(
        container,
        &seg,
        &seg_labels,
        ControlVariant::Primary,
        &tokens,
        &style,
        &mut seg_out_0,
    );
    seg.tabs.select(2);
    let mut seg_out_2 = UiDrawList::default();
    let rects_2 = push_segmented_switch(
        container,
        &seg,
        &seg_labels,
        ControlVariant::Primary,
        &tokens,
        &style,
        &mut seg_out_2,
    );
    assert_eq!(rects_0, rects_2);

    let mut tabs = TabsBehavior::new(UiNodeId(11), 0, 4, true);
    let tab_labels = ["Overview", "Assembly", "Thermal", "Diagnostics"];
    let mut tabs_out_0 = UiDrawList::default();
    let tab_rects_0 = push_tabs(
        container,
        &tabs,
        &tab_labels,
        ControlVariant::Secondary,
        &tokens,
        &style,
        &mut tabs_out_0,
    );
    tabs.select(3);
    let mut tabs_out_3 = UiDrawList::default();
    let tab_rects_3 = push_tabs(
        container,
        &tabs,
        &tab_labels,
        ControlVariant::Secondary,
        &tokens,
        &style,
        &mut tabs_out_3,
    );
    assert_eq!(tab_rects_0, tab_rects_3);
}

#[test]
fn slot_tile_and_subpart_node_hit_slop_and_inspect_drag_highlights() {
    let tokens = UiThemeTokens::default();
    let style = ComponentStyle::dark();

    let tile_rects = [
        UiRect::new(20.0, 20.0, 120.0, 48.0),
        UiRect::new(150.0, 20.0, 120.0, 48.0),
    ];
    let mut tiles = [
        SlotTileBehavior::new(UiNodeId(20), 0),
        SlotTileBehavior::new(UiNodeId(21), 0),
    ];
    tiles[0].dragging = true;
    tiles[1].selected = true;
    let resolved_tiles = resolve_slot_tile_group(&tile_rects, &tiles, MIN_HIT_SLOP_PX);
    assert_eq!(resolved_tiles.len(), 2);
    assert!(!aabb_overlaps_strict(
        resolved_tiles[0].hit_rect,
        resolved_tiles[1].hit_rect
    ));

    let mut tile_list = UiDrawList::default();
    let mut props = SlotTileProps::new("Mount Alpha");
    props.subtitle = Some("14.2 kg");
    props.badge = Some("+8");
    props.snap_highlighted = true;
    push_slot_tile(
        tile_rects[0],
        &tiles[0],
        &props,
        &tokens,
        &style,
        &mut tile_list,
    );
    assert!(tile_list.commands.len() >= 4);

    let pin_rects = [
        UiRect::new(100.0, 100.0, 16.0, 16.0),
        UiRect::new(140.0, 100.0, 16.0, 16.0),
    ];
    let mut pins = [
        SubpartNodeBehavior::new(UiNodeId(30), 1),
        SubpartNodeBehavior::new(UiNodeId(31), 1),
    ];
    pins[0].inspecting = true;
    let resolved_pins = resolve_subpart_group(&pin_rects, &pins, MIN_HIT_SLOP_PX);
    assert!(resolved_pins[0].hit_rect.w >= MIN_HIT_SLOP_PX - 1e-3);
    assert!(resolved_pins[0].hit_rect.h >= MIN_HIT_SLOP_PX - 1e-3);
    assert!(!aabb_overlaps_strict(
        resolved_pins[0].hit_rect,
        resolved_pins[1].hit_rect
    ));

    let mut pin_list = UiDrawList::default();
    push_subpart_node(
        pin_rects[0],
        &pins[0],
        &SubpartNodeProps::new("Core"),
        &tokens,
        &style,
        &mut pin_list,
    );
    assert!(
        pin_list
            .commands
            .iter()
            .any(|cmd| matches!(cmd, UiDrawCmd::Ring { .. })),
        "inspecting SubpartNode should emit halo Ring"
    );
}

#[test]
fn overlays_picker_popover_modal_drawer_and_panel_emit_cleanly() {
    let tokens = UiThemeTokens::default();
    let style = ComponentStyle::dark();
    let viewport = UiRect::new(0.0, 0.0, 1280.0, 720.0);

    let mut panel_list = UiDrawList::default();
    push_panel(
        &ComponentFrame {
            rect: UiRect::new(10.0, 10.0, 200.0, 120.0),
            attr: StateAttr {
                role: SurfaceRole::Panel,
                variant: ControlVariant::Secondary,
                states: UiStateMask::RESTING.union(UiStateMask::FOCUS_VISIBLE),
                layer: 0,
            },
        },
        &mut panel_list,
    );
    assert_eq!(panel_list.commands.len(), 2);

    let mut picker = FloatingPickerBehavior::new(UiNodeId(40), 15, Anchor::BottomLeft);
    let options = ["Alloy Frame", "Composite Shell", "Ceramic Liner"];
    let mut picker_props = FloatingPickerProps::new(&options, [220.0, 140.0]);
    picker_props.title = Some("Select Component");
    picker_props.selected_index = Some(1);

    let mut out_closed = UiDrawList::default();
    assert!(
        push_floating_picker(
            UiRect::new(1150.0, 650.0, 100.0, 32.0),
            viewport,
            &picker,
            &picker_props,
            &tokens,
            &style,
            &mut out_closed,
        )
        .is_none()
    );
    assert!(out_closed.commands.is_empty());

    picker.open(Some(UiNodeId(20)));
    let mut out_open = UiDrawList::default();
    let placed = push_floating_picker(
        UiRect::new(1150.0, 650.0, 100.0, 32.0),
        viewport,
        &picker,
        &picker_props,
        &tokens,
        &style,
        &mut out_open,
    )
    .expect("open picker should return rect");
    assert!(placed.right() <= viewport.right() - 11.5);
    assert!(placed.bottom() <= viewport.bottom() - 11.5);
    assert!(out_open.commands.len() >= 5);

    let mut popover = PopoverBehavior::new(UiNodeId(41), 15, Anchor::TopCenter);
    popover.open(Some(UiNodeId(20)));
    let mut pop_out = UiDrawList::default();
    let pop_rect = push_popover(
        UiRect::new(400.0, 20.0, 120.0, 32.0),
        viewport,
        &popover,
        &PopoverProps::new("Mass delta preview", [200.0, 72.0]),
        &tokens,
        &style,
        &mut pop_out,
    )
    .expect("open popover should return rect");
    assert!(pop_rect.y >= 11.5);

    let mut focus = FocusManager::new();
    let mut modal = ModalLayerBehavior::new(UiNodeId(42), MIN_MODAL_LAYER_ID, true);
    let mut modal_out = UiDrawList::default();
    assert!(!push_modal_layer(
        viewport,
        UiRect::new(400.0, 200.0, 480.0, 320.0),
        &modal,
        &ModalLayerProps::new("Confirm Reset"),
        &tokens,
        &style,
        &mut modal_out,
    ));
    modal.open(&mut focus);
    assert!(push_modal_layer(
        viewport,
        UiRect::new(400.0, 200.0, 480.0, 320.0),
        &modal,
        &ModalLayerProps::new("Confirm Reset"),
        &tokens,
        &style,
        &mut modal_out,
    ));
    assert!(modal_out.commands.len() >= 4);

    let mut drawer = DrawerBehavior::new(UiNodeId(43), MIN_MODAL_LAYER_ID + 1, true);
    drawer.dialog.open(&mut focus);
    let mut drawer_out = UiDrawList::default();
    let drawer_box = push_drawer(
        viewport,
        &drawer,
        &DrawerProps::new("Command Drawer", DrawerEdge::Right, 340.0),
        &tokens,
        &style,
        &mut drawer_out,
    )
    .expect("open drawer should emit");
    assert_eq!(drawer_box.w, 340.0);
    assert_eq!(drawer_box.right(), viewport.right());
    assert!(drawer_out.commands.len() >= 4);
}

#[test]
fn virtual_list_1000_rows_emits_o_visible_commands_and_scroll_area_fades() {
    let style = ComponentStyle::dark();
    let bounds = UiRect::new(20.0, 20.0, 320.0, 280.0);
    let props = ScrollAreaProps::default();

    let mut scroll = ScrollAreaBehavior::new(UiNodeId(50), 0, bounds.h, 2400.0);
    scroll.set_offset(500.0);
    let mut scroll_list = UiDrawList::default();
    let clip_rect = push_scroll_area(bounds, &scroll, &props, &style, &mut scroll_list);
    assert!(clip_rect.w < bounds.w);
    assert!(scroll_list.commands.len() >= 5);

    let mut vlist = VirtualListBehavior::new(UiNodeId(51), 0, 1000, 28.0, bounds.h, 2);
    vlist.scroll.set_offset(14_000.0);
    vlist.select(504);

    let mut draw_list = UiDrawList::default();
    let mut visited = 0usize;
    let visible = push_virtual_list(
        bounds,
        &vlist,
        &props,
        &style,
        |idx| {
            visited += 1;
            let detail = if idx % 2 == 0 { Some("12.4 kg") } else { None };
            VirtualListRow {
                label: "Component Row",
                detail,
                disabled: false,
            }
        },
        &mut draw_list,
    );

    assert!(visible.len() <= 16, "expected O(visible) slice, got {}", visible.len());
    assert_eq!(visited, visible.len());
    assert!(
        draw_list.commands.len() <= 60,
        "1000-row virtual list emitted too many draw commands: {}",
        draw_list.commands.len()
    );
}

#[test]
fn telemetry_gauge_and_delta_bar_tabular_nums_absent_label_and_zero_shift_warning() {
    let style = ComponentStyle::dark();
    let rect = UiRect::new(30.0, 30.0, 260.0, 68.0);

    let gauge_absent = TelemetryGaugeBehavior::new(0.0, 100.0, 80.0);
    let mut out_absent = UiDrawList::default();
    let layout_absent = push_telemetry_gauge(
        rect,
        &gauge_absent,
        &TelemetryGaugeProps::new("Core Temp"),
        &style,
        &mut out_absent,
    );
    assert!(out_absent.commands.iter().any(|cmd| match cmd {
        UiDrawCmd::TextRun {
            text,
            tabular_nums,
            ..
        } => text == ABSENT_VALUE_LABEL && *tabular_nums,
        _ => false,
    }));

    let absent_gauge_x = out_absent
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            UiDrawCmd::TextRun { origin, text, .. } if text == ABSENT_VALUE_LABEL => Some(origin[0]),
            _ => None,
        })
        .expect("absent gauge readout");
    let mut gauge_one = TelemetryGaugeBehavior::new(0.0, 100.0, 80.0);
    gauge_one.value = Some(0.0);
    let mut one_props = TelemetryGaugeProps::new("Core Temp");
    one_props.value_text = Some("0");
    let mut out_one = UiDrawList::default();
    push_telemetry_gauge(rect, &gauge_one, &one_props, &style, &mut out_one);
    let one_glyph_gauge_x = out_one
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            UiDrawCmd::TextRun { origin, text, .. } if text == "0" => Some(origin[0]),
            _ => None,
        })
        .expect("single-glyph gauge readout");
    assert!(
        abs_f32(absent_gauge_x - one_glyph_gauge_x) < 1e-4,
        "absent em-dash x ({absent_gauge_x}) should match 1-glyph x ({one_glyph_gauge_x})"
    );

    let mut gauge_warn = TelemetryGaugeBehavior::new(0.0, 100.0, 80.0);
    gauge_warn.value = Some(92.5);
    let mut out_warn = UiDrawList::default();
    let layout_warn = push_telemetry_gauge(
        rect,
        &gauge_warn,
        &TelemetryGaugeProps::new("Core Temp"),
        &style,
        &mut out_warn,
    );
    assert_eq!(layout_absent, layout_warn);

    let mut gauge_over = TelemetryGaugeBehavior::new(0.0, 100.0, 80.0);
    gauge_over.value = Some(115.0);
    let mut out_over = UiDrawList::default();
    let layout_over = push_telemetry_gauge(
        rect,
        &gauge_over,
        &TelemetryGaugeProps::new("Core Temp"),
        &style,
        &mut out_over,
    );
    assert_eq!(layout_absent, layout_over);
    assert!(out_over.commands.iter().any(|cmd| match cmd {
        UiDrawCmd::TextRun {
            origin,
            tabular_nums,
            text,
            ..
        } => {
            *tabular_nums
                && text == "LIMIT EXCEEDED"
                && origin[1] >= layout_over.warning_slot_rect.y - 0.5
        }
        _ => false,
    }));

    let mut delta = DeltaBarBehavior::new(0.0, 100.0, true);
    let mut delta_absent_out = UiDrawList::default();
    let d_layout_0 = push_delta_bar(
        rect,
        &delta,
        &DeltaBarProps::new("Power Budget"),
        &style,
        &mut delta_absent_out,
    );
    assert!(delta_absent_out.commands.iter().any(|cmd| match cmd {
        UiDrawCmd::TextRun {
            text,
            tabular_nums,
            ..
        } => text == ABSENT_VALUE_LABEL && *tabular_nums,
        _ => false,
    }));
    let absent_delta_x = delta_absent_out
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            UiDrawCmd::TextRun { origin, text, .. } if text == ABSENT_VALUE_LABEL => Some(origin[0]),
            _ => None,
        })
        .expect("absent delta readout");
    let mut delta_one = DeltaBarBehavior::new(0.0, 100.0, true);
    delta_one.staged = Some(0.0);
    let mut delta_one_props = DeltaBarProps::new("Power Budget");
    delta_one_props.value_text = Some("0");
    let mut delta_one_out = UiDrawList::default();
    push_delta_bar(rect, &delta_one, &delta_one_props, &style, &mut delta_one_out);
    let one_glyph_delta_x = delta_one_out
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            UiDrawCmd::TextRun { origin, text, .. } if text == "0" => Some(origin[0]),
            _ => None,
        })
        .expect("single-glyph delta readout");
    assert!(
        abs_f32(absent_delta_x - one_glyph_delta_x) < 1e-4,
        "absent delta em-dash x ({absent_delta_x}) should match 1-glyph x ({one_glyph_delta_x})"
    );

    delta.baseline = Some(50.0);
    delta.staged = Some(75.0);
    assert_eq!(delta.trend(), DeltaTrend::Improved);
    let mut delta_imp_out = UiDrawList::default();
    let d_layout_1 = push_delta_bar(
        rect,
        &delta,
        &DeltaBarProps::new("Power Budget"),
        &style,
        &mut delta_imp_out,
    );
    assert_eq!(d_layout_0, d_layout_1);
    let line_count = delta_imp_out
        .commands
        .iter()
        .filter(|cmd| matches!(cmd, UiDrawCmd::Line { .. }))
        .count();
    assert_eq!(line_count, 2, "expected baseline tick and staged marker Line");

    delta.staged = Some(112.0);
    assert_eq!(delta.trend(), DeltaTrend::OverLimit);
    let mut delta_over_out = UiDrawList::default();
    let d_layout_2 = push_delta_bar(
        rect,
        &delta,
        &DeltaBarProps::new("Power Budget"),
        &style,
        &mut delta_over_out,
    );
    assert_eq!(d_layout_0, d_layout_2);
}

#[test]
fn radial_cluster_asymmetric_rebalance_and_top_bottom_spill() {
    let viewport = [1280.0_f32, 720.0];
    let view = Mat4::look_at_rh(Vec3::new(0.0, 0.0, 7.0), Vec3::ZERO, Vec3::Y);
    let proj = Mat4::perspective_rh(48.0 * (PI / 180.0), 1280.0 / 720.0, 0.1, 100.0);
    let view_proj = proj * view;
    let silhouette = UiRect::new(420.0, 140.0, 440.0, 440.0);

    let mut asym_sockets = Vec::new();
    for i in 0..16_u32 {
        let frac = (i as f32) / 15.0;
        asym_sockets.push(SocketAnchor3D {
            id: 200 + i,
            world_pos: Vec3::new(0.2 + 0.9 * (frac * 0.5), -1.1 + 2.2 * frac, 0.0),
            callout_size: [140.0, 56.0],
        });
    }

    let placements = RadialLeaderCluster::solve(view_proj, viewport, silhouette, &asym_sockets);
    assert_eq!(placements.len(), asym_sockets.len());
    for i in 0..placements.len() {
        assert!(!aabb_overlaps_strict(placements[i].box_rect, silhouette));
        for j in (i + 1)..placements.len() {
            assert!(
                !aabb_overlaps_strict(placements[i].box_rect, placements[j].box_rect),
                "asymmetric overlap between {} ({:?}) and {} ({:?})",
                placements[i].id,
                placements[i].box_rect,
                placements[j].id,
                placements[j].box_rect
            );
            assert!(
                !test_leaders_cross(&placements[i], &placements[j]),
                "asymmetric crossing between {} and {}",
                placements[i].id,
                placements[j].id
            );
        }
    }
}

fn wcag_srgb_to_linear(c: f32) -> f32 {
    let clamped = c.clamp(0.0, 1.0);
    if clamped <= 0.04045 {
        clamped / 12.92
    } else {
        pow_f32((clamped + 0.055) / 1.055, 2.4)
    }
}

fn wcag_composite_over(fg: [f32; 4], bg: [f32; 4]) -> [f32; 4] {
    let a = fg[3].clamp(0.0, 1.0);
    let inv = 1.0 - a;
    [
        fg[0] * a + bg[0] * inv,
        fg[1] * a + bg[1] * inv,
        fg[2] * a + bg[2] * inv,
        1.0,
    ]
}

fn wcag_luminance(rgba: [f32; 4]) -> f32 {
    0.2126 * wcag_srgb_to_linear(rgba[0])
        + 0.7152 * wcag_srgb_to_linear(rgba[1])
        + 0.0722 * wcag_srgb_to_linear(rgba[2])
}

fn wcag_contrast_ratio(fg: [f32; 4], bg: [f32; 4]) -> f32 {
    let composed_fg = wcag_composite_over(fg, bg);
    let l1 = wcag_luminance(composed_fg);
    let l2 = wcag_luminance(bg);
    let hi = l1.max(l2);
    let lo = l1.min(l2);
    (hi + 0.05) / (lo + 0.05)
}

#[test]
fn component_palette_dark_and_light_meet_wcag_contrast_floors() {
    let palettes = [
        ("dark", ComponentPalette::dark()),
        ("light", ComponentPalette::light()),
    ];

    for (name, p) in palettes {
        let canvas = [p.canvas_bg[0], p.canvas_bg[1], p.canvas_bg[2], 1.0];
        let panel = wcag_composite_over(p.panel_bg, canvas);
        let elevated = wcag_composite_over(p.elevated_bg, canvas);
        let modal = wcag_composite_over(p.modal_bg, canvas);
        let inset = wcag_composite_over(p.inset_bg, canvas);
        let accent = wcag_composite_over(p.accent_bg, canvas);
        let telemetry = wcag_composite_over(p.telemetry_fill, canvas);
        let ghost_on_panel = wcag_composite_over(p.ghost_fill, panel);
        let selected_row = wcag_composite_over(
            [p.selected_accent[0], p.selected_accent[1], p.selected_accent[2], 0.24],
            inset,
        );
        let slot_drag_bg = wcag_composite_over(
            [p.selected_accent[0], p.selected_accent[1], p.selected_accent[2], 0.22],
            blend_rgba(panel, p.pressed_tint),
        );
        let slot_snap_bg = wcag_composite_over(
            [p.success_accent[0], p.success_accent[1], p.success_accent[2], 0.20],
            panel,
        );
        let primary_hover = wcag_composite_over(blend_rgba(p.primary_fill, p.hover_tint), canvas);
        let primary_snap = wcag_composite_over(
            [p.success_accent[0], p.success_accent[1], p.success_accent[2], 0.20],
            p.primary_fill,
        );
        let primary_snap_hover = wcag_composite_over(
            [p.success_accent[0], p.success_accent[1], p.success_accent[2], 0.20],
            primary_hover,
        );

        let ink_pairs: [(&str, [f32; 4], [f32; 4]); 27] = [
            ("primary_ink/primary_fill", p.primary_ink, p.primary_fill),
            ("primary_ink/primary_hover", p.primary_ink, primary_hover),
            ("primary_ink/primary_snap", p.primary_ink, primary_snap),
            ("primary_ink/primary_snap_hover", p.primary_ink, primary_snap_hover),
            ("secondary_ink/secondary_fill", p.secondary_ink, p.secondary_fill),
            ("danger_ink/danger_fill", p.danger_ink, p.danger_fill),
            ("telemetry_ink/telemetry_fill", p.telemetry_ink, telemetry),
            ("ink_primary/ghost_fill", p.ink_primary, ghost_on_panel),
            ("ink_primary/canvas", p.ink_primary, canvas),
            ("ink_primary/panel", p.ink_primary, panel),
            ("ink_primary/elevated", p.ink_primary, elevated),
            ("ink_primary/modal", p.ink_primary, modal),
            ("ink_primary/inset", p.ink_primary, inset),
            ("ink_primary/accent", p.ink_primary, accent),
            ("ink_muted/canvas", p.ink_muted, canvas),
            ("ink_muted/panel", p.ink_muted, panel),
            ("ink_muted/elevated", p.ink_muted, elevated),
            ("ink_muted/modal", p.ink_muted, modal),
            ("ink_muted/inset", p.ink_muted, inset),
            ("error_accent/telemetry_fill", p.error_accent, telemetry),
            ("warning_accent/telemetry_fill", p.warning_accent, telemetry),
            ("success_accent/telemetry_fill", p.success_accent, telemetry),
            ("selected_accent/telemetry_fill", p.selected_accent, telemetry),
            ("ink_muted/telemetry_fill", p.ink_muted, telemetry),
            ("ink_muted/selected_row", p.ink_muted, selected_row),
            ("secondary_ink/slot_drag_bg", p.secondary_ink, slot_drag_bg),
            ("secondary_ink/slot_snap_bg", p.secondary_ink, slot_snap_bg),
        ];

        for (pair_name, fg, bg) in ink_pairs {
            let ratio = wcag_contrast_ratio(fg, bg);
            assert!(
                ratio >= 4.5,
                "{name} palette {pair_name} contrast {ratio:.3} < 4.5"
            );
        }

        let border_pairs: [(&str, [f32; 4], [f32; 4]); 8] = [
            ("focus_ring/panel", p.focus_ring, panel),
            ("focus_ring/elevated", p.focus_ring, elevated),
            ("border_strong/panel", p.border_strong, panel),
            ("border_strong/elevated", p.border_strong, elevated),
            ("selected_accent/panel", p.selected_accent, panel),
            ("success_accent/panel", p.success_accent, panel),
            ("warning_accent/panel", p.warning_accent, panel),
            ("error_accent/panel", p.error_accent, panel),
        ];

        for (pair_name, fg, bg) in border_pairs {
            let ratio = wcag_contrast_ratio(fg, bg);
            assert!(
                ratio >= 3.0,
                "{name} palette {pair_name} contrast {ratio:.3} < 3.0"
            );
        }
    }
}

#[test]
fn slot_tile_primary_and_disabled_subtitle_and_badge_ink_match_surface() {
    let tokens = UiThemeTokens::default();
    let style = ComponentStyle::dark();
    let rect = UiRect::new(20.0, 20.0, 180.0, 52.0);

    let behavior = SlotTileBehavior::new(UiNodeId(70), 0);
    let mut props = SlotTileProps::new("Primary Slot");
    props.variant = ControlVariant::Primary;
    props.subtitle = Some("14.2 kg");
    props.badge = Some("+8");

    let mut primary_out = UiDrawList::default();
    push_slot_tile(rect, &behavior, &props, &tokens, &style, &mut primary_out);

    let subtitle_rgba = primary_out
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            UiDrawCmd::TextRun { text, rgba, .. } if text == "14.2 kg" => Some(*rgba),
            _ => None,
        })
        .expect("primary slot subtitle");
    let badge_rgba = primary_out
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            UiDrawCmd::TextRun { text, rgba, .. } if text == "+8" => Some(*rgba),
            _ => None,
        })
        .expect("primary slot badge");
    assert_eq!(subtitle_rgba, ComponentPalette::dark().primary_ink);
    assert_eq!(badge_rgba, ComponentPalette::dark().ink_primary);

    let mut danger_props = props;
    danger_props.variant = ControlVariant::Danger;
    let mut danger_out = UiDrawList::default();
    push_slot_tile(rect, &behavior, &danger_props, &tokens, &style, &mut danger_out);
    let danger_subtitle = danger_out
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            UiDrawCmd::TextRun { text, rgba, .. } if text == "14.2 kg" => Some(*rgba),
            _ => None,
        })
        .expect("danger slot subtitle");
    let danger_badge = danger_out
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            UiDrawCmd::TextRun { text, rgba, .. } if text == "+8" => Some(*rgba),
            _ => None,
        })
        .expect("danger slot badge");
    assert_eq!(danger_subtitle, ComponentPalette::dark().danger_ink);
    assert_eq!(danger_badge, ComponentPalette::dark().ink_primary);

    let mut disabled_behavior = behavior;
    disabled_behavior.disabled = true;
    let mut disabled_out = UiDrawList::default();
    push_slot_tile(
        rect,
        &disabled_behavior,
        &props,
        &tokens,
        &style,
        &mut disabled_out,
    );
    let disabled_subtitle = disabled_out
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            UiDrawCmd::TextRun { text, rgba, .. } if text == "14.2 kg" => Some(*rgba),
            _ => None,
        })
        .expect("disabled slot subtitle");
    let disabled_badge = disabled_out
        .commands
        .iter()
        .find_map(|cmd| match cmd {
            UiDrawCmd::TextRun { text, rgba, .. } if text == "+8" => Some(*rgba),
            _ => None,
        })
        .expect("disabled slot badge");
    assert_eq!(disabled_subtitle, ComponentPalette::dark().disabled_ink);
    assert_eq!(disabled_badge, ComponentPalette::dark().disabled_ink);
}

fn assert_draw_list_text_wcag(
    theme_name: &str,
    case_name: &str,
    host_bg: [f32; 4],
    draw_list: &UiDrawList,
) {
    let mut text_count = 0usize;
    for (idx, cmd) in draw_list.commands.iter().enumerate() {
        if let UiDrawCmd::TextRun {
            origin,
            rgba,
            text,
            ..
        } = cmd
        {
            text_count += 1;
            let mut resolved_bg = [host_bg[0], host_bg[1], host_bg[2], 1.0];
            for prev in &draw_list.commands[..idx] {
                if let UiDrawCmd::Quad {
                    rect, fill_rgba, ..
                } = prev
                {
                    if origin[0] >= rect.x
                        && origin[0] < rect.right()
                        && origin[1] >= rect.y
                        && origin[1] < rect.bottom()
                    {
                        resolved_bg = wcag_composite_over(*fill_rgba, resolved_bg);
                    }
                }
            }
            let ratio = wcag_contrast_ratio(*rgba, resolved_bg);
            assert!(
                ratio >= 4.5,
                "{theme_name} {case_name} text '{text}' contrast {ratio:.3} < 4.5 (fg={rgba:?}, bg={resolved_bg:?})"
            );
        }
    }
    assert!(
        text_count > 0,
        "{theme_name} {case_name} emitted zero TextRun commands"
    );
}

#[test]
fn rendered_components_meet_wcag_contrast_across_reachable_states() {
    let tokens = UiThemeTokens::default();
    let viewport = UiRect::new(0.0, 0.0, 1280.0, 720.0);
    let btn_rect = UiRect::new(24.0, 24.0, 180.0, 40.0);
    let tile_rect = UiRect::new(24.0, 24.0, 200.0, 56.0);
    let bar_rect = UiRect::new(24.0, 24.0, 360.0, 36.0);
    let list_rect = UiRect::new(24.0, 24.0, 320.0, 220.0);
    let gauge_rect = UiRect::new(24.0, 24.0, 260.0, 68.0);
    let all_variants = [
        ("Primary", ControlVariant::Primary),
        ("Secondary", ControlVariant::Secondary),
        ("Ghost", ControlVariant::Ghost),
        ("Danger", ControlVariant::Danger),
        ("Telemetry", ControlVariant::Telemetry),
    ];
    let tab_variants = [
        ("Secondary", ControlVariant::Secondary),
        ("Ghost", ControlVariant::Ghost),
        ("Telemetry", ControlVariant::Telemetry),
    ];

    let themes = [
        ("dark", ComponentStyle::dark()),
        ("light", ComponentStyle::light()),
    ];

    for (theme_name, style) in themes {
        let p = style.palette;
        let canvas = [p.canvas_bg[0], p.canvas_bg[1], p.canvas_bg[2], 1.0];
        let panel = wcag_composite_over(p.panel_bg, canvas);
        let inset = wcag_composite_over(p.inset_bg, canvas);

        for (v_name, variant) in all_variants {
            let hosts: &[(&str, [f32; 4])] = if variant == ControlVariant::Ghost {
                &[("panel", panel), ("canvas", canvas)]
            } else {
                &[("panel", panel)]
            };

            for &(host_name, host_bg) in hosts {
                let mut btn_rest = ButtonBehavior::new(UiNodeId(100), 0);
                let mut btn_hover = ButtonBehavior::new(UiNodeId(101), 0);
                let _ = btn_hover.handle_event(
                    UiEvent::PointerMove {
                        x: btn_rect.x + 12.0,
                        y: btn_rect.y + 12.0,
                    },
                    btn_rect,
                    None,
                );
                let mut btn_press = btn_hover;
                let _ = btn_press.handle_event(
                    UiEvent::PointerDown {
                        x: btn_rect.x + 12.0,
                        y: btn_rect.y + 12.0,
                        button: 0,
                    },
                    btn_rect,
                    None,
                );
                for (st_name, behavior) in [
                    ("rest", &mut btn_rest),
                    ("hover", &mut btn_hover),
                    ("press", &mut btn_press),
                ] {
                    let mut out = UiDrawList::default();
                    push_button(
                        btn_rect,
                        behavior,
                        &ButtonProps::new("Deploy", variant),
                        &tokens,
                        &style,
                        &mut out,
                    );
                    assert_draw_list_text_wcag(
                        theme_name,
                        &format!("button/{v_name}/{st_name}/{host_name}"),
                        host_bg,
                        &out,
                    );
                }

                let hold_rest = HoldButtonBehavior::new(UiNodeId(110), 0, DEFAULT_HOLD_DURATION_MS);
                let mut hold_hover = hold_rest;
                let _ = hold_hover.handle_event(
                    UiEvent::PointerMove {
                        x: btn_rect.x + 12.0,
                        y: btn_rect.y + 12.0,
                    },
                    btn_rect,
                    None,
                );
                let mut hold_press = hold_hover;
                let _ = hold_press.handle_event(
                    UiEvent::PointerDown {
                        x: btn_rect.x + 12.0,
                        y: btn_rect.y + 12.0,
                        button: 0,
                    },
                    btn_rect,
                    None,
                );
                let _ = hold_press.handle_event(UiEvent::Tick { dt_ms: 225 }, btn_rect, None);
                for (st_name, behavior) in [
                    ("rest", &hold_rest),
                    ("hover", &hold_hover),
                    ("press", &hold_press),
                ] {
                    let mut out = UiDrawList::default();
                    push_hold_button(
                        btn_rect,
                        behavior,
                        &HoldButtonProps::new("Hold Reset", variant),
                        &tokens,
                        &style,
                        &mut out,
                    );
                    assert_draw_list_text_wcag(
                        theme_name,
                        &format!("hold_button/{v_name}/{st_name}/{host_name}"),
                        host_bg,
                        &out,
                    );
                }

                let tile_rest = SlotTileBehavior::new(UiNodeId(120), 0);
                let mut tile_hover = tile_rest;
                let _ = tile_hover.handle_event(
                    UiEvent::PointerMove {
                        x: tile_rect.x + 12.0,
                        y: tile_rect.y + 12.0,
                    },
                    tile_rect,
                    None,
                );
                let mut tile_press = tile_hover;
                let _ = tile_press.handle_event(
                    UiEvent::PointerDown {
                        x: tile_rect.x + 12.0,
                        y: tile_rect.y + 12.0,
                        button: 0,
                    },
                    tile_rect,
                    None,
                );
                let mut tile_drag_out = tile_press;
                let _ = tile_drag_out.handle_event(
                    UiEvent::PointerMove {
                        x: tile_rect.right() + 40.0,
                        y: tile_rect.bottom() + 40.0,
                    },
                    tile_rect,
                    None,
                );
                let mut tile_drag_back = tile_drag_out;
                let _ = tile_drag_back.handle_event(
                    UiEvent::PointerMove {
                        x: tile_rect.x + 12.0,
                        y: tile_rect.y + 12.0,
                    },
                    tile_rect,
                    None,
                );
                let mut tile_selected = tile_press;
                let _ = tile_selected.handle_event(
                    UiEvent::PointerUp {
                        x: tile_rect.x + 12.0,
                        y: tile_rect.y + 12.0,
                        button: 0,
                    },
                    tile_rect,
                    None,
                );

                let slot_cases = [
                    ("rest", tile_rest, false),
                    ("hover", tile_hover, false),
                    ("press", tile_press, false),
                    ("drag_out", tile_drag_out, false),
                    ("drag_back", tile_drag_back, false),
                    ("snap_target", tile_rest, true),
                    ("snap_target_hover", tile_hover, true),
                    ("selected", tile_selected, false),
                ];

                for (st_name, behavior, snap_highlighted) in slot_cases {
                    let mut props = SlotTileProps::new("Mount Alpha");
                    props.subtitle = Some("14.2 kg");
                    props.badge = Some("+8");
                    props.variant = variant;
                    props.snap_highlighted = snap_highlighted;
                    let mut out = UiDrawList::default();
                    push_slot_tile(tile_rect, &behavior, &props, &tokens, &style, &mut out);
                    assert_draw_list_text_wcag(
                        theme_name,
                        &format!("slot_tile/{v_name}/{st_name}/{host_name}"),
                        host_bg,
                        &out,
                    );
                }
            }

            let mut seg = SegmentedSwitchBehavior::new(UiNodeId(130), 0, 3);
            let seg_labels = ["SIMPLE", "STANDARD", "PRO"];
            let mut seg_out_0 = UiDrawList::default();
            let seg_rects = push_segmented_switch(
                bar_rect,
                &seg,
                &seg_labels,
                variant,
                &tokens,
                &style,
                &mut seg_out_0,
            );
            assert_draw_list_text_wcag(
                theme_name,
                &format!("segmented_switch/{v_name}/rest"),
                panel,
                &seg_out_0,
            );
            let _ = seg.handle_event(
                UiEvent::PointerMove {
                    x: seg_rects[1].center()[0],
                    y: seg_rects[1].center()[1],
                },
                &seg_rects,
                None,
            );
            seg.tabs.select(2);
            let mut seg_out_1 = UiDrawList::default();
            let _ = push_segmented_switch(
                bar_rect,
                &seg,
                &seg_labels,
                variant,
                &tokens,
                &style,
                &mut seg_out_1,
            );
            assert_draw_list_text_wcag(
                theme_name,
                &format!("segmented_switch/{v_name}/hover_selected"),
                panel,
                &seg_out_1,
            );
        }

        for (v_name, variant) in tab_variants {
            let hosts: &[(&str, [f32; 4])] = if variant == ControlVariant::Ghost {
                &[("panel", panel), ("canvas", canvas)]
            } else {
                &[("panel", panel)]
            };
            for &(host_name, host_bg) in hosts {
                let mut tabs = TabsBehavior::new(UiNodeId(140), 0, 3, true);
                let tab_labels = ["Overview", "Assembly", "Diagnostics"];
                let mut out_0 = UiDrawList::default();
                let tab_rects = push_tabs(
                    bar_rect,
                    &tabs,
                    &tab_labels,
                    variant,
                    &tokens,
                    &style,
                    &mut out_0,
                );
                assert_draw_list_text_wcag(
                    theme_name,
                    &format!("tabs/{v_name}/rest/{host_name}"),
                    host_bg,
                    &out_0,
                );
                let _ = tabs.handle_event(
                    UiEvent::PointerMove {
                        x: tab_rects[1].center()[0],
                        y: tab_rects[1].center()[1],
                    },
                    &tab_rects,
                    None,
                );
                tabs.select(2);
                let mut out_1 = UiDrawList::default();
                let _ = push_tabs(
                    bar_rect,
                    &tabs,
                    &tab_labels,
                    variant,
                    &tokens,
                    &style,
                    &mut out_1,
                );
                assert_draw_list_text_wcag(
                    theme_name,
                    &format!("tabs/{v_name}/hover_selected/{host_name}"),
                    host_bg,
                    &out_1,
                );
            }
        }

        for (sel_idx, case_label) in [(4usize, "selected_even"), (5usize, "selected_odd")] {
            let mut vlist = VirtualListBehavior::new(UiNodeId(150), 0, 40, 28.0, list_rect.h, 1);
            vlist.scroll.set_offset(56.0);
            vlist.select(sel_idx);
            let mut vlist_out = UiDrawList::default();
            let _ = push_virtual_list(
                list_rect,
                &vlist,
                &ScrollAreaProps::default(),
                &style,
                |idx| VirtualListRow {
                    label: if idx % 2 == 0 { "Even Row" } else { "Odd Row" },
                    detail: Some("12.4 kg"),
                    disabled: false,
                },
                &mut vlist_out,
            );
            assert_draw_list_text_wcag(
                theme_name,
                &format!("virtual_list/{case_label}/panel"),
                panel,
                &vlist_out,
            );
            assert_draw_list_text_wcag(
                theme_name,
                &format!("virtual_list/{case_label}/canvas"),
                canvas,
                &vlist_out,
            );
        }

        let mut picker = FloatingPickerBehavior::new(UiNodeId(160), 15, Anchor::BottomLeft);
        picker.open(Some(UiNodeId(100)));
        let picker_options = ["Alloy Frame", "Composite Shell", "Ceramic Liner"];
        let mut picker_props = FloatingPickerProps::new(&picker_options, [220.0, 140.0]);
        picker_props.title = Some("Select Component");
        picker_props.selected_index = Some(1);
        picker_props.highlighted_index = Some(2);
        let mut picker_out = UiDrawList::default();
        let _ = push_floating_picker(
            UiRect::new(80.0, 80.0, 120.0, 32.0),
            viewport,
            &picker,
            &picker_props,
            &tokens,
            &style,
            &mut picker_out,
        );
        assert_draw_list_text_wcag(theme_name, "floating_picker", canvas, &picker_out);

        let mut popover = PopoverBehavior::new(UiNodeId(161), 15, Anchor::BottomCenter);
        popover.open(Some(UiNodeId(100)));
        let mut pop_props = PopoverProps::new("Mass delta preview", [220.0, 76.0]);
        pop_props.title = Some("Telemetry Note");
        let mut pop_out = UiDrawList::default();
        let _ = push_popover(
            UiRect::new(200.0, 100.0, 120.0, 32.0),
            viewport,
            &popover,
            &pop_props,
            &tokens,
            &style,
            &mut pop_out,
        );
        assert_draw_list_text_wcag(theme_name, "popover", canvas, &pop_out);

        let mut focus = FocusManager::new();
        let mut modal = ModalLayerBehavior::new(UiNodeId(162), MIN_MODAL_LAYER_ID, true);
        modal.open(&mut focus);
        let mut modal_props = ModalLayerProps::new("Confirm Reset");
        modal_props.subtitle = Some("All staged edits will clear");
        let mut modal_out = UiDrawList::default();
        let _ = push_modal_layer(
            viewport,
            UiRect::new(400.0, 200.0, 480.0, 320.0),
            &modal,
            &modal_props,
            &tokens,
            &style,
            &mut modal_out,
        );
        assert_draw_list_text_wcag(theme_name, "modal_layer", canvas, &modal_out);

        let mut drawer = DrawerBehavior::new(UiNodeId(163), MIN_MODAL_LAYER_ID + 1, true);
        drawer.dialog.open(&mut focus);
        for (edge_name, edge) in [
            ("left", DrawerEdge::Left),
            ("right", DrawerEdge::Right),
            ("bottom", DrawerEdge::Bottom),
        ] {
            let mut drawer_out = UiDrawList::default();
            let _ = push_drawer(
                viewport,
                &drawer,
                &DrawerProps::new("Command Drawer", edge, 340.0),
                &tokens,
                &style,
                &mut drawer_out,
            );
            assert_draw_list_text_wcag(
                theme_name,
                &format!("drawer/{edge_name}"),
                canvas,
                &drawer_out,
            );
        }

        for (st_name, value) in [
            ("none", None),
            ("normal", Some(42.0)),
            ("warning", Some(88.0)),
            ("over_limit", Some(115.0)),
        ] {
            let mut gauge = TelemetryGaugeBehavior::new(0.0, 100.0, 80.0);
            gauge.value = value;
            let mut out = UiDrawList::default();
            push_telemetry_gauge(
                gauge_rect,
                &gauge,
                &TelemetryGaugeProps::new("Core Temp"),
                &style,
                &mut out,
            );
            assert_draw_list_text_wcag(
                theme_name,
                &format!("telemetry_gauge/{st_name}/panel"),
                panel,
                &out,
            );
            assert_draw_list_text_wcag(
                theme_name,
                &format!("telemetry_gauge/{st_name}/inset"),
                inset,
                &out,
            );
        }

        for (st_name, baseline, staged) in [
            ("none", None, None),
            ("neutral", Some(50.0), Some(50.0)),
            ("improved", Some(50.0), Some(75.0)),
            ("warning", Some(50.0), Some(30.0)),
            ("over_limit", Some(50.0), Some(112.0)),
        ] {
            let mut delta = DeltaBarBehavior::new(0.0, 100.0, true);
            delta.baseline = baseline;
            delta.staged = staged;
            let mut out = UiDrawList::default();
            push_delta_bar(
                gauge_rect,
                &delta,
                &DeltaBarProps::new("Power Budget"),
                &style,
                &mut out,
            );
            assert_draw_list_text_wcag(
                theme_name,
                &format!("delta_bar/{st_name}/panel"),
                panel,
                &out,
            );
            assert_draw_list_text_wcag(
                theme_name,
                &format!("delta_bar/{st_name}/inset"),
                inset,
                &out,
            );
        }
    }
}

#[test]
fn radial_cluster_dense_behind_camera_zero_crossings_and_overlaps() {
    let viewports = [
        [1280.0_f32, 720.0],
        [1440.0, 900.0],
        [1920.0, 1080.0],
        [800.0, 1280.0],
    ];

    for seed in 0_u64..250 {
        let mut rng = Pcg32::from_seed(seed.wrapping_mul(0xD1B5_4A32_D192_ED03).wrapping_add(91));
        let viewport = viewports[(seed as usize) % viewports.len()];
        let aspect = viewport[0] / viewport[1];

        let az = rng.range_f32(0.0, TAU);
        let el = rng.range_f32(-0.85, 0.85);
        let dist = rng.range_f32(0.05, 0.65);
        let eye = Vec3::new(
            dist * cos_f32(el) * cos_f32(az),
            dist * sin_f32(el),
            dist * cos_f32(el) * sin_f32(az),
        );
        let target = eye
            + Vec3::new(
                cos_f32(el) * cos_f32(az + PI),
                sin_f32(-el),
                cos_f32(el) * sin_f32(az + PI),
            );
        let fov_rad = rng.range_f32(35.0, 75.0) * (PI / 180.0);
        let view = Mat4::look_at_rh(eye, target, Vec3::Y);
        let proj = Mat4::perspective_rh(fov_rad, aspect, 0.1, 100.0);
        let view_proj = proj * view;

        let sil_w = (viewport[0] * rng.range_f32(0.24, 0.42)).min(viewport[0] - 360.0);
        let sil_h = (viewport[1] * rng.range_f32(0.24, 0.46)).min(viewport[1] - 120.0);
        let sil_x = 0.5 * (viewport[0] - sil_w) + rng.range_f32(-30.0, 30.0);
        let sil_y = 0.5 * (viewport[1] - sil_h) + rng.range_f32(-30.0, 30.0);
        let silhouette = UiRect::new(sil_x, sil_y, sil_w, sil_h);

        let count = 6 + (rng.range_u32(7) as usize);
        let mut sockets = Vec::with_capacity(count);
        for idx in 0..count {
            let world_pos = if idx % 3 == 0 {
                eye + Vec3::new(
                    rng.range_f32(-0.08, 0.08),
                    rng.range_f32(-0.08, 0.08),
                    rng.range_f32(-0.08, 0.08),
                )
            } else {
                let behind_dir = (eye - target).normalize_or_zero();
                eye + behind_dir * rng.range_f32(0.2, 3.5)
                    + Vec3::new(
                        rng.range_f32(-1.4, 1.4),
                        rng.range_f32(-1.4, 1.4),
                        rng.range_f32(-1.4, 1.4),
                    )
            };
            sockets.push(SocketAnchor3D {
                id: 500 + idx as u32,
                world_pos,
                callout_size: [rng.range_f32(96.0, 136.0), rng.range_f32(24.0, 34.0)],
            });
        }

        let placements = RadialLeaderCluster::solve(view_proj, viewport, silhouette, &sockets);
        assert_eq!(placements.len(), sockets.len(), "seed {seed}: count mismatch");

        for p in &placements {
            assert!(p.anchor_px[0].is_finite() && p.anchor_px[1].is_finite());
            assert!(p.elbow_px[0].is_finite() && p.elbow_px[1].is_finite());
            assert!(p.anchor_px[0] >= 0.0 && p.anchor_px[0] <= viewport[0]);
            assert!(p.anchor_px[1] >= 0.0 && p.anchor_px[1] <= viewport[1]);
            assert!(
                p.box_rect.x >= 11.5
                    && p.box_rect.y >= 11.5
                    && p.box_rect.right() <= viewport[0] - 11.5
                    && p.box_rect.bottom() <= viewport[1] - 11.5,
                "seed {seed}: box out of safe bounds: {:?}",
                p.box_rect
            );
            assert!(!aabb_overlaps_strict(p.box_rect, silhouette));
        }

        for i in 0..placements.len() {
            for j in (i + 1)..placements.len() {
                assert!(
                    !aabb_overlaps_strict(placements[i].box_rect, placements[j].box_rect),
                    "seed {seed}: behind-camera box overlap between {} and {}",
                    placements[i].id,
                    placements[j].id
                );
                assert!(
                    !test_leaders_cross(&placements[i], &placements[j]),
                    "seed {seed}: behind-camera crossing between {} ({:?}->{:?}->{:?}) and {} ({:?}->{:?}->{:?})",
                    placements[i].id,
                    placements[i].anchor_px,
                    placements[i].elbow_px,
                    callout_attach_point(&placements[i]),
                    placements[j].id,
                    placements[j].anchor_px,
                    placements[j].elbow_px,
                    callout_attach_point(&placements[j])
                );
            }
        }
    }
}
