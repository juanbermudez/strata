use super::{Command, MixerOutput, MIX_SAMPLE_RATE};
use crate::platform::AudioOutput;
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
    underruns: AtomicUsize,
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
            underruns: 0.into(),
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
            self.underruns.fetch_add(1, Ordering::Relaxed);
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

struct RodioAudioOutput {
    ring: Arc<Ring>,
}

impl AudioOutput for RodioAudioOutput {
    fn sample_rate(&self) -> u32 {
        MIX_SAMPLE_RATE
    }

    fn write(&mut self, interleaved_stereo: &[f32]) -> usize {
        let available = BUFFER_FRAMES - self.ring.buffered();
        let frames = interleaved_stereo.chunks_exact(2).take(available);
        let count = frames.len();
        for frame in frames {
            self.ring.push([frame[0], frame[1]]);
        }
        count
    }

    fn underruns(&self) -> u64 {
        self.ring.underruns.load(Ordering::Relaxed) as u64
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
        let worker = thread::Builder::new()
            .name("strata-audio".into())
            .spawn(move || {
                let output = RodioAudioOutput { ring: ring.clone() };
                let mut mixer = MixerOutput::new(commands, Box::new(output));
                let mut block = [0.0; TARGET_FRAMES * 2];
                while !worker_stop.load(Ordering::Acquire) {
                    let frames = TARGET_FRAMES.saturating_sub(ring.buffered());
                    mixer.mix_into(&mut block[..frames * 2]);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rodio_output_preserves_stereo_at_capacity_and_counts_empty_reads() {
        let ring = Arc::new(Ring::new());
        let mut output = RodioAudioOutput { ring: ring.clone() };
        let mut source = StereoOutput { ring, right: None };
        assert_eq!(output.sample_rate(), source.sample_rate());
        let block = [0.25, -0.5].repeat(BUFFER_FRAMES + 1);
        assert_eq!(output.write(&block), BUFFER_FRAMES);
        assert_eq!(output.write(&[1.0, 1.0]), 0);
        for _ in 0..BUFFER_FRAMES {
            assert_eq!(source.next(), Some(0.25));
            assert_eq!(source.next(), Some(-0.5));
        }
        assert_eq!(output.underruns(), 0);
        assert_eq!(source.next(), Some(0.0));
        assert_eq!(source.next(), Some(0.0));
        assert_eq!(output.underruns(), 1);
        assert_eq!(output.write(&[0.75, 0.5]), 1);
        assert_eq!(source.next(), Some(0.75));
        assert_eq!(source.next(), Some(0.5));
    }
}
