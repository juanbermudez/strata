use std::{
    cmp::Ordering,
    collections::BTreeMap,
    f32::consts::PI,
    sync::{mpsc::Receiver, Arc},
};
use strata_core::{AudioCueEvent, Pcg32, Vec3};

use super::{
    priority::{AudioPriorityCandidate, AudioVoiceClass, REMOTE_VOICE_BUDGET},
    AcousticBus, AudioListener, Clip, Command, CueSettings, MixerGains, ProceduralLayer,
    ProceduralSound, BUS_CROSSFADE_SECONDS, SPATIAL_VOICE_CAP,
};

const TAU: f32 = 2.0 * PI;
const REVERB_RT60: f32 = 1.35;
const MUSIC_HIGHPASS_DEFAULT_HZ: f32 = 95.0;
const MUSIC_LOWPASS_DEFAULT_HZ: f32 = 16_000.0;
const MUSIC_FILTER_Q: f32 = 0.70;
const MUSIC_FILTER_BLOCK: u32 = 16;
const MUSIC_FILTER_SLEW_SECONDS: f32 = 0.140;
const MUSIC_GAIN_SLEW_SECONDS: f32 = 0.120;

pub(super) struct Mixer {
    rate: f32,
    clips: BTreeMap<u16, Arc<Clip>>,
    settings: BTreeMap<u16, CueSettings>,
    voice_classes: BTreeMap<u16, AudioVoiceClass>,
    voices: [Option<Voice>; SPATIAL_VOICE_CAP],
    order: u64,
    listener: AudioListener,
    gains: MixerGains,
    music_gain: f32,
    music_gain_slew: f32,
    music_filter_active: bool,
    music_hp_log: f32,
    music_hp_target_log: f32,
    music_lp_log: f32,
    music_lp_target_log: f32,
    music_filter_slew: f32,
    music_filter_step: u32,
    music_highpass: Biquad,
    music_lowpass: Biquad,
    rendered: bool,
    cabin_mix: u32,
    fade_frames: u32,
    bus: AcousticBus,
    cabin_lowpass: Biquad,
    hull_shelf: Biquad,
    exterior: Reverb,
    duck: f32,
    duck_frames: u32,
    duck_attack: f32,
    duck_release: f32,
}

impl Mixer {
    pub(super) fn new(sample_rate: u32) -> Self {
        let rate = sample_rate.max(1) as f32;
        let gains = MixerGains::default();
        Self {
            rate,
            clips: BTreeMap::new(),
            settings: BTreeMap::new(),
            voice_classes: BTreeMap::new(),
            voices: std::array::from_fn(|_| None),
            order: 0,
            listener: AudioListener::default(),
            gains,
            music_gain: gains.music,
            music_gain_slew: 1.0 - (-1.0 / (rate * MUSIC_GAIN_SLEW_SECONDS)).exp(),
            music_filter_active: false,
            music_hp_log: MUSIC_HIGHPASS_DEFAULT_HZ.ln(),
            music_hp_target_log: MUSIC_HIGHPASS_DEFAULT_HZ.ln(),
            music_lp_log: MUSIC_LOWPASS_DEFAULT_HZ.ln(),
            music_lp_target_log: MUSIC_LOWPASS_DEFAULT_HZ.ln(),
            music_filter_slew: 1.0
                - (-(MUSIC_FILTER_BLOCK as f32) / (rate * MUSIC_FILTER_SLEW_SECONDS)).exp(),
            music_filter_step: 0,
            music_highpass: Biquad::highpass(rate, MUSIC_HIGHPASS_DEFAULT_HZ, MUSIC_FILTER_Q),
            music_lowpass: Biquad::lowpass(rate, MUSIC_LOWPASS_DEFAULT_HZ, MUSIC_FILTER_Q),
            rendered: false,
            cabin_mix: 0,
            fade_frames: ((rate * BUS_CROSSFADE_SECONDS).round() as u32).max(1),
            bus: AcousticBus::Exterior,
            cabin_lowpass: Biquad::lowpass(rate, 780.0, 0.85),
            hull_shelf: Biquad::low_shelf(rate, 135.0, 4.5),
            exterior: Reverb::new(rate),
            duck: 1.0,
            duck_frames: 0,
            duck_attack: 1.0 - (-1.0 / (rate * 0.030)).exp(),
            duck_release: 1.0 - (-1.0 / (rate * 0.220)).exp(),
        }
    }

