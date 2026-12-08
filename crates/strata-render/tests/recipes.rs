use glam::Vec3;
use strata_render::{env_preset::EnvironmentPreset, vfx::*, *};

fn emit(recipe: &VfxRecipe, t: f32, seed: u64) -> VfxEmitOut {
    let mut fx = VfxEmitOut::default();
    recipe.evaluate(t, Vec3::Y, Vec3::X, 0., seed, &mut fx);
    fx
}

#[test]
fn scrubbing_replays_layers_and_preserves_the_deck() {
    let recipe = VfxRecipe::sample_detonation();
    let a = emit(&recipe, 0.16, 71);
    let late = emit(&recipe, 1.2, 71);
    assert!(late.billboards.is_empty() && late.lights.is_empty() && late.beams.is_empty());
    let b = emit(&recipe, 0.16, 71);
    assert_eq!(a.billboards.len(), b.billboards.len());
    assert_eq!(a.beams.len(), b.beams.len());
    for (p, q) in a.billboards.iter().zip(b.billboards) {
        assert_eq!(p.center, q.center);
        if !matches!(p.kind, ParticleKind::ShockDisc) {
            assert!(p.center.y >= p.radius);
        }
    }
    let other = emit(&recipe, 0.16, 72);
    assert_ne!(a.beams[0].end, other.beams[0].end);
    let mut frame = FramePacket::triangles(&[], [0.; 4]);
    a.apply_to_frame(&mut frame);
    assert_eq!(frame.fx_billboards.len(), a.billboards.len());
    assert_eq!(frame.lights.len(), 1);
}

#[test]
fn delayed_ring_is_analytic_and_all_samples_round_trip() {
    let recipe=VfxRecipe::from_json(r#"{"layers":[{"type":"shock_ring","delay":1,"lifetime":2,"count":2,"spacing":3,"start_radius":0.5,"end_radius":1.5,"thickness":0.1,"color":[0,1,1],"drift_speed":2,"intensity":[[0,1],[1,0]]}]}"#).unwrap();
    assert!(emit(&recipe, 0.99, 0).beams.is_empty());
    let fx = emit(&recipe, 2., 0);
    assert_eq!(fx.beams.len(), 2);
    assert!(matches!(fx.beams[0].kind, BeamKind::ShockRing));
    assert_eq!(fx.beams[1].start, Vec3::new(5., 1., 0.));
    assert_eq!(fx.beams[1].end - fx.beams[1].start, Vec3::X);
    assert_eq!(fx.beams[1].color, Vec3::new(0., 0.5, 0.5));
    for sample in [
        VfxRecipe::sample_energy_beam(),
        VfxRecipe::sample_detonation(),
    ] {
        let copy = VfxRecipe::from_json(&serde_json::to_string(&sample).unwrap()).unwrap();
        assert_eq!(
            emit(&copy, 0.1, 53).beams.len(),
            emit(&sample, 0.1, 53).beams.len()
        );
    }
    assert!(VfxRecipe::from_json(r#"{"layers":[{"type":"flash_light","lifetime":0,"radius":1,"peak_intensity":2,"decay_rate":1,"color":[1,1,1]}]}"#).is_err());
}

#[test]
fn preset_sets_weather_lighting_and_optics_without_resetting_time() {
    let p=EnvironmentPreset::from_json(r#"{"sun_direction":[1,0,0],"rain_intensity":0.25,"weather_mode":"storm","exposure":0.7,"shadow_extent":40}"#).unwrap();
    let mut frame = FramePacket::triangles(&[], [0.; 4]);
    frame.sky.time = 3.;
    p.apply_to_frame(&mut frame);
    assert_eq!(frame.sky.time, 3.);
    assert!(matches!(frame.sky.weather.mode, WeatherMode::Storm));
    assert_eq!(frame.sky.weather.rain_intensity, 0.25);
    assert_eq!(frame.lighting.direction, Vec3::X);
    assert_eq!(frame.lighting.shadow_extent, 40.);
    assert_eq!(frame.optics.exposure, 0.7);
}

#[test]
fn smoke_loft_decelerates_while_particle_roll_replays() {
    let recipe = VfxRecipe::from_json(r#"{"layers":[{
        "type":"volumetric_plume","kind":"smoke","count":2,"lifetime":4,
        "spread":0,"upward_loft":4,"min_deck_clearance":0,"radius":[[0,0.1]],
        "opacity":[[0,1]],"tint":[1,1,1]
    }]}"#).unwrap();
    let samples = [0., 0.5, 1., 1.5].map(|t| emit(&recipe, t, 91));
    let y = samples.each_ref().map(|fx| fx.billboards[0].center.y);
    for t in 0..3 {
        assert!(y[t+1] > y[t]);
    }
    let velocity_ratio = (-1.35_f32 * 0.5).exp();
    for w in y.windows(3) {
        assert!(((w[2] - w[1]) / (w[1] - w[0]) - velocity_ratio).abs() < 1e-5);
    }
    let initial = &samples[0].billboards;
    assert_ne!(initial[0].rotation, initial[1].rotation);
    for (j, fx) in samples.iter().enumerate() {
        for (p, birth) in fx.billboards.iter().zip(initial) {
            assert_eq!(p.rotation, birth.rotation);
            assert!((p.age - j as f32 * 0.5 / 4. * 0.72).abs() < 1e-6);
        }
    }
}

#[test]
fn celestial_preset_defaults_and_bounds() {
    let mut frame = FramePacket::triangles(&[], [0.; 4]);
    let old = EnvironmentPreset::from_json("{}").unwrap();
    old.apply_to_frame(&mut frame);
    assert_eq!(frame.sky.celestial_strength, 0.);
    assert_eq!(frame.sky.celestial_color, Vec3::ZERO);
    assert_eq!(frame.sky.ambient_scale, 1.);
    let custom = EnvironmentPreset::from_json(r#"{"celestial_radius":0.5,"ambient_scale":0,"celestial_strength":3,"celestial_color":[1,0.2,0.4]}"#).unwrap();
    custom.apply_to_frame(&mut frame);
    assert_eq!(frame.sky.ambient_scale, 0.);
    assert_eq!(frame.sky.celestial_radius, 0.25);
    assert_eq!(frame.sky.celestial_strength, 3.);
    assert_eq!(frame.sky.celestial_color, Vec3::new(1., 0.2, 0.4));
    assert!(EnvironmentPreset::from_json(r#"{"ambient_scale":2.01}"#).is_err());
}
