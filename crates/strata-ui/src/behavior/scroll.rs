use core::ops::Range;
use strata_core::math::floor_f32;

use crate::behavior::{BehaviorDispatch, StateFlags, UiEvent, UiKey, build_state_mask};
use crate::fate::{UiFateKind, UiFateLog, emit_fate};
use crate::{UiNodeId, UiRect, UiStateMask};

#[inline]
fn ceil_f32(x: f32) -> f32 {
    -floor_f32(-x)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollAreaBehavior {
    pub id: UiNodeId,
    pub layer: i32,
    pub viewport_h: f32,
    pub content_h: f32,
    pub offset_y: f32,
    pub wheel_scale: f32,
    pub hovered: bool,
    pub focused: bool,
    pub focus_visible: bool,
    pub disabled: bool,
}

impl ScrollAreaBehavior {
    pub fn new(id: UiNodeId, layer: i32, viewport_h: f32, content_h: f32) -> Self {
        Self {
            id,
            layer,
            viewport_h: if viewport_h.is_finite() {
                viewport_h.max(0.0)
            } else {
                0.0
            },
            content_h: if content_h.is_finite() {
                content_h.max(0.0)
            } else {
                0.0
            },
            offset_y: 0.0,
            wheel_scale: 1.0,
            hovered: false,
            focused: false,
            focus_visible: false,
            disabled: false,
        }
    }

    pub fn max_scroll(&self) -> f32 {
        (self.content_h - self.viewport_h).max(0.0)
    }

    pub fn set_offset(&mut self, y: f32) -> bool {
        let next = if y.is_finite() {
            y.clamp(0.0, self.max_scroll())
        } else {
            0.0
        };
        let changed = (next - self.offset_y).abs() > 1e-6;
        self.offset_y = next;
        changed
    }

    pub fn scroll_by(&mut self, delta_y: f32) -> bool {
        if !delta_y.is_finite() {
            return false;
        }
        self.set_offset(self.offset_y + delta_y)
    }

    pub fn set_metrics(&mut self, viewport_h: f32, content_h: f32) {
        self.viewport_h = if viewport_h.is_finite() {
            viewport_h.max(0.0)
        } else {
            0.0
        };
        self.content_h = if content_h.is_finite() {
            content_h.max(0.0)
        } else {
            0.0
        };
        self.offset_y = self.offset_y.clamp(0.0, self.max_scroll());
    }

    pub fn thumb_ratio(&self) -> f32 {
        if self.content_h <= 0.0 || self.content_h <= self.viewport_h {
            1.0
        } else {
            (self.viewport_h / self.content_h).clamp(0.0, 1.0)
        }
    }

    pub fn scroll_fraction(&self) -> f32 {
        let max_s = self.max_scroll();
        if max_s <= 0.0 {
            0.0
        } else {
            (self.offset_y / max_s).clamp(0.0, 1.0)
        }
    }

    pub fn thumb_rect(&self, track: UiRect, min_thumb_px: f32) -> UiRect {
        let min_h = if min_thumb_px.is_finite() {
            min_thumb_px.max(0.0).min(track.h.max(0.0))
        } else {
            0.0
        };
        let thumb_h = (track.h.max(0.0) * self.thumb_ratio()).clamp(min_h, track.h.max(0.0));
        let travel = (track.h.max(0.0) - thumb_h).max(0.0);
        UiRect::new(
            track.x,
            track.y + travel * self.scroll_fraction(),
            track.w.max(0.0),
            thumb_h,
        )
    }

    pub fn state_mask(&self) -> UiStateMask {
        build_state_mask(StateFlags {
            hovered: self.hovered,
            focus_visible: self.focus_visible,
            disabled: self.disabled,
            ..StateFlags::default()
        })
    }

    pub fn handle_event(&mut self, event: UiEvent, bounds: UiRect) -> BehaviorDispatch {
        match event {
            UiEvent::PointerMove { x, y } => {
                self.hovered = !self.disabled && bounds.contains(x, y);
                BehaviorDispatch::ignored()
            }
            UiEvent::Wheel { dy, .. } => {
                if self.disabled || (!self.hovered && !self.focused) {
                    return BehaviorDispatch::ignored();
                }
                let scale = if self.wheel_scale.is_finite() {
                    self.wheel_scale
                } else {
                    1.0
                };
                self.scroll_by(dy * scale);
                BehaviorDispatch::consumed()
            }
            _ => BehaviorDispatch::ignored(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VirtualListBehavior {
    pub id: UiNodeId,
    pub layer: i32,
    pub row_count: usize,
    pub row_height: f32,
    pub overscan: usize,
    pub scroll: ScrollAreaBehavior,
    pub selected: Option<usize>,
    pub focused: bool,
    pub focus_visible: bool,
    pub disabled: bool,
}

impl VirtualListBehavior {
    pub fn new(
        id: UiNodeId,
        layer: i32,
        row_count: usize,
        row_height: f32,
        viewport_h: f32,
        overscan: usize,
    ) -> Self {
        let rh = if row_height.is_finite() && row_height > 0.0 {
            row_height
        } else {
            1.0
        };
        let content_h = (row_count as f32) * rh;
        Self {
            id,
            layer,
            row_count,
            row_height: rh,
            overscan,
            scroll: ScrollAreaBehavior::new(id, layer, viewport_h, content_h),
            selected: None,
            focused: false,
            focus_visible: false,
            disabled: false,
        }
    }

    pub fn set_focused(&mut self, focused: bool, visible: bool) {
        self.focused = focused && !self.disabled;
        self.focus_visible = self.focused && visible;
        self.scroll.focused = self.focused;
        self.scroll.focus_visible = self.focus_visible;
    }

    pub fn set_row_count(&mut self, row_count: usize) {
        self.row_count = row_count;
        let content_h = (row_count as f32) * self.row_height;
        self.scroll.set_metrics(self.scroll.viewport_h, content_h);
        if let Some(sel) = self.selected {
            if row_count == 0 {
                self.selected = None;
            } else if sel >= row_count {
                self.selected = Some(row_count - 1);
            }
        }
    }

    pub fn visible_range(&self) -> Range<usize> {
        if self.row_count == 0 || self.row_height <= 0.0 || self.scroll.viewport_h <= 0.0 {
            return 0..0;
        }
        let first = (floor_f32(self.scroll.offset_y / self.row_height).max(0.0) as usize)
            .min(self.row_count);
        let start = first.saturating_sub(self.overscan);
        let raw_end =
            ceil_f32((self.scroll.offset_y + self.scroll.viewport_h) / self.row_height).max(0.0)
                as usize;
        let end = raw_end.saturating_add(self.overscan).min(self.row_count);
        start..end.max(start)
    }

    pub fn row_rect(&self, index: usize, bounds: UiRect) -> UiRect {
        let y = bounds.y + (index as f32) * self.row_height - self.scroll.offset_y;
        UiRect::new(bounds.x, y, bounds.w.max(0.0), self.row_height)
    }

    pub fn scroll_into_view(&mut self, index: usize) {
        if self.row_count == 0 || index >= self.row_count {
            return;
        }
        let row_top = (index as f32) * self.row_height;
        let row_bottom = row_top + self.row_height;
        let view_top = self.scroll.offset_y;
        let view_bottom = view_top + self.scroll.viewport_h;
        if row_top < view_top {
            self.scroll.set_offset(row_top);
        } else if row_bottom > view_bottom {
            self.scroll.set_offset(row_bottom - self.scroll.viewport_h);
        }
    }

    pub fn select(&mut self, index: usize) -> bool {
        if self.disabled || index >= self.row_count {
            return false;
        }
        self.selected = Some(index);
        self.scroll_into_view(index);
        true
    }

    pub fn state_mask(&self) -> UiStateMask {
        build_state_mask(StateFlags {
            hovered: self.scroll.hovered,
            focus_visible: self.focus_visible,
            selected: self.selected.is_some(),
            disabled: self.disabled,
            ..StateFlags::default()
        })
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        bounds: UiRect,
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        match event {
            UiEvent::PointerMove { .. } | UiEvent::Wheel { .. } => {
                self.scroll.handle_event(event, bounds)
            }
            UiEvent::PointerDown { x, y, button } => {
                if button != 0 || !bounds.contains(x, y) {
                    return BehaviorDispatch::ignored();
                }
                if self.disabled {
                    emit_fate(fates, self.id, self.layer, UiFateKind::FocusRejectedDisabled);
                    return BehaviorDispatch::consumed();
                }
                self.set_focused(true, false);
                let local_y = (y - bounds.y) + self.scroll.offset_y;
                if local_y >= 0.0 && self.row_height > 0.0 {
                    let idx = floor_f32(local_y / self.row_height) as usize;
                    if idx < self.row_count {
                        self.select(idx);
                        emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                        return BehaviorDispatch::activated(self.id);
                    }
                }
                BehaviorDispatch::consumed()
            }
            UiEvent::KeyDown(key) => {
                if !self.focused || self.row_count == 0 {
                    return BehaviorDispatch::ignored();
                }
                if self.disabled {
                    emit_fate(fates, self.id, self.layer, UiFateKind::FocusRejectedDisabled);
                    return BehaviorDispatch::consumed();
                }
                match key {
                    UiKey::ArrowDown => {
                        self.focus_visible = true;
                        let next = match self.selected {
                            Some(cur) => (cur + 1).min(self.row_count - 1),
                            None => 0,
                        };
                        self.select(next);
                        BehaviorDispatch::consumed()
                    }
                    UiKey::ArrowUp => {
                        self.focus_visible = true;
                        let next = match self.selected {
                            Some(cur) => cur.saturating_sub(1),
                            None => 0,
                        };
                        self.select(next);
                        BehaviorDispatch::consumed()
                    }
                    UiKey::Enter | UiKey::Space => {
                        if self.selected.is_some() {
                            emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                            return BehaviorDispatch::activated(self.id);
                        }
                        BehaviorDispatch::consumed()
                    }
                    _ => BehaviorDispatch::ignored(),
                }
            }
            _ => BehaviorDispatch::ignored(),
        }
    }
}
