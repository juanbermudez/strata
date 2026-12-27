//! Effect authoring tools. `crate::vfx` does the work, so these match `strata vfx`.
use super::{
    base::opt,
    session::{fail, inside, read_json},
    Session, ToolError, ToolResult,
};
use crate::vfx::{self, Shot};
use glam::Vec3;
use serde_json::{json, Value};
use std::path::Path;
use strata_render::vfx::{VfxRecipe, VfxSurface};

fn bad(detail: &str) -> ToolError {
    fail("invalid_arguments", None, detail)
}

/// The recipe text, given inline or as a project file.
fn source(s: &Session, a: &Value) -> Result<String, ToolError> {
    match (a.get("recipe"), opt::<String>(a, "file")?) {
        (Some(recipe), None) => Ok(recipe.to_string()),
        (None, Some(rel)) => {
            read_json::<Value>(&inside(s.root(), &rel)?, &rel).map(|v| v.to_string())
        }
        _ => Err(bad(
            "Give either recipe (an object) or file (a project path).",
        )),
    }
}

pub fn list(s: &mut Session, a: &Value) -> ToolResult {
    let dir = opt::<String>(a, "dir")?.unwrap_or_else(|| "assets/vfx".into());
    let effects = vfx::list(&inside(s.root(), &dir)?).map_err(|e| bad(&e))?;
    Ok(json!({"dir": dir, "effects": effects}))
}

pub fn schema(_: &mut Session, a: &Value) -> ToolResult {
    vfx::schema(opt::<String>(a, "layer")?.as_deref()).map_err(|e| bad(&e))
}

pub fn check(s: &mut Session, a: &Value) -> ToolResult {
    Ok(vfx::check(&source(s, a)?))
}

pub fn render(s: &mut Session, a: &Value) -> ToolResult {
    let recipe = VfxRecipe::from_json(&source(s, a)?).map_err(|e| bad(&e))?;
    let mut shot = Shot::new(recipe);
    let root = s.root().to_owned();
    let mut outputs = [None, None];
    for (slot, key, ext) in [(0, "sheet", "png"), (1, "clip", "mp4")] {
        let Some(rel) = opt::<String>(a, key)? else {
            continue;
        };
        if Path::new(&rel)
            .extension()
            .is_none_or(|e| !e.eq_ignore_ascii_case(ext))
        {
            return Err(bad(&format!("{key} must end in .{ext}.")));
        }
        outputs[slot] = Some((rel.clone(), inside(&root, &rel)?));
    }
    shot.sheet = outputs[0].as_ref().map(|o| o.1.clone());
    shot.clip = outputs[1].as_ref().map(|o| o.1.clone());
    shot.cost = opt(a, "cost")?.unwrap_or(false);
    if shot.sheet.is_none() && shot.clip.is_none() && !shot.cost {
        return Err(bad("Ask for a sheet, a clip or cost."));
    }
    for (slot, key) in [(&mut shot.camera, "camera"), (&mut shot.light, "light")] {
        if let Some(v) = opt::<String>(a, key)? {
            *slot = v;
        }
    }
    let wetness = opt::<f32>(a, "wetness")?.unwrap_or(0.).clamp(0., 1.);
    let surface = opt::<String>(a, "surface")?.unwrap_or_else(|| "soil".into());
    shot.surface = VfxSurface::of(vfx::material(&surface).map_err(|e| bad(&e))?, wetness);
    shot.strength = opt::<f32>(a, "strength")?.unwrap_or(1.).clamp(0., 20.);
    shot.seconds = opt(a, "seconds")?;
    shot.times = opt(a, "times")?.unwrap_or_default();
    shot.seed = opt(a, "seed")?.unwrap_or(shot.seed);
    for (slot, key) in [
        (&mut shot.at, "at"),
        (&mut shot.direction, "direction"),
        (&mut shot.velocity, "velocity"),
    ] {
        if let Some(v) = opt::<[f32; 3]>(a, key)? {
            *slot = Vec3::from(v);
        }
    }
    shot.sheets = match opt::<String>(a, "sheets")? {
        Some(rel) => Some(inside(&root, &rel)?),
        None => vfx::find_sheets(&root),
    };
    let mut report = vfx::render(&shot).map_err(|e| bad(&e))?;
    for (key, output) in ["sheet", "clip"].into_iter().zip(outputs) {
        if let Some((rel, _)) = output {
            report[key] = json!(rel);
        }
    }
    Ok(report)
}
