use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::UiRect;

#[inline]
fn clean_f32(v: f32) -> f32 {
    if v.is_finite() { v } else { 0.0 }
}

#[inline]
fn clean_non_neg(v: f32) -> f32 {
    if v.is_finite() && v > 0.0 { v } else { 0.0 }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Padding {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Padding {
    pub const ZERO: Self = Self {
        left: 0.0,
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
    };

    pub const fn new(left: f32, top: f32, right: f32, bottom: f32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }

    pub const fn all(px: f32) -> Self {
        Self::new(px, px, px, px)
    }

    pub const fn xy(horizontal: f32, vertical: f32) -> Self {
        Self::new(horizontal, vertical, horizontal, vertical)
    }
}

pub fn inset(rect: UiRect, p: Padding) -> UiRect {
    let rx = clean_f32(rect.x);
    let ry = clean_f32(rect.y);
    let rw = clean_non_neg(rect.w);
    let rh = clean_non_neg(rect.h);
    let pl = clean_non_neg(p.left);
    let pt = clean_non_neg(p.top);
    let pr = clean_non_neg(p.right);
    let pb = clean_non_neg(p.bottom);
    UiRect::new(
        rx + pl,
        ry + pt,
        (rw - pl - pr).max(0.0),
        (rh - pt - pb).max(0.0),
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Axis {
    #[default]
    Horizontal,
    Vertical,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
    Stretch,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Anchor {
    TopLeft,
    TopCenter,
    TopRight,
    CenterLeft,
    Center,
    CenterRight,
    #[default]
    BottomLeft,
    BottomCenter,
    BottomRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EdgeConstraints {
    pub min_w: f32,
    pub max_w: f32,
    pub min_h: f32,
    pub max_h: f32,
}

impl Default for EdgeConstraints {
    fn default() -> Self {
        Self {
            min_w: 0.0,
            max_w: f32::MAX,
            min_h: 0.0,
            max_h: f32::MAX,
        }
    }
}

impl EdgeConstraints {
    pub fn clamp_size(self, w: f32, h: f32) -> [f32; 2] {
        let min_w = clean_non_neg(self.min_w);
        let max_w = if self.max_w.is_finite() {
            self.max_w.max(min_w)
        } else {
            f32::MAX
        };
        let min_h = clean_non_neg(self.min_h);
        let max_h = if self.max_h.is_finite() {
            self.max_h.max(min_h)
        } else {
            f32::MAX
        };
        [
            clean_non_neg(w).clamp(min_w, max_w),
            clean_non_neg(h).clamp(min_h, max_h),
        ]
    }

    pub fn clamp_rect(self, rect: UiRect) -> UiRect {
        let [w, h] = self.clamp_size(rect.w, rect.h);
        UiRect::new(clean_f32(rect.x), clean_f32(rect.y), w, h)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StackItem {
    pub basis: f32,
    pub grow: f32,
    pub min_main: f32,
    pub max_main: f32,
    pub cross: Option<f32>,
}

impl StackItem {
    pub const fn fixed(main: f32, cross: Option<f32>) -> Self {
        Self {
            basis: main,
            grow: 0.0,
            min_main: 0.0,
            max_main: f32::MAX,
            cross,
        }
    }

    pub const fn flex(grow: f32, min_main: f32, cross: Option<f32>) -> Self {
        Self {
            basis: 0.0,
            grow,
            min_main,
            max_main: f32::MAX,
            cross,
        }
    }
}

pub fn align_rect(container: UiRect, size: [f32; 2], h_align: Align, v_align: Align) -> UiRect {
    let cx = clean_f32(container.x);
    let cy = clean_f32(container.y);
    let cw = clean_non_neg(container.w);
    let ch = clean_non_neg(container.h);
    let sw = clean_non_neg(size[0]);
    let sh = clean_non_neg(size[1]);

    let (x, w) = match h_align {
        Align::Start => (cx, sw),
        Align::Center => (cx + 0.5 * (cw - sw), sw),
        Align::End => (cx + (cw - sw), sw),
        Align::Stretch => (cx, cw),
    };
    let (y, h) = match v_align {
        Align::Start => (cy, sh),
        Align::Center => (cy + 0.5 * (ch - sh), sh),
        Align::End => (cy + (ch - sh), sh),
        Align::Stretch => (cy, ch),
    };
    UiRect::new(x, y, w, h)
}

pub fn layout_stack(
    container: UiRect,
    axis: Axis,
    align: Align,
    gap: f32,
    items: &[StackItem],
) -> Vec<UiRect> {
    if items.is_empty() {
        return Vec::new();
    }

    let cx = clean_f32(container.x);
    let cy = clean_f32(container.y);
    let cw = clean_non_neg(container.w);
    let ch = clean_non_neg(container.h);
    let step_gap = clean_non_neg(gap);

    let (main_total, cross_total) = match axis {
        Axis::Horizontal => (cw, ch),
        Axis::Vertical => (ch, cw),
    };
    let gaps_total = step_gap * (items.len().saturating_sub(1) as f32);

    let mut base_sizes = Vec::with_capacity(items.len());
    let mut base_sum = 0.0_f32;
    let mut grow_sum = 0.0_f32;

    for item in items {
        let lo = clean_non_neg(item.min_main);
        let hi = if item.max_main.is_finite() {
            item.max_main.max(lo)
        } else {
            f32::MAX
        };
        let b = clean_non_neg(item.basis);
        let g = clean_non_neg(item.grow);
        base_sizes.push((b, lo, hi, g));
        base_sum += b;
        grow_sum += g;
    }

    let free_main = (main_total - gaps_total - base_sum).max(0.0);
    let mut cursor = match axis {
        Axis::Horizontal => cx,
        Axis::Vertical => cy,
    };

    let mut out = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let (b, lo, hi, g) = base_sizes[idx];
        let extra = if grow_sum > 0.0 && g > 0.0 {
            free_main * (g / grow_sum)
        } else {
            0.0
        };
        let main_sz = (b + extra).clamp(lo, hi);
        let desired_cross = item.cross.map(clean_non_neg).unwrap_or(cross_total);
        let (cross_off, cross_sz) = match align {
            Align::Start => (0.0, desired_cross),
            Align::Center => (0.5 * (cross_total - desired_cross), desired_cross),
            Align::End => (cross_total - desired_cross, desired_cross),
            Align::Stretch => (0.0, cross_total),
        };

        let rect = match axis {
            Axis::Horizontal => UiRect::new(cursor, cy + cross_off, main_sz, cross_sz),
            Axis::Vertical => UiRect::new(cx + cross_off, cursor, cross_sz, main_sz),
        };
        out.push(rect);
        cursor += main_sz + step_gap;
    }

    out
}

pub fn layout_anchored(
    anchor_rect: UiRect,
    popup_size: [f32; 2],
    anchor: Anchor,
    offset: [f32; 2],
    viewport: UiRect,
    margin: f32,
) -> UiRect {
    let ax = clean_f32(anchor_rect.x);
    let ay = clean_f32(anchor_rect.y);
    let aw = clean_non_neg(anchor_rect.w);
    let ah = clean_non_neg(anchor_rect.h);
    let pw = clean_non_neg(popup_size[0]);
    let ph = clean_non_neg(popup_size[1]);
    let ox = clean_f32(offset[0]);
    let oy = clean_f32(offset[1]);
    let safe = inset(viewport, Padding::all(clean_non_neg(margin)));

    let mut x = match anchor {
        Anchor::TopLeft | Anchor::BottomLeft => ax + ox,
        Anchor::TopCenter | Anchor::Center | Anchor::BottomCenter => ax + 0.5 * (aw - pw) + ox,
        Anchor::TopRight | Anchor::BottomRight => ax + aw - pw + ox,
        Anchor::CenterLeft => ax - pw - ox,
        Anchor::CenterRight => ax + aw + ox,
    };

    let mut y = match anchor {
        Anchor::TopLeft | Anchor::TopCenter | Anchor::TopRight => ay - ph - oy,
        Anchor::CenterLeft | Anchor::Center | Anchor::CenterRight => ay + 0.5 * (ah - ph) + oy,
        Anchor::BottomLeft | Anchor::BottomCenter | Anchor::BottomRight => ay + ah + oy,
    };

    match anchor {
        Anchor::BottomLeft | Anchor::BottomCenter | Anchor::BottomRight => {
            if y + ph > safe.bottom() {
                let flipped = ay - ph - oy;
                if flipped >= safe.y {
                    y = flipped;
                }
            }
        }
        Anchor::TopLeft | Anchor::TopCenter | Anchor::TopRight => {
            if y < safe.y {
                let flipped = ay + ah + oy;
                if flipped + ph <= safe.bottom() {
                    y = flipped;
                }
            }
        }
        Anchor::CenterRight => {
            if x + pw > safe.right() {
                let flipped = ax - pw - ox;
                if flipped >= safe.x {
                    x = flipped;
                }
            }
        }
        Anchor::CenterLeft => {
            if x < safe.x {
                let flipped = ax + aw + ox;
                if flipped + pw <= safe.right() {
                    x = flipped;
                }
            }
        }
        Anchor::Center => {}
    }

    let max_x = (safe.right() - pw).max(safe.x);
    let max_y = (safe.bottom() - ph).max(safe.y);
    x = x.clamp(safe.x, max_x);
    y = y.clamp(safe.y, max_y);

    UiRect::new(x, y, pw, ph)
}
