use super::{Command, Mixer, MIX_SAMPLE_RATE};
use rodio::{OutputStream, Source};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
        mpsc::Receiver,
        Arc,
    },
    thread::{self, JoinHandle},
    time::Duration,
};

const BUFFER_FRAMES: usize = 2048;
const TARGET_FRAMES: usize = 1024;

struct Ring {
    samples: Box<[[AtomicU32; 2]]>,
    read: AtomicUsize,
    written: AtomicUsize,
}

impl Ring {
    fn new() -> Self {
        let samples = (0..BUFFER_FRAMES)
            .map(|_| [AtomicU32::new(0), AtomicU32::new(0)])
            .collect();
        Self {
            samples,
            read: 0.into(),
            written: 0.into(),
        }
    }

    fn buffered(&self) -> usize {
        let written = self.written.load(Ordering::Relaxed);
        written.wrapping_sub(self.read.load(Ordering::Acquire))
    }

    // The single producer limits outstanding frames before writing.
    fn push(&self, frame: [f32; 2]) {
        let written = self.written.load(Ordering::Relaxed);
        let slot = &self.samples[written % BUFFER_FRAMES];
        for (target, value) in slot.iter().zip(frame) {
            target.store(value.to_bits(), Ordering::Relaxed);
        }
        self.written
            .store(written.wrapping_add(1), Ordering::Release);
    }

    fn pop(&self) -> [f32; 2] {
        let read = self.read.load(Ordering::Relaxed);
        if read == self.written.load(Ordering::Acquire) {
            return [0.0; 2];
        }
        let [left, right] = &self.samples[read % BUFFER_FRAMES];
        let frame = [
            f32::from_bits(left.load(Ordering::Relaxed)),
            f32::from_bits(right.load(Ordering::Relaxed)),
        ];
        self.read.store(read.wrapping_add(1), Ordering::Release);
        frame
    }
}

struct StereoOutput {
    ring: Arc<Ring>,
    right: Option<f32>,
}

impl Iterator for StereoOutput {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if let Some(right) = self.right.take() {
            return Some(right);
        }
        let [left, right] = self.ring.pop();
        self.right = Some(right);
        Some(left)
    }
}

impl Source for StereoOutput {
    fn current_frame_len(&self) -> Option<usize> {
        None
    }
    fn channels(&self) -> u16 {
        2
    }
    fn sample_rate(&self) -> u32 {
        MIX_SAMPLE_RATE
    }
    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

pub(super) struct Playback {
    _stream: OutputStream,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Playback {
    pub(super) fn open(commands: Receiver<Command>) -> Result<Self, ()> {
        let (stream, handle) = OutputStream::try_default().map_err(|_| ())?;
        let ring = Arc::new(Ring::new());
        let stop = Arc::new(AtomicBool::new(false));
        handle
            .play_raw(StereoOutput {
                ring: ring.clone(),
                right: None,
            })
            .map_err(|_| ())?;
        let worker_stop = stop.clone();
        let mut mixer = Mixer::new(MIX_SAMPLE_RATE);
        let worker = thread::Builder::new()
            .name("strata-audio".into())
            .spawn(move || {
                while !worker_stop.load(Ordering::Acquire) {
                    mixer.receive(&commands);
                    let ready = ring.buffered();
                    for _ in ready..TARGET_FRAMES {
                        ring.push(mixer.next_frame());
                    }
                    thread::sleep(Duration::from_millis(2));
                }
            })
            .map_err(|_| ())?;
        Ok(Self {
            _stream: stream,
            stop,
            worker: Some(worker),
        })
    }

    pub(super) fn is_running(&self) -> bool {
        self.worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
    }
}

impl Drop for Playback {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}
