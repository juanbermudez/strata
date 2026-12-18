use strata_core::math::round_f32;

use crate::behavior::{BehaviorDispatch, StateFlags, UiEvent, UiKey, build_state_mask};
use crate::fate::{UiFateKind, UiFateLog, emit_fate};
use crate::layout::Axis;
use crate::{UiNodeId, UiRect, UiStateMask};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SliderBehavior {
    pub id: UiNodeId,
    pub layer: i32,
    pub axis: Axis,
    pub min: f32,
    pub max: f32,
    pub step: f32,
    pub coarse_multiplier: f32,
    pub value: f32,
    pub dragging: bool,
    pub hovered: bool,
    pub focused: bool,
    pub focus_visible: bool,
    pub disabled: bool,
    pub invalid: bool,
}

impl SliderBehavior {
    pub fn new(id: UiNodeId, layer: i32, axis: Axis, min: f32, max: f32, step: f32) -> Self {
        let lo = if min.is_finite() { min } else { 0.0 };
        let hi = if max.is_finite() { max.max(lo) } else { lo };
        let clean_step = if step.is_finite() && step > 0.0 {
            step
        } else {
            0.0
        };
        let mut s = Self {
            id,
            layer,
            axis,
            min: lo,
            max: hi,
            step: clean_step,
            coarse_multiplier: 10.0,
            value: lo,
            dragging: false,
            hovered: false,
            focused: false,
            focus_visible: false,
            disabled: false,
            invalid: false,
        };
        s.value = s.quantize(lo);
        s
    }

    pub fn quantize(&self, raw: f32) -> f32 {
        let clamped = if raw.is_finite() {
            raw.clamp(self.min, self.max)
        } else {
            self.min
        };
        if self.step > 0.0 {
            let steps = round_f32((clamped - self.min) / self.step);
            (self.min + steps * self.step).clamp(self.min, self.max)
        } else {
            clamped
        }
    }

    pub fn set_value(&mut self, raw: f32) -> bool {
        let next = self.quantize(raw);
        let changed = (next - self.value).abs() > 1e-6;
        self.value = next;
        changed
    }

    pub fn normalized(&self) -> f32 {
        let span = self.max - self.min;
        if span <= 0.0 {
            0.0
        } else {
            ((self.value - self.min) / span).clamp(0.0, 1.0)
        }
    }

    pub fn set_focused(&mut self, focused: bool, visible: bool) {
        self.focused = focused && !self.disabled;
        self.focus_visible = self.focused && visible;
    }

    pub fn nudge(&mut self, steps: i32, coarse: bool) -> bool {
        if self.disabled {
            return false;
        }
        let unit = if self.step > 0.0 {
            self.step
        } else {
            (self.max - self.min) * 0.01
        };
        let scale = if coarse {
            self.coarse_multiplier.max(1.0)
        } else {
            1.0
        };
        self.set_value(self.value + (steps as f32) * unit * scale)
    }

    pub fn state_mask(&self) -> UiStateMask {
        build_state_mask(StateFlags {
            hovered: self.hovered,
            focus_visible: self.focus_visible,
            pressed: self.dragging,
            selected: false,
            expanded: false,
            disabled: self.disabled,
            loading: false,
            invalid: self.invalid,
            success: false,
        })
    }

