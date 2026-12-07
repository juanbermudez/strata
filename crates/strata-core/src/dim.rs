use core::ops::{Add, Mul, Neg, Sub};

use crate::math::{cos_f32, lerp_f32, sin_f32, sqrt_f32};

pub trait DimProfile: Copy + Clone + core::fmt::Debug + Default + 'static {
    const ID: u8;
    const NAME: &'static str;
    const HAS_VERTICAL_AXIS: bool;
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Planar2D;

impl DimProfile for Planar2D {
    const ID: u8 = 0;
    const NAME: &'static str = "Planar2D";
    const HAS_VERTICAL_AXIS: bool = false;
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Parallax25D;

impl DimProfile for Parallax25D {
    const ID: u8 = 1;
    const NAME: &'static str = "Parallax25D";
    const HAS_VERTICAL_AXIS: bool = true;
}

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Full3D;

impl DimProfile for Full3D {
    const ID: u8 = 2;
    const NAME: &'static str = "Full3D";
    const HAS_VERTICAL_AXIS: bool = true;
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Vec2 {
    pub x: f32,
    pub y: f32,
}

impl Vec2 {
    pub const ZERO: Self = Self::new(0.0, 0.0);

    pub fn dot(self, other: Self) -> f32 {
        self.x * other.x + self.y * other.y
    }

    pub fn normalize_or_zero(self) -> Self {
        let length = self.len();
        if length.is_finite() && length > 1e-5 {
            self.scale(length.recip())
        } else {
            Self::ZERO
        }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        Self::new(lerp_f32(self.x, other.x, t), lerp_f32(self.y, other.y, t))
    }

    #[inline]
    pub const fn new(x: f32, y: f32) -> Self {
        Self { x, y }
    }

    #[inline]
    pub fn scale(self, s: f32) -> Self {
        Self::new(self.x * s, self.y * s)
    }

    #[inline]
    pub fn len_sq(self) -> f32 {
        self.x * self.x + self.y * self.y
    }

    #[inline]
    pub fn len(self) -> f32 {
        sqrt_f32(self.len_sq())
    }

    #[inline]
    pub fn dist(self, o: Self) -> f32 {
        (self - o).len()
    }
}

impl Add for Vec2 {
    type Output = Self;

    #[inline]
    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y)
    }
}

impl Sub for Vec2 {
    type Output = Self;

    #[inline]
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y)
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub const ZERO: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
    };

    #[inline]
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    #[inline]
    pub fn scale(self, s: f32) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }

    #[inline]
    pub fn dot(self, o: Self) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    #[inline]
    pub fn len_sq(self) -> f32 {
        self.dot(self)
    }

    #[inline]
    pub fn len(self) -> f32 {
        sqrt_f32(self.len_sq())
    }

    #[inline]
    pub fn normalize_or_zero(self) -> Self {
        let l = self.len();
        if l > 1e-5 {
            self.scale(1.0 / l)
        } else {
            Self::ZERO
        }
    }

    #[inline]
    pub fn dist(self, o: Self) -> f32 {
        (self - o).len()
    }

    #[inline]
    pub fn lerp(self, o: Self, t: f32) -> Self {
        Self::new(
            lerp_f32(self.x, o.x, t),
            lerp_f32(self.y, o.y, t),
            lerp_f32(self.z, o.z, t),
        )
    }

    #[inline]
    pub fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    #[inline]
    pub fn project_onto_plane(self, n: Self) -> Self {
        self - n.scale(self.dot(n))
    }

    #[inline]
    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }

    /// A unit axis least aligned with this direction, with stable ties.
    pub fn least_aligned_axis(self) -> Self {
        let (x, y, z) = (self.x.abs(), self.y.abs(), self.z.abs());
        if x <= y && x <= z {
            Self::new(1.0, 0.0, 0.0)
        } else if y <= z {
            Self::new(0.0, 1.0, 0.0)
        } else {
            Self::new(0.0, 0.0, 1.0)
        }
    }

    #[inline]
    pub fn sim_to_gl(self) -> Self {
        Self::new(self.x, self.y, -self.z)
    }
}

