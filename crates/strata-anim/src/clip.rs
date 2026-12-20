//! Keyframe clips and tick-exact animation events.

use alloc::string::String;
use alloc::vec::Vec;
use strata_core::math::{clamp_f32, floor_f32, lerp_f32};
use strata_core::{Quat, Vec3};

pub use crate::clip_bank::{decode_bank, encode_bank, ClipBankError, ClipBankV1};
use crate::skeleton::JointId;
use crate::xform::{quat_slerp, JointTransform};

/// Upper bound on loop cycles scanned by one event query (guards huge `dt`).
pub const MAX_EVENT_CYCLES_PER_QUERY: i64 = 1024;

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Key<T> {
    pub time: f32,
    pub value: T,
}

pub type KeyVec3 = Key<Vec3>;
pub type KeyQuat = Key<Quat>;

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SplineTangents<T> {
    pub incoming: T,
    pub outgoing: T,
}

/// Cubic channels supply one tangent pair per key, in key order.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ChannelInterpolation<T> {
    Step,
    #[default]
    Linear,
    CubicSpline(Vec<SplineTangents<T>>),
}

/// Keyframe channels for one joint. Empty channels keep the rest value.
/// Keys must be sorted by ascending time.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AnimTrack {
    pub joint: JointId,
    pub translation: Vec<KeyVec3>,
    pub rotation: Vec<KeyQuat>,
    pub scale: Vec<KeyVec3>,
    pub translation_interpolation: ChannelInterpolation<Vec3>,
    pub rotation_interpolation: ChannelInterpolation<Quat>,
    pub scale_interpolation: ChannelInterpolation<Vec3>,
}

impl AnimTrack {
    pub fn new(joint: JointId) -> Self {
        Self {
            joint,
            ..Self::default()
        }
    }

    pub fn with_translation(mut self, time: f32, value: Vec3) -> Self {
        self.translation.push(KeyVec3 { time, value });
        self
    }

    pub fn with_rotation(mut self, time: f32, value: Quat) -> Self {
        self.rotation.push(KeyQuat { time, value });
        self
    }

    pub fn with_scale(mut self, time: f32, value: Vec3) -> Self {
        self.scale.push(KeyVec3 { time, value });
        self
    }

    /// Overwrites the animated channels of `out` at `t` seconds.
    pub fn sample_into(&self, t: f32, out: &mut JointTransform) {
        if let Some(v) = sample_vec3(&self.translation, &self.translation_interpolation, t) {
            out.translation = v;
        }
        if let Some(q) = sample_quat(&self.rotation, &self.rotation_interpolation, t) {
            out.rotation = q;
        }
        if let Some(v) = sample_vec3(&self.scale, &self.scale_interpolation, t) {
            out.scale = v;
        }
    }
}

/// Returns `(lo, hi, alpha)` for the segment bracketing `t`.
pub(crate) fn segment(times: impl Fn(usize) -> f32, len: usize, t: f32) -> (usize, usize, f32) {
    bracket(times, len, t, false)
}

pub(crate) fn bracket(
    times: impl Fn(usize) -> f32,
    len: usize,
    t: f32,
    right_at_start: bool,
) -> (usize, usize, f32) {
    if len == 1 || t < times(0) || (!right_at_start && t == times(0)) {
        return (0, 0, 0.0);
    }
    if t >= times(len - 1) {
        return (len - 1, len - 1, 0.0);
    }
    let (mut lo, mut hi) = (0usize, len - 1);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if times(mid) <= t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let span = times(hi) - times(lo);
    let alpha = if span > 0.0 {
        clamp_f32((t - times(lo)) / span, 0.0, 1.0)
    } else {
        0.0
    };
    (lo, hi, alpha)
}