    fn value_from_pointer(&self, x: f32, y: f32, bounds: UiRect) -> f32 {
        let t = match self.axis {
            Axis::Horizontal => {
                if bounds.w > 0.0 {
                    ((x - bounds.x) / bounds.w).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            }
            Axis::Vertical => {
                if bounds.h > 0.0 {
                    (1.0 - (y - bounds.y) / bounds.h).clamp(0.0, 1.0)
                } else {
                    0.0
                }
            }
        };
        self.min + t * (self.max - self.min)
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        bounds: UiRect,
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        match event {
            UiEvent::PointerMove { x, y } => {
                self.hovered = !self.disabled && bounds.contains(x, y);
                if self.dragging && !self.disabled {
                    let next = self.value_from_pointer(x, y, bounds);
                    if self.set_value(next) {
                        return BehaviorDispatch::activated(self.id);
                    }
                    return BehaviorDispatch::consumed();
                }
                BehaviorDispatch::ignored()
            }
            UiEvent::PointerDown { x, y, button } => {
                if button != 0 || !bounds.contains(x, y) {
                    return BehaviorDispatch::ignored();
                }
                if self.disabled {
                    emit_fate(fates, self.id, self.layer, UiFateKind::FocusRejectedDisabled);
                    return BehaviorDispatch::consumed();
                }
                self.dragging = true;
                self.hovered = true;
                self.focused = true;
                self.focus_visible = false;
                let next = self.value_from_pointer(x, y, bounds);
                self.set_value(next);
                emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                BehaviorDispatch::activated(self.id)
            }
            UiEvent::PointerUp { button, .. } => {
                if button == 0 && self.dragging {
                    self.dragging = false;
                    BehaviorDispatch::consumed()
                } else {
                    BehaviorDispatch::ignored()
                }
            }
            UiEvent::KeyDown(key) => {
                if !self.focused {
                    return BehaviorDispatch::ignored();
                }
                if self.disabled {
                    emit_fate(fates, self.id, self.layer, UiFateKind::FocusRejectedDisabled);
                    return BehaviorDispatch::consumed();
                }
                let step_delta = match key {
                    UiKey::ArrowRight | UiKey::ArrowUp => Some((1, false)),
                    UiKey::ArrowLeft | UiKey::ArrowDown => Some((-1, false)),
                    UiKey::BumperRight => Some((1, true)),
                    UiKey::BumperLeft => Some((-1, true)),
                    _ => None,
                };
                if let Some((dir, coarse)) = step_delta {
                    self.focus_visible = true;
                    let changed = self.nudge(dir, coarse);
                    if changed {
                        emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                        return BehaviorDispatch::activated(self.id);
                    }
                    return BehaviorDispatch::consumed();
                }
                BehaviorDispatch::ignored()
            }
            _ => BehaviorDispatch::ignored(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplitPaneLayout {
    pub first: UiRect,
    pub divider: UiRect,
    pub second: UiRect,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SplitPaneBehavior {
    pub id: UiNodeId,
    pub layer: i32,
    pub axis: Axis,
    pub ratio: f32,
    pub min_first_px: f32,
    pub min_second_px: f32,
    pub divider_px: f32,
    pub nudge_px: f32,
    pub dragging: bool,
    pub hovered: bool,
    pub focused: bool,
    pub focus_visible: bool,
    pub disabled: bool,
}

impl SplitPaneBehavior {
    pub fn new(
        id: UiNodeId,
        layer: i32,
        axis: Axis,
        initial_ratio: f32,
        min_first_px: f32,
        min_second_px: f32,
    ) -> Self {
        Self {
            id,
            layer,
            axis,
            ratio: if initial_ratio.is_finite() {
                initial_ratio.clamp(0.0, 1.0)
            } else {
                0.5
            },
            min_first_px: if min_first_px.is_finite() {
                min_first_px.max(0.0)
            } else {
                0.0
            },
            min_second_px: if min_second_px.is_finite() {
                min_second_px.max(0.0)
            } else {
                0.0
            },
            divider_px: 8.0,
            nudge_px: 16.0,
            dragging: false,
            hovered: false,
            focused: false,
            focus_visible: false,
            disabled: false,
        }
    }

    pub fn set_focused(&mut self, focused: bool, visible: bool) {
        self.focused = focused && !self.disabled;
        self.focus_visible = self.focused && visible;
    }

    fn total_span(&self, bounds: UiRect) -> f32 {
        match self.axis {
            Axis::Horizontal => bounds.w.max(0.0),
            Axis::Vertical => bounds.h.max(0.0),
        }
    }

    fn clamped_first_px(&self, total: f32, desired_px: f32) -> f32 {
        let usable = (total - self.divider_px.max(0.0)).max(0.0);
        let lo = self.min_first_px.min(usable);
        let hi = (usable - self.min_second_px).max(lo);
        desired_px.clamp(lo, hi)
    }

    pub fn layout(&self, bounds: UiRect) -> SplitPaneLayout {
        let total = self.total_span(bounds);
        let div = self.divider_px.max(0.0).min(total);
        let usable = (total - div).max(0.0);
        let first_sz = self.clamped_first_px(total, self.ratio * usable);
        let second_sz = (usable - first_sz).max(0.0);
        match self.axis {
            Axis::Horizontal => SplitPaneLayout {
                first: UiRect::new(bounds.x, bounds.y, first_sz, bounds.h),
                divider: UiRect::new(bounds.x + first_sz, bounds.y, div, bounds.h),
                second: UiRect::new(bounds.x + first_sz + div, bounds.y, second_sz, bounds.h),
            },
            Axis::Vertical => SplitPaneLayout {
                first: UiRect::new(bounds.x, bounds.y, bounds.w, first_sz),
                divider: UiRect::new(bounds.x, bounds.y + first_sz, bounds.w, div),
                second: UiRect::new(bounds.x, bounds.y + first_sz + div, bounds.w, second_sz),
            },
        }
    }

    fn set_first_px(&mut self, bounds: UiRect, desired_px: f32) -> bool {
        let total = self.total_span(bounds);
        let usable = (total - self.divider_px.max(0.0)).max(0.0);
        if usable <= 0.0 {
            return false;
        }
        let clamped = self.clamped_first_px(total, desired_px);
        let next_ratio = (clamped / usable).clamp(0.0, 1.0);
        let changed = (next_ratio - self.ratio).abs() > 1e-6;
        self.ratio = next_ratio;
        changed
    }

    pub fn state_mask(&self) -> UiStateMask {
        build_state_mask(StateFlags {
            hovered: self.hovered,
            focus_visible: self.focus_visible,
            pressed: self.dragging,
            selected: false,
            expanded: false,
            disabled: self.disabled,
            loading: false,
            invalid: false,
            success: false,
        })
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        bounds: UiRect,
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        let parts = self.layout(bounds);
        let hit_div = crate::hit::expand_hit_rect(parts.divider, crate::hit::MIN_HIT_SLOP_PX);

        match event {
            UiEvent::PointerMove { x, y } => {
                self.hovered = !self.disabled && hit_div.contains(x, y);
                if self.dragging && !self.disabled {
                    let desired = match self.axis {
                        Axis::Horizontal => x - bounds.x - 0.5 * self.divider_px,
                        Axis::Vertical => y - bounds.y - 0.5 * self.divider_px,
                    };
                    if self.set_first_px(bounds, desired) {
                        return BehaviorDispatch::activated(self.id);
                    }
                    return BehaviorDispatch::consumed();
                }
                BehaviorDispatch::ignored()
            }
            UiEvent::PointerDown { x, y, button } => {
                if button != 0 || !hit_div.contains(x, y) {
                    return BehaviorDispatch::ignored();
                }
                if self.disabled {
                    emit_fate(fates, self.id, self.layer, UiFateKind::FocusRejectedDisabled);
                    return BehaviorDispatch::consumed();
                }
                self.dragging = true;
                self.hovered = true;
                self.focused = true;
                self.focus_visible = false;
                BehaviorDispatch::consumed()
            }
            UiEvent::PointerUp { button, .. } => {
                if button == 0 && self.dragging {
                    self.dragging = false;
                    BehaviorDispatch::consumed()
                } else {
                    BehaviorDispatch::ignored()
                }
            }
            UiEvent::KeyDown(key) => {
                if !self.focused {
                    return BehaviorDispatch::ignored();
                }
                if self.disabled {
                    emit_fate(fates, self.id, self.layer, UiFateKind::FocusRejectedDisabled);
                    return BehaviorDispatch::consumed();
                }
                let delta = match (self.axis, key) {
                    (Axis::Horizontal, UiKey::ArrowLeft) | (Axis::Vertical, UiKey::ArrowUp) => {
                        Some(-self.nudge_px)
                    }
                    (Axis::Horizontal, UiKey::ArrowRight) | (Axis::Vertical, UiKey::ArrowDown) => {
                        Some(self.nudge_px)
                    }
                    _ => None,
                };
                if let Some(step) = delta {
                    self.focus_visible = true;
                    let total = self.total_span(bounds);
                    let usable = (total - self.divider_px.max(0.0)).max(0.0);
                    let current = self.clamped_first_px(total, self.ratio * usable);
                    if self.set_first_px(bounds, current + step) {
                        emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                        return BehaviorDispatch::activated(self.id);
                    }
                    return BehaviorDispatch::consumed();
                }
                BehaviorDispatch::ignored()
            }
            _ => BehaviorDispatch::ignored(),
        }
    }
}
