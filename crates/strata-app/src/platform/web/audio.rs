//! Producer credits are measured in stereo frames. A worklet notice reports
//! absolute occupancy and cumulative underruns, never additive credits.

use crate::platform::AudioOutput;
use std::{cell::RefCell, rc::Rc};

struct Ring {
    capacity: usize,
    buffered: usize,
    underruns: u64,
    unlocked: bool,
}

impl Ring {
    fn notice(&mut self, buffered: usize, underruns: u64) {
        self.buffered = buffered.min(self.capacity);
        self.underruns = self.underruns.max(underruns);
    }
}

pub struct WebAudioOutput {
    rate: u32,
    ring: Rc<RefCell<Ring>>,
    #[cfg(target_arch = "wasm32")]
    worklet: Option<browser::Worklet>,
    pending: Vec<f32>,
}

impl WebAudioOutput {
    pub fn new(sample_rate: u32, capacity_frames: usize) -> Self {
        Self {
            rate: sample_rate.max(1),
            ring: Rc::new(RefCell::new(Ring {
                capacity: capacity_frames.max(1),
                buffered: 0,
                underruns: 0,
                unlocked: false,
            })),
            #[cfg(target_arch = "wasm32")]
            worklet: None,
            pending: Vec::new(),
        }
    }

    pub fn unlock_on_gesture(&mut self) {
        self.ring.borrow_mut().unlocked = true;
    }

    pub fn buffered_frames(&self) -> usize {
        self.ring.borrow().buffered
    }

    pub fn low_water(&self) -> bool {
        let ring = self.ring.borrow();
        ring.unlocked && ring.buffered <= ring.capacity / 2
    }

    pub fn writable_frames(&self) -> usize {
        let ring = self.ring.borrow();
        if ring.unlocked {
            ring.capacity - ring.buffered
        } else {
            0
        }
    }

    /// Move the staged samples to an externally managed port. Credit remains
    /// consumed until the worklet reports its next low-water mark.
    pub fn take_block(&mut self) -> Vec<f32> {
        std::mem::take(&mut self.pending)
    }

    pub fn on_low_water(&mut self, buffered: usize, underruns: u64) {
        self.ring
            .borrow_mut()
            .notice(buffered.saturating_add(self.pending.len() / 2), underruns);
    }

    /// Simulate a render quantum against already transferred frames.
    pub fn consume(&mut self, frames: usize) -> usize {
        let mut ring = self.ring.borrow_mut();
        if !ring.unlocked {
            return 0;
        }
        let taken = frames.min(ring.buffered - self.pending.len() / 2);
        ring.buffered -= taken;
        if taken < frames {
            ring.underruns = ring.underruns.saturating_add(1);
        }
        taken
    }
}

impl AudioOutput for WebAudioOutput {
    fn sample_rate(&self) -> u32 {
        self.rate
    }

    fn write(&mut self, samples: &[f32]) -> usize {
        let frames = self.writable_frames().min(samples.len() / 2);
        if frames == 0 {
            return 0;
        }
        let block = &samples[..2 * frames];
        #[cfg(target_arch = "wasm32")]
        if let Some(worklet) = &self.worklet {
            if !worklet.transfer(block) {
                return 0;
            }
            self.ring.borrow_mut().buffered += frames;
            return frames;
        }
        self.pending.extend_from_slice(block);
        self.ring.borrow_mut().buffered += frames;
        frames
    }

    fn underruns(&self) -> u64 {
        self.ring.borrow().underruns
    }
}

#[cfg(target_arch = "wasm32")]
mod browser {
    use super::WebAudioOutput;
    use crate::platform::{web::unavailable, PlatformError};
    use js_sys::{Float32Array, Uint8Array};
    use wasm_bindgen::prelude::*;

    #[wasm_bindgen(module = "/web/audio_worklet.js")]
    extern "C" {
        #[wasm_bindgen(catch, js_name = postStereoBlock)]
        fn post(port: &JsValue, block: Float32Array) -> Result<(), JsValue>;
    }

