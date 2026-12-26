use strata_core::{math::sqrt_f32, Mat3x4, Quat, Vec3};

#[derive(Clone, Copy, Debug)]
pub struct TwoLinkSolution {
    pub knee: Vec3,
    pub end: Vec3,
    pub direction: Vec3,
    pub bend: Vec3,
}

/// Solves the triangle with dot products and a square root. The pole is
/// signed. Supply a body- or rig-relative fallback for near-collinear targets.
pub fn solve_two_link(
    hip: Vec3,
    target: Vec3,
    signed_pole: Vec3,
    fallback_pole: Vec3,
    upper: f32,
    lower: f32,
) -> TwoLinkSolution {
    let upper = upper.max(0.0);
    let lower = lower.max(0.0);
    let offset = target - hip;
    let raw = offset.len();
    let direction = if raw > 1e-6 {
        offset.scale(raw.recip())
    } else {
        Vec3::new(0.0, -1.0, 0.0)
    };
    let distance = raw.clamp((upper - lower).abs(), upper + lower);
    let projected = signed_pole
        .normalize_or_zero()
        .project_onto_plane(direction);
    let bend = if projected.len_sq() >= 1e-6 {
        projected.normalize_or_zero()
    } else {
        let fallback = fallback_pole
            .project_onto_plane(direction)
            .normalize_or_zero();
        if fallback == Vec3::ZERO {
            direction
                .least_aligned_axis()
                .project_onto_plane(direction)
                .normalize_or_zero()
        } else {
            fallback
        }
    };
    let (along, height) = if distance == 0.0 {
        (0.0, upper)
    } else {
        let along = ((distance * distance + (upper - lower) * (upper + lower)) / (2.0 * distance))
            .clamp(-upper, upper);
        let height = sqrt_f32((upper - along) * (upper + along));
        (along, height)
    };
    TwoLinkSolution {
        knee: hip + direction.scale(along) + bend.scale(height),
        end: hip + direction.scale(distance),
        direction,
        bend,
    }
}

#[derive(Clone, Copy, Debug)]
pub struct PistonSocket {
    pub transform: Mat3x4,
    pub length: f32,
}

impl PistonSocket {
    /// Local +Y points from the first socket toward the second.
    pub fn between(a: Vec3, b: Vec3, radius: f32) -> Self {
        let delta = b - a;
        let length = delta.len();
        let y = if length > 1e-5 {
            delta.scale(length.recip())
        } else {
            Vec3::new(0.0, 1.0, 0.0)
        };
        let x = y.least_aligned_axis().cross(y).normalize_or_zero();
        let z = x.cross(y).normalize_or_zero();
        let transform = Mat3x4::from_basis_pos_scale(
            x,
            y,
            z,
            a.lerp(b, 0.5),
            Vec3::new(radius, length, radius),
        );
        Self { transform, length }
    }
}

/// A strut of nested tubes between two pins. The tubes slide and none of them stretches.
/// Every frame has +Y along the strut toward its upper pin and +Z along the hinge.
#[derive(Clone, Copy, Debug)]
pub struct NestedStrut {
    /// Fixed to the upper pin.
    pub outer: Mat3x4,
    /// Stays halfway between the pins.
    pub middle: Mat3x4,
    /// Fixed to the lower pin.
    pub inner: Mat3x4,
    pub length: f32,
}

impl NestedStrut {
    pub fn between(upper: Vec3, lower: Vec3, hinge: Vec3) -> Self {
        let delta = upper - lower;
        let length = delta.len();
        let y = if length > 1e-5 {
            delta.scale(length.recip())
        } else {
            Vec3::new(0.0, 1.0, 0.0)
        };
        let mut x = y.cross(hinge).normalize_or_zero();
        if x == Vec3::ZERO {
            x = y.least_aligned_axis().cross(y).normalize_or_zero();
        }
        let z = x.cross(y).normalize_or_zero();
        let at = |origin| Mat3x4::from_basis_pos_scale(x, y, z, origin, Vec3::new(1.0, 1.0, 1.0));
        Self {
            outer: at(upper),
            middle: at(upper.lerp(lower, 0.5)),
            inner: at(lower),
            length,
        }
    }
}

/// A foot anchor on a moving support. Identity includes the support generation,
/// so a recycled support can never move an older foot anchor.
#[derive(Clone, Copy, Debug)]
pub struct SupportAnchor {
    key: (u32, u32),
    point: Vec3,
    normal: Vec3,
}

impl SupportAnchor {
    pub fn new(key: (u32, u32), foot: &crate::FootState, origin: Vec3, rotation: Quat) -> Self {
        let inverse = rotation.normalize().conjugate();
        Self {
            key,
            point: inverse.rotate_vec3(foot.world_pos - origin),
            normal: inverse.rotate_vec3(foot.world_normal),
        }
    }

    pub fn update(
        self,
        key: (u32, u32),
        foot: &mut crate::FootState,
        origin: Vec3,
        rotation: Quat,
    ) -> bool {
        use crate::FootMode;
        if self.key != key || !matches!(foot.mode, FootMode::Planted | FootMode::PreSwingTransfer) {
            return false;
        }
        let rotation = rotation.normalize();
        foot.world_pos = origin + rotation.rotate_vec3(self.point);
        foot.world_normal = rotation.rotate_vec3(self.normal).normalize_or_zero();
        true
    }
}
