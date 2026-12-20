#![no_std]
extern crate alloc;
pub mod bitboard;
pub mod buffers;
pub mod canon;
pub mod damage;
pub mod dim;
pub mod math;
pub mod rng;
pub mod wire;
pub use bitboard::*;
pub use buffers::*;
pub use canon::canon_f32;
pub use damage::*;
pub use dim::*;
pub use rng::*;
pub use wire::*;
#[derive(Default, Copy, Clone, Debug, Eq, PartialEq)]
pub enum ControlBasis {
    #[default]
    Screen,
    Heading,
}
#[derive(Default, Copy, Clone, Debug)]
pub struct InputCmd {
    /// Local right, up, and forward axes.
    pub axes: Vec3,
    pub basis: ControlBasis,
    pub pointer: Vec2,
    pub pressed: u64,
    pub held: u64,
}
#[derive(Clone, Copy, Debug)]
pub struct ControlFrame {
    pub right: Vec3,
    pub up: Vec3,
    pub forward: Vec3,
}

impl InputCmd {
    pub fn world_axes(self, screen: ControlFrame, heading: ControlFrame) -> Vec3 {
        let frame = match self.basis {
            ControlBasis::Screen => screen,
            ControlBasis::Heading => heading,
        };
        frame.right.scale(self.axes.x)
            + frame.up.scale(self.axes.y)
            + frame.forward.scale(self.axes.z)
    }
}

/// One ordered action transition. Commands may retain multiple edges for the
/// same action within a tick while their masks summarize the final held state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ActionEdge {
    pub action: u16,
    pub pressed: bool,
}

/// Per-tick input with action transitions in capture order.
#[derive(Clone, Copy, Debug)]
pub struct TickInput<'a> {
    pub command: InputCmd,
    pub edges: &'a [ActionEdge],
}

#[derive(Default, Copy, Clone, Debug)]
pub struct AudioCueEvent {
    pub cue: u32,
    pub tick: u64,
    pub sequence: u32,
    pub emitter: u32,
    pub position: Option<Vec3>,
    pub gain: f32,
    pub parameter: f32,
}
