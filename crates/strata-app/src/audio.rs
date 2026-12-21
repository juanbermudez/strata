mod dsp;
#[cfg(feature = "native")]
mod output;
pub mod priority;

pub use priority::{
    AudioAdmissionStats, AudioPriorityCandidate, AudioPriorityCuller, AudioVoiceClass,
    REMOTE_VOICE_BUDGET,
};

#[cfg(feature = "native")]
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

use self::dsp::Mixer;
#[cfg(feature = "native")]
use self::output::Playback;
use crate::platform::{AudioOutput, NullAudioOutput};

#[cfg(feature = "native")]
pub trait AudioCueSink {
    fn play(&self, event: &AudioCueEvent, clip: SamplesBuffer<f32>);
}

#[cfg(feature = "native")]
pub struct MixerSink(Arc<DynamicMixerController<f32>>);

#[cfg(feature = "native")]
impl MixerSink {
    pub fn stereo(sample_rate: u32) -> (Self, DynamicMixer<f32>) {
        let (ctrl, mix) = dynamic_mixer::mixer(2, sample_rate);
        (Self(ctrl), mix)
    }
}

#[cfg(feature = "native")]
impl AudioCueSink for MixerSink {
    fn play(&self, event: &AudioCueEvent, clip: SamplesBuffer<f32>) {
        self.0.add(clip.amplify(event.gain));
    }
}

#[cfg(feature = "native")]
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

    #[cfg(feature = "native")]
    fn from_buffer(buffer: SamplesBuffer<f32>) -> Result<Arc<Self>, String> {
        let (channels, rate) = (buffer.channels(), buffer.sample_rate());
        Self::new(buffer.collect(), channels, rate)
    }
}

enum Command {
    Load(u16, Arc<Clip>),
    Configure(u16, CueSettings),
    ConfigureVoiceClass(u16, AudioVoiceClass),
    Play(AudioCueEvent, Option<Arc<Clip>>),
    Stop(u32),
    Listener(AudioListener),
    Gains(MixerGains),
    Bus(AcousticBus),
    Cutoff(f32),
    MusicFilter(f32, f32),
}

const COMMAND_CAPACITY: usize = 256;

struct MixerOutput {
    mixer: Box<Mixer>,
    commands: Receiver<Command>,
    output: Box<dyn AudioOutput>,
}

impl MixerOutput {
    fn new(commands: Receiver<Command>, output: Box<dyn AudioOutput>) -> Self {
        Self {
            mixer: Box::new(Mixer::new(output.sample_rate())),
            commands,
            output,
        }
    }

    fn mix_into(&mut self, samples: &mut [f32]) {
        self.mixer.receive(&self.commands);
        for frame in samples.chunks_exact_mut(2) {
            frame.copy_from_slice(&self.mixer.next_frame());
        }
        let mut pending = &samples[..];
        while !pending.is_empty() {
            let written = self.output.write(pending);
            if written == 0 {
                break;
            }
            pending = &pending[written * 2..];
        }
    }
}

enum Backend {
    Offline(MixerOutput),
    #[cfg(feature = "native")]
    Playing(Playback),
}