    pub(super) fn receive(&mut self, commands: &Receiver<Command>) {
        // Bound command work per quantum even if the producer keeps submitting.
        for command in commands.try_iter().take(super::COMMAND_CAPACITY) {
            match command {
                Command::Load(cue, clip) => {
                    self.clips.insert(cue, clip);
                }
                Command::Configure(cue, settings) => {
                    self.settings.insert(cue, settings);
                }
                Command::ConfigureVoiceClass(cue, class) => {
                    self.voice_classes.insert(cue, class);
                }
                Command::Play(event, clip) => self.start(event, clip),
                Command::Stop(emitter) => {
                    for voice in self.voices.iter_mut().flatten() {
                        if voice.emitter == emitter {
                            voice.stop();
                        }
                    }
                }
                Command::Listener(mut listener) => {
                    listener.right = listener.right.normalize_or_zero();
                    for voice in self.voices.iter_mut().flatten() {
                        voice.ears = spatial_gains(listener, voice.position);
                    }
                    self.listener = listener;
                }
                Command::Gains(gains) => {
                    self.gains = gains;
                    if !self.rendered {
                        self.music_gain = gains.music;
                    }
                }
                Command::Bus(bus) => self.bus = bus,
                Command::Cutoff(hz) => {
                    self.cabin_lowpass.set_lowpass(self.rate, hz, 0.85);
                }
                Command::MusicFilter(highpass_hz, lowpass_hz) => {
                    let hp_log = highpass_hz.ln();
                    let lp_log = lowpass_hz.ln();
                    self.music_hp_target_log = hp_log;
                    self.music_lp_target_log = lp_log;
                    if !self.rendered {
                        self.music_hp_log = hp_log;
                        self.music_lp_log = lp_log;
                        self.music_highpass
                            .set_highpass(self.rate, highpass_hz, MUSIC_FILTER_Q);
                        self.music_lowpass
                            .set_lowpass(self.rate, lowpass_hz, MUSIC_FILTER_Q);
                    }
                    self.music_filter_active = true;
                }
            }
        }
    }

    pub(super) fn active_counts(&self) -> (usize, usize) {
        let mut remote = 0usize;
        let mut exempt = 0usize;
        for voice in self.voices.iter().flatten() {
            if voice.remaining == 0 {
                continue;
            }
            if voice.class.is_remote() {
                remote += 1;
            } else {
                exempt += 1;
            }
        }
        (remote, exempt)
    }

