//! `strata vfx`: everything needed to write an effect without reading engine code.
//! The same functions back the `vfx_*` agent tools.
use crate::vfx_stage::{Range, LIGHTS};
use glam::Vec3;
use image::{imageops, RgbaImage};
use serde_json::{json, Value};
use std::{
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Instant,
};
use strata_render::{
    device::FrameTarget,
    vfx::{
        schema::{advise_recipe, check_recipe, describe, VfxProblem, MATERIALS},
        Emitter, ParticleSprite, PlumeKind, VfxEmitOut, VfxMaterial, VfxPlay, VfxRecipe,
        VfxSurface,
    },
    CameraDesc, FramePacket, TonemapMode,
};

pub const USAGE: &str = "usage: strata vfx list [DIR] | schema [LAYER_TYPE] | check FILE | render FILE --out SHEET.png [--clip CLIP.mp4] [--camera auto|near|wide|low|top|X,Y,Z:TX,TY,TZ] [--light day|overcast|dusk|night] [--surface soil|mud|sand|rock|concrete|metal|wood|foliage|snow|water] [--wetness 0-1] [--strength N] [--seconds N] [--times T,T,...] [--at X,Y,Z] [--direction X,Y,Z] [--velocity X,Y,Z] [--seed N] [--sheets DIR] [--tonemap aces|agx|agx-punchy] [--cost]";

const W: u32 = 960;
const H: u32 = 540;
const CELL: [u32; 2] = [640, 360];
/// Frame size that `--cost` times.
const COST_SIZE: [u32; 2] = [1920, 1080];
const FPS: f32 = 60.;
/// Empty scene before the effect, so its first frame is not the clip's first frame.
const LEAD_SEC: f32 = 0.2;

pub struct Shot {
    pub recipe: VfxRecipe,
    pub sheet: Option<PathBuf>,
    pub clip: Option<PathBuf>,
    pub camera: String,
    pub light: String,
    pub surface: VfxSurface,
    pub strength: f32,
    pub seconds: Option<f32>,
    pub times: Vec<f32>,
    pub at: Vec3,
    pub direction: Vec3,
    pub velocity: Vec3,
    pub seed: u64,
    pub sheets: Option<PathBuf>,
    pub tonemap: Option<TonemapMode>,
    pub cost: bool,
}

impl Shot {
    pub fn new(recipe: VfxRecipe) -> Self {
        Self {
            recipe,
            sheet: None,
            clip: None,
            camera: "auto".into(),
            light: "day".into(),
            surface: VfxSurface::default(),
            strength: 1.,
            seconds: None,
            times: vec![],
            at: Vec3::Y * 0.05,
            direction: Vec3::Y,
            velocity: Vec3::ZERO,
            seed: 37,
            sheets: None,
            tonemap: None,
            cost: false,
        }
    }
}

fn numbers<const N: usize>(s: &str) -> Result<[f32; N], String> {
    let v: Vec<f32> = s
        .split(',')
        .map(|x| x.trim().parse::<f32>().ok().filter(|x| x.is_finite()))
        .collect::<Option<_>>()
        .ok_or_else(|| format!("\"{s}\" is not {N} numbers with commas"))?;
    v.try_into()
        .map_err(|_| format!("\"{s}\" is not {N} numbers with commas"))
}

fn vector(s: &str) -> Result<Vec3, String> {
    numbers::<3>(s).map(Vec3::from)
}

pub fn material(name: &str) -> Result<VfxMaterial, String> {
    serde_json::from_value(json!(name)).map_err(|_| {
        format!(
            "no surface \"{name}\". Use one of {}.",
            MATERIALS.join(", ")
        )
    })
}

pub fn problems_json(list: &[VfxProblem]) -> Value {
    list.iter()
        .map(|p| json!({"path": p.path, "problem": p.problem, "fix": p.fix}))
        .collect()
}

