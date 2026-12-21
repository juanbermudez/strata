use crate::platform::{HostInputEvent, InputSource};
use std::{cell::RefCell, rc::Rc};

#[derive(Default)]
struct InputQueue {
    text_focused: bool,
    events: Vec<HostInputEvent>,
}

impl InputQueue {
    fn push(&mut self, event: HostInputEvent) {
        if self.text_focused
            && matches!(
                event,
                HostInputEvent::Key { .. } | HostInputEvent::Text { .. }
            )
        {
            return;
        }
        self.events.push(event);
    }
}

#[derive(Default)]
pub struct WebInputSource {
    queue: Rc<RefCell<InputQueue>>,
    #[cfg(target_arch = "wasm32")]
    subscription: Option<super::Subscription>,
}

impl WebInputSource {
    pub fn set_dom_proxy_text_focused(&mut self, focused: bool) {
        self.queue.borrow_mut().text_focused = focused;
    }

    /// Filter on arrival so a focus change before drain cannot resurrect raw events.
    pub fn push(&mut self, event: HostInputEvent) {
        self.queue.borrow_mut().push(event);
    }

    #[cfg(target_arch = "wasm32")]
    pub fn from_document() -> Result<Self, crate::platform::PlatformError> {
        use wasm_bindgen::prelude::*;
        #[wasm_bindgen(inline_js = "
            export function observeInput(dispatch) {
                const emit = (kind, x = 0, y = 0, z = 0, text) =>
                    dispatch(kind, Number(x), Number(y), z, text);
                const controller = new AbortController();
                const on = (target, name, fn) => target.addEventListener(name, fn,
                    { capture: true, signal: controller.signal });
                const focus = () => emit('editor', document.activeElement instanceof HTMLInputElement);
                on(document, 'focusin', focus);
                on(document, 'focusout', () => emit('editor', false));
                focus();
                for (const name of ['keydown', 'keyup']) on(window, name, e => {
                    if (e.isComposing) return;
                    emit(name, e.keyCode, e.repeat);
                    if (name === 'keydown' && !e.ctrlKey && !e.metaKey && [...e.key].length === 1)
                        emit('text', 0, 0, 0, e.key);
                });
                for (const name of ['pointerdown', 'pointerup', 'pointermove'])
                    on(window, name, e => emit(name, e.clientX, e.clientY, e.button));
                on(window, 'wheel', e => emit('wheel', e.deltaX, e.deltaY));
                on(window, 'resize', () => emit('resize', innerWidth, innerHeight, devicePixelRatio));
                on(window, 'focus', e => { if (e.target === window) emit('focus', 1); });
                on(window, 'blur', e => { if (e.target === window) emit('focus', 0); });
                on(document, 'visibilitychange', () => emit('visibility', !document.hidden));
                return () => controller.abort();
            }
        ")]
        extern "C" {
            #[wasm_bindgen(catch, js_name = observeInput)]
            fn observe(emit: JsValue) -> Result<js_sys::Function, JsValue>;
        }

        let mut source = Self::default();
        let queue = source.queue.clone();
        let emit = Closure::<dyn Fn(String, f32, f32, f32, Option<String>)>::new(
            move |kind: String, x, y, z, text: Option<String>| {
                let mut queue = queue.borrow_mut();
                let event = match kind.as_str() {
                    "editor" => {
                        queue.text_focused = x != 0.0;
                        return;
                    }
                    "keydown" | "keyup" => HostInputEvent::Key {
                        code: x as u32,
                        pressed: kind == "keydown",
                        repeat: y != 0.0,
                    },
                    "text" => HostInputEvent::Text {
                        text: text.unwrap_or_default(),
                    },
                    "pointermove" => HostInputEvent::PointerMove { x, y },
                    "pointerdown" | "pointerup" => HostInputEvent::PointerButton {
                        button: z as u8,
                        pressed: kind == "pointerdown",
                        x,
                        y,
                    },
                    "wheel" => HostInputEvent::Wheel { dx: x, dy: y },
                    "resize" => HostInputEvent::Resize {
                        width: x as u32,
                        height: y as u32,
                        scale_factor: z,
                    },
                    "focus" => HostInputEvent::FocusChanged { focused: x != 0.0 },
                    "visibility" => HostInputEvent::VisibilityChanged { visible: x != 0.0 },
                    _ => return,
                };
                queue.push(event);
            },
        );
        source.subscription = Some(super::Subscription(
            observe(emit.into_js_value()).map_err(super::unavailable)?,
        ));
        Ok(source)
    }
}

impl InputSource for WebInputSource {
    fn drain(&mut self, out: &mut Vec<HostInputEvent>) {
        out.append(&mut self.queue.borrow_mut().events);
    }
}