    fn weakest_remote_slot(&self) -> Option<(usize, f32, u64)> {
        self.voices
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| {
                let voice = slot.as_ref()?;
                (voice.remaining > 0 && voice.class.is_remote()).then_some((
                    idx,
                    voice.priority_score,
                    voice.order,
                ))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| a.2.cmp(&b.2)))
    }

    fn weakest_exempt_slot(&self) -> Option<(usize, u8, u64)> {
        self.voices
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| {
                let voice = slot.as_ref()?;
                (voice.remaining > 0 && voice.class.is_exempt()).then_some((
                    idx,
                    voice.class.precedence(),
                    voice.order,
                ))
            })
            .min_by(|a, b| a.1.cmp(&b.1).then_with(|| a.2.cmp(&b.2)))
    }

    fn select_slot(&self, class: AudioVoiceClass, priority_score: f32) -> Option<usize> {
        let free_slot = self
            .voices
            .iter()
            .position(|slot| slot.as_ref().is_none_or(|voice| voice.remaining == 0));

        if class.is_remote() {
            let active_remote = self
                .voices
                .iter()
                .flatten()
                .filter(|voice| voice.remaining > 0 && voice.class.is_remote())
                .count();
            if active_remote < REMOTE_VOICE_BUDGET {
                if let Some(slot) = free_slot {
                    return Some(slot);
                }
            }
            let (weak_idx, weak_score, _) = self.weakest_remote_slot()?;
            if priority_score.total_cmp(&weak_score) != Ordering::Less {
                Some(weak_idx)
            } else {
                None
            }
        } else {
            if let Some(slot) = free_slot {
                return Some(slot);
            }
            if let Some((weak_idx, _, _)) = self.weakest_remote_slot() {
                return Some(weak_idx);
            }
            let (victim_idx, victim_prec, _) = self.weakest_exempt_slot()?;
            if victim_prec <= class.precedence() {
                Some(victim_idx)
            } else {
                None
            }
        }
    }

    fn start(&mut self, event: AudioCueEvent, clip: Option<Arc<Clip>>) {
        if !event.gain.is_finite() || event.gain <= 0.0 {
            return;
        }
        let cue = u16::try_from(event.cue).ok();
        let settings = cue
            .and_then(|id| self.settings.get(&id).copied())
            .unwrap_or_default();
        let class = if settings.music {
            AudioVoiceClass::Music
        } else if let Some(&configured) = cue.and_then(|id| self.voice_classes.get(&id)) {
            configured
        } else if event.position.is_some() {
            AudioVoiceClass::Remote
        } else {
            AudioVoiceClass::CockpitCue
        };
        let distance_m = match event.position {
            Some(pos) => {
                let d = (pos - self.listener.position).len();
                if d.is_finite() {
                    d
                } else {
                    f32::INFINITY
                }
            }
            None => 0.0,
        };
        let cue_priority = if settings.duck_music { 2 } else { 0 };
        let priority_score = AudioPriorityCandidate {
            emitter: event.emitter,
            cue: cue.unwrap_or(0),
            class,
            gain: event.gain,
            distance_m,
            priority: cue_priority,
            order: self.order + 1,
        }
        .acoustic_score();
        let Some(slot) = self.select_slot(class, priority_score) else {
            return;
        };
        let clip = clip.or_else(|| cue.and_then(|id| self.clips.get(&id).cloned()));
        let layer = settings
            .procedural
            .or_else(|| clip.is_none().then(ProceduralLayer::default));
        let synth = layer.map(|mut layer| {
            if clip.is_none() {
                layer.delay_s = 0.0;
            }
            Synth::new(layer, event, self.rate)
        });
        if settings.duck_music {
            self.duck_frames = (0.18 * self.rate).round() as u32;
        }
        let clip_frames = clip.as_ref().map_or(0, |clip| {
            if settings.loop_clip {
                u64::MAX
            } else {
                ((clip.samples.len() / usize::from(clip.channels)) as f64 * f64::from(self.rate)
                    / f64::from(clip.rate))
                .ceil() as u64
            }
        });
        let position = if settings.music { None } else { event.position };
        self.order += 1;
        let remaining = clip_frames.max(synth.as_ref().map_or(0, |synth| synth.end));
        self.voices[slot] = Some(Voice {
            clip,
            synth,
            position,
            emitter: event.emitter,
            order: self.order,
            music: settings.music,
            loop_clip: settings.loop_clip,
            gain: event.gain,
            ears: spatial_gains(self.listener, position),
            index: 0,
            remaining,
            attack: (0.002 * self.rate).round().max(1.0) as u64,
            release: (0.012 * self.rate).round().max(1.0) as u64,
            class,
            priority_score,
        });
    }

    fn step_music_filter(&mut self) {
        if (self.music_filter_step & (MUSIC_FILTER_BLOCK - 1)) == 0 {
            let hp_err = self.music_hp_target_log - self.music_hp_log;
            if hp_err != 0.0 {
                if hp_err.abs() > 1e-4 {
                    self.music_hp_log += hp_err * self.music_filter_slew;
                } else {
                    self.music_hp_log = self.music_hp_target_log;
                }
                self.music_highpass.set_highpass(
                    self.rate,
                    self.music_hp_log.exp(),
                    MUSIC_FILTER_Q,
                );
            }
            let lp_err = self.music_lp_target_log - self.music_lp_log;
            if lp_err != 0.0 {
                if lp_err.abs() > 1e-4 {
                    self.music_lp_log += lp_err * self.music_filter_slew;
                } else {
                    self.music_lp_log = self.music_lp_target_log;
                }
                self.music_lowpass
                    .set_lowpass(self.rate, self.music_lp_log.exp(), MUSIC_FILTER_Q);
            }
        }
        self.music_filter_step = self.music_filter_step.wrapping_add(1);
    }

    pub(super) fn next_frame(&mut self) -> [f32; 2] {
        self.rendered = true;
        let mut world = [0.0; 2];
        let mut music = [0.0; 2];
        for voice in self.voices.iter_mut().flatten() {
            if voice.remaining == 0 {
                continue;
            }
            let [left, right] = voice.next(self.rate);
            let out = if voice.music { &mut music } else { &mut world };
            out[0] += left;
            out[1] += right;
        }
        if self.music_filter_active {
            self.step_music_filter();
            music = self
                .music_lowpass
                .process(self.music_highpass.process(music));
        }
        let cabin = self.hull_shelf.process(self.cabin_lowpass.process(world));
        let reverb = self.exterior.process(world);
        self.cabin_mix = match self.bus {
            AcousticBus::Cabin => (self.cabin_mix + 1).min(self.fade_frames),
            AcousticBus::Exterior => self.cabin_mix.saturating_sub(1),
        };
        let (cabin_gain, exterior_gain) = match self.cabin_mix {
            0 => (0.0, 1.0),
            frames if frames == self.fade_frames => (1.0, 0.0),
            frames => (frames as f32 / self.fade_frames as f32 * PI * 0.5).sin_cos(),
        };
        let (duck_target, smoothing) = if self.duck_frames > 0 {
            self.duck_frames -= 1;
            (0.66, self.duck_attack)
        } else {
            (1.0, self.duck_release)
        };
        self.duck += (duck_target - self.duck) * smoothing;
        let gain_err = self.gains.music - self.music_gain;
        if gain_err.abs() > 1e-6 {
            self.music_gain += gain_err * self.music_gain_slew;
        } else {
            self.music_gain = self.gains.music;
        }
        std::array::from_fn(|i| {
            let sfx = cabin_gain * cabin[i] + exterior_gain * (world[i] + 0.18 * reverb[i]);
            ((sfx * self.gains.sfx + music[i] * self.music_gain * self.duck) * self.gains.master)
                .clamp(-1.0, 1.0)
        })
    }
}

