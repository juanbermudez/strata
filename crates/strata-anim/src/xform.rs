//! Deterministic transform helpers shared by skeletons, clips and graphs.
//!
//! `strata_core` provides `Vec3`, `Quat` and `Mat3x4`; this module adds the
//! pieces animation needs on top: affine composition/inversion, shortest-arc
//! slerp and angle-axis conversion, all routed through `strata_core::math`.

use strata_core::math::{abs_f32, acos_f32, atan2_f32, clamp_f32, lerp_f32, sin_f32, sqrt_f32};
use strata_core::{DetHasher, Mat3x4, Quat, Vec3};

/// Translation, rotation and scale of one joint relative to its parent.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct JointTransform {
    pub translation: Vec3,
    pub rotation: Quat,
    pub scale: Vec3,
}

impl Default for JointTransform {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl JointTransform {
    pub const IDENTITY: Self = Self {
        translation: Vec3::ZERO,
        rotation: Quat::IDENTITY,
        scale: Vec3::new(1.0, 1.0, 1.0),
    };

    pub const fn new(translation: Vec3, rotation: Quat, scale: Vec3) -> Self {
        Self {
            translation,
            rotation,
            scale,
        }
    }

    pub const fn from_translation(translation: Vec3) -> Self {
        Self::new(translation, Quat::IDENTITY, Vec3::new(1.0, 1.0, 1.0))
    }

    pub const fn from_translation_rotation(translation: Vec3, rotation: Quat) -> Self {
        Self::new(translation, rotation, Vec3::new(1.0, 1.0, 1.0))
    }

    /// `T * R * S` as an affine matrix.
    pub fn to_mat3x4(&self) -> Mat3x4 {
        self.rotation
            .normalize()
            .to_mat3x4(self.translation, self.scale)
    }

    /// Component-wise blend: lerp translation/scale, shortest-arc slerp rotation.
    pub fn lerp(&self, other: &Self, t: f32) -> Self {
        Self {
            translation: self.translation.lerp(other.translation, t),
            rotation: quat_slerp(self.rotation, other.rotation, t),
            scale: self.scale.lerp(other.scale, t),
        }
    }

