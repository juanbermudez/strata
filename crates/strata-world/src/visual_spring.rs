//! Client-side presentation smoothing after a rollback correction.
//!
//! A rollback can move the authoritative pose a few centimeters in one frame.
//! [`RollbackVisualSpring`] keeps the rendered pose where it was by recording
//! the visual error as an offset, then decays that offset toward zero with a
//! half-life. The authoritative `Transform3D` is never touched; this is
//! presentation state only and is never hashed.

use strata_core::{
    math::{exp_f32, sqrt_f32},
    Quat, Vec3,
};

/// Offsets smaller than this (m) snap to zero.
pub const SPRING_SNAP_EPSILON_M: f32 = 0.000_1;

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct RollbackVisualSpring {
    /// Rendered position minus simulated position (m).
    pub offset_pos: Vec3,
    /// Rendered rotation times the inverse of the simulated rotation.
    pub offset_rot: Quat,
    /// Seconds for the error to halve.
    pub half_life_sec: f32,
    /// Errors longer than this (m) are not smoothed; the pose snaps.
    pub teleport_distance_m: f32,
}

impl Default for RollbackVisualSpring {
    fn default() -> Self {
        Self {
            offset_pos: Vec3::ZERO,
            offset_rot: Quat::IDENTITY,
            half_life_sec: 0.035,
            teleport_distance_m: 3.0,
        }
    }
}

impl RollbackVisualSpring {
    pub fn new(half_life_sec: f32) -> Self {
        Self {
            half_life_sec,
            ..Self::default()
        }
    }

    /// Records a correction: the frame keeps showing `old_visual_pos` while
    /// the simulation now says `new_sim_pos`.
    pub fn on_rollback_snap(&mut self, old_visual_pos: Vec3, new_sim_pos: Vec3) {
        let offset = old_visual_pos - new_sim_pos;
        self.offset_pos = if offset.is_finite() && offset.len() <= self.teleport_distance_m {
            offset
        } else {
            Vec3::ZERO
        };
    }

    /// Rotation counterpart of [`Self::on_rollback_snap`].
    pub fn on_rollback_snap_rot(&mut self, old_visual_rot: Quat, new_sim_rot: Quat) {
        self.offset_rot = (old_visual_rot * new_sim_rot.conjugate()).normalize();
    }

    /// Decay factor for `dt` seconds: `2^(-dt / half_life)`.
    pub fn decay(&self, dt: f32) -> f32 {
        if self.half_life_sec <= 0.0 || !dt.is_finite() || dt <= 0.0 {
            return if dt > 0.0 { 0.0 } else { 1.0 };
        }
        exp_f32(-core::f32::consts::LN_2 * dt / self.half_life_sec)
    }

    /// Advances the spring by `dt` and returns the position to render.
    pub fn step_visual(&mut self, sim_pos: Vec3, dt: f32) -> Vec3 {
        let k = self.decay(dt);
        self.offset_pos = self.offset_pos.scale(k);
        if self.offset_pos.len() < SPRING_SNAP_EPSILON_M {
            self.offset_pos = Vec3::ZERO;
        }
        self.offset_rot = nlerp_identity(self.offset_rot, k);
        sim_pos + self.offset_pos
    }

    /// Rotation to render for the current offset.
    pub fn visual_rot(&self, sim_rot: Quat) -> Quat {
        (self.offset_rot * sim_rot).normalize()
    }

    /// Remaining position error (m).
    pub fn error_m(&self) -> f32 {
        self.offset_pos.len()
    }

    /// True when no visual error remains.
    pub fn is_settled(&self) -> bool {
        self.offset_pos == Vec3::ZERO && self.offset_rot == Quat::IDENTITY
    }
}

/// `nlerp(identity, q, k)` along the short arc; snaps near identity.
fn nlerp_identity(q: Quat, k: f32) -> Quat {
    let s = if q.w < 0.0 { -1.0 } else { 1.0 };
    let (x, y, z, w) = (q.x * s * k, q.y * s * k, q.z * s * k, 1.0 - k + q.w * s * k);
    let len = sqrt_f32(x * x + y * y + z * z + w * w);
    if len <= 0.0 || sqrt_f32(x * x + y * y + z * z) / len < SPRING_SNAP_EPSILON_M {
        return Quat::IDENTITY;
    }
    Quat::new(x / len, y / len, z / len, w / len)
}