/// How far the slow, visible part of the effect reaches.
fn extent(recipe: &VfxRecipe, strength: f32) -> f32 {
    let reach = recipe.layers.iter().map(|l| match &l.emitter {
        // Sparks and rubble fly far past the part worth framing.
        Emitter::Particles(p)
            if matches!(p.sprite, ParticleSprite::Spark | ParticleSprite::Chunk) =>
        {
            0.5 + 0.05 * p.speed[1]
        }
        Emitter::Particles(p) => {
            let air = if p.drag > 0. {
                p.life[1].min(1. / p.drag)
            } else {
                p.life[1].min(0.35)
            };
            let puff = p.size[1] * p.size_over_life.0.iter().map(|k| k[1]).fold(0., f32::max);
            p.spawn_radius + 0.4 * p.speed[1] * air + 0.6 * puff
        }
        Emitter::VolumetricPlume(p)
            if !matches!(p.kind, PlumeKind::ShockDisc | PlumeKind::HeatHaze) =>
        {
            p.spread + p.radius.0.iter().map(|k| k[1]).fold(0., f32::max)
        }
        Emitter::FogVolume(v) => {
            v.size.max_element() * v.size_over_life.0.iter().map(|k| k[1]).fold(0., f32::max)
        }
        Emitter::ShockRing(r) => r.end_radius,
        Emitter::PressureFront(p) => p.end_radius,
        Emitter::BeamRibbon(b) => b.length * 0.5,
        _ => 0.5,
    });
    reach.fold(0.5, f32::max) * strength.sqrt()
}

fn camera(shot: &Shot) -> Result<CameraDesc, String> {
    let r = extent(&shot.recipe, shot.strength).clamp(0.6, 24.);
    let look = |eye: Vec3, target: Vec3| {
        CameraDesc::perspective(eye, target, 0.72, W as f32 / H as f32, 0.05, 600.)
    };
    let mid = shot.at + shot.direction.normalize_or(Vec3::Y) * r * 0.35;
    let orbit = |distance: f32, height: f32| {
        look(
            mid + Vec3::new(0.42, height, 0.9).normalize() * distance,
            mid,
        )
    };
    Ok(match shot.camera.as_str() {
        "auto" => orbit((r * 2.4).max(3.), 0.28),
        "near" => orbit((r * 1.3).max(1.6), 0.2),
        "wide" => orbit((r * 5.).max(12.), 0.3),
        "low" => {
            let mut c = mid + Vec3::new(-0.3, 0., 0.95) * (r * 2.8).max(3.);
            c.y = 0.35;
            look(c, mid)
        }
        "top" => look(mid + Vec3::new(0.02, 1., 0.25) * (r * 3.).max(4.), mid),
        free => {
            let (eye, target) = free.split_once(':').ok_or_else(|| {
                format!("no camera \"{free}\". Use auto, near, wide, low, top or X,Y,Z:TX,TY,TZ.")
            })?;
            look(vector(eye)?, vector(target)?)
        }
    })
}

struct Clip {
    encoder: std::process::Child,
    path: PathBuf,
}

