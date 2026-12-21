//! The host retains the JS observer until it detaches or replaces the device.

use strata_render::{lifecycle::RendererLifecycle, texture::TextureVariant};

#[derive(Debug)]
pub struct DeviceLoss {
    generation: u64,
    reason: Option<String>,
}

impl DeviceLoss {
    pub fn new(generation: u64) -> Self {
        Self {
            generation,
            reason: None,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn reason(&self) -> Option<&str> {
        self.reason.as_deref()
    }

    /// Only the first observation for the active generation starts recovery.
    pub fn on_js_device_lost(&mut self, generation: u64, reason: impl Into<String>) -> bool {
        if generation != self.generation || self.reason.is_some() {
            return false;
        }
        self.reason = Some(reason.into());
        true
    }

    /// The renderer advances exactly one generation on successful recovery.
    pub fn recovered(&mut self, generation: u64, reselect: impl FnOnce()) -> bool {
        if self.reason.is_none() || self.generation.checked_add(1) != Some(generation) {
            return false;
        }
        self.generation = generation;
        self.reason = None;
        reselect();
        true
    }

    pub fn renderer_ready(
        &mut self,
        lifecycle: &RendererLifecycle,
        reselect: impl FnOnce(TextureVariant),
    ) -> bool {
        let RendererLifecycle::Ready { gen, renderer } = lifecycle else {
            return false;
        };
        if *gen != renderer.device_generation() {
            return false;
        }
        self.recovered(*gen, || reselect(renderer.texture_variant()))
    }
}

#[cfg(target_arch = "wasm32")]
pub use browser::DeviceObserver;

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::*;
    use std::{cell::RefCell, rc::Rc};
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen(module = "/web/device_lost_bridge.js")]
    extern "C" {
        type DeviceLostBridge;
        #[wasm_bindgen(constructor)]
        fn new() -> DeviceLostBridge;
        #[wasm_bindgen(method)]
        fn attach(
            this: &DeviceLostBridge,
            device: &JsValue,
            generation: u64,
            callback: &js_sys::Function,
        );
        #[wasm_bindgen(method)]
        fn detach(this: &DeviceLostBridge);
        type LossEvent;
        #[wasm_bindgen(method, getter, structural)]
        fn gen(this: &LossEvent) -> u64;
        #[wasm_bindgen(method, getter, structural)]
        fn reason(this: &LossEvent) -> String;
    }

    pub struct DeviceObserver {
        bridge: DeviceLostBridge,
        state: Rc<RefCell<DeviceLoss>>,
        callback: Closure<dyn Fn(JsValue)>,
    }

    impl DeviceObserver {
        pub fn attach(
            device: &JsValue,
            generation: u64,
            lifecycle: Rc<RefCell<RendererLifecycle>>,
        ) -> Self {
            let state = Rc::new(RefCell::new(DeviceLoss::new(generation)));
            let tracker = state.clone();
            let callback = Closure::<dyn Fn(JsValue)>::new(move |value: JsValue| {
                let event = value.unchecked_into::<LossEvent>();
                let gen = event.gen();
                if tracker.borrow_mut().on_js_device_lost(gen, event.reason()) {
                    lifecycle.borrow_mut().on_loss(gen);
                }
            });
            let bridge = DeviceLostBridge::new();
            bridge.attach(device, generation, callback.as_ref().unchecked_ref());
            Self {
                bridge,
                state,
                callback,
            }
        }

        /// Reattach to the replacement GPUDevice and refresh the surface and
        /// compressed texture selection before the host submits another frame.
        pub fn recovered(
            &self,
            device: &JsValue,
            lifecycle: &RendererLifecycle,
            reselect: impl FnOnce(TextureVariant),
        ) -> bool {
            if !self.state.borrow_mut().renderer_ready(lifecycle, reselect) {
                return false;
            }
            self.bridge.attach(
                device,
                self.state.borrow().generation(),
                self.callback.as_ref().unchecked_ref(),
            );
            true
        }
    }

    impl Drop for DeviceObserver {
        fn drop(&mut self) {
            self.bridge.detach();
        }
    }
}
