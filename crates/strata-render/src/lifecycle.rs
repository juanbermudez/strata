//! Surface-first async renderer lifecycle state machine (`[SPEC-ORG-35]`).

use crate::WgpuRenderer;

pub enum RendererLifecycle {
    Cold,
    CreatingSurface {
        gen: u64,
    },
    RequestingAdapter {
        gen: u64,
    },
    RequestingDevice {
        gen: u64,
    },
    Warming {
        gen: u64,
        ready_pipes: u32,
        total_pipes: u32,
    },
    Ready {
        gen: u64,
        renderer: Box<WgpuRenderer>,
    },
    Suspended {
        gen: u64,
    },
    Recovering {
        gen: u64,
        attempt: u8,
    },
    Failed {
        reason: String,
    },
}

impl RendererLifecycle {
    pub fn generation(&self) -> Option<u64> {
        match *self {
            Self::Cold | Self::Failed { .. } => None,
            Self::CreatingSurface { gen }
            | Self::RequestingAdapter { gen }
            | Self::RequestingDevice { gen }
            | Self::Warming { gen, .. }
            | Self::Ready { gen, .. }
            | Self::Suspended { gen }
            | Self::Recovering { gen, .. } => Some(gen),
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }
}
