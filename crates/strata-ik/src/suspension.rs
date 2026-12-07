use strata_core::{math::exp_f32, Vec3};

#[derive(Clone, Copy, Debug)]
pub struct SuspensionConfig {
    pub stiffness: Vec3,
    pub damping: Vec3,
    pub landing_travel: f32,
}

impl Default for SuspensionConfig {
    fn default() -> Self {
        Self {
            stiffness: Vec3::new(52.0, 40.0, 40.0),
            damping: Vec3::new(12.0, 10.0, 10.0),
            landing_travel: 0.85,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SuspensionContact {
    pub forward: f32,
    pub lateral: f32,
    /// Height of this contact's supported chassis socket relative to its neutral height.
    pub height: f32,
    pub load: f32,
}

impl SuspensionContact {
    /// Converts a planted foot into a supported chassis height. Wider stance
    /// shortens the vertical support length and lowers the chassis.
    pub fn from_leg(
        forward: f32,
        lateral: f32,
        foot: Vec3,
        hip_xz: Vec3,
        rest_length: f32,
        load: f32,
    ) -> Self {
        let dx = foot.x - hip_xz.x;
        let dz = foot.z - hip_xz.z;
        let vertical =
            strata_core::math::sqrt_f32((rest_length * rest_length - dx * dx - dz * dz).max(0.0));
        Self {
            forward,
            lateral,
            height: foot.y + vertical - rest_length,
            load,
        }
    }
}

/// Relative heave in meters and pitch/roll as small-angle slopes in radians.
#[derive(Clone, Copy, Debug, Default)]
pub struct ChassisSuspension {
    pub heave: f32,
    pub pitch: f32,
    pub roll: f32,
    pub velocity: Vec3,
    pub landing_compression: f32,
}

impl ChassisSuspension {
    pub fn kick(&mut self, heave_pitch_roll_velocity: Vec3) {
        self.velocity = self.velocity + heave_pitch_roll_velocity;
    }

    pub fn land(&mut self, vertical_speed: f32) {
        if vertical_speed.is_finite() && vertical_speed < 0.0 {
            self.landing_compression = self
                .landing_compression
                .max((-vertical_speed / 9.5).clamp(0.20, 0.95));
            self.velocity.x += vertical_speed * 0.12;
        }
    }

    pub fn step(&mut self, dt: f32, contacts: &[SuspensionContact], config: SuspensionConfig) {
        if !dt.is_finite() || dt <= 0.0 {
            return;
        }
        // Fit all supports at once. A small slope prior keeps underdetermined
        // axes stable on one foot or two collinear contacts.
        let [heave, pitch, roll] = support_plane(contacts);
        let mut state = Vec3::new(self.heave, self.pitch, self.roll);
        let dt = dt.min(1.0 / 30.0);
        let sag = self.landing_compression * config.landing_travel;
        let target = Vec3::new(heave - sag, pitch.clamp(-0.5, 0.5), roll.clamp(-0.5, 0.5));
        let error = target - state;
        let k = config.stiffness;
        let d = config.damping;
        self.velocity = Vec3::new(
            spring(self.velocity.x, error.x, k.x, d.x, dt),
            spring(self.velocity.y, error.y, k.y, d.y, dt),
            spring(self.velocity.z, error.z, k.z, d.z, dt),
        );
        state = state + self.velocity.scale(dt);
        (self.heave, self.pitch, self.roll) = (state.x, state.y, state.z);
        self.landing_compression *= exp_f32(-4.0 * dt);
    }
}

fn spring(velocity: f32, error: f32, k: f32, damping: f32, dt: f32) -> f32 {
    let k = k.max(0.0);
    (velocity + dt * k * error) / (1.0 + dt * damping.max(0.0) + dt * dt * k)
}

fn support_plane(contacts: &[SuspensionContact]) -> [f32; 3] {
    let mut fit = [[0.0f64; 4]; 3];
    for contact in contacts {
        let [x, z, h, weight] = [
            contact.forward,
            contact.lateral,
            contact.height,
            contact.load,
        ]
        .map(f64::from);
        if weight <= 0.0 || ![x, z, h, weight].into_iter().all(f64::is_finite) {
            continue;
        }
        let row = [1.0, x, z, h];
        for (entry, coefficient) in fit.iter_mut().zip(row) {
            for (sum, value) in entry.iter_mut().zip(row) {
                *sum += weight * coefficient * value;
            }
        }
    }
    let weight = fit[0][0];
    if weight == 0.0 {
        return [0.0; 3];
    }
    fit[1][1] += weight * 0.001;
    fit[2][2] += weight * 0.001;
    for column in 0..3 {
        let pivot = fit[column][column];
        fit[column] = fit[column].map(|v| v / pivot);
        let row = fit[column];
        for (i, entry) in fit.iter_mut().enumerate() {
            if i != column {
                let factor = entry[column];
                for (value, basis) in entry.iter_mut().zip(row) {
                    *value -= factor * basis;
                }
            }
        }
    }
    fit.map(|row| row[3] as f32)
}