impl Neg for Vec3 {
    type Output = Self;

    #[inline]
    fn neg(self) -> Self {
        Self::new(-self.x, -self.y, -self.z)
    }
}

impl Add for Vec3 {
    type Output = Self;

    #[inline]
    fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}

impl Sub for Vec3 {
    type Output = Self;

    #[inline]
    fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Quat {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub w: f32,
}

impl Default for Quat {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Quat {
    pub const IDENTITY: Self = Self {
        x: 0.0,
        y: 0.0,
        z: 0.0,
        w: 1.0,
    };

    #[inline]
    pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self { x, y, z, w }
    }

    #[inline]
    pub const fn conjugate(self) -> Self {
        Self::new(-self.x, -self.y, -self.z, self.w)
    }

    #[inline]
    pub fn normalize(self) -> Self {
        let l = sqrt_f32(self.x * self.x + self.y * self.y + self.z * self.z + self.w * self.w);
        if l > 1e-6 && l.is_finite() {
            let inv = 1.0 / l;
            Self::new(self.x * inv, self.y * inv, self.z * inv, self.w * inv)
        } else {
            Self::IDENTITY
        }
    }

    #[inline]
    pub fn from_axis_angle(axis: Vec3, angle_rad: f32) -> Self {
        let a = axis.normalize_or_zero();
        let half = angle_rad * 0.5;
        let s = sin_f32(half);
        let c = cos_f32(half);
        Self::new(a.x * s, a.y * s, a.z * s, c).normalize()
    }

    pub fn from_basis(x: Vec3, y: Vec3, z: Vec3) -> Self {
        let m00 = x.x;
        let m01 = y.x;
        let m02 = z.x;
        let m10 = x.y;
        let m11 = y.y;
        let m12 = z.y;
        let m20 = x.z;
        let m21 = y.z;
        let m22 = z.z;
        let trace = m00 + m11 + m22;
        if trace > 0.0 {
            let s = sqrt_f32(trace + 1.0) * 2.0;
            let inv = 1.0 / s;
            Self::new(
                (m21 - m12) * inv,
                (m02 - m20) * inv,
                (m10 - m01) * inv,
                0.25 * s,
            )
            .normalize()
        } else if m00 > m11 && m00 > m22 {
            let s = sqrt_f32(1.0 + m00 - m11 - m22) * 2.0;
            let inv = 1.0 / s;
            Self::new(
                0.25 * s,
                (m01 + m10) * inv,
                (m02 + m20) * inv,
                (m21 - m12) * inv,
            )
            .normalize()
        } else if m11 > m22 {
            let s = sqrt_f32(1.0 + m11 - m00 - m22) * 2.0;
            let inv = 1.0 / s;
            Self::new(
                (m01 + m10) * inv,
                0.25 * s,
                (m12 + m21) * inv,
                (m02 - m20) * inv,
            )
            .normalize()
        } else {
            let s = sqrt_f32(1.0 + m22 - m00 - m11) * 2.0;
            let inv = 1.0 / s;
            Self::new(
                (m02 + m20) * inv,
                (m12 + m21) * inv,
                0.25 * s,
                (m10 - m01) * inv,
            )
            .normalize()
        }
    }

    #[inline]
    pub fn rotate_vec3(self, v: Vec3) -> Vec3 {
        let qv = Vec3::new(self.x, self.y, self.z);
        let t = qv.cross(v).scale(2.0);
        v + t.scale(self.w) + qv.cross(t)
    }

    #[inline]
    pub fn integrate_ang_vel(self, omega: Vec3, dt: f32) -> Self {
        let half = dt * 0.5;
        let dq = Self::new(omega.x * half, omega.y * half, omega.z * half, 0.0) * self;
        Self::new(self.x + dq.x, self.y + dq.y, self.z + dq.z, self.w + dq.w).normalize()
    }