impl Clip {
    fn open(path: &Path) -> Result<Self, String> {
        let encoder = Command::new("ffmpeg")
            .args([
                "-y",
                "-loglevel",
                "error",
                "-f",
                "rawvideo",
                "-pix_fmt",
                "rgba",
            ])
            .args(["-s", &format!("{W}x{H}"), "-r", &FPS.to_string(), "-i", "-"])
            .args([
                "-c:v",
                "libx264",
                "-crf",
                "18",
                "-pix_fmt",
                "yuv420p",
                "-movflags",
                "+faststart",
            ])
            .arg(path)
            .stdin(Stdio::piped())
            .spawn()
            .map_err(|e| format!("ffmpeg is needed for --clip: {e}"))?;
        Ok(Self {
            encoder,
            path: path.to_owned(),
        })
    }
    fn push(&mut self, pixels: &[u8]) -> Result<(), String> {
        let pipe = self
            .encoder
            .stdin
            .as_mut()
            .ok_or("ffmpeg closed its input")?;
        pipe.write_all(pixels).map_err(|e| format!("ffmpeg: {e}"))
    }
    fn finish(mut self) -> Result<(), String> {
        drop(self.encoder.stdin.take());
        let status = self.encoder.wait().map_err(|e| e.to_string())?;
        status
            .success()
            .then_some(())
            .ok_or_else(|| format!("ffmpeg could not write {}", self.path.display()))
    }
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// Play the effect from its first moment at 60 frames a second, keeping what was asked for.
pub fn render(shot: &Shot) -> Result<Value, String> {
    let range = Range::open(&shot.light, shot.surface, shot.sheets.as_deref())?;
    let camera = camera(shot)?;
    let life = shot.recipe.duration();
    let seconds = shot.seconds.unwrap_or(life.min(6.)).clamp(0.05, 30.);
    // Early moments change fastest, so the sheet looks at them more closely.
    let times = if shot.times.is_empty() {
        [0.012, 0.04, 0.1, 0.2, 0.34, 0.5, 0.7, 0.93]
            .map(|u: f32| u * seconds)
            .into()
    } else {
        shot.times.clone()
    };
    if let Some(t) = times.iter().find(|t| !(0. ..=30.).contains(*t)) {
        return Err(format!("time {t} is outside 0 to 30 seconds"));
    }
    let frames = |t: f32| (t * FPS).round() as i32;
    let last = frames(times.iter().copied().fold(seconds, f32::max));
    let cells: Vec<i32> = times.iter().map(|t| frames(*t)).collect();
    let cols = 4.min(cells.len() as u32);
    let rows = (cells.len() as u32).div_ceil(cols);
    let mut sheet = RgbaImage::new(cols * CELL[0], rows * CELL[1]);
    let mut clip = shot.clip.as_deref().map(Clip::open).transpose()?;
    let mut cost = Vec::new();
    // A second copy of the range without the effect, timed right beside each sample, so a busy
    // GPU slows both.
    let bare = match shot.cost {
        true => Some(Range::open(
            &shot.light,
            shot.surface,
            shot.sheets.as_deref(),
        )?),
        false => None,
    };
    let (mut most_lights, mut most_sprites) = (0, 0);
    let base_time = 20.;
    for i in -frames(LEAD_SEC)..=last {
        let t = i as f32 / FPS;
        let mut out = VfxEmitOut::default();
        if t >= 0. {
            shot.recipe.play(
                &VfxPlay {
                    time: t,
                    origin: shot.at + shot.velocity * t,
                    direction: shot.direction,
                    velocity: shot.velocity,
                    floor_y: 0.,
                    seed: shot.seed,
                    strength: shot.strength,
                    surface: shot.surface,
                },
                &mut out,
            );
        }
        most_lights = most_lights.max(out.lights.len());
        most_sprites = most_sprites.max(out.billboards.len() + out.beams.len());
        out.lights.truncate(32);
        let mut frame = range.frame(camera, base_time + t);
        if let Some(mode) = shot.tonemap {
            frame.optics.tonemap = mode;
        }
        out.apply_to_frame(&mut frame);
        let wanted = cells.contains(&i);
        let pixels = range.gpu.render_offscreen_rgba(&frame, W, H)?;
        if let Some(clip) = &mut clip {
            clip.push(&pixels)?;
        }
        if wanted {
            let img = RgbaImage::from_raw(W, H, pixels).ok_or("invalid readback size")?;
            let small = imageops::resize(&img, CELL[0], CELL[1], imageops::FilterType::Triangle);
            for (n, _) in cells.iter().enumerate().filter(|(_, c)| **c == i) {
                let n = n as u32;
                imageops::replace(
                    &mut sheet,
                    &small,
                    i64::from(n % cols * CELL[0]),
                    i64::from(n / cols * CELL[1]),
                );
            }
            if let Some(bare) = &bare {
                let mut empty = bare.frame(camera, base_time + t);
                empty.optics.tonemap = frame.optics.tonemap;
                cost.push((t, added_ms(&range, &frame, bare, &empty)?));
            }
        }
    }
    if let Some(clip) = clip {
        clip.finish()?;
    }
    if let Some(path) = &shot.sheet {
        crate::stage::save(&sheet, path.to_str().ok_or("output path is not text")?)?;
    }
    let born: u32 = shot
        .recipe
        .layers
        .iter()
        .filter_map(|l| match &l.emitter {
            Emitter::Particles(p) => Some((p.peak_alive(l.lifetime) as f32 * shot.strength) as u32),
            _ => None,
        })
        .sum();
    let round = |v: f64| (v * 1000.).round() / 1000.;
    let mut report = json!({
        "seconds": seconds,
        "sheet_times": times,
        "sheet_layout": format!("{cols} columns, {rows} rows, left to right then down"),
        "light": shot.light,
        "camera": shot.camera,
        "peak": {"particles": born, "lights": most_lights, "sprites_and_beams": most_sprites},
        "advice": problems_json(&advise_recipe(&shot.recipe)),
    });
    for (key, path) in [("sheet", &shot.sheet), ("clip", &shot.clip)] {
        if let Some(p) = path {
            report[key] = json!(p.display().to_string());
        }
    }
    if shot.cost {
        let worst = cost.iter().map(|c| c.1[0]).fold(0., f64::max);
        report["cost"] = json!({
            "what": format!("milliseconds added to a {}x{} frame from this camera on {}. Close cameras cost more. Differences under 0.2 are noise.", COST_SIZE[0], COST_SIZE[1], range.gpu.telemetry().adapter_name),
            "scene_without_effect_ms": round(median(cost.iter().map(|c| c.1[1]).collect())),
            "added_ms": cost.iter().map(|(t, ms)| json!({"time": round(f64::from(*t)), "ms": round(ms[0])})).collect::<Vec<_>>(),
            "worst_ms": round(worst),
        });
    }
    if shot.sheets.is_none() {
        report["note"] = json!("Smoke and fire use plain built-in sheets. Pass sheets (a folder with explo*_rlt.png, explo*_bbf.png, explo*_fire.png, smoke*_rlt.png, smoke*_bbf.png) to see the game's.");
    }
    Ok(report)
}

/// Milliseconds per 1080p frame that `frame` costs over `empty`, and what `empty` costs.
///
/// Timed from a batch of whole frames. GPU pass timestamps read zero here on a tiled GPU,
/// because the passes between the two markers overlap them.
fn added_ms(
    range: &Range,
    frame: &FramePacket,
    bare: &Range,
    empty: &FramePacket,
) -> Result<[f64; 2], String> {
    const BATCH: usize = 8;
    let batch = |r: &Range, f: &FramePacket, target: &FrameTarget| {
        let start = Instant::now();
        for _ in 1..BATCH {
            r.gpu.submit_frame(f, target)?;
        }
        r.gpu.wait_frame(r.gpu.submit_frame(f, target)?);
        Ok::<_, String>(start.elapsed().as_secs_f64() * 1000. / BATCH as f64)
    };
    let [w, h] = COST_SIZE;
    let targets = [
        bare.gpu.create_frame_target(w, h)?,
        range.gpu.create_frame_target(w, h)?,
    ];
    batch(range, frame, &targets[1])?;
    let mut added = Vec::new();
    let mut base = Vec::new();
    for _ in 0..7 {
        let without = batch(bare, empty, &targets[0])?;
        added.push(batch(range, frame, &targets[1])? - without);
        base.push(without);
    }
    Ok([median(added), median(base)])
}

/// The folder of light sheets nearest to a recipe, if the project ships one.
pub fn find_sheets(near: &Path) -> Option<PathBuf> {
    near.ancestors()
        .flat_map(|d| [d.join("vfx_pyro"), d.join("assets/vfx_pyro")])
        .find(|d| d.is_dir())
}

pub fn list(dir: &Path) -> Result<Value, String> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.to_string_lossy().ends_with(".vfx.json"))
        .collect();
    files.sort();
    files
        .iter()
        .map(|path| {
            let json =
                std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            let name = name.trim_end_matches(".vfx.json");
            Ok(match VfxRecipe::from_json(&json) {
                Ok(r) => {
                    let value = serde_json::to_value(&r).map_err(|e| e.to_string())?;
                    let layers: Vec<String> = value["layers"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|l| {
                            let detail = l.get("sprite").or(l.get("kind")).and_then(Value::as_str);
                            let kind = l["type"].as_str().unwrap_or_default();
                            detail.map_or(kind.into(), |d| format!("{kind}:{d}"))
                        })
                        .collect();
                    json!({"name": name, "seconds": r.duration(), "layers": layers})
                }
                Err(e) => json!({"name": name, "error": e}),
            })
        })
        .collect()
}

