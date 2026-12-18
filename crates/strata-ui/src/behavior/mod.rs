use alloc::vec::Vec;
use crate::UiNodeId;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiKey {
    Enter,
    Space,
    Escape,
    Tab,
    BackTab,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    ArrowDown,
    CommandPalette,
    BumperLeft,
    BumperRight,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UiEvent {
    PointerMove { x: f32, y: f32 },
    PointerDown { x: f32, y: f32, button: u8 },
    PointerUp { x: f32, y: f32, button: u8 },
    Wheel { dx: f32, dy: f32 },
    KeyDown(UiKey),
    KeyUp(UiKey),
    Tick { dt_ms: u32 },
}

#[derive(Clone, Debug, Default)]
pub struct BehaviorDispatch {
    pub consumed: bool,
    pub activated: Vec<UiNodeId>,
}