fn spatial_gains(listener: AudioListener, position: Option<Vec3>) -> [f32; 2] {
    let Some(position) = position else {
        return [1.0; 2];
    };
    let offset = position - listener.position;
    let distance = offset.len();
    if !distance.is_finite() {
        return [0.0; 2];
    }
    let pan = offset
        .normalize_or_zero()
        .dot(listener.right)
        .clamp(-1.0, 1.0);
    let attenuation = 1.0 / distance.max(1.0);
    let angle = (pan + 1.0) * PI * 0.25;
    [
        angle.cos().max(0.0) * attenuation,
        angle.sin() * attenuation,
    ]
}

struct Voice {
    clip: Option<Arc<Clip>>,
    synth: Option<Synth>,
    position: Option<Vec3>,
    emitter: u32,
    order: u64,
    music: bool,
    loop_clip: bool,
    gain: f32,
    ears: [f32; 2],
    index: u64,
    remaining: u64,
    attack: u64,
    release: u64,
    class: AudioVoiceClass,
    priority_score: f32,
}

impl Voice {
    fn stop(&mut self) {
        self.remaining = self.remaining.min(self.release);
    }

    fn next(&mut self, rate: f32) -> [f32; 2] {
        let attack = (self.index.min(self.attack) as f32) / self.attack as f32;
        let release = (self.remaining.min(self.release) as f32) / self.release as f32;
        let mut signal = self.clip.as_ref().map_or([0.0; 2], |clip| {
            let channels = usize::from(clip.channels);
            let frames = clip.samples.len() / channels;
            let mut cursor = self.index as f64 * f64::from(clip.rate) / f64::from(rate);
            if self.loop_clip {
                cursor %= frames as f64;
            }
            let index = cursor as usize;
            if index >= frames {
                return [0.0; 2];
            }
            let next = if self.loop_clip {
                (index + 1) % frames
            } else {
                (index + 1).min(frames - 1)
            };
            let fraction = (cursor - index as f64) as f32;
            let sample = |channel| {
                let first: f32 = clip.samples[index * channels + channel];
                let second: f32 = clip.samples[next * channels + channel];
                first + (second - first) * fraction
            };
            [sample(0), sample(usize::from(channels > 1))]
        });
        if let Some(synth) = &mut self.synth {
            let extra = synth.next(self.index);
            signal[0] += extra;
            signal[1] += extra;
        }
        if self.position.is_some() {
            signal = [(signal[0] + signal[1]) * 0.5; 2];
        }
        self.index += 1;
        if self.remaining != u64::MAX {
            self.remaining -= 1;
        }
        let level = self.gain * attack * release;
        [
            signal[0] * self.ears[0] * level,
            signal[1] * self.ears[1] * level,
        ]
    }
}

