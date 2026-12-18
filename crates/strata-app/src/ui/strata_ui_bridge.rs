use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::{HostInputEvent, KeyCode, MouseButton, PhysicalBinding};
use strata_ui::behavior::{UiEvent, UiKey};
use strata_ui::hit::{active_modal_layer, hit_test};
use strata_ui::{ResolvedUiNode, UiStateMask};
use winit::event::MouseScrollDelta;

const WHEEL_LINE_PX: f32 = 32.0;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BridgeAction {
    pub consumed_by_ui: bool,
    pub events: Vec<UiEvent>,
}

#[derive(Debug)]
pub struct UiHostBridge {
    pub dpi_scale: f32,
    pointer_x: AtomicU32,
    pointer_y: AtomicU32,
    shift_held: AtomicBool,
    ctrl_held: AtomicBool,
    super_held: AtomicBool,
    modal_active: AtomicBool,
    pointer_grabbed: AtomicBool,
}

impl Default for UiHostBridge {
    fn default() -> Self {
        Self::new(1.0)
    }
}

impl Clone for UiHostBridge {
    fn clone(&self) -> Self {
        Self {
            dpi_scale: self.dpi_scale,
            pointer_x: AtomicU32::new(self.pointer_x.load(Ordering::Relaxed)),
            pointer_y: AtomicU32::new(self.pointer_y.load(Ordering::Relaxed)),
            shift_held: AtomicBool::new(self.shift_held.load(Ordering::Relaxed)),
            ctrl_held: AtomicBool::new(self.ctrl_held.load(Ordering::Relaxed)),
            super_held: AtomicBool::new(self.super_held.load(Ordering::Relaxed)),
            modal_active: AtomicBool::new(self.modal_active.load(Ordering::Relaxed)),
            pointer_grabbed: AtomicBool::new(self.pointer_grabbed.load(Ordering::Relaxed)),
        }
    }
}

impl UiHostBridge {
    pub fn new(dpi_scale: f32) -> Self {
        let clamped = if dpi_scale.is_finite() {
            dpi_scale.max(0.5)
        } else {
            1.0
        };
        Self {
            dpi_scale: clamped,
            pointer_x: AtomicU32::new(0.0f32.to_bits()),
            pointer_y: AtomicU32::new(0.0f32.to_bits()),
            shift_held: AtomicBool::new(false),
            ctrl_held: AtomicBool::new(false),
            super_held: AtomicBool::new(false),
            modal_active: AtomicBool::new(false),
            pointer_grabbed: AtomicBool::new(false),
        }
    }

    pub fn set_dpi_scale(&mut self, dpi_scale: f32) {
        if dpi_scale.is_finite() {
            self.dpi_scale = dpi_scale.max(0.5);
        }
    }

    pub fn set_modal_active(&self, active: bool) {
        self.modal_active.store(active, Ordering::Relaxed);
    }

    pub fn is_modal_active(&self) -> bool {
        self.modal_active.load(Ordering::Relaxed)
    }

    pub fn pointer_logical(&self) -> [f32; 2] {
        [
            f32::from_bits(self.pointer_x.load(Ordering::Relaxed)),
            f32::from_bits(self.pointer_y.load(Ordering::Relaxed)),
        ]
    }

    fn inv_scale(&self) -> f32 {
        let scale = if self.dpi_scale.is_finite() && self.dpi_scale > 0.0 {
            self.dpi_scale.max(0.5)
        } else {
            1.0
        };
        1.0 / scale
    }

    pub fn physical_to_logical(&self, x: f64, y: f64) -> [f32; 2] {
        let inv = self.inv_scale();
        let lx = if x.is_finite() { (x as f32) * inv } else { 0.0 };
        let ly = if y.is_finite() { (y as f32) * inv } else { 0.0 };
        [lx, ly]
    }

    fn clear_modifiers(&self) {
        self.shift_held.store(false, Ordering::Relaxed);
        self.ctrl_held.store(false, Ordering::Relaxed);
        self.super_held.store(false, Ordering::Relaxed);
    }

