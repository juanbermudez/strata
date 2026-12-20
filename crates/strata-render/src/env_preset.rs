//! Lighting and lens settings shared by runtime scenes and offline workbenches.
use crate::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnvironmentPreset {
    pub media: Option<AtmosphereMedia>,
    pub wind: WindParams,
    pub cloud_shadow: CloudShadowParams,
    pub grade: crate::GradeParams,
    pub horizon: Vec3,
    pub zenith: Vec3,
    pub ridge_strength: f32,
    pub panorama_horizon_crop: f32,
    pub backdrop_parallax: f32,
    pub backdrop_exposure: f32,
    pub backdrop_tint: Vec3,
    pub backdrop_horizon: f32,
    pub celestial_direction: Vec3,
    pub celestial_color: Vec3,
    pub celestial_radius: f32,
    pub celestial_strength: f32,
    pub ambient_scale: f32,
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
    pub tonemap: TonemapMode,
    pub auto_exposure: f32,
    pub gtao_strength: f32,
    pub volumetric_fog: f32,
    pub ssr_strength: f32,
}

impl Default for EnvironmentPreset {
    fn default() -> Self {
        let sky = SkyAtmosphereParams::default();
        let sun = LightingParams::default();
        let lens = OpticsParams::default();
        Self {
            horizon: sky.horizon,
            media: None,
            wind: Default::default(),
            cloud_shadow: Default::default(),
            grade: Default::default(),
            celestial_direction: sky.celestial_direction,
            celestial_color: sky.celestial_color,
            celestial_radius: sky.celestial_radius,
            celestial_strength: sky.celestial_strength,
            ambient_scale: sky.ambient_scale,
            zenith: sky.zenith,
            ridge_strength: sky.ridge_strength,
            panorama_horizon_crop: sky.panorama_horizon_crop,
            backdrop_parallax: sky.backdrop_parallax,
            backdrop_exposure: sky.backdrop_exposure,
            backdrop_tint: sky.backdrop_tint,
            backdrop_horizon: sky.backdrop_horizon,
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
            tonemap: lens.tonemap,
            auto_exposure: lens.auto_exposure,
            gtao_strength: lens.gtao_strength,
            volumetric_fog: lens.volumetric_fog,
            ssr_strength: lens.ssr_strength,
        }
    }
}

impl EnvironmentPreset {
    pub fn from_json(source: &str) -> Result<Self, String> {
        let p: Self = serde_json::from_str(source).map_err(|e| e.to_string())?;
        if p.sun_direction.try_normalize().is_none()
            || p.celestial_direction.try_normalize().is_none()
            || !(0.0..=5.0).contains(&p.celestial_strength)
            || !(0.0..=2.0).contains(&p.ambient_scale)
            || !(-0.01..=0.01).contains(&p.backdrop_parallax)
            || !(0.0..=8.0).contains(&p.backdrop_exposure)
            || !(0.05..=0.95).contains(&p.backdrop_horizon)
            || p.shadow_extent <= 0.
            || p.density < 0.
            || p.exposure < 0.
            || p.bloom < 0.
            || p.anamorphic < 0.
            || p.auto_exposure < 0.
            || p.gtao_strength < 0.
            || p.volumetric_fog < 0.
            || p.ssr_strength < 0.
            || [
                p.wetness,
                p.rain_intensity,
                p.vignette,
                p.ridge_strength,
                p.panorama_horizon_crop,
            ]
            .iter()
            .any(|x| !(0. ..=1.).contains(x))
            || [
                p.horizon,
                p.zenith,
                p.sun_color,
                p.celestial_color,
                p.backdrop_tint,
            ]
            .iter()
            .any(|c| c.min_element() < 0.)
        {
            return Err("invalid environment color, direction, extent, weather or optics".into());
        }
        Ok(p)
    }

    pub fn apply_to_frame(&self, frame: &mut FramePacket<'_>) {
        frame.sky.media = self.media;
        frame.sky.wind = self.wind;
        frame.sky.cloud_shadow = self.cloud_shadow;
        frame.optics.grade = self.grade;
        frame.sky.horizon = self.horizon;
        frame.sky.celestial_direction = self.celestial_direction;
        frame.sky.celestial_color = self.celestial_color;
        frame.sky.celestial_radius = self.celestial_radius.clamp(0.005, 0.25);
        frame.sky.celestial_strength = self.celestial_strength;
        frame.sky.ambient_scale = self.ambient_scale;
        frame.sky.zenith = self.zenith;
        frame.sky.ridge_strength = self.ridge_strength;
        frame.sky.panorama_horizon_crop = self.panorama_horizon_crop;
        frame.sky.backdrop_parallax = self.backdrop_parallax;
        frame.sky.backdrop_exposure = self.backdrop_exposure;
        frame.sky.backdrop_tint = self.backdrop_tint;
        frame.sky.backdrop_horizon = self.backdrop_horizon;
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
            ..Default::default()
        };
        frame.optics.exposure = self.exposure;
        frame.optics.bloom = self.bloom;
        frame.optics.anamorphic = self.anamorphic;
        frame.optics.vignette = self.vignette;
        frame.optics.tonemap = self.tonemap;
        frame.optics.auto_exposure = self.auto_exposure;
        frame.optics.gtao_strength = self.gtao_strength;
        frame.optics.volumetric_fog = self.volumetric_fog;
        frame.optics.ssr_strength = self.ssr_strength;
    }
}