struct Synth {
    layer: ProceduralLayer,
    rng: Pcg32,
    start: u64,
    end: u64,
    phase: f32,
    phase_step: f32,
    colored: f32,
}

impl Synth {
    fn new(layer: ProceduralLayer, event: AudioCueEvent, rate: f32) -> Self {
        let start = (layer.delay_s * rate).round() as u64;
        let len = (layer.duration_s * rate).round().max(1.0) as u64;
        let seed = layer.seed ^ event.tick.rotate_left(28) ^ u64::from(event.sequence);
        Self {
            layer,
            rng: Pcg32::new(
                seed,
                (u64::from(event.cue) << 32) | u64::from(event.emitter),
            ),
            start,
            end: start.saturating_add(len),
            phase: 0.0,
            phase_step: TAU * layer.frequency_hz.min(rate * 0.45) / rate,
            colored: 0.0,
        }
    }

    fn next(&mut self, index: u64) -> f32 {
        if !(self.start..self.end).contains(&index) {
            return 0.0;
        }
        let progress = (index - self.start) as f32 / (self.end - self.start) as f32;
        let remaining = 1.0 - progress;
        let noise = self.rng.range_f32(-1.0, 1.0);
        self.colored += (noise - self.colored) * 0.14;
        let phase = self.phase;
        let pitch = match self.layer.sound {
            ProceduralSound::Thump | ProceduralSound::ResonantPulse => 0.65 + 0.7 * remaining,
            _ => 1.0,
        };
        self.phase = (phase + self.phase_step * pitch) % TAU;
        let signal = match self.layer.sound {
            ProceduralSound::Thump => {
                (phase.sin() * 0.85 + self.colored * 0.15) * remaining.powi(5)
            }
            ProceduralSound::MetallicTransient => {
                ((phase * 2.0).sin() * 0.30
                    + (phase * 5.0).sin() * 0.25
                    + (noise - self.colored) * 0.35)
                    * remaining.powi(6)
            }
            ProceduralSound::Hiss => (noise - self.colored) * remaining.powi(2),
            ProceduralSound::HarmonicHum => {
                (phase.sin() * 0.72 + (phase * 2.0).sin() * 0.18 + (phase * 3.0).sin() * 0.1)
                    * remaining.sqrt()
            }
            ProceduralSound::ResonantPulse => {
                let x = (phase.sin() + (phase * 3.0).sin() * 0.28) * remaining.powi(4) * 2.0;
                x / (1.0 + x.abs())
            }
        };
        let envelope = (progress * 120.0).min(1.0) * (remaining * 30.0).min(1.0);
        self.layer.gain * signal * envelope
    }
}

