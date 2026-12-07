mod dsp;
mod output;

use rodio::{
    buffer::SamplesBuffer,
    dynamic_mixer::{self, DynamicMixer, DynamicMixerController},
    Source,
};
use std::{
    io::{Read, Seek},
    sync::{
        mpsc::{self, Receiver, SyncSender, TrySendError},
        Arc,
    },
};
use strata_core::{AudioCueEvent, Vec3};

use self::{dsp::Mixer, output::Playback};

pub trait AudioCueSink {
    fn play(&self, event: &AudioCueEvent, clip: SamplesBuffer<f32>);
}

pub struct MixerSink(Arc<DynamicMixerController<f32>>);

impl MixerSink {
    pub fn stereo(sample_rate: u32) -> (Self, DynamicMixer<f32>) {
        let (ctrl, mix) = dynamic_mixer::mixer(2, sample_rate);
        (Self(ctrl), mix)
    }
}

impl AudioCueSink for MixerSink {
    fn play(&self, event: &AudioCueEvent, clip: SamplesBuffer<f32>) {
        self.0.add(clip.amplify(event.gain));
    }
}

pub fn decode_mp3(
    reader: impl Read + Seek + Send + Sync + 'static,
) -> Result<SamplesBuffer<f32>, String> {
    let source = rodio::Decoder::new_mp3(reader).map_err(|error| error.to_string())?;
    let channels = source.channels();
    let sample_rate = source.sample_rate();
    let samples = source.convert_samples::<f32>().collect::<Vec<_>>();
    if samples.is_empty() {
        return Err("audio clip has no samples".into());
    }
    Ok(SamplesBuffer::new(channels, sample_rate, samples))
}

pub const SPATIAL_VOICE_CAP: usize = 32;
pub const BUS_CROSSFADE_SECONDS: f32 = 0.045;
pub const MIX_SAMPLE_RATE: u32 = 48_000;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AcousticBus {
    Cabin,
    #[default]
    Exterior,
}

#[derive(Clone, Copy, Debug)]
pub enum ProceduralSound {
    Thump,
    MetallicTransient,
    Hiss,
    HarmonicHum,
    ResonantPulse,
}

#[derive(Clone, Copy, Debug)]
pub struct ProceduralLayer {
    pub sound: ProceduralSound,
    pub frequency_hz: f32,
    pub duration_s: f32,
    pub gain: f32,
    /// Delay from the cue onset when a clip is also present.
    pub delay_s: f32,
    pub seed: u64,
}

