use crate::platform::FrameClock;
use std::{cell::Cell, rc::Rc};
use strata_render::{lifecycle::RendererLifecycle, organic::ViewTime};
use web_time::Instant;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameState {
    Suspended,
    Active { view_time: ViewTime, delta_us: u64 },
}

struct Timeline {
    paused_at: Cell<Option<Instant>>,
    active_us: Cell<u64>,
    since: Cell<Instant>,
    last_frame: Cell<Option<u64>>,
}

impl Timeline {
    fn at(&self, now: Instant) -> u64 {
        let elapsed = self
            .paused_at
            .get()
            .unwrap_or(now)
            .saturating_duration_since(self.since.get());
        self.active_us
            .get()
            .saturating_add(elapsed.as_micros() as u64)
    }

    fn visibility(&self, visible: bool, now: Instant) {
        match (self.paused_at.get(), visible) {
            (None, false) => {
                self.paused_at.set(Some(now));
                self.last_frame.set(None);
            }
            (Some(_), true) => {
                self.active_us.set(self.at(now));
                self.since.set(now);
                self.paused_at.set(None);
            }
            _ => {}
        }
    }
}

pub struct WebFrameClock {
    timeline: Rc<Timeline>,
    #[cfg(target_arch = "wasm32")]
    subscription: Option<super::Subscription>,
}

impl Default for WebFrameClock {
    fn default() -> Self {
        Self::new()
    }
}

impl WebFrameClock {
    pub fn new() -> Self {
        Self::starting_at(Instant::now())
    }

    pub fn starting_at(now: Instant) -> Self {
        Self {
            timeline: Rc::new(Timeline {
                paused_at: Cell::new(None),
                active_us: Cell::new(0),
                since: Cell::new(now),
                last_frame: Cell::new(None),
            }),
            #[cfg(target_arch = "wasm32")]
            subscription: None,
        }
    }

    pub fn set_visible(&self, visible: bool) {
        self.set_visible_at(visible, Instant::now());
    }

    pub fn set_visible_at(&self, visible: bool, now: Instant) {
        self.timeline.visibility(visible, now);
    }

    /// Called at visibility changes and before submission from requestAnimationFrame.
    pub fn frame(&self, renderer: &mut RendererLifecycle) -> FrameState {
        let frame = self.frame_at(Instant::now());
        match frame {
            FrameState::Suspended => renderer.suspend(),
            FrameState::Active { .. } => renderer.resume(),
        }
        frame
    }

    pub fn frame_at(&self, now: Instant) -> FrameState {
        if !self.visible() {
            return FrameState::Suspended;
        }
        let micros = self.timeline.at(now);
        let last = self
            .timeline
            .last_frame
            .replace(Some(micros))
            .unwrap_or(micros);
        FrameState::Active {
            view_time: ViewTime { micros },
            delta_us: micros.saturating_sub(last),
        }
    }

    #[cfg(target_arch = "wasm32")]
    pub fn from_document() -> Result<Self, crate::platform::PlatformError> {
        use wasm_bindgen::prelude::*;
        #[wasm_bindgen(inline_js = "
            export function observeVisibility(update) {
                const changed = () => update(!document.hidden);
                changed();
                document.addEventListener('visibilitychange', changed);
                return () => document.removeEventListener('visibilitychange', changed);
            }
        ")]
        extern "C" {
            #[wasm_bindgen(catch, js_name = observeVisibility)]
            fn observe(update: JsValue) -> Result<js_sys::Function, JsValue>;
        }
        let mut clock = Self::new();
        let timeline = clock.timeline.clone();
        let change = Closure::<dyn Fn(bool)>::new(move |visible| {
            timeline.visibility(visible, Instant::now())
        });
        clock.subscription = Some(super::Subscription(
            observe(change.into_js_value()).map_err(super::unavailable)?,
        ));
        Ok(clock)
    }

    /// Keep the returned handle alive for the duration of the host loop.
    /// Visibility changes suspend immediately even when the browser stops RAF.
    #[cfg(target_arch = "wasm32")]
    pub fn animation_frames(
        self: Rc<Self>,
        renderer: Rc<std::cell::RefCell<RendererLifecycle>>,
        mut submit: impl FnMut(ViewTime, u64) + 'static,
    ) -> Result<AnimationFrames, crate::platform::PlatformError> {
        use wasm_bindgen::prelude::*;
        #[wasm_bindgen(inline_js = "
            export function startFrames(update) {
                let id;
                const frame = () => {
                    id = requestAnimationFrame(frame);
                    update(!document.hidden, true);
                };
                const change = () => {
                    cancelAnimationFrame(id);
                    update(!document.hidden, false);
                    if (!document.hidden) id = requestAnimationFrame(frame);
                };
                document.addEventListener('visibilitychange', change);
                change();
                return () => {
                    cancelAnimationFrame(id);
                    document.removeEventListener('visibilitychange', change);
                };
            }
        ")]
        extern "C" {
            #[wasm_bindgen(catch, js_name = startFrames)]
            fn start(callback: JsValue) -> Result<js_sys::Function, JsValue>;
        }
        let update = Closure::<dyn FnMut(bool, bool)>::new(move |visible: bool, frame: bool| {
            self.set_visible(visible);
            if !visible {
                renderer.borrow_mut().suspend();
            } else if frame {
                let state = self.frame(&mut renderer.borrow_mut());
                if let FrameState::Active {
                    view_time,
                    delta_us,
                } = state
                {
                    submit(view_time, delta_us);
                }
            }
        });
        let cancel = start(update.into_js_value()).map_err(super::unavailable)?;
        Ok(AnimationFrames {
            _subscription: super::Subscription(cancel),
        })
    }
}

#[cfg(target_arch = "wasm32")]
#[must_use]
pub struct AnimationFrames {
    _subscription: super::Subscription,
}

impl FrameClock for WebFrameClock {
    fn now_us(&self) -> u64 {
        self.timeline.at(Instant::now())
    }

    fn visible(&self) -> bool {
        self.timeline.paused_at.get().is_none()
    }
}
