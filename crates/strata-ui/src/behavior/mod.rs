use alloc::vec;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

use crate::{UiNodeId, UiStateMask};

pub mod button;
pub mod input;
pub mod overlay;
pub mod scroll;
pub mod selection;
pub mod telemetry;

pub use button::{ButtonBehavior, DEFAULT_HOLD_DURATION_MS, HoldButtonBehavior, ToggleBehavior};
pub use input::{SliderBehavior, SplitPaneBehavior, SplitPaneLayout};
pub use overlay::{
    DialogBehavior, DrawerBehavior, FloatingPickerBehavior, MIN_MODAL_LAYER_ID,
    ModalLayerBehavior, PopoverBehavior, ToastItem, ToastQueueBehavior, TooltipBehavior,
    restore_focus_from_floating_picker, restore_focus_from_popover,
};
pub use scroll::{ScrollAreaBehavior, VirtualListBehavior};
pub use selection::{
    MenuBehavior, SegmentedSwitchBehavior, SelectBehavior, SlotTileAction, SlotTileBehavior,
    SnapTarget, SubpartNodeAction, SubpartNodeBehavior, TabsBehavior, resolve_snap_target,
};
pub use telemetry::{ABSENT_VALUE_LABEL, DeltaBarBehavior, DeltaTrend, TelemetryGaugeBehavior};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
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

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum UiEvent {
    PointerMove { x: f32, y: f32 },
    PointerDown { x: f32, y: f32, button: u8 },
    PointerUp { x: f32, y: f32, button: u8 },
    Wheel { dx: f32, dy: f32 },
    KeyDown(UiKey),
    KeyUp(UiKey),
    Tick { dt_ms: u32 },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BehaviorDispatch {
    pub consumed: bool,
    pub activated: Vec<UiNodeId>,
}

impl BehaviorDispatch {
    pub fn ignored() -> Self {
        Self::default()
    }

    pub fn consumed() -> Self {
        Self {
            consumed: true,
            activated: Vec::new(),
        }
    }

    pub fn activated(id: UiNodeId) -> Self {
        Self {
            consumed: true,
            activated: vec![id],
        }
    }

    pub fn merge(&mut self, other: Self) {
        self.consumed |= other.consumed;
        self.activated.extend(other.activated);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StateFlags {
    pub hovered: bool,
    pub focus_visible: bool,
    pub pressed: bool,
    pub selected: bool,
    pub expanded: bool,
    pub disabled: bool,
    pub loading: bool,
    pub invalid: bool,
    pub success: bool,
}

pub fn build_state_mask(flags: StateFlags) -> UiStateMask {
    let mut mask = UiStateMask::NONE;
    let interactive_idle = !flags.hovered && !flags.pressed && !flags.disabled && !flags.loading;
    if interactive_idle {
        mask = mask.union(UiStateMask::RESTING);
    }
    if flags.hovered && !flags.disabled {
        mask = mask.union(UiStateMask::HOVERED);
    }
    if flags.focus_visible && !flags.disabled {
        mask = mask.union(UiStateMask::FOCUS_VISIBLE);
    }
    if flags.pressed && !flags.disabled && !flags.loading {
        mask = mask.union(UiStateMask::PRESSED);
    }
    if flags.selected {
        mask = mask.union(UiStateMask::SELECTED);
    }
    if flags.expanded {
        mask = mask.union(UiStateMask::EXPANDED);
    }
    if flags.disabled {
        mask = mask.union(UiStateMask::DISABLED);
    }
    if flags.loading {
        mask = mask.union(UiStateMask::LOADING);
    }
    if flags.invalid {
        mask = mask.union(UiStateMask::INVALID);
    }
    if flags.success {
        mask = mask.union(UiStateMask::SUCCESS);
    }
    mask
}
