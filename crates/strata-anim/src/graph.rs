//! Animation graph: per-layer state machines, 1D blend spaces, bone masks,
//! inertialized transitions and rollback hashing.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use strata_core::math::{atan2_f32, floor_f32, lerp_f32, max_f32, min_f32, smootherstep_f32};
use strata_core::{canon_f32, DetHasher, Quat, Vec3};

use crate::clip::{blend_alpha, lerp_duration, AnimClip, AnimClipEvent};
use crate::morph::{MorphRig, MorphSample, MorphWeights};
use crate::skeleton::{JointId, LocalPose, ModelPose, Skeleton, SkinningPalette};
use crate::twist::{apply_twist_links, TwistLink};
use crate::xform::{
    hash_str, hash_vec3, quat_from_scaled_axis, quat_neg, quat_slerp, quat_to_scaled_axis,
    JointTransform,
};

/// Values that drive transitions and blend spaces.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum AnimParamValue {
    Float(f32),
    Int(i32),
    Bool(bool),
    /// One-shot flag consumed by the first transition that uses it.
    Trigger(bool),
}

impl AnimParamValue {
    fn hash_into(&self, h: &mut DetHasher) {
        match *self {
            Self::Float(v) => {
                h.write_u32(0);
                h.write_f32(v);
            }
            Self::Int(v) => {
                h.write_u32(1);
                h.write_u32(v as u32);
            }
            Self::Bool(v) => {
                h.write_u32(2);
                h.write_u32(v as u32);
            }
            Self::Trigger(v) => {
                h.write_u32(3);
                h.write_u32(v as u32);
            }
        }
    }

