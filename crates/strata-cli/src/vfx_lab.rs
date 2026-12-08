use crate::stage::*;
use glam::Vec3;
use image::RgbaImage;
use strata_render::{
    vfx::{Emitter, VfxEmitOut, VfxRecipe},
    TonemapMode,
};

fn parse_tonemap(s: &str) -> Result<TonemapMode, String> {
    match s {
        "aces" => Ok(TonemapMode::Aces),
        "agx" => Ok(TonemapMode::Agx),
        "agx-punchy" | "agx_punchy" => Ok(TonemapMode::AgxPunchy),
        _ => Err(format!("unknown tonemap mode {s} (expected aces|agx|agx-punchy)")),
    }
}

pub fn run(mut args: &[&str]) -> Result<(), String> {
    let mut recipe = None;
    let mut output = None;
    let mut tonemap = None;
    while !args.is_empty() {
        args = match args {
            ["--out", file, rest @ ..] if output.is_none() => {
                output = Some(*file);
                rest
            }
            ["--tonemap", mode, rest @ ..] if tonemap.is_none() => {
                tonemap = Some(parse_tonemap(mode)?);
                rest
            }
            ["--builtin", name, rest @ ..] if recipe.is_none() => {
                recipe = Some(match *name {
                    "energy-beam" => VfxRecipe::sample_energy_beam(),
                    "detonation" => VfxRecipe::sample_detonation(),
                    _ => return Err(format!("unknown recipe {name}")),
                });
                rest
            }
            [file, rest @ ..] if recipe.is_none() && !file.starts_with('-') => {
                let json = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
                recipe = Some(VfxRecipe::from_json(&json)?);
                rest
            }
            _ => return Err(crate::USAGE.into()),
        }
    }
    let recipe = recipe.ok_or("missing recipe")?;
    let output = output.ok_or("missing --out")?;
    let stage = Stage::open()?;
    let length = recipe
        .layers
        .iter()
        .filter_map(|l| match &l.emitter {
            Emitter::BeamRibbon(b) => Some(b.length),
            _ => None,
        })
        .fold(0., f32::max);
    let axis = Vec3::new(0.96, 0.06, 0.27).normalize();
    let height = if length > 0. { 1.45 } else { 0.27 };
    let origin = Vec3::Y * height - axis * length * 0.5;
    let target = Vec3::Y * 1.45;
    let camera = camera(
        target + Vec3::new(2.8, 1.35, 6.2) * (length / 6.8).max(1.),
        target,
    );
    let mut sheet = RgbaImage::new(3 * W, 2 * H);
    let times = if length > 0. {
        [0.01, 0.04, 0.08, 0.16, 0.30, 0.50]
    } else {
        [0.02, 0.08, 0.16, 0.28, 0.48, 0.78]
    };
    for (i, t) in times.into_iter().enumerate() {
        let mut fx = VfxEmitOut::default();
        recipe.evaluate(t, origin, axis, 0., 37, &mut fx);
        fx.lights.extend(
            stage
                .lights
                .into_iter()
                .take(32usize.saturating_sub(fx.lights.len())),
        );
        let mut frame = stage.frame(camera, t);
        if let Some(tm) = tonemap {
            frame.optics.tonemap = tm;
        }
        fx.apply_to_frame(&mut frame);
        stage.tile(&frame, &mut sheet, i as u32)?;
    }
    save(&sheet, output)
}
