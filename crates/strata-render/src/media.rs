use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct AtmosphereMedia {
    /// Homogeneous extinction per meter, in linear RGB channel order.
    pub haze_extinction: [f32; 3],
    pub scatter_albedo: f32,
    pub mist_extinction: f32,
    pub mist_falloff_height: f32,
    pub mist_start_distance: f32,
    pub mist_ramp_distance: f32,
    pub mist_patchiness: f32,
    pub phase_forward_g: f32,
    pub phase_back_g: f32,
    pub phase_forward_weight: f32,
}

impl Default for AtmosphereMedia {
    fn default() -> Self {
        Self {
            haze_extinction: [0.; 3],
            scatter_albedo: 0.95,
            mist_extinction: 0.,
            mist_falloff_height: 10.,
            mist_start_distance: 0.,
            mist_ramp_distance: 0.,
            mist_patchiness: 0.,
            phase_forward_g: 0.78,
            phase_back_g: -0.20,
            phase_forward_weight: 0.85,
        }
    }
}

impl AtmosphereMedia {
    /// Heights are meters above the local ground at each endpoint.
    pub fn optical_depth(&self, distance: f32, eye_height: f32, hit_height: f32) -> [f32; 3] {
        let d = distance.max(0.);
        let scale = self.mist_falloff_height.max(0.01);
        let eye = eye_height.max(0.) / scale;
        let slope = (hit_height.max(0.) / scale - eye) / d.max(1e-6);
        let start = self.mist_start_distance.clamp(0., d);
        let ramp = self.mist_ramp_distance.max(0.);
        let end = (start + ramp).min(d);
        // Zeroth and first moments of exp(-height) on a segment of unit length.
        let segment = |a: f32, b: f32, rising: bool| {
            let len = b - a;
            let x = slope * len;
            let lo = (-(eye + slope * a).max(0.)).exp();
            let hi = (-(eye + slope * b).max(0.)).exp();
            let mean = if x.abs() < 0.02 {
                lo * (1. - x * 0.5 + x * x / 6.)
            } else {
                (lo - hi) / x
            };
            if rising {
                let moment = if x.abs() < 0.02 {
                    lo * (0.5 - x / 3. + x * x / 8.)
                } else {
                    (mean - hi) / x
                };
                len * (len / ramp.max(1e-6)) * moment
            } else {
                len * mean
            }
        };
        let mist =
            self.mist_extinction.max(0.) * (segment(start, end, true) + segment(end, d, false));
        self.haze_extinction.map(|h| h.max(0.) * d + mist)
    }

    pub fn transmittance(&self, distance: f32, eye_height: f32, hit_height: f32) -> [f32; 3] {
        self.optical_depth(distance, eye_height, hit_height)
            .map(|x| (-x).exp())
    }
}

impl crate::SkyAtmosphereParams {
    pub(crate) fn resolved_media(&self) -> AtmosphereMedia {
        self.media.unwrap_or_else(|| AtmosphereMedia {
            haze_extinction: [self.weather.density; 3],
            ..Default::default()
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct CloudShadowParams {
    pub strength: f32,
    pub coverage: f32,
    pub feature_size_m: f32,
    pub altitude_m: f32,
}
impl Default for CloudShadowParams {
    fn default() -> Self {
        Self {
            strength: 0.,
            coverage: 0.45,
            feature_size_m: 140.,
            altitude_m: 900.,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct WindParams {
    pub direction: [f32; 2],
    pub speed: f32,
    pub gust: f32,
}
impl WindParams {
    /// Metres per second across the ground, without gusts.
    pub fn velocity(&self) -> glam::Vec3 {
        let [x, z] = glam::Vec2::from(self.direction)
            .normalize_or(glam::Vec2::X)
            .into();
        glam::Vec3::new(x, 0., z) * self.speed
    }
}
impl Default for WindParams {
    fn default() -> Self {
        Self {
            direction: [1., 0.],
            speed: 0.,
            gust: 0.,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct GradeParams {
    pub contrast: f32,
    pub saturation: f32,
    pub sharpen: f32,
    /// Film grain, from none to heavy (`0..=1`).
    pub grain: f32,
    pub shadow_tint: [f32; 3],
    pub highlight_tint: [f32; 3],
}
impl Default for GradeParams {
    fn default() -> Self {
        Self {
            contrast: 1.,
            saturation: 1.,
            sharpen: 0.,
            grain: 0.,
            shadow_tint: [1.; 3],
            highlight_tint: [1.; 3],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SkyAtmosphereParams, WeatherMode};

    #[test]
    fn closed_form_matches_numeric_integral() {
        for ramp in [0., 15., 120.] {
            let m = AtmosphereMedia {
                haze_extinction: [0.001, 0.002, 0.003],
                mist_extinction: 0.08,
                mist_start_distance: 10.,
                mist_ramp_distance: ramp,
                ..Default::default()
            };
            for (d, eye, hit) in [
                (0., 2., 0.),
                (4., 0., 2.),
                (32., 4., 4.001),
                (100., 2., 50.),
                (100., 100., 0.),
            ] {
                let steps = 20000;
                let mut mist = 0f64;
                for i in 0..steps {
                    let t = (i as f64 + 0.5) / f64::from(steps);
                    let x = t * d;
                    let h = eye + (hit - eye) * t;
                    let weight = ((x - 10.) / f64::from(ramp.max(1e-6))).clamp(0., 1.);
                    mist += weight * (-h / 10.).exp() * d / f64::from(steps);
                }
                for (tau, haze) in m
                    .optical_depth(d as f32, eye as f32, hit as f32)
                    .into_iter()
                    .zip(m.haze_extinction)
                {
                    assert!((f64::from(tau) - f64::from(haze) * d - 0.08 * mist).abs() < 1e-4);
                }
            }
        }
    }

    #[test]
    fn legacy_density_alias_has_no_hidden_floor() {
        let mut sky = SkyAtmosphereParams::default();
        for mode in [
            WeatherMode::Clear,
            WeatherMode::Haze,
            WeatherMode::Rain,
            WeatherMode::Storm,
        ] {
            sky.weather.mode = mode;
            for d in [0., 0.025] {
                sky.weather.density = d;
                assert_eq!(
                    sky.resolved_media().optical_depth(20., 0., 0.),
                    [20. * d; 3]
                );
            }
        }
    }
}
