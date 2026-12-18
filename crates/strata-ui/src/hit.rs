use crate::UiRect;

pub const MIN_HIT_SLOP_PX: f32 = 36.0;
pub const TARGET_HIT_SLOP_PX: f32 = 44.0;

pub fn expand_hit_rect(rect: UiRect, min_px: f32) -> UiRect {
    let w = rect.w.max(min_px);
    let h = rect.h.max(min_px);
    let dx = 0.5 * (w - rect.w);
    let dy = 0.5 * (h - rect.h);
    UiRect::new(rect.x - dx, rect.y - dy, w, h)
}
