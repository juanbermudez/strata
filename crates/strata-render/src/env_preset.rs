//! Lighting and lens settings shared by runtime scenes and offline workbenches.
use crate::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnvironmentPreset {
    pub horizon: Vec3,
    pub zenith: Vec3,
    pub sun_direction: Vec3,
    pub sun_color: Vec3,
    pub shadow_extent: f32,
    pub weather_mode: WeatherMode,
    pub density: f32,
    pub wetness: f32,
    pub rain_intensity: f32,
    pub exposure: f32,
    pub bloom: f32,
    pub anamorphic: f32,
    pub vignette: f32,
}

impl Default for EnvironmentPreset {
    fn default() -> Self {
        let sky = SkyAtmosphereParams::default();
        let sun = LightingParams::default();
        let lens = OpticsParams::default();
        Self {
            horizon: sky.horizon,
            zenith: sky.zenith,
            sun_direction: sun.direction,
            sun_color: sun.sun,
            shadow_extent: sun.shadow_extent,
            weather_mode: WeatherMode::Clear,
            density: 0.,
            wetness: 0.,
            rain_intensity: 0.,
            exposure: lens.exposure,
            bloom: lens.bloom,
            anamorphic: lens.anamorphic,
            vignette: lens.vignette,
        }
    }
}

impl EnvironmentPreset {
    pub fn from_json(source: &str) -> Result<Self, String> {
        let p: Self = serde_json::from_str(source).map_err(|e| e.to_string())?;
        if p.sun_direction.try_normalize().is_none()
            || p.shadow_extent <= 0.
            || p.density < 0.
            || p.exposure < 0.
            || p.bloom < 0.
            || p.anamorphic < 0.
            || [p.wetness, p.rain_intensity, p.vignette]
                .iter()
                .any(|x| !(0. ..=1.).contains(x))
            || [p.horizon, p.zenith, p.sun_color]
                .iter()
                .any(|c| c.min_element() < 0.)
        {
            return Err("invalid environment color, direction, extent, weather or optics".into());
        }
        Ok(p)
    }

    pub fn apply_to_frame(&self, frame: &mut FramePacket<'_>) {
        frame.sky.horizon = self.horizon;
        frame.sky.zenith = self.zenith;
        frame.sky.weather = WeatherParams {
            mode: self.weather_mode,
            wetness: self.wetness,
            density: self.density,
            rain_intensity: self.rain_intensity,
        };
        frame.lighting = LightingParams {
            direction: self.sun_direction.normalize_or(Vec3::Y),
            sun: self.sun_color,
            shadow_extent: self.shadow_extent,
        };
        frame.optics.exposure = self.exposure;
        frame.optics.bloom = self.bloom;
        frame.optics.anamorphic = self.anamorphic;
        frame.optics.vignette = self.vignette;
    }
}
