//! A hip made of two pins. The first runs fore and aft in the body and tips the whole leg sideways.
//! The second is at the end of a short arm on the first, and swings the leg forward and back.
//! There is no third pin, so the leg cannot twist: any turn is left to the ankle.

use super::*;
use strata_core::math::acos_f32;

#[derive(Copy, Clone, Debug)]
pub struct SideHip {
    /// From the body's pin to the middle of the leg.
    pub arm_m: f32,
    /// How far the arm turns: down, which brings the foot in, and up, which takes it out.
    pub tilt_rad: [f32; 2],
}

#[derive(Copy, Clone, Debug)]
pub struct HipPose {
    /// Where the leg hangs from.
    pub at: Vec3,
    /// Along the arm, away from the body. The leg swings about this line.
    pub out: Vec3,
    /// Square to the arm and to the body's pin, pointing up.
    pub up: Vec3,
    pub tilt_rad: f32,
    /// True if the ankle is further to the side than the arm can follow.
    pub stopped: bool,
}

impl SideHip {
    /// Turns the arm until the leg's plane passes through the ankle. `out` points away from the
    /// body, square to the pin, and `up` is square to both.
    pub fn aim(&self, pin: Vec3, out: Vec3, up: Vec3, ankle: Vec3) -> HipPose {
        let rel = ankle - pin;
        let (aside, below) = (rel.dot(out), -rel.dot(up));
        let far = max_f32(1e-4, sqrt_f32(aside * aside + below * below));
        let free = acos_f32(clamp_f32(self.arm_m / far, -1.0, 1.0)) - atan2_f32(below, aside);
        let tilt_rad = clamp_f32(free, self.tilt_rad[0], self.tilt_rad[1]);
        let (s, c) = (sin_f32(tilt_rad), cos_f32(tilt_rad));
        let arm = out.scale(c) + up.scale(s);
        HipPose {
            at: pin + arm.scale(self.arm_m),
            out: arm,
            up: up.scale(c) - out.scale(s),
            tilt_rad,
            stopped: tilt_rad != free,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ankle_lies_in_the_plane_the_leg_swings_in() {
        let hip = SideHip { arm_m: 0.96, tilt_rad: [-0.5, 0.5] };
        let pin = Vec3::new(1.0, 5.0, 0.4);
        let (out, up) = (Vec3::new(0.0, 0.0, 1.0), Vec3::new(0.0, 1.0, 0.0));
        for aside in [-0.6, 0.0, 0.96, 1.8, 2.6] {
            for ahead in [-2.5, 0.0, 2.5] {
                let ankle = pin + Vec3::new(ahead, -4.2, aside);
                let pose = hip.aim(pin, out, up, ankle);
                assert!(!pose.stopped, "{aside}: {pose:?}");
                assert!((ankle - pose.at).dot(pose.out).abs() < 1e-3, "{aside}: {pose:?}");
                assert!((pose.at.dist(pin) - hip.arm_m).abs() < 1e-4);
                assert_eq!(aside > 0.96, pose.tilt_rad > 1e-3);
            }
        }
        assert!(hip.aim(pin, out, up, pin + Vec3::new(0.0, -2.0, 6.0)).stopped);
    }
}