struct Biquad {
    b: [f32; 3],
    a: [f32; 2],
    history: [[f32; 2]; 2],
}

impl Biquad {
    fn new(b: [f32; 3], a: [f32; 3]) -> Self {
        Self {
            b: b.map(|x| x / a[0]),
            a: [a[1] / a[0], a[2] / a[0]],
            history: [[0.0; 2]; 2],
        }
    }

    fn lowpass_coeffs(rate: f32, hz: f32, q: f32) -> ([f32; 3], [f32; 2]) {
        let (sin, cos) = (TAU * hz.clamp(10.0, rate * 0.45) / rate).sin_cos();
        let alpha = sin / (2.0 * q);
        let half = (1.0 - cos) * 0.5;
        let a0 = 1.0 + alpha;
        (
            [half / a0, (2.0 * half) / a0, half / a0],
            [(-2.0 * cos) / a0, (1.0 - alpha) / a0],
        )
    }

    fn highpass_coeffs(rate: f32, hz: f32, q: f32) -> ([f32; 3], [f32; 2]) {
        let (sin, cos) = (TAU * hz.clamp(10.0, rate * 0.45) / rate).sin_cos();
        let alpha = sin / (2.0 * q);
        let half = (1.0 + cos) * 0.5;
        let a0 = 1.0 + alpha;
        (
            [half / a0, (-2.0 * half) / a0, half / a0],
            [(-2.0 * cos) / a0, (1.0 - alpha) / a0],
        )
    }

    fn lowpass(rate: f32, hz: f32, q: f32) -> Self {
        let (b, a) = Self::lowpass_coeffs(rate, hz, q);
        Self {
            b,
            a,
            history: [[0.0; 2]; 2],
        }
    }

    fn highpass(rate: f32, hz: f32, q: f32) -> Self {
        let (b, a) = Self::highpass_coeffs(rate, hz, q);
        Self {
            b,
            a,
            history: [[0.0; 2]; 2],
        }
    }

    fn set_lowpass(&mut self, rate: f32, hz: f32, q: f32) {
        let (b, a) = Self::lowpass_coeffs(rate, hz, q);
        self.b = b;
        self.a = a;
    }

    fn set_highpass(&mut self, rate: f32, hz: f32, q: f32) {
        let (b, a) = Self::highpass_coeffs(rate, hz, q);
        self.b = b;
        self.a = a;
    }

    fn low_shelf(rate: f32, hz: f32, db: f32) -> Self {
        let (sin, cos) = (TAU * hz.min(rate * 0.45) / rate).sin_cos();
        let gain = 10.0_f32.powf(db / 40.0);
        let sum = gain + 1.0;
        let difference = gain - 1.0;
        let alpha = sin * (2.0 * gain).sqrt();
        Self::new(
            [
                gain * (sum - difference * cos + alpha),
                2.0 * gain * (difference - sum * cos),
                gain * (sum - difference * cos - alpha),
            ],
            [
                sum + difference * cos + alpha,
                -2.0 * (difference + sum * cos),
                sum + difference * cos - alpha,
            ],
        )
    }

    fn process(&mut self, frame: [f32; 2]) -> [f32; 2] {
        std::array::from_fn(|i| {
            let [z1, z2] = self.history[i];
            let input = frame[i];
            let out = self.b[0] * input + z1;
            self.history[i] = [
                quiet(self.b[1] * input - self.a[0] * out + z2),
                quiet(self.b[2] * input - self.a[1] * out),
            ];
            out
        })
    }
}

fn quiet(sample: f32) -> f32 {
    if sample.abs() < 1e-20 {
        0.0
    } else {
        sample
    }
}

struct Delay {
    line: Box<[[f32; 2]]>,
    cursor: usize,
}