impl Backend {
    fn offline_mut(&mut self) -> Option<&mut MixerOutput> {
        match self {
            Self::Offline(local) => Some(local),
            #[cfg(feature = "native")]
            Self::Playing(_) => None,
        }
    }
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
        Self::with_output(Box::new(NullAudioOutput::new(sample_rate)))
    }

    /// Caller-driven playback. Each offline block is also sent to the output at
    /// its sample rate. A full output drops the remaining frames without blocking.
    pub fn with_output(output: Box<dyn AudioOutput>) -> Self {
        let (sender, commands) = mpsc::sync_channel(COMMAND_CAPACITY);
        Self {
            sender,
            backend: Backend::Offline(MixerOutput::new(commands, output)),
        }
    }

    /// Opens a live stream when available. The fallback retains the offline mixer.
    pub fn open_default() -> Self {
        #[cfg(feature = "native")]
        {
            let (sender, commands) = mpsc::sync_channel(COMMAND_CAPACITY);
            if let Ok(playback) = Playback::open(commands) {
                return Self {
                    sender,
                    backend: Backend::Playing(playback),
                };
            }
        }
        Self::default()
    }

    pub fn has_output_device(&self) -> bool {
        match &self.backend {
            Backend::Offline(_) => false,
            #[cfg(feature = "native")]
            Backend::Playing(playback) => playback.is_running(),
        }
    }

    fn send(&self, command: Command) -> Result<(), String> {
        self.sender.try_send(command).map_err(|error| match error {
            TrySendError::Full(_) => "audio command queue is full".into(),
            TrySendError::Disconnected(_) => "audio mixer is closed".into(),
        })
    }

    #[cfg(feature = "native")]
    pub fn preload_mp3(
        &self,
        cue: u16,
        reader: impl Read + Seek + Send + Sync + 'static,
    ) -> Result<(), String> {
        let clip = Clip::from_buffer(decode_mp3(reader)?)?;
        self.send(Command::Load(cue, clip))
    }

    #[cfg(not(feature = "native"))]
    pub fn preload_mp3(
        &self,
        _cue: u16,
        _reader: impl Read + Seek + Send + Sync + 'static,
    ) -> Result<(), String> {
        Err("MP3 decoding requires native audio; preload decoded PCM instead".into())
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

    pub fn set_cue_voice_class(&self, cue: u16, class: AudioVoiceClass) -> Result<(), String> {
        self.send(Command::ConfigureVoiceClass(cue, class))
    }

    pub fn active_voice_counts(&self) -> Option<(usize, usize)> {
        match &self.backend {
            Backend::Offline(local) => Some(local.mixer.active_counts()),
            #[cfg(feature = "native")]
            Backend::Playing(_) => None,
        }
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

    pub fn set_music_filter(&self, highpass_hz: f32, lowpass_hz: f32) -> Result<(), String> {
        if !(20.0..=2_000.0).contains(&highpass_hz)
            || !(200.0..=20_000.0).contains(&lowpass_hz)
            || highpass_hz >= lowpass_hz
        {
            return Err(
                "music filter cutoffs must satisfy 20..=2000 Hz highpass < 200..=20000 Hz lowpass"
                    .into(),
            );
        }
        self.send(Command::MusicFilter(highpass_hz, lowpass_hz))
    }

    /// Mix interleaved stereo from an offline engine or a silent device fallback.
    ///
    /// Panics if called while this engine owns a live output stream.
    pub fn render_offline_stereo_block(&mut self, frames: usize) -> Vec<f32> {
        let local = self
            .backend
            .offline_mut()
            .expect("offline rendering requires an offline engine");
        let mut samples = vec![0.0; frames.saturating_mul(2)];
        local.mix_into(&mut samples);
        samples
    }

    #[cfg(feature = "native")]
    pub(super) fn advance_silent_output(&mut self, mut frames: usize) {
        if let Some(local) = self.backend.offline_mut() {
            let mut block = [0.0; 512];
            loop {
                let count = frames.min(block.len() / 2);
                local.mix_into(&mut block[..count * 2]);
                frames -= count;
                if frames == 0 {
                    break;
                }
            }
        }
    }
}

#[cfg(feature = "native")]
impl AudioCueSink for SpatialAudioEngine {
    fn play(&self, event: &AudioCueEvent, clip: SamplesBuffer<f32>) {
        if let Ok(clip) = Clip::from_buffer(clip) {
            let _ = self.send(Command::Play(*event, Some(clip)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn sine_pcm(hz: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|n| (TAU * hz * n as f32 / MIX_SAMPLE_RATE as f32).sin() * 0.4)
            .collect()
    }

    fn tone_power(stereo: &[f32], hz: f32) -> f32 {
        let (re, im) = stereo.iter().step_by(2).enumerate().fold(
            (0.0_f32, 0.0_f32),
            |(i, q), (n, &sample)| {
                let (sin, cos) = (TAU * hz * n as f32 / MIX_SAMPLE_RATE as f32).sin_cos();
                (i + sample * sin, q + sample * cos)
            },
        );
        re * re + im * im
    }

    #[test]
    fn music_filter_attenuates_music_highs_and_sub_bass_without_filtering_sfx() {
        // Validation rejects non-finite, out-of-range, or inverted cutoffs.
        let validator = SpatialAudioEngine::default();
        assert!(validator.set_music_filter(f32::NAN, 4_000.0).is_err());
        assert!(validator.set_music_filter(95.0, f32::INFINITY).is_err());
        assert!(validator.set_music_filter(5.0, 4_000.0).is_err());
        assert!(validator.set_music_filter(95.0, 25_000.0).is_err());
        assert!(validator.set_music_filter(1_200.0, 900.0).is_err());
        assert!(validator.set_music_filter(95.0, 15_800.0).is_ok());

        fn render_bus(music: bool, freq_hz: f32, filter: Option<(f32, f32)>) -> Vec<f32> {
            let mut engine = SpatialAudioEngine::default();
            engine
                .configure_cue(
                    1,
                    CueSettings {
                        music,
                        loop_clip: true,
                        ..Default::default()
                    },
                )
                .unwrap();
            engine
                .preload_pcm(1, 1, MIX_SAMPLE_RATE, sine_pcm(freq_hz, 4_096))
                .unwrap();
            if let Some((hp, lp)) = filter {
                engine.set_music_filter(hp, lp).unwrap();
            }
            engine
                .play_cue(AudioCueEvent {
                    cue: 1,
                    gain: 1.0,
                    ..Default::default()
                })
                .unwrap();
            engine.render_offline_stereo_block(8_192)
        }

        // Steady-state slice after initial 2 ms attack ramp.
        let steady = 2 * 1_024..;

        // 1) Low-pass filter strongly attenuates 6 kHz on the music bus compared to open 16 kHz.
        let music_open_hi = render_bus(true, 6_000.0, Some((95.0, 16_000.0)));
        let music_dark_hi = render_bus(true, 6_000.0, Some((95.0, 1_150.0)));
        let p_open_hi = tone_power(&music_open_hi[steady.clone()], 6_000.0);
        let p_dark_hi = tone_power(&music_dark_hi[steady.clone()], 6_000.0);
        assert!(
            p_open_hi > 1_000.0 && p_dark_hi < p_open_hi * 0.015,
            "expected strong high-frequency attenuation on music bus (open={p_open_hi}, dark={p_dark_hi})"
        );

        // 2) High-pass filter at 95 Hz attenuates 30 Hz sub-bass on music bus while preserving 500 Hz midband.
        let music_unfiltered_sub = render_bus(true, 30.0, None);
        let music_hp_sub = render_bus(true, 30.0, Some((95.0, 16_000.0)));
        let p_raw_sub = tone_power(&music_unfiltered_sub[steady.clone()], 30.0);
        let p_hp_sub = tone_power(&music_hp_sub[steady.clone()], 30.0);
        assert!(
            p_raw_sub > 1_000.0 && p_hp_sub < p_raw_sub * 0.05,
            "expected 95 Hz HPF to attenuate 30 Hz sub-bass (raw={p_raw_sub}, hp={p_hp_sub})"
        );

        let music_mid = render_bus(true, 500.0, Some((95.0, 1_800.0)));
        let music_mid_raw = render_bus(true, 500.0, None);
        let p_mid = tone_power(&music_mid[steady.clone()], 500.0);
        let p_mid_raw = tone_power(&music_mid_raw[steady.clone()], 500.0);
        assert!(
            p_mid > p_mid_raw * 0.80,
            "midband music energy should pass cleanly (filtered={p_mid}, raw={p_mid_raw})"
        );

        // 3) SFX bus remains completely unfiltered when music filter is tightly low-passed.
        let sfx_open = render_bus(false, 6_000.0, Some((95.0, 16_000.0)));
        let sfx_dark_music = render_bus(false, 6_000.0, Some((95.0, 780.0)));
        let p_sfx_open = tone_power(&sfx_open[steady.clone()], 6_000.0);
        let p_sfx_dark = tone_power(&sfx_dark_music[steady], 6_000.0);
        assert!(
            (p_sfx_open - p_sfx_dark).abs() < 1e-3 * p_sfx_open.max(1.0),
            "music filter must never affect SFX (open={p_sfx_open}, dark={p_sfx_dark})"
        );

        // 4) Runtime filter sweep + music gain transitions stay finite and click-free.
        let mut live = SpatialAudioEngine::default();
        live.configure_cue(
            1,
            CueSettings {
                music: true,
                loop_clip: true,
                ..Default::default()
            },
        )
        .unwrap();
        live.preload_pcm(1, 1, MIX_SAMPLE_RATE, sine_pcm(440.0, 4_096))
            .unwrap();
        live.set_music_filter(95.0, 15_800.0).unwrap();
        live.play_cue(AudioCueEvent {
            cue: 1,
            gain: 1.0,
            ..Default::default()
        })
        .unwrap();
        let before = live.render_offline_stereo_block(4_096);
        live.set_music_filter(95.0, 780.0).unwrap();
        live.set_gains(MixerGains {
            master: 1.0,
            sfx: 1.0,
            music: 0.0,
        })
        .unwrap();
        let trans = live.render_offline_stereo_block(24_000);
        assert!(trans.iter().all(|s| s.is_finite()));
        // Check first sample across boundary does not pop wildly.
        let seam_step = (trans[0] - before[before.len() - 2]).abs();
        assert!(
            seam_step < 0.06,
            "gain/filter transition should slew smoothly across block boundary (step={seam_step})"
        );
        // After ~500 ms (~4 time constants of 120 ms), music gain has decayed cleanly toward 0.
        let tail_peak = trans[trans.len() - 512..]
            .iter()
            .copied()
            .map(f32::abs)
            .fold(0.0_f32, f32::max);
        assert!(
            tail_peak < 0.015,
            "smoothed music gain should settle near 0 after 500 ms (peak={tail_peak})"
        );
    }

    #[test]
    fn engine_enforces_remote_budget_and_preserves_exempt_voice_classes() {
        let mut engine = SpatialAudioEngine::default();
        let clip = sine_pcm(440.0, 4_800);
        for cue in [10u16, 20, 21, 22] {
            engine
                .preload_pcm(cue, 1, MIX_SAMPLE_RATE, clip.clone())
                .unwrap();
        }
        engine
            .set_cue_voice_class(10, AudioVoiceClass::Remote)
            .unwrap();
        engine
            .set_cue_voice_class(20, AudioVoiceClass::LocalAlarm)
            .unwrap();
        engine
            .set_cue_voice_class(21, AudioVoiceClass::CockpitCue)
            .unwrap();
        engine
            .configure_cue(
                22,
                CueSettings {
                    music: true,
                    loop_clip: true,
                    ..Default::default()
                },
            )
            .unwrap();

        for i in 0..40u32 {
            engine
                .play_cue(AudioCueEvent {
                    cue: 10,
                    emitter: i,
                    position: Some(Vec3::new((i + 1) as f32 * 2.0, 0.0, 0.0)),
                    gain: 0.6,
                    ..Default::default()
                })
                .unwrap();
        }
        engine.render_offline_stereo_block(64);
        assert_eq!(engine.active_voice_counts(), Some((REMOTE_VOICE_BUDGET, 0)));

        for i in 0..4u32 {
            engine
                .play_cue(AudioCueEvent {
                    cue: 20,
                    emitter: 100 + i,
                    gain: 0.5,
                    ..Default::default()
                })
                .unwrap();
        }
        for i in 0..3u32 {
            engine
                .play_cue(AudioCueEvent {
                    cue: 21,
                    emitter: 200 + i,
                    gain: 0.5,
                    ..Default::default()
                })
                .unwrap();
        }
        engine
            .play_cue(AudioCueEvent {
                cue: 22,
                emitter: 300,
                gain: 0.3,
                ..Default::default()
            })
            .unwrap();
        engine.render_offline_stereo_block(64);
        assert_eq!(engine.active_voice_counts(), Some((REMOTE_VOICE_BUDGET, 8)));

        for i in 0..16u32 {
            engine
                .play_cue(AudioCueEvent {
                    cue: 10,
                    emitter: 500 + i,
                    position: Some(Vec3::new(0.25, 0.0, 0.0)),
                    gain: 2.0,
                    ..Default::default()
                })
                .unwrap();
        }
        let samples = engine.render_offline_stereo_block(64);
        assert!(samples.iter().all(|s| s.is_finite()));
        assert_eq!(engine.active_voice_counts(), Some((REMOTE_VOICE_BUDGET, 8)));
    }
}