    pub fn as_f32(&self) -> f32 {
        match *self {
            Self::Float(v) => v,
            Self::Int(v) => v as f32,
            Self::Bool(v) | Self::Trigger(v) => {
                if v {
                    1.0
                } else {
                    0.0
                }
            }
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct BlendSample1D {
    pub threshold: f32,
    pub clip: usize,
}

/// Clips placed along one parameter axis; adjacent pairs blend linearly and
/// play phase-synchronized (shared normalized time).
#[derive(Clone, Debug, PartialEq)]
pub struct BlendSpace1D {
    pub param: String,
    samples: Vec<BlendSample1D>,
}

impl BlendSpace1D {
    pub fn new(param: impl Into<String>, mut samples: Vec<BlendSample1D>) -> Self {
        for i in 1..samples.len() {
            let mut j = i;
            while j > 0 && samples[j - 1].threshold > samples[j].threshold {
                samples.swap(j - 1, j);
                j -= 1;
            }
        }
        Self {
            param: param.into(),
            samples,
        }
    }

    pub fn samples(&self) -> &[BlendSample1D] {
        &self.samples
    }

    /// `(lower sample, upper sample, alpha)` for parameter value `v`.
    pub fn weights(&self, v: f32) -> (usize, usize, f32) {
        let s = &self.samples;
        if s.len() <= 1 || !v.is_finite() || v <= s[0].threshold {
            return (0, 0, 0.0);
        }
        let last = s.len() - 1;
        if v >= s[last].threshold {
            return (last, last, 0.0);
        }
        let hi = s.partition_point(|x| x.threshold <= v).min(last);
        let lo = hi - 1;
        (lo, hi, blend_alpha(s[lo].threshold, s[hi].threshold, v))
    }
}

/// Per-joint layer weights in `[0, 1]`.
#[derive(Clone, Debug, PartialEq)]
pub struct BoneMask {
    pub weights: Vec<f32>,
}

impl BoneMask {
    pub fn uniform(joint_count: usize, weight: f32) -> Self {
        Self {
            weights: alloc::vec![clamp01(weight); joint_count],
        }
    }

    /// `weight` for `root` and all its descendants, `0` elsewhere.
    pub fn from_subtree(skeleton: &Skeleton, root: JointId, weight: f32) -> Self {
        let w = clamp01(weight);
        let mut weights = alloc::vec![0.0f32; skeleton.joint_count()];
        let mut inside = alloc::vec![false; skeleton.joint_count()];
        for (i, j) in skeleton.joints().iter().enumerate() {
            let parent_inside = j.parent.is_some_and(|p| inside[p.index()]);
            if i == root.index() || parent_inside {
                inside[i] = true;
                weights[i] = w;
            }
        }
        Self { weights }
    }

    pub fn with_joint_weight(mut self, joint: JointId, weight: f32) -> Self {
        if let Some(w) = self.weights.get_mut(joint.index()) {
            *w = clamp01(weight);
        }
        self
    }

    #[inline]
    pub fn weight(&self, joint: usize) -> f32 {
        self.weights.get(joint).copied().unwrap_or(0.0)
    }
}

#[inline]
fn clamp01(v: f32) -> f32 {
    if v.is_finite() {
        min_f32(max_f32(v, 0.0), 1.0)
    } else {
        0.0
    }
}

/// Quintic decay of one scalar offset (Bollo, "Inertialization", GDC 2018).
///
/// `x(0) = x0`, `x'(0) = v0`, and `x`, `x'`, `x''` all reach zero at `t1`,
/// so the blended result is C2-continuous at both ends.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct InertialCurve {
    pub x0: f32,
    pub v0: f32,
    pub a0: f32,
    pub t1: f32,
    k5: f32,
    k4: f32,
    k3: f32,
}

impl InertialCurve {
    pub fn new(x0: f32, v0: f32, duration: f32) -> Self {
        if !(x0.is_finite() && duration.is_finite()) || x0 <= 0.0 || duration <= 1e-6 {
            return Self::default();
        }
        let v0 = if v0.is_finite() {
            min_f32(v0, 0.0)
        } else {
            0.0
        };
        let mut t1 = duration;
        if v0 < 0.0 {
            t1 = min_f32(t1, -5.0 * x0 / v0);
        }
        if t1 <= 1e-6 {
            return Self::default();
        }
        let a0 = max_f32(0.0, (-8.0 * v0 * t1 - 20.0 * x0) / (t1 * t1));
        Self::from_boundary(x0, v0, a0, t1)
    }

    fn from_boundary(x0: f32, v0: f32, a0: f32, t1: f32) -> Self {
        let t2 = t1 * t1;
        let t3 = t2 * t1;
        let t4 = t3 * t1;
        let t5 = t4 * t1;
        Self {
            x0,
            v0,
            a0,
            t1,
            k5: -(a0 * t2 + 6.0 * v0 * t1 + 12.0 * x0) / (2.0 * t5),
            k4: (3.0 * a0 * t2 + 16.0 * v0 * t1 + 30.0 * x0) / (2.0 * t4),
            k3: -(3.0 * a0 * t2 + 12.0 * v0 * t1 + 20.0 * x0) / (2.0 * t3),
        }
    }

    pub fn eval(&self, t: f32) -> f32 {
        if self.t1 <= 0.0 || t >= self.t1 {
            return 0.0;
        }
        if t <= 0.0 {
            return self.x0;
        }
        ((((self.k5 * t + self.k4) * t + self.k3) * t + 0.5 * self.a0) * t + self.v0) * t + self.x0
    }

    fn sample(&self, t: f32) -> MorphSample {
        if self.t1 <= 0.0 || t >= self.t1 {
            return MorphSample::default();
        }
        MorphSample {
            value: self.eval(t),
            velocity: (((5.0 * self.k5 * t + 4.0 * self.k4) * t + 3.0 * self.k3) * t + self.a0) * t
                + self.v0,
            acceleration: ((20.0 * self.k5 * t + 12.0 * self.k4) * t + 6.0 * self.k3) * t + self.a0,
        }
    }

    fn hash_into(&self, h: &mut DetHasher) {
        for v in [
            self.x0, self.v0, self.a0, self.t1, self.k5, self.k4, self.k3,
        ] {
            h.write_u32(canon_f32(v));
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq)]
struct JointOffset {
    pos_dir: Vec3,
    pos: InertialCurve,
    rot_axis: Vec3,
    rot: InertialCurve,
    scale_delta: Vec3,
}

/// Transition smoother that only needs the *target* pose each frame.
///
/// At the switch it records the discontinuity between the outgoing pose and
/// the incoming target (translation offset and rotation angle-axis, plus their
/// velocities from the previous frame) and decays it to zero over
/// `blend_duration_sec`. Frame 0 of the transition reproduces the outgoing pose
/// exactly; after `blend_duration_sec` the output equals the target.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inertializer {
    pub blend_duration_sec: f32,
    elapsed: f32,
    active: bool,
    joints: Vec<JointOffset>,
}

impl Inertializer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn elapsed(&self) -> f32 {
        self.elapsed
    }

    pub fn reset(&mut self) {
        self.active = false;
        self.elapsed = 0.0;
        self.joints.clear();
    }

    /// Captures `source - target` offsets. `source_prev` is the outgoing pose one
    /// frame earlier together with that frame's `dt` (enables velocity matching).
    pub fn start(
        &mut self,
        source: &[JointTransform],
        source_prev: Option<(&[JointTransform], f32)>,
        target: &[JointTransform],
        blend_duration_sec: f32,
    ) {
        self.reset();
        if !(blend_duration_sec.is_finite() && blend_duration_sec > 0.0) {
            return;
        }
        self.blend_duration_sec = blend_duration_sec;
        self.active = true;
        let prev = source_prev.filter(|(p, dt)| *dt > 1e-6 && p.len() >= target.len());
        for (i, (src, tgt)) in source.iter().zip(target.iter()).enumerate() {
            let prev_j = prev.map(|(p, dt)| (&p[i], dt));
            self.joints
                .push(Self::joint_offset(src, prev_j, tgt, blend_duration_sec));
        }
    }

    fn joint_offset(
        src: &JointTransform,
        prev: Option<(&JointTransform, f32)>,
        tgt: &JointTransform,
        duration: f32,
    ) -> JointOffset {
        let off = src.translation - tgt.translation;
        let x0 = off.len();
        let (pos_dir, pos) = if x0 > 1e-6 {
            let dir = off.scale(1.0 / x0);
            let v0 = prev.map_or(0.0, |(p, dt)| {
                let x_prev = (p.translation - tgt.translation).dot(dir);
                (x0 - x_prev) / dt
            });
            (dir, InertialCurve::new(x0, v0, duration))
        } else {
            (Vec3::ZERO, InertialCurve::default())
        };

        let tgt_inv = tgt.rotation.normalize().conjugate();
        let q_off = positive_w((src.rotation.normalize() * tgt_inv).normalize());
        let scaled = quat_to_scaled_axis(q_off);
        let angle = scaled.len();
        let (rot_axis, rot) = if angle > 1e-6 {
            let axis = scaled.scale(1.0 / angle);
            let v0 = prev.map_or(0.0, |(p, dt)| {
                let qp = positive_w((p.rotation.normalize() * tgt_inv).normalize());
                let along = Vec3::new(qp.x, qp.y, qp.z).dot(axis);
                let x_prev = 2.0 * atan2_f32(along, qp.w);
                (angle - x_prev) / dt
            });
            (axis, InertialCurve::new(angle, v0, duration))
        } else {
            (Vec3::ZERO, InertialCurve::default())
        };

        JointOffset {
            pos_dir,
            pos,
            rot_axis,
            rot,
            scale_delta: src.scale - tgt.scale,
        }
    }

    pub fn advance(&mut self, dt: f32) {
        if !self.active {
            return;
        }
        self.elapsed += dt;
        if self.elapsed >= self.blend_duration_sec {
            self.reset();
        }
    }

    /// Adds the decayed offsets onto the freshly evaluated target pose.
    pub fn apply(&self, pose: &mut [JointTransform]) {
        if !self.active {
            return;
        }
        let t = self.elapsed;
        let scale_w = 1.0 - smootherstep_f32(t / self.blend_duration_sec);
        for (p, o) in pose.iter_mut().zip(self.joints.iter()) {
            let x = o.pos.eval(t);
            if x != 0.0 {
                p.translation = p.translation + o.pos_dir.scale(x);
            }
            let a = o.rot.eval(t);
            if a != 0.0 {
                p.rotation = (quat_from_scaled_axis(o.rot_axis.scale(a)) * p.rotation).normalize();
            }
            p.scale = p.scale + o.scale_delta.scale(scale_w);
        }
    }

    pub fn hash_into(&self, h: &mut DetHasher) {
        h.write_u32(self.active as u32);
        h.write_f32(self.elapsed);
        h.write_f32(self.blend_duration_sec);
        h.write_u64(self.joints.len() as u64);
        for j in &self.joints {
            hash_vec3(h, j.pos_dir);
            j.pos.hash_into(h);
            hash_vec3(h, j.rot_axis);
            j.rot.hash_into(h);
            hash_vec3(h, j.scale_delta);
        }
    }
}

#[inline]
fn positive_w(q: Quat) -> Quat {
    if q.w < 0.0 {
        quat_neg(q)
    } else {
        q
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum StateMotion {
    Clip { clip: usize, speed: f32 },
    BlendSpace1D(BlendSpace1D),
}

#[derive(Clone, Debug, PartialEq)]
pub enum TransitionCondition {
    FloatGreater {
        param: String,
        value: f32,
    },
    FloatLess {
        param: String,
        value: f32,
    },
    IntEquals {
        param: String,
        value: i32,
    },
    BoolIs {
        param: String,
        value: bool,
    },
    Trigger(String),
    /// Normalized playback time reached (crossed, for looping motions).
    ExitTime(f32),
}

#[derive(Clone, Debug, PartialEq)]
pub struct AnimTransition {
    pub target: usize,
    /// All conditions must hold; empty means "always".
    pub conditions: Vec<TransitionCondition>,
    pub blend_duration_sec: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AnimState {
    pub name: String,
    pub motion: StateMotion,
    pub transitions: Vec<AnimTransition>,
}

impl AnimState {
    pub fn clip(name: impl Into<String>, clip: usize) -> Self {
        Self {
            name: name.into(),
            motion: StateMotion::Clip { clip, speed: 1.0 },
            transitions: Vec::new(),
        }
    }

    pub fn blend_1d(name: impl Into<String>, space: BlendSpace1D) -> Self {
        Self {
            name: name.into(),
            motion: StateMotion::BlendSpace1D(space),
            transitions: Vec::new(),
        }
    }

    pub fn with_transition(
        mut self,
        target: usize,
        conditions: Vec<TransitionCondition>,
        blend_duration_sec: f32,
    ) -> Self {
        self.transitions.push(AnimTransition {
            target,
            conditions,
            blend_duration_sec,
        });
        self
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum LayerBlendMode {
    /// Lerp from the layers below toward this layer by `weight * mask`.
    #[default]
    Override,
    /// Add this layer's difference from the rest pose, scaled by `weight * mask`.
    Additive,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AnimLayer {
    pub name: String,
    pub states: Vec<AnimState>,
    pub entry_state: usize,
    pub mask: Option<BoneMask>,
    pub blend_mode: LayerBlendMode,
    pub weight: f32,
}

impl AnimLayer {
    pub fn new(name: impl Into<String>, states: Vec<AnimState>) -> Self {
        Self {
            name: name.into(),
            states,
            entry_state: 0,
            mask: None,
            blend_mode: LayerBlendMode::Override,
            weight: 1.0,
        }
    }

    pub fn with_mask(mut self, mask: BoneMask) -> Self {
        self.mask = Some(mask);
        self
    }

    pub fn with_blend_mode(mut self, mode: LayerBlendMode, weight: f32) -> Self {
        self.blend_mode = mode;
        self.weight = weight;
        self
    }
}

/// Immutable, shareable graph definition. Layer 0 is the base layer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AnimGraph {
    pub clips: Vec<AnimClip>,
    pub layers: Vec<AnimLayer>,
    /// Links are applied in this order after blending local poses.
    pub twist_links: Vec<TwistLink>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AnimGraphError {
    NoLayers,
    NoStates { layer: usize },
    EntryStateOutOfRange { layer: usize },
    ClipOutOfRange { layer: usize, state: usize },
    EmptyBlendSpace { layer: usize, state: usize },
    TransitionTargetOutOfRange { layer: usize, state: usize },
    MaskSizeMismatch { layer: usize },
}

impl AnimGraph {
    pub fn new(clips: Vec<AnimClip>) -> Self {
        Self {
            clips,
            layers: Vec::new(),
            twist_links: Vec::new(),
        }
    }

    pub fn with_layer(mut self, layer: AnimLayer) -> Self {
        self.layers.push(layer);
        self
    }

    pub fn with_twist_links(mut self, links: Vec<TwistLink>) -> Self {
        self.twist_links = links;
        self
    }

    pub fn validate(&self, skeleton: &Skeleton) -> Result<(), AnimGraphError> {
        if self.layers.is_empty() {
            return Err(AnimGraphError::NoLayers);
        }
        for (li, layer) in self.layers.iter().enumerate() {
            if layer.states.is_empty() {
                return Err(AnimGraphError::NoStates { layer: li });
            }
            if layer.entry_state >= layer.states.len() {
                return Err(AnimGraphError::EntryStateOutOfRange { layer: li });
            }
            if let Some(mask) = &layer.mask {
                if mask.weights.len() != skeleton.joint_count() {
                    return Err(AnimGraphError::MaskSizeMismatch { layer: li });
                }
            }
            for (si, state) in layer.states.iter().enumerate() {
                match &state.motion {
                    StateMotion::Clip { clip, .. } => {
                        if *clip >= self.clips.len() {
                            return Err(AnimGraphError::ClipOutOfRange {
                                layer: li,
                                state: si,
                            });
                        }
                    }
                    StateMotion::BlendSpace1D(bs) => {
                        if bs.samples.is_empty() {
                            return Err(AnimGraphError::EmptyBlendSpace {
                                layer: li,
                                state: si,
                            });
                        }
                        if bs.samples.iter().any(|s| s.clip >= self.clips.len()) {
                            return Err(AnimGraphError::ClipOutOfRange {
                                layer: li,
                                state: si,
                            });
                        }
                    }
                }
                if state
                    .transitions
                    .iter()
                    .any(|t| t.target >= layer.states.len())
                {
                    return Err(AnimGraphError::TransitionTargetOutOfRange {
                        layer: li,
                        state: si,
                    });
                }
            }
        }
        Ok(())
    }

    /// Phase rate (cycles/sec), looping flag and the clip whose events fire.
    fn motion_timing(
        &self,
        motion: &StateMotion,
        params: &BTreeMap<String, AnimParamValue>,
    ) -> (f32, bool, usize) {
        match motion {
            StateMotion::Clip { clip, speed } => {
                let c = &self.clips[*clip];
                let speed = if speed.is_finite() {
                    max_f32(*speed, 0.0)
                } else {
                    0.0
                };
                (speed / c.duration_sec, c.looping, *clip)
            }
            StateMotion::BlendSpace1D(bs) => {
                let v = param_f32(params, &bs.param);
                let (lo, hi, a) = bs.weights(v);
                let ca = &self.clips[bs.samples[lo].clip];
                let cb = &self.clips[bs.samples[hi].clip];
                let d = lerp_duration(ca.duration_sec, cb.duration_sec, a);
                let dominant = if a < 0.5 { lo } else { hi };
                let dc = bs.samples[dominant].clip;
                (1.0 / max_f32(d, 1e-6), self.clips[dc].looping, dc)
            }
        }
    }

    fn sample_motion(
        &self,
        motion: &StateMotion,
        phase: f32,
        params: &BTreeMap<String, AnimParamValue>,
        rest: &[JointTransform],
        out: &mut [JointTransform],
        morphs: &MorphRig,
    ) -> Vec<MorphSample> {
        match motion {
            StateMotion::Clip { clip, .. } => {
                let c = &self.clips[*clip];
                c.sample(phase * c.duration_sec, rest, out);
                morphs.sample_clip(*clip, c, phase)
            }
            StateMotion::BlendSpace1D(bs) => {
                let (lo, hi, a) = bs.weights(param_f32(params, &bs.param));
                let left = bs.samples[lo].clip;
                let ca = &self.clips[left];
                ca.sample(phase * ca.duration_sec, rest, out);
                let mut samples = morphs.sample_clip(left, ca, phase);
                if lo != hi && a > 0.0 {
                    let right = bs.samples[hi].clip;
                    let cb = &self.clips[right];
                    let mut other = rest.to_vec();
                    cb.sample(phase * cb.duration_sec, rest, &mut other);
                    for (o, b) in out.iter_mut().zip(other.iter()) {
                        *o = o.lerp(b, a);
                    }
                    let other = morphs.sample_clip(right, cb, phase);
                    for (o, b) in samples.iter_mut().zip(other) {
                        *o = o.lerp(b, a);
                    }
                }
                samples
            }
        }
    }
}

fn param_f32(params: &BTreeMap<String, AnimParamValue>, name: &str) -> f32 {
    params.get(name).map_or(0.0, AnimParamValue::as_f32)
}

fn condition_met(
    cond: &TransitionCondition,
    params: &BTreeMap<String, AnimParamValue>,
    prev_phase: f32,
    next_unwrapped: f32,
    looping: bool,
) -> bool {
    match cond {
        TransitionCondition::FloatGreater { param, value } => {
            params.get(param).is_some_and(|v| v.as_f32() > *value)
        }
        TransitionCondition::FloatLess { param, value } => {
            params.get(param).is_some_and(|v| v.as_f32() < *value)
        }
        TransitionCondition::IntEquals { param, value } => {
            matches!(params.get(param), Some(AnimParamValue::Int(v)) if v == value)
        }
        TransitionCondition::BoolIs { param, value } => {
            matches!(params.get(param), Some(AnimParamValue::Bool(v)) if v == value)
        }
        TransitionCondition::Trigger(param) => {
            matches!(params.get(param), Some(AnimParamValue::Trigger(true)))
        }
        TransitionCondition::ExitTime(x) => {
            if looping {
                let base = floor_f32(prev_phase) + *x;
                (base >= prev_phase && base < next_unwrapped)
                    || (base + 1.0 >= prev_phase && base + 1.0 < next_unwrapped)
            } else {
                next_unwrapped >= *x
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct LayerRuntime {
    state: usize,
    phase: f32,
    weight: f32,
    inertializer: Inertializer,
    last_pose: Vec<JointTransform>,
    prev_pose: Vec<JointTransform>,
    last_dt: f32,
    history: u8,
    morphs: MorphLayer,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct MorphLayer {
    samples: Vec<MorphSample>,
    offsets: Vec<InertialCurve>,
}

impl MorphLayer {
    fn update(
        &mut self,
        mut samples: Vec<MorphSample>,
        phase_rate: f32,
        switched: bool,
        inertializer: &Inertializer,
    ) {
        for sample in &mut samples {
            *sample = sample.at_rate(phase_rate);
        }
        if !inertializer.is_active()
            || inertializer.blend_duration_sec <= 1e-6
            || self.samples.len() != samples.len()
        {
            self.offsets.clear();
        } else if switched {
            let duration = inertializer.blend_duration_sec;
            self.offsets.clear();
            self.offsets
                .extend(self.samples.iter().zip(&samples).map(|(source, target)| {
                    InertialCurve::from_boundary(
                        source.value - target.value,
                        source.velocity - target.velocity,
                        source.acceleration - target.acceleration,
                        duration,
                    )
                }));
        }
        for (sample, offset) in samples.iter_mut().zip(&self.offsets) {
            let offset = offset.sample(inertializer.elapsed());
            sample.value += offset.value;
            sample.velocity += offset.velocity;
            sample.acceleration += offset.acceleration;
        }
        self.samples = samples;
    }

    fn hash_into(&self, h: &mut DetHasher) {
        h.write_u64(self.samples.len() as u64);
        for sample in &self.samples {
            for v in [sample.value, sample.velocity, sample.acceleration] {
                h.write_u32(canon_f32(v));
            }
        }
        h.write_u64(self.offsets.len() as u64);
        for offset in &self.offsets {
            offset.hash_into(h);
        }
    }
}

/// Everything produced by one [`AnimGraphInstance::step`].
#[derive(Clone, Debug, PartialEq)]
pub struct AnimStepOutput {
    pub events: Vec<AnimClipEvent>,
    /// Active state of the base layer.
    pub active_state: String,
    pub layer_states: Vec<String>,
    /// True when any layer switched state this step.
    pub transitioned: bool,
    pub local_pose: LocalPose,
    pub model_pose: ModelPose,
    pub palette: SkinningPalette,
}

/// Per-character mutable graph state (params, state times, inertialization).
#[derive(Clone, Debug, PartialEq)]
pub struct AnimGraphInstance {
    params: BTreeMap<String, AnimParamValue>,
    layers: Vec<LayerRuntime>,
    tick: u64,
}

impl AnimGraphInstance {
    pub fn new(graph: &AnimGraph, skeleton: &Skeleton) -> Result<Self, AnimGraphError> {
        graph.validate(skeleton)?;
        let layers = graph
            .layers
            .iter()
            .map(|l| LayerRuntime {
                state: l.entry_state,
                phase: 0.0,
                weight: clamp01(l.weight),
                inertializer: Inertializer::new(),
                last_pose: Vec::new(),
                prev_pose: Vec::new(),
                last_dt: 0.0,
                history: 0,
                morphs: MorphLayer::default(),
            })
            .collect();
        Ok(Self {
            params: BTreeMap::new(),
            layers,
            tick: 0,
        })
    }

    pub fn set_param(&mut self, name: impl Into<String>, value: AnimParamValue) {
        self.params.insert(name.into(), value);
    }

    pub fn set_float(&mut self, name: impl Into<String>, v: f32) {
        self.set_param(name, AnimParamValue::Float(v));
    }

    pub fn set_int(&mut self, name: impl Into<String>, v: i32) {
        self.set_param(name, AnimParamValue::Int(v));
    }

    pub fn set_bool(&mut self, name: impl Into<String>, v: bool) {
        self.set_param(name, AnimParamValue::Bool(v));
    }

    pub fn fire_trigger(&mut self, name: impl Into<String>) {
        self.set_param(name, AnimParamValue::Trigger(true));
    }

    pub fn param(&self, name: &str) -> Option<AnimParamValue> {
        self.params.get(name).copied()
    }

    pub fn set_layer_weight(&mut self, layer: usize, weight: f32) {
        if let Some(l) = self.layers.get_mut(layer) {
            l.weight = clamp01(weight);
        }
    }

    pub fn current_state(&self, layer: usize) -> Option<usize> {
        self.layers.get(layer).map(|l| l.state)
    }

    pub fn layer_phase(&self, layer: usize) -> Option<f32> {
        self.layers.get(layer).map(|l| l.phase)
    }

    pub fn is_inertializing(&self, layer: usize) -> bool {
        self.layers
            .get(layer)
            .is_some_and(|l| l.inertializer.is_active())
    }

    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// Advances every layer by `dt` seconds and produces the skinning palette.
    pub fn step(&mut self, graph: &AnimGraph, skeleton: &Skeleton, dt: f32) -> AnimStepOutput {
        self.step_with_morphs(
            graph,
            skeleton,
            &MorphRig::default(),
            dt,
            &mut MorphWeights::default(),
        )
    }

    /// Advances joints and morphs together. Bone masks apply only to joints.
    /// The base layer supplies morph values and other layers blend by their layer weight.
    pub fn step_with_morphs(
        &mut self,
        graph: &AnimGraph,
        skeleton: &Skeleton,
        morphs: &MorphRig,
        dt: f32,
        weights: &mut MorphWeights,
    ) -> AnimStepOutput {
        let dt = if dt.is_finite() && dt > 0.0 { dt } else { 0.0 };
        let rest = skeleton.rest_locals();
        let mut events = Vec::new();
        let mut transitioned = false;
        let mut layer_poses: Vec<Vec<JointTransform>> = Vec::with_capacity(graph.layers.len());
        let target_count = morphs.target_names.len();
        weights.reset(target_count);

        for (layer_index, (layer, rt)) in
            graph.layers.iter().zip(self.layers.iter_mut()).enumerate()
        {
            let params = &mut self.params;
            let state = &layer.states[rt.state];
            let (rate, looping, event_clip) = graph.motion_timing(&state.motion, params);
            let prev = rt.phase;
            let next = prev + rate * dt;
            graph.clips[event_clip].collect_events_normalized_into(prev, next, &mut events);
            rt.phase = if looping {
                next - floor_f32(next)
            } else {
                min_f32(next, 1.0)
            };

            let fired = state.transitions.iter().find(|t| {
                t.conditions
                    .iter()
                    .all(|c| condition_met(c, params, prev, next, looping))
            });
            let mut blend = None;
            if let Some(tr) = fired {
                for c in &tr.conditions {
                    if let TransitionCondition::Trigger(name) = c {
                        params.insert(name.clone(), AnimParamValue::Trigger(false));
                    }
                }
                rt.state = tr.target;
                rt.phase = 0.0;
                blend = Some(tr.blend_duration_sec);
                transitioned = true;
            }

            let mut pose = rest.clone();
            let motion = &layer.states[rt.state].motion;
            let samples = graph.sample_motion(motion, rt.phase, params, &rest, &mut pose, morphs);
            match blend {
                Some(d) if rt.history >= 1 => {
                    let prev_pose = (rt.history >= 2 && rt.last_dt > 0.0)
                        .then_some((rt.prev_pose.as_slice(), rt.last_dt));
                    rt.inertializer.start(&rt.last_pose, prev_pose, &pose, d);
                }
                Some(_) => rt.inertializer.reset(),
                None => rt.inertializer.advance(dt),
            }
            rt.inertializer.apply(&mut pose);
            if target_count != 0 {
                let phase_rate = if blend.is_some() {
                    graph.motion_timing(motion, params).0
                } else if !looping && rt.phase >= 1.0 {
                    0.0
                } else {
                    rate
                };
                rt.morphs
                    .update(samples, phase_rate, blend.is_some(), &rt.inertializer);
                for (weight, sample) in weights.0.iter_mut().zip(&rt.morphs.samples) {
                    if layer_index == 0 {
                        *weight = sample.value;
                    } else if rt.weight > 0.0 {
                        match layer.blend_mode {
                            LayerBlendMode::Override => {
                                *weight = lerp_f32(*weight, sample.value, rt.weight);
                            }
                            LayerBlendMode::Additive => *weight += sample.value * rt.weight,
                        }
                    }
                }
            } else if !rt.morphs.samples.is_empty() {
                rt.morphs = MorphLayer::default();
            }
            rt.prev_pose = core::mem::replace(&mut rt.last_pose, pose.clone());
            rt.last_dt = dt;
            rt.history = rt.history.saturating_add(1).min(2);
            layer_poses.push(pose);
        }

        let mut base = layer_poses.first().cloned().unwrap_or_else(|| rest.clone());
        for ((layer, rt), pose) in graph
            .layers
            .iter()
            .zip(self.layers.iter())
            .zip(layer_poses.iter())
            .skip(1)
        {
            for (j, (b, p)) in base.iter_mut().zip(pose.iter()).enumerate() {
                let m = layer.mask.as_ref().map_or(1.0, |m| m.weight(j));
                let f = rt.weight * m;
                if f <= 0.0 {
                    continue;
                }
                match layer.blend_mode {
                    LayerBlendMode::Override => *b = b.lerp(p, f),
                    LayerBlendMode::Additive => {
                        let r = &rest[j];
                        let dq = (p.rotation * r.rotation.normalize().conjugate()).normalize();
                        let dq = quat_slerp(Quat::IDENTITY, dq, f);
                        b.translation = b.translation + (p.translation - r.translation).scale(f);
                        b.rotation = (dq * b.rotation).normalize();
                        b.scale = b.scale + (p.scale - r.scale).scale(f);
                    }
                }
            }
        }

        apply_twist_links(&graph.twist_links, &rest, &mut base);
        let local_pose = LocalPose { joints: base };
        let model_pose = skeleton.model_pose(&local_pose);
        let palette = skeleton.skinning_palette(&model_pose);
        let layer_states: Vec<String> = graph
            .layers
            .iter()
            .zip(self.layers.iter())
            .map(|(l, rt)| l.states[rt.state].name.clone())
            .collect();
        self.tick += 1;
        AnimStepOutput {
            events,
            active_state: layer_states.first().cloned().unwrap_or_default(),
            layer_states,
            transitioned,
            local_pose,
            model_pose,
            palette,
        }
    }

    /// Folds all rollback-relevant state into `h`.
    pub fn hash_into(&self, h: &mut DetHasher) {
        h.write_u64(self.tick);
        h.write_u64(self.params.len() as u64);
        for (k, v) in &self.params {
            hash_str(h, k);
            v.hash_into(h);
        }
        h.write_u64(self.layers.len() as u64);
        for l in &self.layers {
            h.write_u64(l.state as u64);
            h.write_f32(l.phase);
            h.write_f32(l.weight);
            h.write_f32(l.last_dt);
            h.write_u32(l.history as u32);
            l.inertializer.hash_into(h);
            for pose in [&l.last_pose, &l.prev_pose] {
                h.write_u64(pose.len() as u64);
                for j in pose {
                    j.hash_into(h);
                }
            }
        }
        if self.layers.iter().any(|l| !l.morphs.samples.is_empty()) {
            for layer in &self.layers {
                layer.morphs.hash_into(h);
            }
        }
    }

    pub fn state_hash(&self) -> u64 {
        let mut h = DetHasher::new();
        self.hash_into(&mut h);
        h.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use strata_core::math::abs_f32;

    #[test]
    fn inertial_curve_hits_zero_with_zero_slope() {
        let c = InertialCurve::new(1.0, -0.5, 0.4);
        assert!(abs_f32(c.eval(0.0) - 1.0) < 1e-6);
        let end = c.t1;
        assert!(abs_f32(c.eval(end - 1e-4)) < 1e-4);
        assert_eq!(c.eval(end), 0.0);
        let mut last = c.eval(0.0);
        let mut t = 0.0;
        while t < end {
            t += end / 64.0;
            let x = c.eval(t);
            assert!(x <= last + 1e-5, "curve must not overshoot upward");
            last = x;
        }
    }

    #[test]
    fn blend_space_weights_bracket_thresholds() {
        let bs = BlendSpace1D::new(
            "speed",
            alloc::vec![
                BlendSample1D {
                    threshold: 4.0,
                    clip: 2
                },
                BlendSample1D {
                    threshold: 0.0,
                    clip: 0
                },
                BlendSample1D {
                    threshold: 1.5,
                    clip: 1
                },
            ],
        );
        assert_eq!(bs.weights(-1.0), (0, 0, 0.0));
        let (lo, hi, a) = bs.weights(0.75);
        assert_eq!((lo, hi), (0, 1));
        assert!(abs_f32(a - 0.5) < 1e-6);
        assert_eq!(bs.weights(9.0), (2, 2, 0.0));
    }
}