impl Delay {
    fn new(rate: f32, seconds: f32) -> Self {
        Self {
            line: vec![[0.0; 2]; (rate * seconds).round().max(1.0) as usize].into_boxed_slice(),
            cursor: 0,
        }
    }
    fn oldest(&self) -> [f32; 2] {
        self.line[self.cursor]
    }
    fn tap(&self, frames: usize) -> [f32; 2] {
        self.line[(self.cursor + self.line.len() - frames) % self.line.len()]
    }
    fn push(&mut self, frame: [f32; 2]) {
        self.line[self.cursor] = frame.map(quiet);
        self.cursor = (self.cursor + 1) % self.line.len();
    }
}

struct Reverb {
    reflections: Delay,
    taps: [usize; 4],
    combs: [(Delay, f32); 4],
    diffusers: [Delay; 2],
    damping: Biquad,
}

impl Reverb {
    fn new(rate: f32) -> Self {
        let times = [0.021, 0.043, 0.071, 0.109];
        Self {
            reflections: Delay::new(rate, times[3]),
            taps: times.map(|time| (time * rate).round().max(1.0) as usize),
            combs: [0.030, 0.037, 0.041, 0.053].map(|time| {
                (
                    Delay::new(rate, time),
                    10.0_f32.powf(-3.0 * time / REVERB_RT60),
                )
            }),
            diffusers: [0.005, 0.007].map(|time| Delay::new(rate, time)),
            damping: Biquad::lowpass(rate, 2400.0, 0.707),
        }
    }

