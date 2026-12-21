#![no_std]
extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

pub mod a11y;
pub mod behavior;
pub mod chart;
pub mod components;
pub mod fate;
pub mod focus;
pub mod hit;
pub mod layout;
pub mod layout_tree;
pub mod lint;
pub mod radial;
pub mod scene;
pub mod text;
pub mod tokens;

pub use scene::{ResolvedUiSnapshotNode, UiResolvedSnapshot, UiScene};

#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct UiNodeId(pub u32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl UiRect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> f32 {
        self.x + self.w
    }

    pub fn bottom(self) -> f32 {
        self.y + self.h
    }

    pub fn center(self) -> [f32; 2] {
        [self.x + 0.5 * self.w, self.y + 0.5 * self.h]
    }

    pub fn contains(self, px: f32, py: f32) -> bool {
        self.w > 0.0
            && self.h > 0.0
            && px >= self.x
            && px < self.x + self.w
            && py >= self.y
            && py < self.y + self.h
    }

    pub fn intersects(self, other: Self) -> bool {
        self.w > 0.0
            && self.h > 0.0
            && other.w > 0.0
            && other.h > 0.0
            && self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiColorRgba(pub [f32; 4]);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UiStateMask(pub u16);

impl UiStateMask {
    pub const NONE: Self = Self(0);
    pub const RESTING: Self = Self(1 << 0);
    pub const HOVERED: Self = Self(1 << 1);
    pub const FOCUS_VISIBLE: Self = Self(1 << 2);
    pub const PRESSED: Self = Self(1 << 3);
    pub const SELECTED: Self = Self(1 << 4);
    pub const EXPANDED: Self = Self(1 << 5);
    pub const DISABLED: Self = Self(1 << 6);
    pub const LOADING: Self = Self(1 << 7);
    pub const INVALID: Self = Self(1 << 8);
    pub const SUCCESS: Self = Self(1 << 9);

    pub const fn contains(self, bit: Self) -> bool {
        (self.0 & bit.0) == bit.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SurfaceRole {
    #[default]
    Canvas,
    Panel,
    Elevated,
    Modal,
    Scrim,
    Inset,
    Accent,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ControlVariant {
    #[default]
    Primary,
    Secondary,
    Ghost,
    Danger,
    Telemetry,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StateAttr {
    pub role: SurfaceRole,
    pub variant: ControlVariant,
    pub states: UiStateMask,
    pub layer: i32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum UiDrawCmd {
    Quad {
        rect: UiRect,
        radius_px: f32,
        fill_rgba: [f32; 4],
        border_rgba: [f32; 4],
        border_px: f32,
        clip: Option<UiRect>,
    },
    Line {
        start: [f32; 2],
        end: [f32; 2],
        width_px: f32,
        round_cap: bool,
        rgba: [f32; 4],
        clip: Option<UiRect>,
    },
    Ring {
        center: [f32; 2],
        radius_px: f32,
        width_px: f32,
        rgba: [f32; 4],
        clip: Option<UiRect>,
    },
    Arc {
        center: [f32; 2],
        radius_px: f32,
        width_px: f32,
        start_rad: f32,
        sweep_rad: f32,
        round_cap: bool,
        rgba: [f32; 4],
        clip: Option<UiRect>,
    },
    Bar {
        rect: UiRect,
        radius_px: f32,
        progress: f32,
        track_rgba: [f32; 4],
        fill_rgba: [f32; 4],
        clip: Option<UiRect>,
    },
    Glyph {
        rect: UiRect,
        uv_rect: [f32; 4],
        px_range: f32,
        rgba: [f32; 4],
        clip: Option<UiRect>,
    },
    TextRun {
        origin: [f32; 2],
        size_px: f32,
        tabular_nums: bool,
        rgba: [f32; 4],
        text: String,
        clip: Option<UiRect>,
    },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UiDrawList {
    pub canvas_size: [f32; 2],
    pub commands: Vec<UiDrawCmd>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ResolvedUiNode {
    pub id: UiNodeId,
    pub visual_rect: UiRect,
    pub hit_rect: UiRect,
    pub layer: i32,
    pub modal: bool,
    pub has_close_escape: bool,
    pub state: UiStateMask,
}