    fn map_mouse_button(button: MouseButton) -> u8 {
        match button {
            MouseButton::Left => 0,
            MouseButton::Right => 1,
            MouseButton::Middle => 2,
            MouseButton::Back => 3,
            MouseButton::Forward => 4,
            MouseButton::Other(code) => 5u16.saturating_add(code).min(u16::from(u8::MAX)) as u8,
        }
    }

    fn map_key(&self, code: KeyCode, pressed: bool) -> Option<UiKey> {
        match code {
            KeyCode::ShiftLeft | KeyCode::ShiftRight => {
                self.shift_held.store(pressed, Ordering::Relaxed);
                None
            }
            KeyCode::ControlLeft | KeyCode::ControlRight => {
                self.ctrl_held.store(pressed, Ordering::Relaxed);
                None
            }
            KeyCode::SuperLeft | KeyCode::SuperRight | KeyCode::Meta => {
                self.super_held.store(pressed, Ordering::Relaxed);
                None
            }
            KeyCode::Enter | KeyCode::NumpadEnter => Some(UiKey::Enter),
            KeyCode::Space => Some(UiKey::Space),
            KeyCode::Escape => Some(UiKey::Escape),
            KeyCode::Tab => {
                if self.shift_held.load(Ordering::Relaxed) {
                    Some(UiKey::BackTab)
                } else {
                    Some(UiKey::Tab)
                }
            }
            KeyCode::ArrowLeft => Some(UiKey::ArrowLeft),
            KeyCode::ArrowRight => Some(UiKey::ArrowRight),
            KeyCode::ArrowUp => Some(UiKey::ArrowUp),
            KeyCode::ArrowDown => Some(UiKey::ArrowDown),
            KeyCode::KeyK
                if self.ctrl_held.load(Ordering::Relaxed)
                    || self.super_held.load(Ordering::Relaxed) =>
            {
                Some(UiKey::CommandPalette)
            }
            _ => None,
        }
    }

    pub fn translate(&self, event: &HostInputEvent) -> BridgeAction {
        let modal = self.modal_active.load(Ordering::Relaxed);
        match event {
            HostInputEvent::CursorMoved { x, y } => {
                if !x.is_finite() || !y.is_finite() {
                    return BridgeAction::default();
                }
                let [lx, ly] = self.physical_to_logical(*x, *y);
                self.pointer_x.store(lx.to_bits(), Ordering::Relaxed);
                self.pointer_y.store(ly.to_bits(), Ordering::Relaxed);
                BridgeAction {
                    consumed_by_ui: modal,
                    events: vec![UiEvent::PointerMove { x: lx, y: ly }],
                }
            }
            HostInputEvent::Wheel(delta) => {
                let (dx, dy) = match *delta {
                    MouseScrollDelta::LineDelta(x, y) => {
                        let sx = if x.is_finite() { x * WHEEL_LINE_PX } else { 0.0 };
                        let sy = if y.is_finite() { y * WHEEL_LINE_PX } else { 0.0 };
                        (sx, sy)
                    }
                    MouseScrollDelta::PixelDelta(pos) => {
                        let [sx, sy] = self.physical_to_logical(pos.x, pos.y);
                        (sx, sy)
                    }
                };
                BridgeAction {
                    consumed_by_ui: modal,
                    events: vec![UiEvent::Wheel { dx, dy }],
                }
            }
            HostInputEvent::Button {
                binding, pressed, ..
            } => match *binding {
                PhysicalBinding::Mouse(button) => {
                    let [x, y] = self.pointer_logical();
                    let code = Self::map_mouse_button(button);
                    let ev = if *pressed {
                        UiEvent::PointerDown { x, y, button: code }
                    } else {
                        UiEvent::PointerUp { x, y, button: code }
                    };
                    BridgeAction {
                        consumed_by_ui: modal,
                        events: vec![ev],
                    }
                }
                PhysicalBinding::Key(code) => {
                    let Some(key) = self.map_key(code, *pressed) else {
                        return BridgeAction {
                            consumed_by_ui: modal,
                            events: Vec::new(),
                        };
                    };
                    let ev = if *pressed {
                        UiEvent::KeyDown(key)
                    } else {
                        UiEvent::KeyUp(key)
                    };
                    let consumed = modal || matches!(key, UiKey::CommandPalette);
                    BridgeAction {
                        consumed_by_ui: consumed,
                        events: vec![ev],
                    }
                }
            },
            HostInputEvent::Focused(false) | HostInputEvent::InputsCleared => {
                self.clear_modifiers();
                BridgeAction::default()
            }
            HostInputEvent::PointerGrabbed(grabbed) => {
                self.pointer_grabbed.store(*grabbed, Ordering::Relaxed);
                BridgeAction::default()
            }
            HostInputEvent::RelativeMotion { .. }
            | HostInputEvent::Focused(true)
            | HostInputEvent::PointerGrabFailed(_) => BridgeAction::default(),
        }
    }

