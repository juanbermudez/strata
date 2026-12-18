use crate::behavior::{BehaviorDispatch, StateFlags, UiEvent, UiKey, build_state_mask};
use crate::fate::{UiFateKind, UiFateLog, emit_fate};
use crate::{UiNodeId, UiRect, UiStateMask};

pub const DEFAULT_HOLD_DURATION_MS: u32 = 450;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ButtonBehavior {
    pub id: UiNodeId,
    pub layer: i32,
    pub hovered: bool,
    pub pressed: bool,
    pub focused: bool,
    pub focus_visible: bool,
    pub disabled: bool,
    pub loading: bool,
    pub invalid: bool,
    pub success: bool,
}

impl ButtonBehavior {
    pub const fn new(id: UiNodeId, layer: i32) -> Self {
        Self {
            id,
            layer,
            hovered: false,
            pressed: false,
            focused: false,
            focus_visible: false,
            disabled: false,
            loading: false,
            invalid: false,
            success: false,
        }
    }

    pub fn set_focused(&mut self, focused: bool, visible: bool) {
        self.focused = focused && !self.disabled;
        self.focus_visible = self.focused && visible;
        if !self.focused {
            self.pressed = false;
        }
    }

    pub fn set_disabled(&mut self, disabled: bool) {
        self.disabled = disabled;
        if disabled {
            self.hovered = false;
            self.pressed = false;
            self.focused = false;
            self.focus_visible = false;
        }
    }

    pub fn set_loading(&mut self, loading: bool) {
        self.loading = loading;
        if loading {
            self.pressed = false;
        }
    }