impl Default for ProceduralLayer {
    fn default() -> Self {
        Self {
            sound: ProceduralSound::Thump,
            frequency_hz: 62.0,
            duration_s: 0.25,
            gain: 0.6,
            delay_s: 0.0,
            seed: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct CueSettings {
    pub procedural: Option<ProceduralLayer>,
    pub music: bool,
    pub loop_clip: bool,
    /// Mark transient cues that should briefly lower the music gain.
    pub duck_music: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct MixerGains {
    pub master: f32,
    pub sfx: f32,
    pub music: f32,
}

impl Default for MixerGains {
    fn default() -> Self {
        Self {
            master: 1.0,
            sfx: 1.0,
            music: 1.0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct AudioListener {
    pub position: Vec3,
    pub right: Vec3,
}

impl Default for AudioListener {
    fn default() -> Self {
        Self {
            position: Vec3::ZERO,
            right: Vec3::new(1.0, 0.0, 0.0),
        }
    }
}

struct Clip {
    samples: Box<[f32]>,
    channels: u16,
    rate: u32,
}

impl Clip {
    fn new(samples: Vec<f32>, channels: u16, rate: u32) -> Result<Arc<Self>, String> {
        if channels == 0
            || rate == 0
            || samples.is_empty()
            || samples.len() % usize::from(channels) != 0
        {
            return Err(
                "expected nonempty, interleaved PCM frames and a positive sample rate".into(),
            );
        }
        if samples.iter().any(|sample| !sample.is_finite()) {
            return Err("PCM samples must be finite".into());
        }
        Ok(Arc::new(Self {
            samples: samples.into_boxed_slice(),
            channels,
            rate,
        }))
    }

    fn from_buffer(buffer: SamplesBuffer<f32>) -> Result<Arc<Self>, String> {
        let (channels, rate) = (buffer.channels(), buffer.sample_rate());
        Self::new(buffer.collect(), channels, rate)
    }
}

enum Command {
    Load(u16, Arc<Clip>),
    Configure(u16, CueSettings),
    Play(AudioCueEvent, Option<Arc<Clip>>),
    Stop(u32),
    Listener(AudioListener),
    Gains(MixerGains),
    Bus(AcousticBus),
    Cutoff(f32),
}

const COMMAND_CAPACITY: usize = 256;

enum Backend {
    Offline {
        mixer: Box<Mixer>,
        commands: Receiver<Command>,
    },
    Playing(Playback),
}

/// A local cue mixer. Clip loading and command submission run on the caller's
/// thread. Live mixing writes to a preallocated ring consumed by the device.
pub struct SpatialAudioEngine {
    sender: SyncSender<Command>,
    backend: Backend,
}

impl Default for SpatialAudioEngine {
    fn default() -> Self {
        Self::offline(MIX_SAMPLE_RATE)
    }
}

impl SpatialAudioEngine {
    pub fn offline(sample_rate: u32) -> Self {
        let (sender, commands) = mpsc::sync_channel(COMMAND_CAPACITY);
        Self {
            sender,
            backend: Backend::Offline {
                mixer: Box::new(Mixer::new(sample_rate)),
                commands,
            },
        }
    }

    /// Opens a live stream when available. The fallback retains the offline mixer.
    pub fn open_default() -> Self {
        let (sender, commands) = mpsc::sync_channel(COMMAND_CAPACITY);
        match Playback::open(commands) {
            Ok(playback) => Self {
                sender,
                backend: Backend::Playing(playback),
            },
            Err(()) => Self::default(),
        }
    }

    pub fn has_output_device(&self) -> bool {
        matches!(&self.backend, Backend::Playing(playback) if playback.is_running())
    }

    fn send(&self, command: Command) -> Result<(), String> {
        self.sender.try_send(command).map_err(|error| match error {
            TrySendError::Full(_) => "audio command queue is full".into(),
            TrySendError::Disconnected(_) => "audio mixer is closed".into(),
        })
    }

    pub fn preload_mp3(
        &self,
        cue: u16,
        reader: impl Read + Seek + Send + Sync + 'static,
    ) -> Result<(), String> {
        let clip = Clip::from_buffer(decode_mp3(reader)?)?;
        self.send(Command::Load(cue, clip))
    }

    pub fn preload_pcm(
        &self,
        cue: u16,
        channels: u16,
        sample_rate: u32,
        samples: Vec<f32>,
    ) -> Result<(), String> {
        let clip = Clip::new(samples, channels, sample_rate)?;
        self.send(Command::Load(cue, clip))
    }

    pub fn configure_cue(&self, cue: u16, settings: CueSettings) -> Result<(), String> {
        if let Some(layer) = settings.procedural {
            if ![
                layer.frequency_hz,
                layer.duration_s,
                layer.gain,
                layer.delay_s,
            ]
            .into_iter()
            .all(|value| value.is_finite() && value >= 0.0)
                || layer.duration_s == 0.0
            {
                return Err("invalid procedural layer".into());
            }
        }
        self.send(Command::Configure(cue, settings))
    }

    pub fn play_cue(&self, event: AudioCueEvent) -> Result<(), String> {
        self.send(Command::Play(event, None))
    }

    /// Submit a tick batch in simulation order. Returns the submitted count if the
    /// bounded queue fills partway, so the caller can account for skipped cues.
    pub fn play_cues(&self, events: &mut [AudioCueEvent]) -> usize {
        events.sort_by_key(|event| (event.tick, event.sequence));
        events
            .iter()
            .take_while(|&&event| self.play_cue(event).is_ok())
            .count()
    }

    pub fn stop_emitter(&self, emitter: u32) -> Result<(), String> {
        self.send(Command::Stop(emitter))
    }

    pub fn set_listener(&self, listener: AudioListener) -> Result<(), String> {
        if !(listener.position.len_sq().is_finite() && listener.right.len_sq().is_finite())
            || listener.right.len_sq() < 1e-8
        {
            return Err("invalid listener coordinates".into());
        }
        self.send(Command::Listener(listener))
    }

    pub fn set_gains(&self, gains: MixerGains) -> Result<(), String> {
        if ![gains.master, gains.sfx, gains.music]
            .into_iter()
            .all(|gain| gain.is_finite() && gain >= 0.0)
        {
            return Err("invalid mixer gains".into());
        }
        self.send(Command::Gains(gains))
    }

    pub fn set_bus(&self, bus: AcousticBus) -> Result<(), String> {
        self.send(Command::Bus(bus))
    }

    pub fn set_cabin_cutoff(&self, hz: f32) -> Result<(), String> {
        if !(650.0..=950.0).contains(&hz) {
            return Err("cabin cutoff must be between 650 and 950 Hz".into());
        }
        self.send(Command::Cutoff(hz))
    }

    /// Mix interleaved stereo from an offline engine or a silent device fallback.
    ///
    /// Panics if called while this engine owns a live output stream.
    pub fn render_offline_stereo_block(&mut self, frames: usize) -> Vec<f32> {
        let Backend::Offline { mixer, commands } = &mut self.backend else {
            panic!("offline rendering requires an offline engine");
        };
        mixer.receive(commands);
        let mut samples = Vec::with_capacity(frames.saturating_mul(2));
        for _ in 0..frames {
            samples.extend_from_slice(&mixer.next_frame());
        }
        samples
    }

    pub(super) fn advance_silent_output(&mut self, frames: usize) {
        if let Backend::Offline { mixer, commands } = &mut self.backend {
            mixer.receive(commands);
            for _ in 0..frames {
                mixer.next_frame();
            }
        }
    }
}

impl AudioCueSink for SpatialAudioEngine {
    fn play(&self, event: &AudioCueEvent, clip: SamplesBuffer<f32>) {
        if let Ok(clip) = Clip::from_buffer(clip) {
            let _ = self.send(Command::Play(*event, Some(clip)));
        }
    }
}