fn sample_vec3(keys: &[KeyVec3], interp: &ChannelInterpolation<Vec3>, t: f32) -> Option<Vec3> {
    if keys.is_empty() {
        return None;
    }
    let (a, b, alpha) = segment(|i| keys[i].time, keys.len(), t);
    match interp {
        ChannelInterpolation::Step => Some(keys[a].value),
        ChannelInterpolation::Linear => Some(keys[a].value.lerp(keys[b].value, alpha)),
        ChannelInterpolation::CubicSpline(tangents) => {
            if a == b {
                return Some(keys[a].value);
            }
            let span = keys[b].time - keys[a].time;
            let p = keys[a].value;
            let q = keys[b].value;
            let m = tangents.get(a)?.outgoing.scale(span);
            let n = tangents.get(b)?.incoming.scale(span);
            Some(Vec3::new(
                hermite(p.x, m.x, q.x, n.x).eval(alpha),
                hermite(p.y, m.y, q.y, n.y).eval(alpha),
                hermite(p.z, m.z, q.z, n.z).eval(alpha),
            ))
        }
    }
}

fn sample_quat(keys: &[KeyQuat], interp: &ChannelInterpolation<Quat>, t: f32) -> Option<Quat> {
    if keys.is_empty() {
        return None;
    }
    let (a, b, alpha) = segment(|i| keys[i].time, keys.len(), t);
    if a == b || matches!(interp, ChannelInterpolation::Step) {
        return Some(keys[a].value.normalize());
    }
    match interp {
        ChannelInterpolation::CubicSpline(tangents) => {
            let span = keys[b].time - keys[a].time;
            let p = keys[a].value;
            let q = keys[b].value;
            let m = tangents.get(a)?.outgoing;
            let n = tangents.get(b)?.incoming;
            Some(
                Quat::new(
                    hermite(p.x, m.x * span, q.x, n.x * span).eval(alpha),
                    hermite(p.y, m.y * span, q.y, n.y * span).eval(alpha),
                    hermite(p.z, m.z * span, q.z, n.z * span).eval(alpha),
                    hermite(p.w, m.w * span, q.w, n.w * span).eval(alpha),
                )
                .normalize(),
            )
        }
        _ => Some(quat_slerp(keys[a].value, keys[b].value, alpha)),
    }
}

pub(crate) struct Hermite {
    pub(crate) cubic: f32,
    pub(crate) quadratic: f32,
    pub(crate) linear: f32,
    initial: f32,
}

impl Hermite {
    pub(crate) fn eval(&self, t: f32) -> f32 {
        ((self.cubic * t + self.quadratic) * t + self.linear) * t + self.initial
    }
}

pub(crate) fn hermite(p: f32, m: f32, q: f32, n: f32) -> Hermite {
    let delta = q - p;
    Hermite {
        cubic: -2.0 * delta + m + n,
        quadratic: 3.0 * delta - 2.0 * m - n,
        linear: m,
        initial: p,
    }
}

/// A named marker fired when playback crosses `normalized_time` (`0..=1`).
#[derive(Clone, Debug, PartialEq)]
pub struct AnimClipEvent {
    pub normalized_time: f32,
    pub event_name: String,
    pub payload_i32: i32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AnimClip {
    pub name: String,
    pub duration_sec: f32,
    pub looping: bool,
    pub tracks: Vec<AnimTrack>,
    pub(crate) events: Vec<AnimClipEvent>,
}

impl AnimClip {
    pub fn new(name: impl Into<String>, duration_sec: f32, looping: bool) -> Self {
        let d = if duration_sec.is_finite() && duration_sec > 1e-6 {
            duration_sec
        } else {
            1e-6
        };
        Self {
            name: name.into(),
            duration_sec: d,
            looping,
            tracks: Vec::new(),
            events: Vec::new(),
        }
    }

    pub fn with_track(mut self, track: AnimTrack) -> Self {
        self.tracks.push(track);
        self
    }

    /// Adds an event; events stay sorted by normalized time (stable for ties).
    pub fn with_event(
        mut self,
        normalized_time: f32,
        name: impl Into<String>,
        payload: i32,
    ) -> Self {
        let nt = clamp_f32(normalized_time, 0.0, 1.0);
        let nt = if self.looping && nt >= 1.0 { 0.0 } else { nt };
        let at = self.events.partition_point(|e| e.normalized_time <= nt);
        self.events.insert(
            at,
            AnimClipEvent {
                normalized_time: nt,
                event_name: name.into(),
                payload_i32: payload,
            },
        );
        self
    }

