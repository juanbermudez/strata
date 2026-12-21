//! Surface-first async renderer lifecycle state machine (`[SPEC-ORG-35]`).

use crate::{device, quality::RendererOptions, WgpuRenderer};
use std::sync::Mutex;

pub(crate) const MAX_RECOVERY_ATTEMPTS: u8 = 2;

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
        renderer: Box<WgpuRenderer>,
    },
    Recovering {
        gen: u64,
        attempt: u8,
        renderer: Box<WgpuRenderer>,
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
            | Self::Suspended { gen, .. }
            | Self::Recovering { gen, .. } => Some(gen),
        }
    }

    pub fn is_ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }

    pub fn accept_completion(&self, gen: u64) -> bool {
        self.generation() == Some(gen) && !matches!(self, Self::Suspended { .. })
    }

    /// A replacement surface invalidates any unfinished boot.
    pub fn begin_surface(&mut self) -> Result<u64, String> {
        let gen = match *self {
            Self::Cold => 1,
            Self::CreatingSurface { gen }
            | Self::RequestingAdapter { gen }
            | Self::RequestingDevice { gen }
            | Self::Warming { gen, .. } => gen + 1,
            _ => return Err("renderer cannot begin surface creation in this state".into()),
        };
        *self = Self::CreatingSurface { gen };
        Ok(gen)
    }

    pub fn surface_created(&mut self, gen: u64) -> bool {
        if !self.accept_completion(gen) || !matches!(self, Self::CreatingSurface { .. }) {
            return false;
        }
        *self = Self::RequestingAdapter { gen };
        true
    }

    pub fn adapter_ready(&mut self, gen: u64) -> bool {
        if !self.accept_completion(gen) || !matches!(self, Self::RequestingAdapter { .. }) {
            return false;
        }
        *self = Self::RequestingDevice { gen };
        true
    }

    pub fn device_ready(&mut self, gen: u64) -> bool {
        if !self.accept_completion(gen) || !matches!(self, Self::RequestingDevice { .. }) {
            return false;
        }
        *self = Self::Warming {
            gen,
            ready_pipes: 0,
            total_pipes: 2,
        };
        true
    }

    /// The state is shared with the host so a new surface can supersede an in-flight request.
    pub async fn boot(
        state: &Mutex<Self>,
        window: impl Into<wgpu::SurfaceTarget<'static>>,
        width: u32,
        height: u32,
        options: RendererOptions,
    ) -> Result<(), String> {
        let gen = state.lock().unwrap().begin_surface()?;
        let result: Result<(), String> = async {
            let instance = device::instance();
            let surface = instance.create_surface(window).map_err(|e| e.to_string())?;
            if !state.lock().unwrap().surface_created(gen) {
                return Ok(());
            }
            let adapter = device::request_adapter(&instance, Some(&surface)).await?;
            if !state.lock().unwrap().adapter_ready(gen) {
                return Ok(());
            }
            let pair = device::request_device(&adapter, options).await?;
            if !state.lock().unwrap().device_ready(gen) {
                return Ok(());
            }
            let mut renderer = WgpuRenderer::from_device(
                instance,
                adapter,
                pair,
                options,
                options.preset.scale_config(),
                gen,
            );
            let mut lifecycle = state.lock().unwrap();
            if !lifecycle.accept_completion(gen) {
                return Ok(());
            }
            renderer.configure_surface(surface, width, height)?;
            *lifecycle = Self::Ready {
                gen,
                renderer: Box::new(renderer),
            };
            Ok(())
        }
        .await;
        if let Err(reason) = result {
            let mut lifecycle = state.lock().unwrap();
            if lifecycle.accept_completion(gen) {
                *lifecycle = Self::Failed {
                    reason: reason.clone(),
                };
                return Err(reason);
            }
        }
        Ok(())
    }

    pub fn suspend(&mut self) {
        *self = match std::mem::replace(self, Self::Cold) {
            Self::Ready { gen, mut renderer } => {
                renderer.suspended = true;
                Self::Suspended { gen, renderer }
            }
            other => other,
        };
    }

    /// The host resynchronizes ViewTime before its first resumed submission.
    pub fn resume(&mut self) {
        if !matches!(self, Self::Suspended { .. }) {
            return;
        }
        if let Self::Suspended { gen, mut renderer } = std::mem::replace(self, Self::Cold) {
            renderer.suspended = false;
            let lost = renderer.recovery_state() != crate::GpuRecoveryState::Ready;
            *self = Self::Ready { gen, renderer };
            if lost {
                self.on_loss(gen);
            }
        }
    }

    pub fn on_loss(&mut self, gen: u64) {
        if self.generation() != Some(gen) {
            return;
        }
        if let Self::Suspended { renderer, .. } = self {
            renderer.notify_device_lost(gen);
            return;
        }
        *self = match std::mem::replace(self, Self::Cold) {
            Self::Ready { renderer, .. } => {
                renderer.notify_device_lost(gen);
                let attempts = renderer.recovery_attempts();
                if attempts >= MAX_RECOVERY_ATTEMPTS {
                    Self::Failed {
                        reason: "device recovery exhausted".into(),
                    }
                } else {
                    Self::Recovering {
                        gen: gen + 1,
                        attempt: attempts + 1,
                        renderer,
                    }
                }
            }
            other => other,
        };
    }

    pub async fn recover_async(&mut self) -> Result<(), String> {
        let Self::Recovering {
            gen,
            attempt,
            renderer,
        } = self
        else {
            return Err("renderer is not recovering".into());
        };
        if let Err(reason) = renderer.recover_async().await {
            if *attempt >= MAX_RECOVERY_ATTEMPTS {
                *self = Self::Failed {
                    reason: reason.clone(),
                };
            } else {
                *attempt += 1;
            }
            return Err(reason);
        }
        let gen = *gen;
        let Self::Recovering { renderer, .. } = std::mem::replace(
            self,
            Self::Warming {
                gen,
                ready_pipes: 1,
                total_pipes: 1,
            },
        ) else {
            unreachable!()
        };
        *self = Self::Ready { gen, renderer };
        Ok(())
    }
}