    pub fn hash_into(&self, h: &mut DetHasher) {
        hash_vec3(h, self.translation);
        hash_quat(h, self.rotation);
        hash_vec3(h, self.scale);
    }
}

pub fn hash_vec3(h: &mut DetHasher, v: Vec3) {
    h.write_f32(v.x);
    h.write_f32(v.y);
    h.write_f32(v.z);
}

pub fn hash_quat(h: &mut DetHasher, q: Quat) {
    h.write_f32(q.x);
    h.write_f32(q.y);
    h.write_f32(q.z);
    h.write_f32(q.w);
}

pub fn hash_mat3x4(h: &mut DetHasher, m: &Mat3x4) {
    for v in m.0 {
        h.write_f32(v);
    }
}

pub fn hash_str(h: &mut DetHasher, s: &str) {
    h.write_u64(s.len() as u64);
    for chunk in s.as_bytes().chunks(8) {
        let mut buf = [0u8; 8];
        buf[..chunk.len()].copy_from_slice(chunk);
        h.write_u64(u64::from_le_bytes(buf));
    }
}

/// Affine composition `a * b` (apply `b`, then `a`).
pub fn mat3x4_mul(a: &Mat3x4, b: &Mat3x4) -> Mat3x4 {
    let a = &a.0;
    let b = &b.0;
    let mut out = [0.0f32; 12];
    for r in 0..3 {
        let ar = [a[r * 4], a[r * 4 + 1], a[r * 4 + 2], a[r * 4 + 3]];
        for c in 0..4 {
            let mut v = ar[0] * b[c] + ar[1] * b[4 + c] + ar[2] * b[8 + c];
            if c == 3 {
                v += ar[3];
            }
            out[r * 4 + c] = v;
        }
    }
    Mat3x4(out)
}

/// Inverse of an affine `Mat3x4`, or `None` when the linear part is singular.
pub fn mat3x4_inverse(m: &Mat3x4) -> Option<Mat3x4> {
    let [a, b, c, tx, d, e, f, ty, g, h, i, tz] = m.0;
    let co00 = e * i - f * h;
    let co01 = f * g - d * i;
    let co02 = d * h - e * g;
    let det = a * co00 + b * co01 + c * co02;
    if !det.is_finite() || abs_f32(det) < 1e-12 {
        return None;
    }
    let inv = 1.0 / det;
    let r00 = co00 * inv;
    let r01 = (c * h - b * i) * inv;
    let r02 = (b * f - c * e) * inv;
    let r10 = co01 * inv;
    let r11 = (a * i - c * g) * inv;
    let r12 = (c * d - a * f) * inv;
    let r20 = co02 * inv;
    let r21 = (b * g - a * h) * inv;
    let r22 = (a * e - b * d) * inv;
    Some(Mat3x4([
        r00,
        r01,
        r02,
        -(r00 * tx + r01 * ty + r02 * tz),
        r10,
        r11,
        r12,
        -(r10 * tx + r11 * ty + r12 * tz),
        r20,
        r21,
        r22,
        -(r20 * tx + r21 * ty + r22 * tz),
    ]))
}

/// Translation column of an affine matrix.
pub fn mat3x4_translation(m: &Mat3x4) -> Vec3 {
    Vec3::new(m.0[3], m.0[7], m.0[11])
}

/// Largest absolute element difference between two matrices.
pub fn mat3x4_max_abs_diff(a: &Mat3x4, b: &Mat3x4) -> f32 {
    let mut worst = 0.0f32;
    for (x, y) in a.0.iter().zip(b.0.iter()) {
        let d = abs_f32(x - y);
        if d > worst {
            worst = d;
        }
    }
    worst
}

#[inline]
pub fn quat_dot(a: Quat, b: Quat) -> f32 {
    a.x * b.x + a.y * b.y + a.z * b.z + a.w * b.w
}

#[inline]
pub fn quat_neg(q: Quat) -> Quat {
    Quat::new(-q.x, -q.y, -q.z, -q.w)
}

/// Normalized lerp along the shortest arc.
pub fn quat_nlerp(a: Quat, b: Quat, t: f32) -> Quat {
    let b = if quat_dot(a, b) < 0.0 { quat_neg(b) } else { b };
    Quat::new(
        lerp_f32(a.x, b.x, t),
        lerp_f32(a.y, b.y, t),
        lerp_f32(a.z, b.z, t),
        lerp_f32(a.w, b.w, t),
    )
    .normalize()
}

/// Deterministic shortest-arc spherical interpolation.
pub fn quat_slerp(a: Quat, b: Quat, t: f32) -> Quat {
    let mut d = quat_dot(a, b);
    let b = if d < 0.0 {
        d = -d;
        quat_neg(b)
    } else {
        b
    };
    if d > 0.9995 {
        return quat_nlerp(a, b, t);
    }
    let theta = acos_f32(clamp_f32(d, -1.0, 1.0));
    let s = sin_f32(theta);
    if abs_f32(s) < 1e-6 {
        return quat_nlerp(a, b, t);
    }
    let wa = sin_f32((1.0 - t) * theta) / s;
    let wb = sin_f32(t * theta) / s;
    Quat::new(
        a.x * wa + b.x * wb,
        a.y * wa + b.y * wb,
        a.z * wa + b.z * wb,
        a.w * wa + b.w * wb,
    )
    .normalize()
}

/// Rotation as `axis * angle` (radians), taking the shortest arc (`angle <= PI`).
pub fn quat_to_scaled_axis(q: Quat) -> Vec3 {
    let q = if q.w < 0.0 { quat_neg(q) } else { q };
    let v = Vec3::new(q.x, q.y, q.z);
    let s = sqrt_f32(v.len_sq());
    if s < 1e-7 {
        return v.scale(2.0);
    }
    let angle = 2.0 * atan2_f32(s, q.w);
    v.scale(angle / s)
}

/// Inverse of [`quat_to_scaled_axis`].
pub fn quat_from_scaled_axis(v: Vec3) -> Quat {
    let angle = v.len();
    if angle < 1e-7 {
        return Quat::new(v.x * 0.5, v.y * 0.5, v.z * 0.5, 1.0).normalize();
    }
    Quat::from_axis_angle(v.scale(1.0 / angle), angle)
}

/// Angle (radians, `0..=PI`) between two rotations.
pub fn quat_angle_between(a: Quat, b: Quat) -> f32 {
    let d = abs_f32(quat_dot(a.normalize(), b.normalize()));
    2.0 * acos_f32(clamp_f32(d, 0.0, 1.0))
}