    pub fn state_mask(&self) -> UiStateMask {
        build_state_mask(StateFlags {
            hovered: self.hovered,
            focus_visible: self.focus_visible,
            pressed: self.pressed,
            selected: false,
            expanded: false,
            disabled: self.disabled,
            loading: self.loading,
            invalid: self.invalid,
            success: self.success,
        })
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        bounds: UiRect,
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        match event {
            UiEvent::PointerMove { x, y } => {
                if self.disabled {
                    self.hovered = false;
                    return BehaviorDispatch::ignored();
                }
                self.hovered = bounds.contains(x, y);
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
                if self.loading {
                    return BehaviorDispatch::consumed();
                }
                self.hovered = true;
                self.pressed = true;
                self.focused = true;
                self.focus_visible = false;
                BehaviorDispatch::consumed()
            }
            UiEvent::PointerUp { x, y, button } => {
                if button != 0 || !self.pressed {
                    return BehaviorDispatch::ignored();
                }
                self.pressed = false;
                let inside = bounds.contains(x, y);
                self.hovered = inside;
                if inside && !self.disabled && !self.loading {
                    emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                    BehaviorDispatch::activated(self.id)
                } else {
                    BehaviorDispatch::consumed()
                }
            }
            UiEvent::KeyDown(UiKey::Enter | UiKey::Space) => {
                if !self.focused {
                    return BehaviorDispatch::ignored();
                }
                if self.disabled {
                    emit_fate(fates, self.id, self.layer, UiFateKind::FocusRejectedDisabled);
                    return BehaviorDispatch::consumed();
                }
                if self.loading {
                    return BehaviorDispatch::consumed();
                }
                self.pressed = true;
                self.focus_visible = true;
                emit_fate(fates, self.id, self.layer, UiFateKind::ActionActivated);
                BehaviorDispatch::activated(self.id)
            }
            UiEvent::KeyUp(UiKey::Enter | UiKey::Space) => {
                if self.pressed {
                    self.pressed = false;
                    BehaviorDispatch::consumed()
                } else {
                    BehaviorDispatch::ignored()
                }
            }
            _ => BehaviorDispatch::ignored(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToggleBehavior {
    pub button: ButtonBehavior,
    pub selected: bool,
}

impl ToggleBehavior {
    pub const fn new(id: UiNodeId, layer: i32, selected: bool) -> Self {
        Self {
            button: ButtonBehavior::new(id, layer),
            selected,
        }
    }

    pub fn set_focused(&mut self, focused: bool, visible: bool) {
        self.button.set_focused(focused, visible);
    }

    pub fn set_disabled(&mut self, disabled: bool) {
        self.button.set_disabled(disabled);
    }

    pub fn state_mask(&self) -> UiStateMask {
        let base = self.button.state_mask();
        if self.selected {
            base.union(UiStateMask::SELECTED)
        } else {
            base.without(UiStateMask::SELECTED)
        }
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        bounds: UiRect,
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        let dispatch = self.button.handle_event(event, bounds, fates);
        if !dispatch.activated.is_empty() {
            self.selected = !self.selected;
        }
        dispatch
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HoldButtonBehavior {
    pub button: ButtonBehavior,
    pub hold_duration_ms: u32,
    pub elapsed_ms: u32,
    holding_pointer: bool,
    holding_key: bool,
}

impl HoldButtonBehavior {
    pub const fn new(id: UiNodeId, layer: i32, hold_duration_ms: u32) -> Self {
        Self {
            button: ButtonBehavior::new(id, layer),
            hold_duration_ms,
            elapsed_ms: 0,
            holding_pointer: false,
            holding_key: false,
        }
    }

    pub fn progress(&self) -> f32 {
        if self.hold_duration_ms == 0 {
            return if self.holding_pointer || self.holding_key {
                1.0
            } else {
                0.0
            };
        }
        (self.elapsed_ms as f32 / self.hold_duration_ms as f32).clamp(0.0, 1.0)
    }

    pub fn state_mask(&self) -> UiStateMask {
        self.button.state_mask()
    }

    fn cancel_hold(&mut self) {
        self.holding_pointer = false;
        self.holding_key = false;
        self.elapsed_ms = 0;
        self.button.pressed = false;
    }

    pub fn handle_event(
        &mut self,
        event: UiEvent,
        bounds: UiRect,
        fates: Option<&mut UiFateLog>,
    ) -> BehaviorDispatch {
        match event {
            UiEvent::PointerMove { x, y } => {
                let inside = bounds.contains(x, y);
                self.button.hovered = !self.button.disabled && inside;
                if self.holding_pointer && !inside {
                    self.cancel_hold();
                    return BehaviorDispatch::consumed();
                }
                BehaviorDispatch::ignored()
            }
            UiEvent::PointerDown { x, y, button } => {
                if button != 0 || !bounds.contains(x, y) {
                    return BehaviorDispatch::ignored();
                }
                if self.button.disabled {
                    emit_fate(
                        fates,
                        self.button.id,
                        self.button.layer,
                        UiFateKind::FocusRejectedDisabled,
                    );
                    return BehaviorDispatch::consumed();
                }
                if self.button.loading {
                    return BehaviorDispatch::consumed();
                }
                self.holding_pointer = true;
                self.elapsed_ms = 0;
                self.button.hovered = true;
                self.button.pressed = true;
                self.button.focused = true;
                self.button.focus_visible = false;
                BehaviorDispatch::consumed()
            }
            UiEvent::PointerUp { button, .. } => {
                if button == 0 && self.holding_pointer {
                    self.cancel_hold();
                    BehaviorDispatch::consumed()
                } else {
                    BehaviorDispatch::ignored()
                }
            }
            UiEvent::KeyDown(UiKey::Enter | UiKey::Space) => {
                if !self.button.focused {
                    return BehaviorDispatch::ignored();
                }
                if self.button.disabled {
                    emit_fate(
                        fates,
                        self.button.id,
                        self.button.layer,
                        UiFateKind::FocusRejectedDisabled,
                    );
                    return BehaviorDispatch::consumed();
                }
                if self.button.loading {
                    return BehaviorDispatch::consumed();
                }
                if !self.holding_key {
                    self.holding_key = true;
                    self.elapsed_ms = 0;
                    self.button.pressed = true;
                    self.button.focus_visible = true;
                }
                BehaviorDispatch::consumed()
            }
            UiEvent::KeyUp(UiKey::Enter | UiKey::Space) => {
                if self.holding_key {
                    self.cancel_hold();
                    BehaviorDispatch::consumed()
                } else {
                    BehaviorDispatch::ignored()
                }
            }
            UiEvent::Tick { dt_ms } => {
                if !(self.holding_pointer || self.holding_key) {
                    return BehaviorDispatch::ignored();
                }
                self.elapsed_ms = self.elapsed_ms.saturating_add(dt_ms);
                if self.elapsed_ms >= self.hold_duration_ms {
                    self.cancel_hold();
                    self.button.success = true;
                    emit_fate(
                        fates,
                        self.button.id,
                        self.button.layer,
                        UiFateKind::ActionActivated,
                    );
                    return BehaviorDispatch::activated(self.button.id);
                }
                BehaviorDispatch::consumed()
            }
            _ => BehaviorDispatch::ignored(),
        }
    }
}