pub fn check(json: &str) -> Value {
    let problems = check_recipe(json);
    let recipe = VfxRecipe::from_json(json);
    json!({
        "ok": recipe.is_ok(),
        "problems": problems_json(&problems),
        "advice": recipe.map_or(json!([]), |r| problems_json(&advise_recipe(&r))),
    })
}

pub fn schema(layer: Option<&str>) -> Result<Value, String> {
    let mut out = describe(layer)?;
    if layer.is_none() {
        out["steps"] = json!([
            "strata vfx schema particles   shows every setting with ranges and a working example",
            "write my_effect.vfx.json",
            "strata vfx check my_effect.vfx.json",
            "strata vfx render my_effect.vfx.json --out sheet.png --clip clip.mp4 --cost",
            "open sheet.png, fix the worst flaw, render again",
        ]);
        out["test_range"] = json!("Effects play at 0,0.05,0 on open ground, pointing up. To hit the wall, use at 0,1.6,-4.78 with direction 0,0,1. The red post is 1.8 m tall. Check a wide camera too: a game sees most effects from 10 to 60 m.");
        out["render_choices"] = json!({
            "camera": ["auto", "near", "wide", "low", "top", "X,Y,Z:TX,TY,TZ"],
            "light": LIGHTS.iter().map(|l| l.0).collect::<Vec<_>>(),
            "surface": MATERIALS,
        });
    }
    Ok(out)
}