    fn process(&mut self, input: [f32; 2]) -> [f32; 2] {
        let mut early = [0.0; 2];
        for (index, (tap, gain)) in self
            .taps
            .into_iter()
            .zip([0.53, 0.32, 0.24, 0.18])
            .enumerate()
        {
            let frame = self.reflections.tap(tap);
            early[0] += frame[index % 2] * gain;
            early[1] += frame[1 - index % 2] * gain;
        }
        self.reflections.push(input);
        let mut late = [0.0; 2];
        for (delay, feedback) in &mut self.combs {
            let old = delay.oldest();
            delay.push(std::array::from_fn(|i| input[i] + *feedback * old[i]));
            for (sum, sample) in late.iter_mut().zip(old) {
                *sum += 0.22 * sample;
            }
        }
        for delay in &mut self.diffusers {
            let old = delay.oldest();
            let feed = std::array::from_fn(|i| late[i] + 0.5 * old[i]);
            delay.push(feed);
            late = std::array::from_fn(|i| old[i] - 0.5 * feed[i]);
        }
        self.damping
            .process([early[0] + late[0], early[1] + late[1]])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::MIX_SAMPLE_RATE;

    fn test_clip() -> Arc<Clip> {
        Clip::new(vec![0.1; 4_800], 1, MIX_SAMPLE_RATE).unwrap()
    }

    fn remote_event(cue: u16, emitter: u32, dist: f32, gain: f32) -> AudioCueEvent {
        AudioCueEvent {
            cue: u32::from(cue),
            emitter,
            position: Some(Vec3::new(dist, 0.0, 0.0)),
            gain,
            ..Default::default()
        }
    }

    #[test]
    fn mixer_caps_remote_voices_at_24_and_protects_exempt_voices() {
        let mut mixer = Mixer::new(MIX_SAMPLE_RATE);
        let clip = test_clip();
        mixer.clips.insert(10, clip.clone());
        mixer.clips.insert(20, clip.clone());
        mixer.clips.insert(21, clip.clone());
        mixer.clips.insert(22, clip);
        mixer.voice_classes.insert(20, AudioVoiceClass::LocalAlarm);
        mixer.voice_classes.insert(21, AudioVoiceClass::CockpitCue);
        mixer.settings.insert(
            22,
            CueSettings {
                music: true,
                loop_clip: true,
                ..Default::default()
            },
        );

        for i in 0..40u32 {
            let dist = ((40 - i) as f32) * 3.0;
            mixer.start(remote_event(10, 100 + i, dist, 0.8), None);
        }
        assert_eq!(mixer.active_counts(), (REMOTE_VOICE_BUDGET, 0));

        let active_emitters: Vec<u32> = mixer
            .voices
            .iter()
            .flatten()
            .filter(|v| v.remaining > 0)
            .map(|v| v.emitter)
            .collect();
        for expected in 116..140u32 {
            assert!(
                active_emitters.contains(&expected),
                "expected closer emitter {expected} to be retained"
            );
        }

        for i in 0..4u32 {
            mixer.start(
                AudioCueEvent {
                    cue: 20,
                    emitter: 200 + i,
                    position: Some(Vec3::new(50.0, 0.0, 0.0)),
                    gain: 0.4,
                    ..Default::default()
                },
                None,
            );
        }
        for i in 0..3u32 {
            mixer.start(
                AudioCueEvent {
                    cue: 21,
                    emitter: 300 + i,
                    position: Some(Vec3::new(50.0, 0.0, 0.0)),
                    gain: 0.4,
                    ..Default::default()
                },
                None,
            );
        }
        mixer.start(
            AudioCueEvent {
                cue: 22,
                emitter: 400,
                position: None,
                gain: 0.25,
                ..Default::default()
            },
            None,
        );
        assert_eq!(mixer.active_counts(), (REMOTE_VOICE_BUDGET, 8));

        for i in 0..20u32 {
            mixer.start(remote_event(10, 500 + i, 0.5, 2.0), None);
        }
        assert_eq!(mixer.active_counts(), (REMOTE_VOICE_BUDGET, 8));

        let alarm_count = mixer
            .voices
            .iter()
            .flatten()
            .filter(|v| v.remaining > 0 && v.class == AudioVoiceClass::LocalAlarm)
            .count();
        let cockpit_count = mixer
            .voices
            .iter()
            .flatten()
            .filter(|v| v.remaining > 0 && v.class == AudioVoiceClass::CockpitCue)
            .count();
        let music_count = mixer
            .voices
            .iter()
            .flatten()
            .filter(|v| v.remaining > 0 && v.class == AudioVoiceClass::Music)
            .count();
        assert_eq!((alarm_count, cockpit_count, music_count), (4, 3, 1));

        mixer.start(
            AudioCueEvent {
                cue: 20,
                emitter: 299,
                position: None,
                gain: 0.5,
                ..Default::default()
            },
            None,
        );
        assert_eq!(mixer.active_counts(), (REMOTE_VOICE_BUDGET - 1, 9));
    }

    #[test]
    fn mixer_never_evicts_local_alarm_for_music_or_remote() {
        let mut mixer = Mixer::new(MIX_SAMPLE_RATE);
        let clip = test_clip();
        mixer.clips.insert(10, clip.clone());
        mixer.clips.insert(20, clip.clone());
        mixer.clips.insert(22, clip);
        mixer.voice_classes.insert(10, AudioVoiceClass::Remote);
        mixer.voice_classes.insert(20, AudioVoiceClass::LocalAlarm);
        mixer.settings.insert(
            22,
            CueSettings {
                music: true,
                ..Default::default()
            },
        );

        for i in 0..SPATIAL_VOICE_CAP as u32 {
            mixer.start(
                AudioCueEvent {
                    cue: 20,
                    emitter: i,
                    gain: 0.5,
                    ..Default::default()
                },
                None,
            );
        }
        assert_eq!(mixer.active_counts(), (0, SPATIAL_VOICE_CAP));

        mixer.start(remote_event(10, 900, 0.1, 4.0), None);
        mixer.start(
            AudioCueEvent {
                cue: 22,
                emitter: 901,
                gain: 1.0,
                ..Default::default()
            },
            None,
        );
        assert_eq!(mixer.active_counts(), (0, SPATIAL_VOICE_CAP));
        assert!(mixer
            .voices
            .iter()
            .flatten()
            .all(|v| v.class == AudioVoiceClass::LocalAlarm));
    }
}