    pub fn translate_for_nodes(
        &self,
        event: &HostInputEvent,
        nodes: &[ResolvedUiNode],
    ) -> BridgeAction {
        let mut action = self.translate(event);
        let modal = self.modal_active.load(Ordering::Relaxed) || active_modal_layer(nodes).is_some();
        if modal
            && matches!(
                event,
                HostInputEvent::CursorMoved { .. }
                    | HostInputEvent::Wheel(_)
                    | HostInputEvent::Button { .. }
            )
        {
            action.consumed_by_ui = true;
            return action;
        }
        if self.pointer_grabbed.load(Ordering::Relaxed)
            && matches!(
                event,
                HostInputEvent::CursorMoved { .. }
                    | HostInputEvent::Wheel(_)
                    | HostInputEvent::Button {
                        binding: PhysicalBinding::Mouse(_),
                        ..
                    }
            )
        {
            action.consumed_by_ui = false;
            return action;
        }
        let has_focus = nodes
            .iter()
            .any(|n| n.state.contains(UiStateMask::FOCUS_VISIBLE));
        for ev in &action.events {
            match *ev {
                UiEvent::PointerMove { x, y }
                | UiEvent::PointerDown { x, y, .. }
                | UiEvent::PointerUp { x, y, .. } => {
                    if hit_test(nodes, x, y).is_some() {
                        action.consumed_by_ui = true;
                    }
                }
                UiEvent::Wheel { .. } => {
                    let [x, y] = self.pointer_logical();
                    if hit_test(nodes, x, y).is_some() {
                        action.consumed_by_ui = true;
                    }
                }
                UiEvent::KeyDown(key) | UiEvent::KeyUp(key) => {
                    if key == UiKey::CommandPalette || has_focus {
                        action.consumed_by_ui = true;
                    }
                }
                UiEvent::Tick { .. } => {}
            }
        }
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use strata_ui::{UiNodeId, UiRect};
    use winit::dpi::PhysicalPosition;

    fn node(id: u32, rect: UiRect, layer: i32, modal: bool, state: UiStateMask) -> ResolvedUiNode {
        ResolvedUiNode {
            id: UiNodeId(id),
            visual_rect: rect,
            hit_rect: rect,
            layer,
            modal,
            has_close_escape: modal,
            state,
        }
    }

    #[test]
    fn scales_pointer_and_wheel_by_dpi() {
        let bridge = UiHostBridge::new(2.0);
        let mv = bridge.translate(&HostInputEvent::CursorMoved { x: 400.0, y: 240.0 });
        assert_eq!(mv.events, vec![UiEvent::PointerMove { x: 200.0, y: 120.0 }]);
        assert!(!mv.consumed_by_ui);

        let down = bridge.translate(&HostInputEvent::Button {
            binding: PhysicalBinding::Mouse(MouseButton::Left),
            pressed: true,
            action: None,
        });
        assert_eq!(
            down.events,
            vec![UiEvent::PointerDown {
                x: 200.0,
                y: 120.0,
                button: 0,
            }]
        );

        let up = bridge.translate(&HostInputEvent::Button {
            binding: PhysicalBinding::Mouse(MouseButton::Right),
            pressed: false,
            action: None,
        });
        assert_eq!(
            up.events,
            vec![UiEvent::PointerUp {
                x: 200.0,
                y: 120.0,
                button: 1,
            }]
        );

        let px_wheel = bridge.translate(&HostInputEvent::Wheel(MouseScrollDelta::PixelDelta(
            PhysicalPosition::new(20.0, -40.0),
        )));
        assert_eq!(px_wheel.events, vec![UiEvent::Wheel { dx: 10.0, dy: -20.0 }]);

        let line_wheel =
            bridge.translate(&HostInputEvent::Wheel(MouseScrollDelta::LineDelta(0.0, 2.0)));
        assert_eq!(line_wheel.events, vec![UiEvent::Wheel { dx: 0.0, dy: 64.0 }]);
    }

    #[test]
    fn maps_navigation_and_chord_keys() {
        let bridge = UiHostBridge::new(1.0);
        let pairs = [
            (KeyCode::Enter, UiKey::Enter),
            (KeyCode::Space, UiKey::Space),
            (KeyCode::Escape, UiKey::Escape),
            (KeyCode::Tab, UiKey::Tab),
            (KeyCode::ArrowLeft, UiKey::ArrowLeft),
            (KeyCode::ArrowRight, UiKey::ArrowRight),
            (KeyCode::ArrowUp, UiKey::ArrowUp),
            (KeyCode::ArrowDown, UiKey::ArrowDown),
        ];
        for (code, expected) in pairs {
            let act = bridge.translate(&HostInputEvent::Button {
                binding: PhysicalBinding::Key(code),
                pressed: true,
                action: None,
            });
            assert_eq!(act.events, vec![UiEvent::KeyDown(expected)]);
        }

        let _ = bridge.translate(&HostInputEvent::Button {
            binding: PhysicalBinding::Key(KeyCode::ShiftLeft),
            pressed: true,
            action: None,
        });
        let back_tab = bridge.translate(&HostInputEvent::Button {
            binding: PhysicalBinding::Key(KeyCode::Tab),
            pressed: true,
            action: None,
        });
        assert_eq!(back_tab.events, vec![UiEvent::KeyDown(UiKey::BackTab)]);

        let _ = bridge.translate(&HostInputEvent::InputsCleared);
        let tab = bridge.translate(&HostInputEvent::Button {
            binding: PhysicalBinding::Key(KeyCode::Tab),
            pressed: true,
            action: None,
        });
        assert_eq!(tab.events, vec![UiEvent::KeyDown(UiKey::Tab)]);

        let _ = bridge.translate(&HostInputEvent::Button {
            binding: PhysicalBinding::Key(KeyCode::SuperLeft),
            pressed: true,
            action: None,
        });
        let palette = bridge.translate(&HostInputEvent::Button {
            binding: PhysicalBinding::Key(KeyCode::KeyK),
            pressed: true,
            action: None,
        });
        assert!(palette.consumed_by_ui);
        assert_eq!(palette.events, vec![UiEvent::KeyDown(UiKey::CommandPalette)]);
    }

    #[test]
    fn consumes_pointer_hits_and_modal_events_using_logical_coords() {
        let bridge = UiHostBridge::new(2.0);
        let nodes = [node(
            1,
            UiRect::new(100.0, 80.0, 120.0, 44.0),
            0,
            false,
            UiStateMask::RESTING,
        )];

        let hit_move = bridge.translate_for_nodes(
            &HostInputEvent::CursorMoved { x: 250.0, y: 200.0 },
            &nodes,
        );
        assert!(hit_move.consumed_by_ui);
        assert_eq!(hit_move.events, vec![UiEvent::PointerMove { x: 125.0, y: 100.0 }]);

        let hit_click = bridge.translate_for_nodes(
            &HostInputEvent::Button {
                binding: PhysicalBinding::Mouse(MouseButton::Left),
                pressed: true,
                action: None,
            },
            &nodes,
        );
        assert!(hit_click.consumed_by_ui);

        let miss_move = bridge.translate_for_nodes(
            &HostInputEvent::CursorMoved { x: 20.0, y: 20.0 },
            &nodes,
        );
        assert!(!miss_move.consumed_by_ui);

        let modal_nodes = [
            nodes[0],
            node(
                2,
                UiRect::new(300.0, 200.0, 320.0, 240.0),
                20,
                true,
                UiStateMask::RESTING,
            ),
        ];
        let modal_miss_click = bridge.translate_for_nodes(
            &HostInputEvent::Button {
                binding: PhysicalBinding::Mouse(MouseButton::Left),
                pressed: true,
                action: None,
            },
            &modal_nodes,
        );
        assert!(modal_miss_click.consumed_by_ui);
    }

    #[test]
    fn pointer_grab_suppresses_ui_consumption_and_other_buttons_do_not_collide() {
        let bridge = UiHostBridge::new(1.0);
        let nodes = [node(
            1,
            UiRect::new(100.0, 80.0, 120.0, 44.0),
            0,
            false,
            UiStateMask::RESTING,
        )];

        let _ = bridge.translate_for_nodes(&HostInputEvent::PointerGrabbed(true), &nodes);
        let grabbed_move = bridge.translate_for_nodes(
            &HostInputEvent::CursorMoved { x: 140.0, y: 100.0 },
            &nodes,
        );
        assert!(!grabbed_move.consumed_by_ui);

        let grabbed_click = bridge.translate_for_nodes(
            &HostInputEvent::Button {
                binding: PhysicalBinding::Mouse(MouseButton::Left),
                pressed: true,
                action: None,
            },
            &nodes,
        );
        assert!(!grabbed_click.consumed_by_ui);

        let grabbed_wheel = bridge.translate_for_nodes(
            &HostInputEvent::Wheel(MouseScrollDelta::LineDelta(0.0, 1.0)),
            &nodes,
        );
        assert!(!grabbed_wheel.consumed_by_ui);

        let modal_nodes = [
            nodes[0],
            node(
                2,
                UiRect::new(300.0, 200.0, 320.0, 240.0),
                20,
                true,
                UiStateMask::RESTING,
            ),
        ];
        let modal_grabbed_click = bridge.translate_for_nodes(
            &HostInputEvent::Button {
                binding: PhysicalBinding::Mouse(MouseButton::Left),
                pressed: true,
                action: None,
            },
            &modal_nodes,
        );
        assert!(modal_grabbed_click.consumed_by_ui);

        let _ = bridge.translate_for_nodes(&HostInputEvent::PointerGrabbed(false), &nodes);
        let ungrabbed_click = bridge.translate_for_nodes(
            &HostInputEvent::Button {
                binding: PhysicalBinding::Mouse(MouseButton::Left),
                pressed: true,
                action: None,
            },
            &nodes,
        );
        assert!(ungrabbed_click.consumed_by_ui);

        let left = bridge.translate(&HostInputEvent::Button {
            binding: PhysicalBinding::Mouse(MouseButton::Left),
            pressed: true,
            action: None,
        });
        let other0 = bridge.translate(&HostInputEvent::Button {
            binding: PhysicalBinding::Mouse(MouseButton::Other(0)),
            pressed: true,
            action: None,
        });
        let other_max = bridge.translate(&HostInputEvent::Button {
            binding: PhysicalBinding::Mouse(MouseButton::Other(u16::MAX)),
            pressed: true,
            action: None,
        });
        assert_eq!(
            left.events,
            vec![UiEvent::PointerDown {
                x: 140.0,
                y: 100.0,
                button: 0,
            }]
        );
        assert_eq!(
            other0.events,
            vec![UiEvent::PointerDown {
                x: 140.0,
                y: 100.0,
                button: 5,
            }]
        );
        assert_eq!(
            other_max.events,
            vec![UiEvent::PointerDown {
                x: 140.0,
                y: 100.0,
                button: u8::MAX,
            }]
        );
    }
}
