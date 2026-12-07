use strata_core::Vec3;

/// Applies instantaneous momentum changes to a body with a fixed inverse mass.
#[derive(Clone, Copy, Debug)]
pub struct ImpulseIntegrator {
    inverse_mass: f32,
}

impl ImpulseIntegrator {
    pub fn new(mass: f32) -> Option<Self> {
        let inverse_mass = mass.recip();
        (mass > 0.0 && mass.is_finite() && inverse_mass.is_finite())
            .then_some(Self { inverse_mass })
    }

    pub fn burst(self, velocity: &mut Vec3, direction: Vec3, impulse: f32) {
        if direction.is_finite() && impulse.is_finite() && impulse >= 0.0 {
            crate::apply_impulse(
                velocity,
                direction.normalize_or_zero().scale(impulse),
                self.inverse_mass,
            );
        }
    }

    pub fn jump(self, velocity: &mut Vec3, up: Vec3, impulse: f32) {
        self.burst(velocity, up, impulse);
    }

    pub fn recoil(self, velocity: &mut Vec3, direction: Vec3, impulse: f32) {
        self.burst(velocity, -direction, impulse);
    }

    /// Remove speed along the specified axis without reversing it.
    pub fn retro_brake(self, velocity: &mut Vec3, axis: Vec3, max_impulse: f32) {
        if max_impulse.is_finite() && max_impulse >= 0.0 {
            let direction = axis.normalize_or_zero();
            let speed = velocity.dot(direction);
            let removed = speed.abs().min(max_impulse * self.inverse_mass);
            *velocity = *velocity - direction.scale(removed.copysign(speed));
        }
    }
}