    pub fn events(&self) -> &[AnimClipEvent] {
        &self.events
    }

    /// Maps playback time to clip-local seconds (wrapped if looping, clamped otherwise).
    pub fn local_time(&self, time_sec: f32) -> f32 {
        let d = self.duration_sec;
        if !time_sec.is_finite() {
            return 0.0;
        }
        if self.looping {
            let cycles = floor_f32(time_sec / d);
            clamp_f32(time_sec - cycles * d, 0.0, d)
        } else {
            clamp_f32(time_sec, 0.0, d)
        }
    }

    /// Samples the clip at `time_sec`, starting from `rest` for unanimated joints.
    pub fn sample(&self, time_sec: f32, rest: &[JointTransform], out: &mut [JointTransform]) {
        let n = rest.len().min(out.len());
        out[..n].copy_from_slice(&rest[..n]);
        let t = self.local_time(time_sec);
        for track in &self.tracks {
            if let Some(slot) = out.get_mut(track.joint.index()) {
                track.sample_into(t, slot);
            }
        }
    }

    /// Events crossed by playback in the window `[prev_time, curr_time)` (seconds).
    ///
    /// Looping clips accept unwrapped times spanning several cycles, or a
    /// wrapped `curr_time < prev_time` (treated as one wrap). Every crossing is
    /// reported once, in playback order. Non-looping clips clamp to
    /// `[0, duration]` and fire end-of-clip (`1.0`) events when the end is reached.
    pub fn collect_events_in_window(&self, prev_time: f32, curr_time: f32) -> Vec<AnimClipEvent> {
        let mut out = Vec::new();
        self.collect_events_into(prev_time, curr_time, &mut out);
        out
    }

    pub fn collect_events_into(
        &self,
        prev_time: f32,
        curr_time: f32,
        out: &mut Vec<AnimClipEvent>,
    ) {
        let d = self.duration_sec;
        self.collect_events_normalized_into(prev_time / d, curr_time / d, out);
    }

    /// Same as [`AnimClip::collect_events_in_window`] with times already
    /// normalized by `duration_sec` (one unit per cycle).
    pub fn collect_events_normalized_into(
        &self,
        prev: f32,
        curr: f32,
        out: &mut Vec<AnimClipEvent>,
    ) {
        if self.events.is_empty() || !prev.is_finite() || !curr.is_finite() {
            return;
        }
        if self.looping {
            let p = prev;
            let mut c = curr;
            if c < p {
                c += floor_f32(p - c) + 1.0;
            }
            if c <= p {
                return;
            }
            let k0 = floor_f32(p) as i64;
            let k1 = (floor_f32(c) as i64).min(k0 + MAX_EVENT_CYCLES_PER_QUERY);
            for k in k0..=k1 {
                for e in &self.events {
                    let n = k as f32 + e.normalized_time;
                    if n >= p && n < c {
                        out.push(e.clone());
                    }
                }
            }
        } else {
            let p = clamp_f32(prev, 0.0, 1.0);
            let c = clamp_f32(curr, 0.0, 1.0);
            if c <= p {
                return;
            }
            for e in &self.events {
                let n = e.normalized_time;
                if n >= p && (n < c || (c >= 1.0 && n >= 1.0)) {
                    out.push(e.clone());
                }
            }
        }
    }
}

/// Blends two poses joint-by-joint into `out`.
pub fn blend_poses(a: &[JointTransform], b: &[JointTransform], t: f32, out: &mut [JointTransform]) {
    for ((o, x), y) in out.iter_mut().zip(a.iter()).zip(b.iter()) {
        *o = x.lerp(y, t);
    }
}

/// Linear blend weight helper shared by blend spaces.
#[inline]
pub fn blend_alpha(lo: f32, hi: f32, v: f32) -> f32 {
    if hi - lo <= 0.0 {
        return 0.0;
    }
    clamp_f32((v - lo) / (hi - lo), 0.0, 1.0)
}

#[inline]
pub(crate) fn lerp_duration(a: f32, b: f32, t: f32) -> f32 {
    lerp_f32(a, b, t)
}