    #[inline]
    pub fn to_mat3x4(self, pos: Vec3, scale: Vec3) -> Mat3x4 {
        let x2 = self.x + self.x;
        let y2 = self.y + self.y;
        let z2 = self.z + self.z;
        let xx = self.x * x2;
        let xy = self.x * y2;
        let xz = self.x * z2;
        let yy = self.y * y2;
        let yz = self.y * z2;
        let zz = self.z * z2;
        let wx = self.w * x2;
        let wy = self.w * y2;
        let wz = self.w * z2;
        Mat3x4([
            (1.0 - (yy + zz)) * scale.x,
            (xy - wz) * scale.y,
            (xz + wy) * scale.z,
            pos.x,
            (xy + wz) * scale.x,
            (1.0 - (xx + zz)) * scale.y,
            (yz - wx) * scale.z,
            pos.y,
            (xz - wy) * scale.x,
            (yz + wx) * scale.y,
            (1.0 - (xx + yy)) * scale.z,
            pos.z,
        ])
    }
}

impl Mul for Quat {
    type Output = Self;

    #[inline]
    fn mul(self, r: Self) -> Self {
        Self::new(
            self.w * r.x + self.x * r.w + self.y * r.z - self.z * r.y,
            self.w * r.y - self.x * r.z + self.y * r.w + self.z * r.x,
            self.w * r.z + self.x * r.y - self.y * r.x + self.z * r.w,
            self.w * r.w - self.x * r.x - self.y * r.y - self.z * r.z,
        )
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Mat3x4(pub [f32; 12]);

impl Default for Mat3x4 {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl Mat3x4 {
    pub const IDENTITY: Self = Self([1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0]);

    #[inline]
    pub const fn from_rows([a, b, c]: [[f32; 4]; 3]) -> Self {
        Self([
            a[0], a[1], a[2], a[3], b[0], b[1], b[2], b[3], c[0], c[1], c[2], c[3],
        ])
    }

    pub fn to_rows(self) -> [[f32; 4]; 3] {
        [self.row0(), self.row1(), self.row2()]
    }

    pub fn from_cols(cols: [[f32; 3]; 4]) -> Self {
        Self::from_rows(core::array::from_fn(|r| cols.map(|col| col[r])))
    }

    pub fn to_cols(self) -> [[f32; 3]; 4] {
        let rows = self.to_rows();
        core::array::from_fn(|c| rows.map(|row| row[c]))
    }

    #[inline]
    pub fn from_basis_pos_scale(x: Vec3, y: Vec3, z: Vec3, pos: Vec3, scale: Vec3) -> Self {
        Self([
            x.x * scale.x,
            y.x * scale.y,
            z.x * scale.z,
            pos.x,
            x.y * scale.x,
            y.y * scale.y,
            z.y * scale.z,
            pos.y,
            x.z * scale.x,
            y.z * scale.y,
            z.z * scale.z,
            pos.z,
        ])
    }

    #[inline]
    pub fn row0(&self) -> [f32; 4] {
        [self.0[0], self.0[1], self.0[2], self.0[3]]
    }

    #[inline]
    pub fn row1(&self) -> [f32; 4] {
        [self.0[4], self.0[5], self.0[6], self.0[7]]
    }

    #[inline]
    pub fn row2(&self) -> [f32; 4] {
        [self.0[8], self.0[9], self.0[10], self.0[11]]
    }

    #[inline]
    pub fn transform_point(&self, p: Vec3) -> Vec3 {
        Vec3::new(
            self.0[0] * p.x + self.0[1] * p.y + self.0[2] * p.z + self.0[3],
            self.0[4] * p.x + self.0[5] * p.y + self.0[6] * p.z + self.0[7],
            self.0[8] * p.x + self.0[9] * p.y + self.0[10] * p.z + self.0[11],
        )
    }

    #[inline]
    pub fn transform_dir(&self, d: Vec3) -> Vec3 {
        Vec3::new(
            self.0[0] * d.x + self.0[1] * d.y + self.0[2] * d.z,
            self.0[4] * d.x + self.0[5] * d.y + self.0[6] * d.z,
            self.0[8] * d.x + self.0[9] * d.y + self.0[10] * d.z,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::abs_f32;

    #[test]
    fn quat_and_mat3x4_orthonormal_roundtrip() {
        let q = Quat::from_axis_angle(Vec3::new(0.0, 1.0, 0.0), core::f32::consts::FRAC_PI_2);
        let v = q.rotate_vec3(Vec3::new(1.0, 0.0, 0.0));
        assert!(abs_f32(v.x) < 1e-4 && abs_f32(v.y) < 1e-4 && abs_f32(v.z + 1.0) < 1e-4);
        let m = q.to_mat3x4(Vec3::new(10.0, 2.0, -3.0), Vec3::new(1.0, 1.0, 1.0));
        let p = m.transform_point(Vec3::new(1.0, 0.0, 0.0));
        assert!(
            abs_f32(p.x - 10.0) < 1e-4 && abs_f32(p.y - 2.0) < 1e-4 && abs_f32(p.z + 4.0) < 1e-4
        );
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Vec4(pub [f32; 4]);

impl Vec4 {
    pub const ZERO: Self = Self([0.0; 4]);

    pub const fn new(x: f32, y: f32, z: f32, w: f32) -> Self {
        Self([x, y, z, w])
    }

    pub fn dot(self, other: Self) -> f32 {
        self.0.into_iter().zip(other.0).map(|(a, b)| a * b).sum()
    }

    pub fn len_sq(self) -> f32 {
        self.dot(self)
    }

    pub fn len(self) -> f32 {
        sqrt_f32(self.len_sq())
    }

    pub fn normalize_or_zero(self) -> Self {
        let length = self.len();
        if length.is_finite() && length > 1e-5 {
            self.scale(length.recip())
        } else {
            Self::ZERO
        }
    }

    pub fn scale(self, s: f32) -> Self {
        Self(self.0.map(|v| v * s))
    }
}

impl Add for Vec4 {
    type Output = Self;

    fn add(self, rhs: Self) -> Self {
        Self(core::array::from_fn(|i| self.0[i] + rhs.0[i]))
    }
}

impl Sub for Vec4 {
    type Output = Self;

    fn sub(self, rhs: Self) -> Self {
        Self(core::array::from_fn(|i| self.0[i] - rhs.0[i]))
    }
}

#[repr(C)]
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct Mat4(pub [[f32; 4]; 4]);

impl Mat4 {
    pub const IDENTITY: Self = Self([
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]);

    pub const fn from_rows(rows: [[f32; 4]; 4]) -> Self {
        Self(rows)
    }

    pub const fn to_rows(self) -> [[f32; 4]; 4] {
        self.0
    }

    pub fn from_cols(cols: [[f32; 4]; 4]) -> Self {
        Self(cols).transpose()
    }

    pub fn to_cols(self) -> [[f32; 4]; 4] {
        self.transpose().0
    }

    pub fn transpose(self) -> Self {
        Self(core::array::from_fn(|i| self.0.map(|row| row[i])))
    }

    pub fn transform(self, v: Vec4) -> Vec4 {
        Vec4(self.0.map(|row| Vec4(row).dot(v)))
    }
}

impl From<Mat3x4> for Mat4 {
    fn from(affine: Mat3x4) -> Self {
        let [a, b, c] = affine.to_rows();
        Self([a, b, c, Self::IDENTITY.0[3]])
    }
}

impl Mul for Mat4 {
    type Output = Self;

    fn mul(self, rhs: Self) -> Self {
        let cols = rhs.to_cols();
        Self(self.0.map(|row| cols.map(|col| Vec4(row).dot(Vec4(col)))))
    }
}
