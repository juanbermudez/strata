//! Caller-owned Clock 1 two-rate wetness integrator excluded from `World::state_hash`.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WetnessParams {
    pub film_wet_s: f32,
    pub film_dry_s: f32,
    pub soak_wet_s: f32,
    pub soak_dry_s: f32,
}

impl WetnessParams {
    pub const DEFAULT_FILM_DRY_S: f32 = 20.0;
    pub const DEFAULT_SOAK_DRY_S: f32 = 180.0;

    pub const fn new(film_wet_s: f32, soak_wet_s: f32) -> Self {
        Self {
            film_wet_s,
            film_dry_s: Self::DEFAULT_FILM_DRY_S,
            soak_wet_s,
            soak_dry_s: Self::DEFAULT_SOAK_DRY_S,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WetnessExposure {
    pub rain: f32,
    pub immersion: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SurfaceWetness {
    pub film: f32,
    pub soak: f32,
}

impl SurfaceWetness {
    pub fn step(&mut self, _p: &WetnessParams, _e: WetnessExposure, _sim_dt: f32) {}
}