    #[wasm_bindgen(inline_js = "
        export class Worklet {
            constructor(url, capacityFrames, report) {
                const context = this.context = new AudioContext();
                this.rate = context.sampleRate;
                const events = this.events = new AbortController();
                const unlock = async () => {
                    if (this.starting) return;
                    this.starting = true;
                    try {
                        await context.resume();
                        await context.audioWorklet.addModule(url);
                        if (events.signal.aborted) return;
                        const node = this.node = new AudioWorkletNode(context, 'strata-stereo',
                            { outputChannelCount: [2], processorOptions: { capacityFrames } });
                        this.port = node.port;
                        this.port.onmessage = ({data}) => {
                            if (data.type === 'low_water') report(data.bufferedFrames, data.underruns);
                        };
                        node.connect(context.destination);
                        events.abort();
                    } catch (error) {
                        this.starting = false;
                        console.error(error);
                    }
                };
                for (const name of ['pointerdown', 'keydown', 'touchend'])
                    window.addEventListener(name, unlock, {signal: events.signal});
            }
            async decode(bytes) {
                const clip = await this.context.decodeAudioData(bytes.buffer);
                const left = clip.getChannelData(0);
                const right = clip.numberOfChannels > 1 ? clip.getChannelData(1) : left;
                const stereo = new Float32Array(2 * clip.length);
                for (let i = 0; i < clip.length; ++i) {
                    stereo[2*i] = left[i];
                    stereo[2*i+1] = right[i];
                }
                return stereo;
            }
            close() {
                this.events.abort();
                this.node?.disconnect();
                this.port?.close();
                this.context.close();
            }
        }
    ")]
    extern "C" {
        pub type Worklet;
        #[wasm_bindgen(constructor, catch)]
        fn new(url: &str, capacity: usize, report: JsValue) -> Result<Worklet, JsValue>;
        #[wasm_bindgen(method, getter)]
        fn rate(this: &Worklet) -> u32;
        #[wasm_bindgen(method, getter)]
        fn port(this: &Worklet) -> JsValue;
        #[wasm_bindgen(method, catch)]
        async fn decode(this: &Worklet, bytes: Uint8Array) -> Result<JsValue, JsValue>;
        #[wasm_bindgen(method)]
        fn close(this: &Worklet);
    }

    impl Worklet {
        pub(super) fn transfer(&self, block: &[f32]) -> bool {
            post(&self.port(), Float32Array::from(block)).is_ok()
        }
    }

    impl Drop for WebAudioOutput {
        fn drop(&mut self) {
            if let Some(worklet) = &self.worklet {
                worklet.close();
            }
        }
    }

    impl WebAudioOutput {
        pub fn from_worklet(url: &str) -> Result<Self, PlatformError> {
            const CAPACITY: usize = 4096;
            let mut output = Self::new(crate::MIX_SAMPLE_RATE, CAPACITY);
            let ring = output.ring.clone();
            let report = Closure::<dyn Fn(usize, f64)>::new(move |buffered, underruns| {
                let mut ring = ring.borrow_mut();
                ring.unlocked = true;
                ring.notice(buffered, underruns as u64);
            });
            let worklet =
                Worklet::new(url, CAPACITY, report.into_js_value()).map_err(unavailable)?;
            output.rate = worklet.rate();
            output.worklet = Some(worklet);
            Ok(output)
        }

        /// AudioContext resamples to its device rate during decode.
        pub async fn decode_clip(&self, bytes: &[u8]) -> Result<Vec<f32>, PlatformError> {
            let worklet = self
                .worklet
                .as_ref()
                .ok_or_else(|| PlatformError::Unavailable("audio context".into()))?;
            let result = worklet
                .decode(Uint8Array::from(bytes))
                .await
                .map_err(unavailable)?;
            Ok(result.unchecked_into::<Float32Array>().to_vec())
        }
    }
}
