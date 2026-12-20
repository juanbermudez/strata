//! Clock 1 procedural `BlinkDriver` and `LookAtDriver`.

use strata_core::{Pcg32, Vec2};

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

#[derive(Clone, Debug, PartialEq)]
pub struct BlinkDriver {
    pub rng: Pcg32,
    pub config: BlinkConfig,
    pub value: f32,
    pub timer_s: f32,
}

impl BlinkDriver {
    pub fn new(seed: u64, config: BlinkConfig) -> Self {
        Self {
            rng: Pcg32::from_seed(seed),
            config,
            value: 0.0,
            timer_s: 0.0,
        }
    }

    pub fn step(&mut self, _sim_dt: f32) -> f32 {
        self.value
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

    pub fn step(&mut self, _target_yaw_pitch: Vec2, _sim_dt: f32) -> Vec2 {
        self.angles
    }
}
