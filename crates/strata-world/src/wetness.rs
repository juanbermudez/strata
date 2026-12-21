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
    pub fn step(&mut self, p: &WetnessParams, e: WetnessExposure, sim_dt: f32) {
        if sim_dt <= 0.0 || !sim_dt.is_finite() {
            return;
        }
        if [p.film_wet_s, p.film_dry_s, p.soak_wet_s, p.soak_dry_s]
            .iter()
            .any(|&duration| duration <= 0.0 || !duration.is_finite())
        {
            return;
        }

        let rain = e.rain.clamp(0.0, 1.0);
        let immersion = e.immersion.clamp(0.0, 1.0);
        let exposure = rain.max(immersion);
        let film_rate = if exposure > 0.0 {
            exposure / p.film_wet_s
        } else {
            -1.0 / p.film_dry_s
        };
        let soak_rate = if immersion > 0.0 {
            immersion / p.soak_wet_s
        } else {
            -1.0 / p.soak_dry_s
        };
        self.film = (self.film + sim_dt * film_rate).clamp(0.0, 1.0);
        self.soak = (self.soak + sim_dt * soak_rate).clamp(0.0, 1.0);
    }
}
