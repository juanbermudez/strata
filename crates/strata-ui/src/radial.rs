use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;
use glam::{Mat4, Vec3, Vec4};
use serde::{Deserialize, Serialize};
use strata_core::math::{abs_f32, sqrt_f32};

use crate::{UiDrawCmd, UiDrawList, UiRect};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct SocketAnchor3D {
    pub id: u32,
    pub world_pos: Vec3,
    pub callout_size: [f32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RadialCalloutPlacement {
    pub id: u32,
    pub anchor_px: [f32; 2],
    pub elbow_px: [f32; 2],
    pub box_rect: UiRect,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RadialClusterConfig {
    pub viewport_margin: f32,
    pub silhouette_gutter: f32,
    pub elbow_offset: f32,
    pub callout_gap: f32,
}

impl Default for RadialClusterConfig {
    fn default() -> Self {
        Self {
            viewport_margin: 12.0,
            silhouette_gutter: 18.0,
            elbow_offset: 10.0,
            callout_gap: 8.0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RadialCalloutStyle {
    pub line_width_px: f32,
    pub line_rgba: [f32; 4],
    pub anchor_radius_px: f32,
    pub anchor_stroke_px: f32,
    pub anchor_rgba: [f32; 4],
    pub box_radius_px: f32,
    pub box_fill_rgba: [f32; 4],
    pub box_border_rgba: [f32; 4],
    pub box_border_px: f32,
    pub clip: Option<UiRect>,
}

impl RadialCalloutStyle {
    pub const fn dark() -> Self {
        Self {
            line_width_px: 1.5,
            line_rgba: [0.64, 0.78, 0.90, 0.92],
            anchor_radius_px: 3.5,
            anchor_stroke_px: 2.0,
            anchor_rgba: [0.35, 0.80, 0.96, 1.0],
            box_radius_px: 4.0,
            box_fill_rgba: [0.09, 0.11, 0.14, 0.94],
            box_border_rgba: [0.34, 0.45, 0.56, 0.95],
            box_border_px: 1.0,
            clip: None,
        }
    }

    pub const fn light() -> Self {
        Self {
            line_width_px: 1.5,
            line_rgba: [0.22, 0.30, 0.40, 0.92],
            anchor_radius_px: 3.5,
            anchor_stroke_px: 2.0,
            anchor_rgba: [0.10, 0.42, 0.68, 1.0],
            box_radius_px: 4.0,
            box_fill_rgba: [0.96, 0.97, 0.98, 0.96],
            box_border_rgba: [0.28, 0.36, 0.45, 0.95],
            box_border_px: 1.0,
            clip: None,
        }
    }
}

impl Default for RadialCalloutStyle {
    fn default() -> Self {
        Self::dark()
    }
}

pub struct RadialLeaderCluster;

impl RadialLeaderCluster {
    pub fn solve(
        view_proj: Mat4,
        viewport: [f32; 2],
        silhouette_bounds: UiRect,
        sockets: &[SocketAnchor3D],
    ) -> Vec<RadialCalloutPlacement> {
        Self::solve_with_config(
            view_proj,
            viewport,
            silhouette_bounds,
            sockets,
            RadialClusterConfig::default(),
        )
    }

    pub fn solve_with_config(
        view_proj: Mat4,
        viewport: [f32; 2],
        silhouette_bounds: UiRect,
        sockets: &[SocketAnchor3D],
        config: RadialClusterConfig,
    ) -> Vec<RadialCalloutPlacement> {
        if sockets.is_empty() {
            return Vec::new();
        }

        let vw = sanitize_positive(viewport[0], 1280.0);
        let vh = sanitize_positive(viewport[1], 720.0);
        let margin = sanitize_non_neg(config.viewport_margin).min(0.2 * vw.min(vh));
        let safe = UiRect::new(
            margin,
            margin,
            (vw - 2.0 * margin).max(1.0),
            (vh - 2.0 * margin).max(1.0),
        );
        let gutter = sanitize_non_neg(config.silhouette_gutter);
        let elbow_offset = sanitize_non_neg(config.elbow_offset).min(gutter.max(2.0) * 0.75);
        let gap = sanitize_non_neg(config.callout_gap);
        let sil = sanitize_silhouette(silhouette_bounds, safe);
        let sil_cx = sil.center()[0];
        let sil_cy = sil.center()[1];

        let mut items: Vec<ProjectedSocket> = Vec::with_capacity(sockets.len());
        for (orig_index, socket) in sockets.iter().enumerate() {
            let (anchor_px, behind_camera) = project_socket(view_proj, [vw, vh], socket.world_pos);
            let w = sanitize_positive(socket.callout_size[0], 96.0).min(safe.w);
            let h = sanitize_positive(socket.callout_size[1], 28.0).min(safe.h);
            items.push(ProjectedSocket {
                orig_index,
                id: socket.id,
                anchor_px,
                size: [w, h],
                behind_camera,
            });
        }

        let max_bw = items
            .iter()
            .fold(0.0_f32, |acc, item| acc.max(item.size[0]));
        let max_bh = items
            .iter()
            .fold(0.0_f32, |acc, item| acc.max(item.size[1]));

        let left_avail_w = (sil.x - gutter - safe.x).max(0.0);
        let right_avail_w = (safe.right() - (sil.right() + gutter)).max(0.0);
        let top_avail_h = (sil.y - gutter - safe.y).max(0.0);
        let bot_avail_h = (safe.bottom() - (sil.bottom() + gutter)).max(0.0);

        let can_left = left_avail_w >= max_bw.min(24.0) && left_avail_w > 4.0;
        let can_right = right_avail_w >= max_bw.min(24.0) && right_avail_w > 4.0;
        let can_top = top_avail_h >= max_bh.min(16.0) && top_avail_h > 4.0;
        let can_bot = bot_avail_h >= max_bh.min(16.0) && bot_avail_h > 4.0;

        let mut left_rail: Vec<ProjectedSocket> = Vec::new();
        let mut right_rail: Vec<ProjectedSocket> = Vec::new();
        let mut top_rail: Vec<ProjectedSocket> = Vec::new();
        let mut bot_rail: Vec<ProjectedSocket> = Vec::new();

        if can_left && can_right {
            for item in items {
                if item.anchor_px[0] < sil_cx {
                    left_rail.push(item);
                } else {
                    right_rail.push(item);
                }
            }
            rebalance_side_rails(&mut left_rail, &mut right_rail, sil, safe.h, gap);
        } else if can_right {
            right_rail = items;
        } else if can_left {
            left_rail = items;
        } else if can_top && can_bot {
            for item in items {
                if item.anchor_px[1] < sil_cy {
                    top_rail.push(item);
                } else {
                    bot_rail.push(item);
                }
            }
            rebalance_top_bot_rails(&mut top_rail, &mut bot_rail, safe.w, gap);
        } else if can_top {
            top_rail = items;
        } else if can_bot {
            bot_rail = items;
        } else {
            for item in items {
                if item.anchor_px[0] < sil_cx {
                    left_rail.push(item);
                } else {
                    right_rail.push(item);
                }
            }
        }

        let ctx = RailContext {
            safe,
            sil,
            gutter,
            elbow_offset,
            gap,
        };

        let top_bot_x_range = if left_rail.is_empty() && right_rail.is_empty() {
            [safe.x, safe.right()]
        } else {
            let x_min = if left_rail.is_empty() {
                safe.x
            } else {
                sil.x.max(safe.x)
            };
            let x_max = if right_rail.is_empty() {
                safe.right()
            } else {
                sil.right().min(safe.right())
            };
            if x_max > x_min + 8.0 {
                [x_min, x_max]
            } else {
                [safe.x, safe.right()]
            }
        };

        if can_left || can_right {
            spill_overflow_to_top_bottom(
                &mut left_rail,
                &mut right_rail,
                &mut top_rail,
                &mut bot_rail,
                ctx,
                OverflowPolicy {
                    x_range: top_bot_x_range,
                    can_top,
                    can_bot,
                },
            );
        }

        let side_y_min = safe.y;
        let side_y_max = safe.bottom();

        let mut solved: Vec<(usize, RadialCalloutPlacement)> = Vec::with_capacity(sockets.len());

        if !left_rail.is_empty() {
            let placed = solve_vertical_rail(
                left_rail,
                RailSide::Left,
                ctx,
                [side_y_min, side_y_max],
            );
            solved.extend(placed);
        }

        if !right_rail.is_empty() {
            let placed = solve_vertical_rail(
                right_rail,
                RailSide::Right,
                ctx,
                [side_y_min, side_y_max],
            );
            solved.extend(placed);
        }

        let final_top_bot_x = if solved.is_empty() {
            [safe.x, safe.right()]
        } else {
            top_bot_x_range
        };

        if !top_rail.is_empty() {
            let placed = solve_horizontal_rail(top_rail, RailSide::Top, ctx, final_top_bot_x);
            solved.extend(placed);
        }

        if !bot_rail.is_empty() {
            let placed = solve_horizontal_rail(bot_rail, RailSide::Bottom, ctx, final_top_bot_x);
            solved.extend(placed);
        }

        solved.sort_by_key(|(orig_index, _)| *orig_index);
        solved.into_iter().map(|(_, p)| p).collect()
    }
}

pub fn callout_attach_point(placement: &RadialCalloutPlacement) -> [f32; 2] {
    let r = placement.box_rect;
    let e = placement.elbow_px;
    if e[0] <= r.x {
        [r.x, e[1].clamp(r.y, r.bottom())]
    } else if e[0] >= r.right() {
        [r.right(), e[1].clamp(r.y, r.bottom())]
    } else if e[1] <= r.y {
        [e[0].clamp(r.x, r.right()), r.y]
    } else if e[1] >= r.bottom() {
        [e[0].clamp(r.x, r.right()), r.bottom()]
    } else {
        r.center()
    }
}

pub fn radial_leaders_cross(a: &RadialCalloutPlacement, b: &RadialCalloutPlacement) -> bool {
    let pa = callout_attach_point(a);
    let pb = callout_attach_point(b);
    segments_intersect(a.anchor_px, a.elbow_px, b.anchor_px, b.elbow_px, true)
        || segments_intersect(a.anchor_px, a.elbow_px, b.elbow_px, pb, false)
        || segments_intersect(a.elbow_px, pa, b.anchor_px, b.elbow_px, false)
        || segments_intersect(a.elbow_px, pa, b.elbow_px, pb, false)
}

pub fn push_radial_callouts(
    placements: &[RadialCalloutPlacement],
    style: &RadialCalloutStyle,
    out: &mut UiDrawList,
) {
    for placement in placements {
        let attach = callout_attach_point(placement);
        out.commands.push(UiDrawCmd::Line {
            start: placement.anchor_px,
            end: placement.elbow_px,
            width_px: style.line_width_px,
            round_cap: true,
            rgba: style.line_rgba,
            clip: style.clip,
        });
        out.commands.push(UiDrawCmd::Line {
            start: placement.elbow_px,
            end: attach,
            width_px: style.line_width_px,
            round_cap: true,
            rgba: style.line_rgba,
            clip: style.clip,
        });
        out.commands.push(UiDrawCmd::Ring {
            center: placement.anchor_px,
            radius_px: style.anchor_radius_px,
            width_px: style.anchor_stroke_px,
            rgba: style.anchor_rgba,
            clip: style.clip,
        });
        out.commands.push(UiDrawCmd::Quad {
            rect: placement.box_rect,
            radius_px: style.box_radius_px,
            fill_rgba: style.box_fill_rgba,
            border_rgba: style.box_border_rgba,
            border_px: style.box_border_px,
            clip: style.clip,
        });
    }
}

pub fn push_radial_callouts_labeled(
    placements: &[RadialCalloutPlacement],
    labels: &[&str],
    style: &RadialCalloutStyle,
    text_rgba: [f32; 4],
    text_size_px: f32,
    out: &mut UiDrawList,
) {
    push_radial_callouts(placements, style, out);
    let size = sanitize_positive(text_size_px, 12.0);
    for (placement, label) in placements.iter().zip(labels.iter()) {
        let r = placement.box_rect;
        let pad_x = 8.0_f32.min(0.25 * r.w);
        let baseline_y = r.y + 0.5 * (r.h - size).max(0.0);
        out.commands.push(UiDrawCmd::TextRun {
            origin: [r.x + pad_x, baseline_y],
            size_px: size,
            tabular_nums: true,
            rgba: text_rgba,
            text: String::from(*label),
            clip: Some(r),
        });
    }
}

#[derive(Clone, Copy, Debug)]
struct ProjectedSocket {
    orig_index: usize,
    id: u32,
    anchor_px: [f32; 2],
    size: [f32; 2],
    behind_camera: bool,
}

#[derive(Clone, Copy, Debug)]
struct RailContext {
    safe: UiRect,
    sil: UiRect,
    gutter: f32,
    elbow_offset: f32,
    gap: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RailSide {
    Left,
    Right,
    Top,
    Bottom,
}

#[inline]
fn sanitize_non_neg(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 {
        v
    } else {
        0.0
    }
}

#[inline]
fn sanitize_positive(v: f32, fallback: f32) -> f32 {
    if v.is_finite() && v > 1e-4 {
        v
    } else {
        fallback
    }
}

fn sanitize_silhouette(rect: UiRect, safe: UiRect) -> UiRect {
    let valid = rect.x.is_finite()
        && rect.y.is_finite()
        && rect.w.is_finite()
        && rect.h.is_finite()
        && rect.w > 0.0
        && rect.h > 0.0;
    if valid {
        rect
    } else {
        let c = safe.center();
        UiRect::new(c[0], c[1], 0.0, 0.0)
    }
}

fn project_socket(view_proj: Mat4, viewport: [f32; 2], world_pos: Vec3) -> ([f32; 2], bool) {
    let vw = viewport[0];
    let vh = viewport[1];
    let anchor_pad = 4.0_f32.min(0.25 * vw.min(vh));
    let px_pos = Vec3::new(
        if world_pos.x.is_finite() {
            world_pos.x
        } else {
            0.0
        },
        if world_pos.y.is_finite() {
            world_pos.y
        } else {
            0.0
        },
        if world_pos.z.is_finite() {
            world_pos.z
        } else {
            0.0
        },
    );
    let clip = view_proj * Vec4::new(px_pos.x, px_pos.y, px_pos.z, 1.0);
    if !clip.x.is_finite() || !clip.y.is_finite() || !clip.z.is_finite() || !clip.w.is_finite() {
        return ([0.5 * vw, 0.5 * vh], true);
    }

    let behind_camera = clip.w <= 1e-4;
    let (ndc_x, ndc_y) = if behind_camera {
        let ax = abs_f32(clip.x);
        let ay = abs_f32(clip.y);
        let peak = ax.max(ay);
        if peak > 1e-6 {
            ((clip.x / peak).clamp(-1.0, 1.0), (clip.y / peak).clamp(-1.0, 1.0))
        } else {
            (0.0, -1.0)
        }
    } else {
        (
            (clip.x / clip.w).clamp(-1.0, 1.0),
            (clip.y / clip.w).clamp(-1.0, 1.0),
        )
    };

    let sx = ((ndc_x * 0.5 + 0.5) * vw).clamp(anchor_pad, (vw - anchor_pad).max(anchor_pad));
    let sy = ((0.5 - ndc_y * 0.5) * vh).clamp(anchor_pad, (vh - anchor_pad).max(anchor_pad));
    ([sx, sy], behind_camera)
}

fn required_span_y(items: &[ProjectedSocket], gap: f32) -> f32 {
    if items.is_empty() {
        return 0.0;
    }
    let sum_h: f32 = items.iter().map(|i| i.size[1]).sum();
    sum_h + gap * (items.len().saturating_sub(1) as f32)
}

fn required_span_x(items: &[ProjectedSocket], gap: f32) -> f32 {
    if items.is_empty() {
        return 0.0;
    }
    let sum_w: f32 = items.iter().map(|i| i.size[0]).sum();
    sum_w + gap * (items.len().saturating_sub(1) as f32)
}

fn cmp_f32(a: f32, b: f32) -> Ordering {
    a.total_cmp(&b)
}

fn rebalance_side_rails(
    left: &mut Vec<ProjectedSocket>,
    right: &mut Vec<ProjectedSocket>,
    sil: UiRect,
    avail_h: f32,
    gap: f32,
) {
    let total_limit = left.len() + right.len();
    for _ in 0..total_limit {
        let lh = required_span_y(left, gap);
        let rh = required_span_y(right, gap);
        if rh > avail_h && right.len() > 1 {
            let best_idx = right
                .iter()
                .enumerate()
                .filter(|(_, item)| item.behind_camera || item.anchor_px[0] <= sil.right() + 1.0)
                .min_by(|(_, a), (_, b)| {
                    cmp_f32(a.anchor_px[0], b.anchor_px[0])
                        .then_with(|| cmp_f32(a.anchor_px[1], b.anchor_px[1]))
                        .then_with(|| a.id.cmp(&b.id))
                })
                .map(|(idx, _)| idx);
            if let Some(idx) = best_idx {
                let candidate = right[idx];
                let next_lh = lh + candidate.size[1] + if left.is_empty() { 0.0 } else { gap };
                if next_lh <= avail_h || next_lh < rh {
                    right.remove(idx);
                    left.push(candidate);
                    continue;
                }
            }
        }
        if lh > avail_h && left.len() > 1 {
            let best_idx = left
                .iter()
                .enumerate()
                .filter(|(_, item)| item.behind_camera || item.anchor_px[0] >= sil.x - 1.0)
                .max_by(|(_, a), (_, b)| {
                    cmp_f32(a.anchor_px[0], b.anchor_px[0])
                        .then_with(|| cmp_f32(a.anchor_px[1], b.anchor_px[1]))
                        .then_with(|| a.id.cmp(&b.id))
                })
                .map(|(idx, _)| idx);
            if let Some(idx) = best_idx {
                let candidate = left[idx];
                let next_rh = rh + candidate.size[1] + if right.is_empty() { 0.0 } else { gap };
                if next_rh <= avail_h || next_rh < lh {
                    left.remove(idx);
                    right.push(candidate);
                    continue;
                }
            }
        }
        break;
    }
}

fn rebalance_top_bot_rails(
    top: &mut Vec<ProjectedSocket>,
    bot: &mut Vec<ProjectedSocket>,
    avail_w: f32,
    gap: f32,
) {
    let total_limit = top.len() + bot.len();
    for _ in 0..total_limit {
        let tw = required_span_x(top, gap);
        let bw = required_span_x(bot, gap);
        if bw > avail_w && bot.len() > 1 {
            if let Some((idx, _)) = bot.iter().enumerate().min_by(|(_, a), (_, b)| {
                cmp_f32(a.anchor_px[1], b.anchor_px[1])
                    .then_with(|| cmp_f32(a.anchor_px[0], b.anchor_px[0]))
                    .then_with(|| a.id.cmp(&b.id))
            }) {
                let candidate = bot[idx];
                let next_tw = tw + candidate.size[0] + if top.is_empty() { 0.0 } else { gap };
                if next_tw <= avail_w || next_tw < bw {
                    bot.remove(idx);
                    top.push(candidate);
                    continue;
                }
            }
        }
        if tw > avail_w && top.len() > 1 {
            if let Some((idx, _)) = top.iter().enumerate().max_by(|(_, a), (_, b)| {
                cmp_f32(a.anchor_px[1], b.anchor_px[1])
                    .then_with(|| cmp_f32(a.anchor_px[0], b.anchor_px[0]))
                    .then_with(|| a.id.cmp(&b.id))
            }) {
                let candidate = top[idx];
                let next_bw = bw + candidate.size[0] + if bot.is_empty() { 0.0 } else { gap };
                if next_bw <= avail_w || next_bw < tw {
                    top.remove(idx);
                    bot.push(candidate);
                    continue;
                }
            }
        }
        break;
    }
}

#[derive(Clone, Copy)]
struct OverflowPolicy {
    x_range: [f32; 2],
    can_top: bool,
    can_bot: bool,
}

fn spill_overflow_to_top_bottom(
    left: &mut Vec<ProjectedSocket>,
    right: &mut Vec<ProjectedSocket>,
    top: &mut Vec<ProjectedSocket>,
    bot: &mut Vec<ProjectedSocket>,
    ctx: RailContext,
    policy: OverflowPolicy,
) {
    if !policy.can_top && !policy.can_bot {
        return;
    }
    let safe = ctx.safe;
    let gap = ctx.gap;
    let horiz_avail = (policy.x_range[1] - policy.x_range[0]).max(0.0);
    let can_top = policy.can_top;
    let can_bot = policy.can_bot;
    let total_limit = left.len() + right.len();
    for _ in 0..total_limit {
        let side_avail = safe.h;
        let lh = required_span_y(left, gap);
        let rh = required_span_y(right, gap);
        if lh <= side_avail && rh <= side_avail {
            break;
        }

        let mut moved = false;
        if can_top {
            let best_left = left.iter().enumerate().min_by(|(_, a), (_, b)| {
                cmp_f32(a.anchor_px[1], b.anchor_px[1]).then_with(|| a.id.cmp(&b.id))
            });
            let best_right = right.iter().enumerate().min_by(|(_, a), (_, b)| {
                cmp_f32(a.anchor_px[1], b.anchor_px[1]).then_with(|| a.id.cmp(&b.id))
            });
            let pick_left = match (best_left, best_right) {
                (Some((_, a)), Some((_, b))) => a.anchor_px[1] <= b.anchor_px[1],
                (Some(_), None) => true,
                _ => false,
            };
            let cand = if pick_left {
                best_left.map(|(idx, item)| (true, idx, *item))
            } else {
                best_right.map(|(idx, item)| (false, idx, *item))
            };
            if let Some((from_left, idx, item)) = cand {
                let next_tw =
                    required_span_x(top, gap) + item.size[0] + if top.is_empty() { 0.0 } else { gap };
                if next_tw <= horiz_avail {
                    if from_left {
                        left.remove(idx);
                    } else {
                        right.remove(idx);
                    }
                    top.push(item);
                    moved = true;
                }
            }
        }

        if !moved && can_bot {
            let best_left = left.iter().enumerate().max_by(|(_, a), (_, b)| {
                cmp_f32(a.anchor_px[1], b.anchor_px[1]).then_with(|| a.id.cmp(&b.id))
            });
            let best_right = right.iter().enumerate().max_by(|(_, a), (_, b)| {
                cmp_f32(a.anchor_px[1], b.anchor_px[1]).then_with(|| a.id.cmp(&b.id))
            });
            let pick_left = match (best_left, best_right) {
                (Some((_, a)), Some((_, b))) => a.anchor_px[1] >= b.anchor_px[1],
                (Some(_), None) => true,
                _ => false,
            };
            let cand = if pick_left {
                best_left.map(|(idx, item)| (true, idx, *item))
            } else {
                best_right.map(|(idx, item)| (false, idx, *item))
            };
            if let Some((from_left, idx, item)) = cand {
                let next_bw =
                    required_span_x(bot, gap) + item.size[0] + if bot.is_empty() { 0.0 } else { gap };
                if next_bw <= horiz_avail {
                    if from_left {
                        left.remove(idx);
                    } else {
                        right.remove(idx);
                    }
                    bot.push(item);
                    moved = true;
                }
            }
        }

        if !moved {
            break;
        }
    }
}

#[derive(Clone, Copy)]
struct PavaBlock {
    start: usize,
    end: usize,
    sum: f32,
    count: usize,
}

fn pack_intervals_1d(targets: &[f32], extents: &[f32], min_pos: f32, max_pos: f32, gap: f32) -> Vec<f32> {
    let n = targets.len();
    if n == 0 {
        return Vec::new();
    }
    let avail = (max_pos - min_pos).max(0.0);
    let sum_ext: f32 = extents.iter().copied().sum();
    let eff_gap = if n > 1 {
        let max_gap = ((avail - sum_ext) / ((n - 1) as f32)).max(0.0);
        gap.min(max_gap)
    } else {
        0.0
    };

    let mut offsets = Vec::with_capacity(n);
    let mut acc = 0.0_f32;
    for (idx, &ext) in extents.iter().enumerate() {
        offsets.push(acc);
        acc += ext;
        if idx + 1 < n {
            acc += eff_gap;
        }
    }

    let z_min = min_pos;
    let z_max = (max_pos - acc).max(z_min);

    let mut stack: Vec<PavaBlock> = Vec::with_capacity(n);
    for i in 0..n {
        let desired_start = targets[i] - 0.5 * extents[i];
        let val = desired_start - offsets[i];
        stack.push(PavaBlock {
            start: i,
            end: i + 1,
            sum: val,
            count: 1,
        });
        while stack.len() >= 2 {
            let last = stack[stack.len() - 1];
            let prev = stack[stack.len() - 2];
            if prev.sum * (last.count as f32) > last.sum * (prev.count as f32) {
                stack.pop();
                let merged = stack.last_mut().unwrap();
                merged.end = last.end;
                merged.sum += last.sum;
                merged.count += last.count;
            } else {
                break;
            }
        }
    }

    let mut out = vec![min_pos; n];
    for block in stack {
        let z = (block.sum / (block.count as f32)).clamp(z_min, z_max);
        for i in block.start..block.end {
            out[i] = z + offsets[i];
        }
    }
    out
}

#[derive(Clone, Copy)]
struct VerticalRailSpec {
    side: RailSide,
    box_edge_x: f32,
    elbow_x: f32,
    safe: UiRect,
    y_range: [f32; 2],
    gap: f32,
}

fn build_vertical_rail_placements(
    order: &[ProjectedSocket],
    spec: VerticalRailSpec,
    uniform_slot_h: Option<f32>,
) -> Vec<RadialCalloutPlacement> {
    let n = order.len();
    let targets: Vec<f32> = order.iter().map(|i| i.anchor_px[1]).collect();
    let extents: Vec<f32> = if let Some(sh) = uniform_slot_h {
        vec![sh; n]
    } else {
        order.iter().map(|i| i.size[1]).collect()
    };
    let starts = pack_intervals_1d(&targets, &extents, spec.y_range[0], spec.y_range[1], spec.gap);

    let mut placements = Vec::with_capacity(n);
    for (i, item) in order.iter().enumerate() {
        let slot_h = extents[i];
        let box_h = item.size[1].min(slot_h);
        let box_y = starts[i] + 0.5 * (slot_h - box_h);
        let box_w = match spec.side {
            RailSide::Left => item.size[0].min((spec.box_edge_x - spec.safe.x).max(1.0)),
            RailSide::Right => item.size[0].min((spec.safe.right() - spec.box_edge_x).max(1.0)),
            _ => item.size[0],
        };
        let box_x = match spec.side {
            RailSide::Left => (spec.box_edge_x - box_w).max(spec.safe.x),
            RailSide::Right => spec.box_edge_x.min((spec.safe.right() - box_w).max(spec.safe.x)),
            _ => spec.box_edge_x,
        };
        let cy = box_y + 0.5 * box_h;
        let elbow_px = [spec.elbow_x, cy];
        let anchor_px = if item.behind_camera {
            elbow_px
        } else {
            item.anchor_px
        };
        placements.push(RadialCalloutPlacement {
            id: item.id,
            anchor_px,
            elbow_px,
            box_rect: UiRect::new(box_x, box_y, box_w, box_h),
        });
    }
    placements
}

#[derive(Clone, Copy)]
struct HorizontalRailSpec {
    side: RailSide,
    box_edge_y: f32,
    elbow_y: f32,
    safe: UiRect,
    x_range: [f32; 2],
    gap: f32,
}

fn build_horizontal_rail_placements(
    order: &[ProjectedSocket],
    spec: HorizontalRailSpec,
    uniform_slot_w: Option<f32>,
) -> Vec<RadialCalloutPlacement> {
    let n = order.len();
    let targets: Vec<f32> = order.iter().map(|i| i.anchor_px[0]).collect();
    let extents: Vec<f32> = if let Some(sw) = uniform_slot_w {
        vec![sw; n]
    } else {
        order.iter().map(|i| i.size[0]).collect()
    };
    let starts = pack_intervals_1d(&targets, &extents, spec.x_range[0], spec.x_range[1], spec.gap);

    let mut placements = Vec::with_capacity(n);
    for (i, item) in order.iter().enumerate() {
        let slot_w = extents[i];
        let box_w = item.size[0].min(slot_w);
        let box_x = starts[i] + 0.5 * (slot_w - box_w);
        let box_h = match spec.side {
            RailSide::Top => item.size[1].min((spec.box_edge_y - spec.safe.y).max(1.0)),
            RailSide::Bottom => item.size[1].min((spec.safe.bottom() - spec.box_edge_y).max(1.0)),
            _ => item.size[1],
        };
        let box_y = match spec.side {
            RailSide::Top => (spec.box_edge_y - box_h).max(spec.safe.y),
            RailSide::Bottom => spec.box_edge_y.min((spec.safe.bottom() - box_h).max(spec.safe.y)),
            _ => spec.box_edge_y,
        };
        let cx = box_x + 0.5 * box_w;
        let elbow_px = [cx, spec.elbow_y];
        let anchor_px = if item.behind_camera {
            elbow_px
        } else {
            item.anchor_px
        };
        placements.push(RadialCalloutPlacement {
            id: item.id,
            anchor_px,
            elbow_px,
            box_rect: UiRect::new(box_x, box_y, box_w, box_h),
        });
    }
    placements
}

fn rail_crossing_count(placements: &[RadialCalloutPlacement]) -> usize {
    let mut count = 0;
    for i in 0..placements.len() {
        for j in (i + 1)..placements.len() {
            if radial_leaders_cross(&placements[i], &placements[j]) {
                count += 1;
            }
        }
    }
    count
}

fn rail_total_leader_len(placements: &[RadialCalloutPlacement]) -> f32 {
    let mut total = 0.0_f32;
    for p in placements {
        total += sqrt_f32(dist_sq2(p.anchor_px, p.elbow_px));
    }
    total
}

fn uncross_rail<F>(order: &mut [ProjectedSocket], build: F) -> Vec<RadialCalloutPlacement>
where
    F: Fn(&[ProjectedSocket]) -> Vec<RadialCalloutPlacement>,
{
    let n = order.len();
    let mut best_placements = build(order);
    let mut best_crossings = rail_crossing_count(&best_placements);
    if best_crossings == 0 || n < 2 {
        return best_placements;
    }
    let mut best_len = rail_total_leader_len(&best_placements);
    let max_iters = (n * n).max(16) * 4;

    for _ in 0..max_iters {
        if best_crossings == 0 {
            break;
        }
        let mut best_swap: Option<(usize, usize, usize, f32)> = None;
        for i in 0..n {
            for j in (i + 1)..n {
                if !radial_leaders_cross(&best_placements[i], &best_placements[j]) {
                    continue;
                }
                order.swap(i, j);
                let cand = build(order);
                let cand_cross = rail_crossing_count(&cand);
                let cand_len = rail_total_leader_len(&cand);
                order.swap(i, j);

                let better = cand_cross < best_crossings
                    || (cand_cross == best_crossings && cand_len < best_len - 1e-3);
                if better {
                    let is_top = match best_swap {
                        None => true,
                        Some((_, _, prev_c, prev_l)) => {
                            cand_cross < prev_c || (cand_cross == prev_c && cand_len < prev_l)
                        }
                    };
                    if is_top {
                        best_swap = Some((i, j, cand_cross, cand_len));
                    }
                }
            }
        }

        if let Some((si, sj, _, _)) = best_swap {
            order.swap(si, sj);
            best_placements = build(order);
            best_crossings = rail_crossing_count(&best_placements);
            best_len = rail_total_leader_len(&best_placements);
        } else {
            break;
        }
    }

    best_placements
}

fn uncross_fixed_slots(
    order: &mut [ProjectedSocket],
    slot_elbows: &[[f32; 2]],
    slot_boxes: &[UiRect],
) -> Vec<RadialCalloutPlacement> {
    let n = order.len();
    let mut assign: Vec<usize> = (0..n).collect();
    let build_from = |perm: &[usize]| -> Vec<RadialCalloutPlacement> {
        perm.iter()
            .enumerate()
            .map(|(slot_idx, &item_idx)| {
                let item = order[item_idx];
                let slot_box = slot_boxes[slot_idx];
                let bh = item.size[1].min(slot_box.h);
                let bw = item.size[0].min(slot_box.w);
                let by = slot_box.y + 0.5 * (slot_box.h - bh);
                let bx = slot_box.x + 0.5 * (slot_box.w - bw);
                let elbow_px = slot_elbows[slot_idx];
                let anchor_px = if item.behind_camera {
                    elbow_px
                } else {
                    item.anchor_px
                };
                RadialCalloutPlacement {
                    id: item.id,
                    anchor_px,
                    elbow_px,
                    box_rect: UiRect::new(bx, by, bw, bh),
                }
            })
            .collect()
    };

    let max_iters = (n * n).max(16) * 8;
    for _ in 0..max_iters {
        let cur = build_from(&assign);
        let mut swapped = false;
        'outer: for i in 0..n {
            for j in (i + 1)..n {
                if radial_leaders_cross(&cur[i], &cur[j]) {
                    let before_len = sqrt_f32(dist_sq2(cur[i].anchor_px, cur[i].elbow_px))
                        + sqrt_f32(dist_sq2(cur[j].anchor_px, cur[j].elbow_px));
                    let after_len = sqrt_f32(dist_sq2(cur[i].anchor_px, cur[j].elbow_px))
                        + sqrt_f32(dist_sq2(cur[j].anchor_px, cur[i].elbow_px));
                    if after_len <= before_len + 1e-4 {
                        assign.swap(i, j);
                        swapped = true;
                        break 'outer;
                    }
                }
            }
        }
        if !swapped {
            break;
        }
    }

    let original: Vec<ProjectedSocket> = order.to_vec();
    let result = build_from(&assign);
    for (slot_idx, &item_idx) in assign.iter().enumerate() {
        order[slot_idx] = original[item_idx];
    }
    result
}

fn solve_vertical_rail(
    mut items: Vec<ProjectedSocket>,
    side: RailSide,
    ctx: RailContext,
    y_range: [f32; 2],
) -> Vec<(usize, RadialCalloutPlacement)> {
    let safe = ctx.safe;
    let sil = ctx.sil;
    let gutter = ctx.gutter;
    let elbow_offset = ctx.elbow_offset;
    let gap = ctx.gap;
    items.sort_by(|a, b| {
        cmp_f32(a.anchor_px[1], b.anchor_px[1])
            .then_with(|| cmp_f32(a.anchor_px[0], b.anchor_px[0]))
            .then_with(|| a.id.cmp(&b.id))
    });

    let max_bw = items.iter().fold(0.0_f32, |acc, i| acc.max(i.size[0]));
    let (box_edge_x, elbow_x) = match side {
        RailSide::Left => {
            let min_ax = items
                .iter()
                .filter(|i| !i.behind_camera)
                .fold(f32::MAX, |acc, i| acc.min(i.anchor_px[0]));
            let mut right_edge = (sil.x - gutter).clamp(safe.x, safe.right());
            if min_ax < f32::MAX {
                let pushed = min_ax - gutter;
                if pushed < right_edge && pushed - max_bw >= safe.x {
                    right_edge = pushed;
                }
            }
            let raw_elbow = (right_edge + elbow_offset.max(2.0)).min(safe.right());
            let clamped_elbow = if min_ax < f32::MAX && min_ax > right_edge + 2.0 {
                raw_elbow.min(0.5 * (right_edge + min_ax))
            } else {
                raw_elbow.min(sil.x.max(right_edge + 1.0).min(safe.right()))
            };
            (right_edge, clamped_elbow)
        }
        RailSide::Right => {
            let max_ax = items
                .iter()
                .filter(|i| !i.behind_camera)
                .fold(f32::MIN, |acc, i| acc.max(i.anchor_px[0]));
            let mut left_edge = (sil.right() + gutter).clamp(safe.x, safe.right());
            if max_ax > f32::MIN {
                let pushed = max_ax + gutter;
                if pushed > left_edge && pushed + max_bw <= safe.right() {
                    left_edge = pushed;
                }
            }
            let raw_elbow = (left_edge - elbow_offset.max(2.0)).max(safe.x);
            let clamped_elbow = if max_ax > f32::MIN && max_ax < left_edge - 2.0 {
                raw_elbow.max(0.5 * (max_ax + left_edge))
            } else {
                raw_elbow.max(sil.right().min(left_edge - 1.0).max(safe.x))
            };
            (left_edge, clamped_elbow)
        }
        _ => (sil.right() + gutter, sil.right() + 0.5 * gutter),
    };

    let spec = VerticalRailSpec {
        side,
        box_edge_x,
        elbow_x,
        safe,
        y_range,
        gap,
    };

    let mut placements = uncross_rail(&mut items, |ord| {
        build_vertical_rail_placements(ord, spec, None)
    });

    if rail_crossing_count(&placements) > 0 {
        let max_bh = items.iter().fold(0.0_f32, |acc, i| acc.max(i.size[1]));
        let avail_h = (y_range[1] - y_range[0]).max(1.0);
        let n = items.len();
        let uniform_h = if (n as f32) * max_bh <= avail_h {
            Some(max_bh)
        } else {
            None
        };
        if uniform_h.is_some() {
            let base = build_vertical_rail_placements(&items, spec, uniform_h);
            let slot_elbows: Vec<[f32; 2]> = base.iter().map(|p| p.elbow_px).collect();
            let slot_boxes: Vec<UiRect> = base.iter().map(|p| p.box_rect).collect();
            let fixed = uncross_fixed_slots(&mut items, &slot_elbows, &slot_boxes);
            if rail_crossing_count(&fixed) < rail_crossing_count(&placements) {
                placements = fixed;
            }
        }
    }

    items
        .into_iter()
        .zip(placements)
        .map(|(item, placement)| (item.orig_index, placement))
        .collect()
}

fn solve_horizontal_rail(
    mut items: Vec<ProjectedSocket>,
    side: RailSide,
    ctx: RailContext,
    x_range: [f32; 2],
) -> Vec<(usize, RadialCalloutPlacement)> {
    let safe = ctx.safe;
    let sil = ctx.sil;
    let gutter = ctx.gutter;
    let elbow_offset = ctx.elbow_offset;
    let gap = ctx.gap;
    items.sort_by(|a, b| {
        cmp_f32(a.anchor_px[0], b.anchor_px[0])
            .then_with(|| cmp_f32(a.anchor_px[1], b.anchor_px[1]))
            .then_with(|| a.id.cmp(&b.id))
    });

    let max_bh = items.iter().fold(0.0_f32, |acc, i| acc.max(i.size[1]));
    let (box_edge_y, elbow_y) = match side {
        RailSide::Top => {
            let min_ay = items
                .iter()
                .filter(|i| !i.behind_camera)
                .fold(f32::MAX, |acc, i| acc.min(i.anchor_px[1]));
            let mut bot_edge = (sil.y - gutter).clamp(safe.y, safe.bottom());
            if min_ay < f32::MAX {
                let pushed = min_ay - gutter;
                if pushed < bot_edge && pushed - max_bh >= safe.y {
                    bot_edge = pushed;
                }
            }
            let raw_elbow = (bot_edge + elbow_offset.max(2.0)).min(safe.bottom());
            let clamped_elbow = if min_ay < f32::MAX && min_ay > bot_edge + 2.0 {
                raw_elbow.min(0.5 * (bot_edge + min_ay))
            } else {
                raw_elbow.min(sil.y.max(bot_edge + 1.0).min(safe.bottom()))
            };
            (bot_edge, clamped_elbow)
        }
        RailSide::Bottom => {
            let max_ay = items
                .iter()
                .filter(|i| !i.behind_camera)
                .fold(f32::MIN, |acc, i| acc.max(i.anchor_px[1]));
            let mut top_edge = (sil.bottom() + gutter).clamp(safe.y, safe.bottom());
            if max_ay > f32::MIN {
                let pushed = max_ay + gutter;
                if pushed > top_edge && pushed + max_bh <= safe.bottom() {
                    top_edge = pushed;
                }
            }
            let raw_elbow = (top_edge - elbow_offset.max(2.0)).max(safe.y);
            let clamped_elbow = if max_ay > f32::MIN && max_ay < top_edge - 2.0 {
                raw_elbow.max(0.5 * (max_ay + top_edge))
            } else {
                raw_elbow.max(sil.bottom().min(top_edge - 1.0).max(safe.y))
            };
            (top_edge, clamped_elbow)
        }
        _ => (sil.y - gutter, sil.y - 0.5 * gutter),
    };

    let spec = HorizontalRailSpec {
        side,
        box_edge_y,
        elbow_y,
        safe,
        x_range,
        gap,
    };

    let mut placements = uncross_rail(&mut items, |ord| {
        build_horizontal_rail_placements(ord, spec, None)
    });

    if rail_crossing_count(&placements) > 0 {
        let max_bw = items.iter().fold(0.0_f32, |acc, i| acc.max(i.size[0]));
        let n = items.len();
        let avail_w = (x_range[1] - x_range[0]).max(1.0);
        let uniform_w = if (n as f32) * max_bw <= avail_w {
            Some(max_bw)
        } else {
            None
        };
        if uniform_w.is_some() {
            let base = build_horizontal_rail_placements(&items, spec, uniform_w);
            let slot_elbows: Vec<[f32; 2]> = base.iter().map(|p| p.elbow_px).collect();
            let slot_boxes: Vec<UiRect> = base.iter().map(|p| p.box_rect).collect();
            let fixed = uncross_fixed_slots(&mut items, &slot_elbows, &slot_boxes);
            if rail_crossing_count(&fixed) < rail_crossing_count(&placements) {
                placements = fixed;
            }
        }
    }

    items
        .into_iter()
        .zip(placements)
        .map(|(item, placement)| (item.orig_index, placement))
        .collect()
}

#[inline]
fn sub2(a: [f32; 2], b: [f32; 2]) -> [f32; 2] {
    [a[0] - b[0], a[1] - b[1]]
}

#[inline]
fn cross2(a: [f32; 2], b: [f32; 2]) -> f32 {
    a[0] * b[1] - a[1] * b[0]
}

#[inline]
fn dist_sq2(a: [f32; 2], b: [f32; 2]) -> f32 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    dx * dx + dy * dy
}

fn point_on_segment(p: [f32; 2], a: [f32; 2], b: [f32; 2], eps: f32) -> bool {
    let ab = sub2(b, a);
    let ap = sub2(p, a);
    let ab_len_sq = ab[0] * ab[0] + ab[1] * ab[1];
    if ab_len_sq <= eps * eps {
        return dist_sq2(p, a) <= eps * eps;
    }
    let len = sqrt_f32(ab_len_sq);
    if abs_f32(cross2(ab, ap)) > eps * len {
        return false;
    }
    let dot = ap[0] * ab[0] + ap[1] * ab[1];
    dot >= -eps * len && dot <= ab_len_sq + eps * len
}

fn segments_intersect(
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

    let a_min_x = a[0].min(b[0]) - eps;
    let a_max_x = a[0].max(b[0]) + eps;
    let a_min_y = a[1].min(b[1]) - eps;
    let a_max_y = a[1].max(b[1]) + eps;
    let c_min_x = c[0].min(d[0]) - eps;
    let c_max_x = c[0].max(d[0]) + eps;
    let c_min_y = c[1].min(d[1]) - eps;
    let c_max_y = c[1].max(d[1]) + eps;

    if a_max_x < c_min_x || c_max_x < a_min_x || a_max_y < c_min_y || c_max_y < a_min_y {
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

    point_on_segment(c, a, b, eps)
        || point_on_segment(d, a, b, eps)
        || point_on_segment(a, c, d, eps)
        || point_on_segment(b, c, d, eps)
}
