use alloc::vec::Vec;
use strata_core::math::abs_f32;

use crate::{ResolvedUiNode, UiNodeId, UiRect, UiStateMask};

pub const MIN_HIT_SLOP_PX: f32 = 36.0;
pub const TARGET_HIT_SLOP_PX: f32 = 44.0;

#[inline]
fn sanitize_pos(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

#[inline]
fn sanitize_extent(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

#[inline]
fn sanitize_rect(rect: UiRect) -> UiRect {
    UiRect::new(
        sanitize_pos(rect.x),
        sanitize_pos(rect.y),
        sanitize_extent(rect.w),
        sanitize_extent(rect.h),
    )
}

pub fn expand_hit_rect(rect: UiRect, min_px: f32) -> UiRect {
    let base = sanitize_rect(rect);
    let floor = sanitize_extent(min_px);
    let w = base.w.max(floor);
    let h = base.h.max(floor);
    let dx = 0.5 * (w - base.w);
    let dy = 0.5 * (h - base.h);
    UiRect::new(base.x - dx, base.y - dy, w, h)
}

#[derive(Clone, Copy)]
struct BoxBounds {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl BoxBounds {
    fn from_rect(r: UiRect) -> Self {
        Self {
            x0: r.x,
            y0: r.y,
            x1: r.right(),
            y1: r.bottom(),
        }
    }

    fn to_rect(self) -> UiRect {
        UiRect::new(
            self.x0,
            self.y0,
            (self.x1 - self.x0).max(0.0),
            (self.y1 - self.y0).max(0.0),
        )
    }

    fn intersects(self, other: Self) -> bool {
        self.x1 > self.x0
            && self.y1 > self.y0
            && other.x1 > other.x0
            && other.y1 > other.y0
            && self.x0 < other.x1
            && self.x1 > other.x0
            && self.y0 < other.y1
            && self.y1 > other.y0
    }
}

fn axis_gap(a0: f32, a1: f32, b0: f32, b1: f32) -> (f32, bool, f32) {
    if a1 <= b0 {
        (b0 - a1, true, 0.5 * (a1 + b0))
    } else if b1 <= a0 {
        (a0 - b1, false, 0.5 * (b1 + a0))
    } else {
        let ca = 0.5 * (a0 + a1);
        let cb = 0.5 * (b0 + b1);
        (-1.0, ca <= cb, 0.5 * (ca + cb))
    }
}

pub fn resolve_hit_rects(nodes: &[UiRect], layers: &[i32], min_px: f32) -> Vec<UiRect> {
    let count = nodes.len();
    let visuals: Vec<UiRect> = nodes.iter().copied().map(sanitize_rect).collect();
    let mut expanded: Vec<BoxBounds> = visuals
        .iter()
        .map(|&r| BoxBounds::from_rect(expand_hit_rect(r, min_px)))
        .collect();

    for i in 0..count {
        let layer_i = layers.get(i).copied().unwrap_or(0);
        for j in (i + 1)..count {
            let layer_j = layers.get(j).copied().unwrap_or(0);
            if layer_i != layer_j {
                continue;
            }
            if !expanded[i].intersects(expanded[j]) {
                continue;
            }

            let va = visuals[i];
            let vb = visuals[j];
            let (gx, a_left_of_b, mx) = axis_gap(va.x, va.right(), vb.x, vb.right());
            let (gy, a_above_b, my) = axis_gap(va.y, va.bottom(), vb.y, vb.bottom());

            if gx >= 0.0 && (gy < 0.0 || gx >= gy) {
                if a_left_of_b {
                    expanded[i].x1 = expanded[i].x1.min(mx);
                    expanded[j].x0 = expanded[j].x0.max(mx);
                } else {
                    expanded[j].x1 = expanded[j].x1.min(mx);
                    expanded[i].x0 = expanded[i].x0.max(mx);
                }
            } else if gy >= 0.0 {
                if a_above_b {
                    expanded[i].y1 = expanded[i].y1.min(my);
                    expanded[j].y0 = expanded[j].y0.max(my);
                } else {
                    expanded[j].y1 = expanded[j].y1.min(my);
                    expanded[i].y0 = expanded[i].y0.max(my);
                }
            } else {
                let ca = va.center();
                let cb = vb.center();
                let dx = abs_f32(ca[0] - cb[0]);
                let dy = abs_f32(ca[1] - cb[1]);
                if dx >= dy && dx > 0.0 {
                    if a_left_of_b {
                        expanded[i].x1 = expanded[i].x1.min(mx.max(va.x));
                        expanded[j].x0 = expanded[j].x0.max(mx.min(vb.right()));
                    } else {
                        expanded[j].x1 = expanded[j].x1.min(mx.max(vb.x));
                        expanded[i].x0 = expanded[i].x0.max(mx.min(va.right()));
                    }
                } else if dy > 0.0 {
                    if a_above_b {
                        expanded[i].y1 = expanded[i].y1.min(my.max(va.y));
                        expanded[j].y0 = expanded[j].y0.max(my.min(vb.bottom()));
                    } else {
                        expanded[j].y1 = expanded[j].y1.min(my.max(vb.y));
                        expanded[i].y0 = expanded[i].y0.max(my.min(va.bottom()));
                    }
                }
            }
        }
    }

    expanded.into_iter().map(BoxBounds::to_rect).collect()
}

pub fn apply_resolved_hit_rects(nodes: &mut [ResolvedUiNode], min_px: f32) {
    let visuals: Vec<UiRect> = nodes.iter().map(|n| n.visual_rect).collect();
    let layers: Vec<i32> = nodes.iter().map(|n| n.layer).collect();
    let hit_rects = resolve_hit_rects(&visuals, &layers, min_px);
    for (node, hit_rect) in nodes.iter_mut().zip(hit_rects) {
        node.hit_rect = hit_rect;
    }
}

pub fn active_modal_layer(nodes: &[ResolvedUiNode]) -> Option<i32> {
    nodes
        .iter()
        .filter(|n| n.modal)
        .map(|n| n.layer)
        .max()
}

pub fn hit_test_with_options(
    nodes: &[ResolvedUiNode],
    x: f32,
    y: f32,
    include_disabled: bool,
) -> Option<UiNodeId> {
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let modal_floor = active_modal_layer(nodes);
    let mut best: Option<(i32, usize, UiNodeId)> = None;

    for (idx, node) in nodes.iter().enumerate() {
        if let Some(floor) = modal_floor {
            if node.layer < floor {
                continue;
            }
        }
        if !include_disabled && node.state.contains(UiStateMask::DISABLED) {
            continue;
        }
        if !node.hit_rect.contains(x, y) {
            continue;
        }
        match best {
            None => best = Some((node.layer, idx, node.id)),
            Some((best_layer, best_idx, _)) => {
                if node.layer > best_layer || (node.layer == best_layer && idx > best_idx) {
                    best = Some((node.layer, idx, node.id));
                }
            }
        }
    }

    best.map(|(_, _, id)| id)
}

pub fn hit_test(nodes: &[ResolvedUiNode], x: f32, y: f32) -> Option<UiNodeId> {
    hit_test_with_options(nodes, x, y, false)
}

pub fn hit_test_blocked_by_modal(
    nodes: &[ResolvedUiNode],
    x: f32,
    y: f32,
) -> Option<(UiNodeId, i32)> {
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    let modal_floor = active_modal_layer(nodes)?;
    if hit_test_with_options(nodes, x, y, true).is_some() {
        return None;
    }
    let mut best: Option<(i32, usize, UiNodeId)> = None;
    for (idx, node) in nodes.iter().enumerate() {
        if node.layer >= modal_floor || !node.hit_rect.contains(x, y) {
            continue;
        }
        match best {
            None => best = Some((node.layer, idx, node.id)),
            Some((best_layer, best_idx, _)) => {
                if node.layer > best_layer || (node.layer == best_layer && idx > best_idx) {
                    best = Some((node.layer, idx, node.id));
                }
            }
        }
    }
    best.map(|(_, _, id)| (id, modal_floor))
}
