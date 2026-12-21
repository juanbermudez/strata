//! Clock 1 procedural `BlinkDriver` and `LookAtDriver`.

use strata_core::{
    math::{exp_f32, smoothstep_f32},
    Pcg32, Vec2,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlinkConfig {
    pub min_interval_s: f32,
    pub max_interval_s: f32,
    pub close_s: f32,
    pub open_s: f32,
}

impl Default for BlinkConfig {
    fn default() -> Self {
        Self {
            min_interval_s: 2.5,
            max_interval_s: 5.5,
            close_s: 0.08,
            open_s: 0.14,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BlinkPhase {
    Waiting,
    Closing,
    Opening,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BlinkDriver {
    pub rng: Pcg32,
    pub config: BlinkConfig,
    pub value: f32,
    /// Seconds remaining in the current phase.
    pub timer_s: f32,
    phase: BlinkPhase,
}

impl BlinkDriver {
    pub fn new(seed: u64, config: BlinkConfig) -> Self {
        let mut driver = Self {
            rng: Pcg32::from_seed(seed),
            config,
            value: 0.0,
            timer_s: 0.0,
            phase: BlinkPhase::Waiting,
        };
        if driver.has_valid_config() {
            driver.schedule_interval();
        }
        driver
    }

    /// Returns a deterministic fingerprint of the current RNG without advancing it.
    pub fn rng_state(&self) -> u64 {
        let mut rng = self.rng;
        rng.next_u64()
    }

    pub fn step(&mut self, sim_dt: f32) -> f32 {
        if sim_dt <= 0.0 || !sim_dt.is_finite() || !self.has_valid_config() {
            return self.value;
        }

        let mut remaining = sim_dt;
        while remaining >= self.timer_s {
            let next_remaining = remaining - self.timer_s;
            let time_advanced = self.timer_s == 0.0 || next_remaining < remaining;
            match self.phase {
                BlinkPhase::Waiting => {
                    self.phase = BlinkPhase::Closing;
                    self.timer_s = self.config.close_s;
                    self.value = 0.0;
                }
                BlinkPhase::Closing => {
                    self.phase = BlinkPhase::Opening;
                    self.timer_s = self.config.open_s;
                    self.value = 1.0;
                }
                BlinkPhase::Opening => {
                    self.phase = BlinkPhase::Waiting;
                    self.schedule_interval();
                    self.value = 0.0;
                }
            }
            if next_remaining == 0.0 || !time_advanced {
                return self.value;
            }
            remaining = next_remaining;
        }

        self.timer_s -= remaining;
        self.value = match self.phase {
            BlinkPhase::Waiting => 0.0,
            BlinkPhase::Closing => smoothstep_f32(1.0 - self.timer_s / self.config.close_s),
            BlinkPhase::Opening => smoothstep_f32(self.timer_s / self.config.open_s),
        };
        self.value
    }

    fn has_valid_config(&self) -> bool {
        self.config.min_interval_s >= 0.0
            && self.config.max_interval_s >= self.config.min_interval_s
            && self.config.max_interval_s.is_finite()
            && self.config.close_s > 0.0
            && self.config.close_s.is_finite()
            && self.config.open_s > 0.0
            && self.config.open_s.is_finite()
    }

    fn schedule_interval(&mut self) {
        self.timer_s = self
            .rng
            .range_f32(self.config.min_interval_s, self.config.max_interval_s);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LookAtConfig {
    pub yaw_limit_rad: f32,
    pub pitch_limit_rad: f32,
    pub omega: f32,
}

impl Default for LookAtConfig {
    fn default() -> Self {
        Self {
            yaw_limit_rad: 0.9,
            pitch_limit_rad: 0.5,
            omega: 8.0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct LookAtDriver {
    pub config: LookAtConfig,
    pub angles: Vec2,
    pub velocity: Vec2,
}

impl LookAtDriver {
    pub fn new(config: LookAtConfig) -> Self {
        Self {
            config,
            angles: Vec2::ZERO,
            velocity: Vec2::ZERO,
        }
    }

    pub fn step(&mut self, target_yaw_pitch: Vec2, sim_dt: f32) -> Vec2 {
        let LookAtConfig {
            yaw_limit_rad,
            pitch_limit_rad,
            omega,
        } = self.config;
        if sim_dt <= 0.0
            || !sim_dt.is_finite()
            || omega <= 0.0
            || !omega.is_finite()
            || !yaw_limit_rad.is_finite()
            || !pitch_limit_rad.is_finite()
            || target_yaw_pitch.x.is_nan()
            || target_yaw_pitch.y.is_nan()
        {
            return self.angles;
        }

        let yaw_limit = yaw_limit_rad.abs();
        let pitch_limit = pitch_limit_rad.abs();
        let target = Vec2::new(
            target_yaw_pitch.x.clamp(-yaw_limit, yaw_limit),
            target_yaw_pitch.y.clamp(-pitch_limit, pitch_limit),
        );
        let scaled_dt = omega * sim_dt;
        if scaled_dt >= 87.0 {
            self.angles = target;
            self.velocity = Vec2::ZERO;
            return self.angles;
        }
        let decay = exp_f32(-scaled_dt);

        let offset = self.angles - target;
        let slope = self.velocity + offset.scale(omega);
        let angles = target + (offset + slope.scale(sim_dt)).scale(decay);
        self.velocity = (self.velocity - slope.scale(scaled_dt)).scale(decay);
        self.angles = Vec2::new(
            angles.x.clamp(-yaw_limit, yaw_limit),
            angles.y.clamp(-pitch_limit, pitch_limit),
        );
        if self.angles.x != angles.x {
            self.velocity.x = 0.0;
        }
        if self.angles.y != angles.y {
            self.velocity.y = 0.0;
        }
        self.angles
    }
}
