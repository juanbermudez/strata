//! Native desktop implementations of [`crate::platform`] ports (`[SPEC-ORG-37]`).

use std::time::Instant;

pub use super::NullAudioOutput;
use crate::platform::FrameClock;

#[derive(Clone, Debug)]
pub struct NativeFrameClock {
    origin: Instant,
    visible: bool,
}

impl Default for NativeFrameClock {
    fn default() -> Self {
        Self::new()
    }
}

impl NativeFrameClock {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
            visible: true,
        }
    }

    pub fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }
}

impl FrameClock for NativeFrameClock {
    fn now_us(&self) -> u64 {
        self.origin.elapsed().as_micros() as u64
    }

    fn visible(&self) -> bool {
        self.visible
    }
}