pub fn tonemap(s: &str) -> Result<TonemapMode, String> {
    match s {
        "aces" => Ok(TonemapMode::Aces),
        "agx" => Ok(TonemapMode::Agx),
        "agx-punchy" | "agx_punchy" => Ok(TonemapMode::AgxPunchy),
        _ => Err(format!(
            "unknown tonemap mode {s} (expected aces|agx|agx-punchy)"
        )),
    }
}

fn load(file: &str) -> Result<VfxRecipe, String> {
    let json = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
    VfxRecipe::from_json(&json).map_err(|e| format!("{file}\n{e}"))
}

pub fn run(args: &[&str]) -> Result<(), String> {
    let report = match args {
        ["list"] => list(Path::new("assets/vfx")).or_else(|_| list(Path::new(".")))?,
        ["list", dir] => list(Path::new(dir))?,
        ["schema"] => schema(None)?,
        ["schema", layer] => schema(Some(layer))?,
        ["check", file] => {
            let json = std::fs::read_to_string(file).map_err(|e| format!("{file}: {e}"))?;
            let report = check(&json);
            if report["ok"] != true {
                println!("{report:#}");
                return Err(format!("{file} has problems"));
            }
            report
        }
        ["render", file, rest @ ..] => {
            let mut shot = Shot::new(load(file)?);
            shot.sheets = Path::new(file)
                .canonicalize()
                .ok()
                .and_then(|p| find_sheets(&p))
                .or_else(|| find_sheets(Path::new(".")));
            options(&mut shot, rest)?;
            if shot.sheet.is_none() && shot.clip.is_none() && !shot.cost {
                return Err(format!(
                    "nothing to do. Add --out, --clip or --cost.\n{USAGE}"
                ));
            }
            render(&shot)?
        }
        _ => return Err(USAGE.into()),
    };
    println!("{report:#}");
    Ok(())
}

fn options(shot: &mut Shot, mut args: &[&str]) -> Result<(), String> {
    while let [flag, rest @ ..] = args {
        if *flag == "--cost" {
            shot.cost = true;
            args = rest;
            continue;
        }
        let [value, rest @ ..] = rest else {
            return Err(format!("{flag} needs a value.\n{USAGE}"));
        };
        let number = || numbers::<1>(value).map(|v| v[0]);
        match *flag {
            "--out" => shot.sheet = Some(value.into()),
            "--clip" => shot.clip = Some(value.into()),
            "--camera" => shot.camera = (*value).into(),
            "--light" => shot.light = (*value).into(),
            "--surface" => shot.surface = VfxSurface::of(material(value)?, shot.surface.wetness),
            "--wetness" => shot.surface.wetness = number()?.clamp(0., 1.),
            "--strength" => shot.strength = number()?.clamp(0., 20.),
            "--seconds" => shot.seconds = Some(number()?),
            "--times" => {
                shot.times = value
                    .split(',')
                    .map(|t| numbers::<1>(t).map(|v| v[0]))
                    .collect::<Result<_, _>>()?
            }
            "--at" => shot.at = vector(value)?,
            "--direction" => shot.direction = vector(value)?,
            "--velocity" => shot.velocity = vector(value)?,
            "--seed" => shot.seed = value.parse().map_err(|_| "--seed needs a whole number")?,
            "--sheets" => shot.sheets = Some(value.into()),
            "--tonemap" => shot.tonemap = Some(tonemap(value)?),
            _ => return Err(format!("unknown option {flag}.\n{USAGE}")),
        }
        args = rest;
    }
    Ok(())
}
