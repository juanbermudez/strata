use std::{
    f32::consts::{FRAC_PI_2, PI, TAU},
    fs,
    path::Path,
};

use glam::{Mat4, Vec3};
use strata_app::{
    ArcGeometry, FontFace, LineStyle, RadarContact, Rect, Rgba, SchematicState, SingleUiSurface,
    SvgSchematicEngine, VectorCanvas,
};
use strata_render::{
    geometry::MeshBuilder, CameraDesc, FramePacket, LightingParams, MaterialDesc, OpticsParams,
    PointLight3D, PoseInstance80B, SkyAtmosphereParams, SpotlightDesc, UiOverlayQuad,
    UiSurfaceStyle, WeatherMode, WeatherParams, WgpuRenderer,
};

const BASE_W: f32 = 1280.0;
const BASE_H: f32 = 720.0;

// Palette — 100% engine-neutral military/industrial tactical styling.
const GUNMETAL_TOP: Rgba = [42, 51, 62, 246];
const GUNMETAL_BOT: Rgba = [17, 22, 29, 252];
const GUNMETAL_BORDER: Rgba = [86, 106, 126, 235];
const GUNMETAL_HIGHLIGHT: Rgba = [164, 198, 220, 180];
const BAY_TOP: Rgba = [24, 31, 39, 248];
const BAY_BOT: Rgba = [11, 15, 20, 252];
const CYAN: Rgba = [52, 226, 212, 255];
const ICE_CYAN: Rgba = [138, 248, 242, 255];
const AMBER: Rgba = [248, 174, 46, 255];
const CRIMSON: Rgba = [242, 66, 56, 255];
const EMERALD: Rgba = [64, 224, 136, 255];
const STEEL_TEXT: Rgba = [168, 192, 210, 235];
const WHITE_INK: Rgba = [238, 246, 252, 255];

const THERMAL_STOPS: [(f32, Rgba); 4] = [
    (0.0, [44, 218, 204, 255]),
    (0.45, [92, 226, 134, 255]),
    (0.75, [248, 174, 46, 255]),
    (1.0, [242, 62, 54, 255]),
];

const SCHEMATIC_SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 320 132" width="320" height="132">
  <g stroke-linecap="round" stroke-linejoin="round">
    <!-- Background subtle blueprint crosshairs -->
    <line x1="16" y1="66" x2="304" y2="66" stroke="#183842" stroke-width="1"/>
    <line x1="110" y1="10" x2="110" y2="122" stroke="#183842" stroke-width="1"/>

    <!-- Outer articulated chassis wireframe -->
    <g id="frame">
      <polygon points="84,22 136,22 152,38 152,82 136,98 84,98 68,82 68,38" fill="#103638" fill-opacity="0.45" stroke="#44e0c8" stroke-width="2"/>
      <polygon points="94,32 126,32 136,42 136,74 126,84 94,84 84,74 84,42" fill="none" stroke="#44e0c8" stroke-width="1.2"/>
      <line x1="84" y1="22" x2="94" y2="32" stroke="#44e0c8" stroke-width="1.2"/>
      <line x1="136" y1="22" x2="126" y2="32" stroke="#44e0c8" stroke-width="1.2"/>
      <line x1="136" y1="98" x2="126" y2="84" stroke="#44e0c8" stroke-width="1.2"/>
      <line x1="84" y1="98" x2="94" y2="84" stroke="#44e0c8" stroke-width="1.2"/>
    </g>

    <!-- Reactor core hexagon -->
    <g id="core">
      <polygon points="110,40 124,49 124,67 110,76 96,67 96,49" fill="#26b8a8" fill-opacity="0.42" stroke="#7ef4ec" stroke-width="1.8"/>
      <circle cx="110" cy="58" r="6" fill="#7ef4ec"/>
    </g>

    <!-- Port articulated actuator -->
    <g id="port_arm">
      <rect x="34" y="34" width="24" height="48" rx="3" fill="#225244" fill-opacity="0.45" stroke="#4ae4b8" stroke-width="1.8"/>
      <line x1="58" y1="48" x2="68" y2="48" stroke="#4ae4b8" stroke-width="2"/>
      <line x1="58" y1="68" x2="68" y2="68" stroke="#4ae4b8" stroke-width="2"/>
      <rect x="40" y="42" width="12" height="12" fill="#4ae4b8" fill-opacity="0.6"/>
      <rect x="40" y="60" width="12" height="14" fill="#4ae4b8" fill-opacity="0.35"/>
    </g>

    <!-- Starboard thermal stabilizer (tinted alert) -->
    <g id="starboard_arm">
      <rect x="162" y="34" width="24" height="48" rx="3" fill="#4a1816" fill-opacity="0.55" stroke="#f04c42" stroke-width="1.8"/>
      <line x1="152" y1="48" x2="162" y2="48" stroke="#f04c42" stroke-width="2"/>
      <line x1="152" y1="68" x2="162" y2="68" stroke="#f04c42" stroke-width="2"/>
      <rect x="168" y="42" width="12" height="12" fill="#f04c42" fill-opacity="0.72"/>
      <rect x="168" y="60" width="12" height="14" fill="#f04c42" fill-opacity="0.45"/>
    </g>

    <!-- Lower chassis struts -->
    <g id="struts">
      <polygon points="82,102 102,102 98,120 76,120" fill="#184244" fill-opacity="0.5" stroke="#44e0c8" stroke-width="1.6"/>
      <polygon points="118,102 138,102 144,120 122,120" fill="#184244" fill-opacity="0.5" stroke="#44e0c8" stroke-width="1.6"/>
    </g>

    <!-- Callout lines & embedded TTF SVG typography -->
    <polyline points="146,32 198,20 212,20" fill="none" stroke="#4ae2d0" stroke-width="1.1"/>
    <text x="216" y="24" font-family="Chakra Petch" font-weight="700" font-size="11" fill="#8ef8ee">FRAME 98%</text>

    <polyline points="124,54 198,54 212,54" fill="none" stroke="#f6ae30" stroke-width="1.1"/>
    <text x="216" y="58" font-family="IBM Plex Mono" font-weight="700" font-size="10.5" fill="#f8be52">CORE  74%</text>

    <polyline points="186,66 198,84 212,84" fill="none" stroke="#f2483e" stroke-width="1.1"/>
    <text x="216" y="88" font-family="IBM Plex Mono" font-weight="700" font-size="10.5" fill="#ff7066">STBD  46%</text>

    <text x="216" y="114" font-family="IBM Plex Mono" font-weight="500" font-size="9.5" fill="#7cb8c4">BUS: VECTOR SVG</text>
  </g>
</svg>"##;

pub fn run_ui_lab(mut args: &[&str]) -> Result<(), String> {
    let mut out_path: Option<String> = None;
    let mut width: u32 = 1280;
    let mut height: u32 = 720;

    while !args.is_empty() {
        args = match args {
            ["--out", path, rest @ ..] if out_path.is_none() => {
                out_path = Some((*path).to_owned());
                rest
            }
            ["--width", val, rest @ ..] => {
                width = val.parse().map_err(|_| "invalid --width")?;
                rest
            }
            ["--height", val, rest @ ..] => {
                height = val.parse().map_err(|_| "invalid --height")?;
                rest
            }
            _ => {
                return Err(
                    "usage: strata ui-lab --out <path.png> [--width 1280] [--height 720]".into(),
                );
            }
        };
    }

    let out = out_path.ok_or("ui-lab requires --out <path.png>")?;
    if width < 320 || height < 200 || width > 4096 || height > 4096 {
        return Err("ui-lab dimensions must be within 320..=4096 x 200..=4096".into());
    }

    let telemetry = render_showcase(Path::new(&out), width, height)?;
    println!(
        "ui-lab wrote {} ({}x{}, backend={}, msaa={}x, draws={}, frame_ms={:.2})",
        out,
        width,
        height,
        telemetry.backend_name,
        telemetry.msaa_samples,
        telemetry.draw_calls,
        telemetry.frame_ms
    );
    Ok(())
}

fn render_showcase(
    out_path: &Path,
    width: u32,
    height: u32,
) -> Result<strata_render::RenderTelemetry, String> {
    let mut gpu = WgpuRenderer::open()?;

    // 1. Build a moody 3D PBR architectural range backdrop rendered at 4x MSAA.
    let deck_mat = gpu.register_material(MaterialDesc {
        color: [0.06, 0.08, 0.10, 1.0],
        roughness: 0.24,
        metallic: 0.45,
        ..Default::default()
    })?;
    let tower_mat = gpu.register_material(MaterialDesc {
        color: [0.14, 0.17, 0.21, 1.0],
        roughness: 0.48,
        metallic: 0.68,
        ..Default::default()
    })?;
    let beacon_amber_mat = gpu.register_material(MaterialDesc {
        color: [0.95, 0.58, 0.14, 1.0],
        roughness: 0.25,
        metallic: 0.1,
        emission: Vec3::new(3.6, 1.75, 0.35),
        ..Default::default()
    })?;
    let beacon_cyan_mat = gpu.register_material(MaterialDesc {
        color: [0.18, 0.85, 0.82, 1.0],
        roughness: 0.25,
        metallic: 0.1,
        emission: Vec3::new(0.45, 2.4, 2.6),
        ..Default::default()
    })?;

    let mut deck_mesh = MeshBuilder::default();
    deck_mesh.add_beveled_box(Vec3::new(60.0, 0.4, 80.0), 0.05);
    let deck_h = gpu.register_mesh(deck_mesh, deck_mat)?;

    let mut pylon_mesh = MeshBuilder::default();
    pylon_mesh.add_beveled_box(Vec3::new(2.2, 11.5, 2.8), 0.18);
    let pylon_h = gpu.register_mesh(pylon_mesh, tower_mat)?;

    let mut gantry_mesh = MeshBuilder::default();
    gantry_mesh.add_beveled_box(Vec3::new(18.0, 1.2, 1.6), 0.14);
    let gantry_h = gpu.register_mesh(gantry_mesh, tower_mat)?;

    let mut beacon_mesh = MeshBuilder::default();
    beacon_mesh.add_beveled_box(Vec3::new(0.55, 1.6, 0.55), 0.06);
    let beacon_amber_h = gpu.register_mesh(beacon_mesh.clone(), beacon_amber_mat)?;
    let beacon_cyan_h = gpu.register_mesh(beacon_mesh, beacon_cyan_mat)?;

    let pose = |pos: Vec3, scale: Vec3| -> PoseInstance80B {
        let m = Mat4::from_translation(pos) * Mat4::from_scale(scale);
        let cols = m.to_cols_array_2d();
        PoseInstance80B {
            row0: [cols[0][0], cols[1][0], cols[2][0], cols[3][0]],
            row1: [cols[0][1], cols[1][1], cols[2][1], cols[3][1]],
            row2: [cols[0][2], cols[1][2], cols[2][2], cols[3][2]],
            ..Default::default()
        }
    };

    let poses = [
        // 0: wet range deck
        pose(Vec3::new(0.0, -0.2, -26.0), Vec3::ONE),
        // 1..=6: left & right range pylons receding into mist
        pose(Vec3::new(-9.5, 5.4, -18.0), Vec3::ONE),
        pose(Vec3::new(9.5, 5.4, -18.0), Vec3::ONE),
        pose(Vec3::new(-12.5, 6.2, -34.0), Vec3::new(1.15, 1.2, 1.15)),
        pose(Vec3::new(12.5, 6.2, -34.0), Vec3::new(1.15, 1.2, 1.15)),
        pose(Vec3::new(-6.0, 3.8, -48.0), Vec3::new(0.9, 0.8, 0.9)),
        pose(Vec3::new(6.0, 3.8, -48.0), Vec3::new(0.9, 0.8, 0.9)),
        // 7..=8: overhead range gantry crossbeams
        pose(Vec3::new(0.0, 10.6, -18.0), Vec3::ONE),
        pose(Vec3::new(0.0, 12.2, -34.0), Vec3::new(1.35, 1.0, 1.0)),
        // 9..=10: warm amber side range markers (clear of center sightline & HUD labels)
        pose(Vec3::new(-7.2, 2.0, -34.0), Vec3::new(0.65, 1.8, 0.65)),
        pose(Vec3::new(-8.3, 6.2, -17.2), Vec3::new(0.45, 2.0, 0.45)),
        // 11..=12: cool cyan perimeter guide beacons
        pose(Vec3::new(7.2, 2.0, -34.0), Vec3::new(0.65, 1.8, 0.65)),
        pose(Vec3::new(8.3, 6.2, -17.2), Vec3::new(0.45, 2.0, 0.45)),
    ];
    let mesh_ranges = [
        (deck_h, 0, 1),
        (pylon_h, 1, 6),
        (gantry_h, 7, 2),
        (beacon_amber_h, 9, 2),
        (beacon_cyan_h, 11, 2),
    ];
    let lights = [
        PointLight3D {
            position_radius: [0.0, 3.5, -30.5, 24.0],
            color_intensity: [1.0, 0.58, 0.20, 9.5],
            direction_cos: [0.0; 4],
        },
        PointLight3D {
            position_radius: [-7.5, 6.0, -16.5, 18.0],
            color_intensity: [1.0, 0.62, 0.22, 5.0],
            direction_cos: [0.0; 4],
        },
        PointLight3D {
            position_radius: [7.5, 6.0, -16.5, 18.0],
            color_intensity: [0.20, 0.85, 0.90, 5.5],
            direction_cos: [0.0; 4],
        },
    ];
    let spotlights = [
        SpotlightDesc {
            intensity: 0.0,
            inner_cone_ratio: 0.40,
            origin: Vec3::new(-8.0, 10.2, -17.8),
            direction: Vec3::new(0.28, -0.92, -0.25).normalize(),
            length: 14.0,
            end_radius: 4.2,
            color: Vec3::new(0.22, 0.78, 0.88),
            density: 0.28,
        },
        SpotlightDesc {
            intensity: 0.0,
            inner_cone_ratio: 0.40,
            origin: Vec3::new(8.0, 10.2, -17.8),
            direction: Vec3::new(-0.28, -0.92, -0.25).normalize(),
            length: 14.0,
            end_radius: 4.2,
            color: Vec3::new(0.95, 0.58, 0.22),
            density: 0.26,
        },
    ];

    // 2. Render each UI surface layer with real TrueType typography & AAA vector primitives.
    let header_canvas = render_top_header()?;
    let left_holo_canvas = render_left_holo_panel()?;
    let right_holo_canvas = render_right_holo_panel()?;
    let reticle_canvas = render_center_reticle()?;
    let console_canvas = render_lower_console()?;
    let crt_left_canvas = render_crt_schematic()?;
    let crt_right_canvas = render_crt_radar()?;

    let upload_styled = |gpu: &mut WgpuRenderer,
                         canvas: &VectorCanvas,
                         style: UiSurfaceStyle|
     -> Result<strata_render::TextureHandle, String> {
        let (cw, ch) = canvas.dimensions();
        let handle = gpu.upload_ui_rgba_texture(cw, ch, canvas.pixels())?;
        gpu.set_ui_texture_style(handle, style)?;
        Ok(handle)
    };

    let header_tex = upload_styled(&mut gpu, &header_canvas, UiSurfaceStyle::MetallicBezel)?;
    let left_holo_tex = upload_styled(
        &mut gpu,
        &left_holo_canvas,
        UiSurfaceStyle::HolographicGlass,
    )?;
    let right_holo_tex = upload_styled(
        &mut gpu,
        &right_holo_canvas,
        UiSurfaceStyle::HolographicGlass,
    )?;
    let reticle_tex = upload_styled(&mut gpu, &reticle_canvas, UiSurfaceStyle::Standard)?;
    let console_tex = upload_styled(&mut gpu, &console_canvas, UiSurfaceStyle::MetallicBezel)?;
    let crt_left_tex = upload_styled(&mut gpu, &crt_left_canvas, UiSurfaceStyle::CrtPhosphor)?;
    let crt_right_tex = upload_styled(&mut gpu, &crt_right_canvas, UiSurfaceStyle::CrtPhosphor)?;

    let overlays = [
        // Top floating gunmetal compass header
        UiOverlayQuad::new([0.0, 0.0, 1.0, 82.0 / BASE_H], header_tex, [1.0; 4]),
        // Left holographic telemetry + keycap card
        UiOverlayQuad::new(
            [24.0 / BASE_W, 96.0 / BASE_H, 286.0 / BASE_W, 326.0 / BASE_H],
            left_holo_tex,
            [1.0; 4],
        ),
        // Right holographic M-PAD + 3-tier node graph
        UiOverlayQuad::new(
            [
                942.0 / BASE_W,
                96.0 / BASE_H,
                314.0 / BASE_W,
                326.0 / BASE_H,
            ],
            right_holo_tex,
            [1.0; 4],
        ),
        // Center dynamic aiming reticle
        UiOverlayQuad::new(
            [
                448.0 / BASE_W,
                148.0 / BASE_H,
                384.0 / BASE_W,
                268.0 / BASE_H,
            ],
            reticle_tex,
            [1.0; 4],
        ),
        // Lower 3-bay armored beveled console
        UiOverlayQuad::new(
            [0.0, 436.0 / BASE_H, 1.0, 284.0 / BASE_H],
            console_tex,
            [1.0; 4],
        ),
        // Left Bay CRT schematic (GPU CrtPhosphor)
        UiOverlayQuad::new(
            [
                30.0 / BASE_W,
                (436.0 + 40.0) / BASE_H,
                368.0 / BASE_W,
                156.0 / BASE_H,
            ],
            crt_left_tex,
            [1.0; 4],
        ),
        // Right Bay CRT tactical radar (GPU CrtPhosphor)
        UiOverlayQuad::new(
            [
                882.0 / BASE_W,
                (436.0 + 40.0) / BASE_H,
                368.0 / BASE_W,
                188.0 / BASE_H,
            ],
            crt_right_tex,
            [1.0; 4],
        ),
    ];

    let aspect = width as f32 / height as f32;
    let camera = CameraDesc::perspective(
        Vec3::new(0.0, 3.6, 2.2),
        Vec3::new(0.0, 2.9, -28.0),
        52.0f32.to_radians(),
        aspect,
        0.1,
        140.0,
    );

    let mut frame = FramePacket::scene(camera);
    frame.poses = &poses;
    frame.mesh_ranges = &mesh_ranges;
    frame.lights = &lights;
    frame.spotlights = &spotlights;
    frame.lighting = LightingParams {
        direction: Vec3::new(-0.48, 0.24, -0.84).normalize(),
        sun: Vec3::new(3.1, 2.1, 1.45),
        shadow_extent: 44.0,
        ..Default::default()
    };
    frame.sky = SkyAtmosphereParams {
        aerial_activity: 0.25,
        panorama: None,
        horizon: Vec3::new(0.16, 0.26, 0.35),
        zenith: Vec3::new(0.012, 0.022, 0.044),
        water_y: -0.5,
        time: 1.25,
        weather: WeatherParams {
            mode: WeatherMode::Haze,
            density: 0.010,
            wetness: 0.45,
            rain_intensity: 0.0,
        },
        ..Default::default()
    };
    frame.optics = OpticsParams {
        exposure: 1.05,
        bloom: 0.22,
        anamorphic: 0.14,
        vignette: 0.18,
        aberration: 0.0008,
        ..Default::default()
    };
    frame.ui_overlays = &overlays;

    let rgba = gpu.render_offscreen_rgba(&frame, width, height)?;
    let image = image::RgbaImage::from_raw(width, height, rgba)
        .ok_or("failed to assemble rendered showcase image")?;
    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| format!("failed to create output dir: {e}"))?;
    }
    image
        .save(out_path)
        .map_err(|e| format!("failed to save {}: {e}", out_path.display()))?;

    Ok(gpu.telemetry())
}

fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::from_xywh(x, y, w, h).expect("valid showcase rect")
}

fn render_top_header() -> Result<VectorCanvas, String> {
    let mut c = VectorCanvas::new(1280, 82)?;
    c.clear([0, 0, 0, 0]);

    // Left title / engine badge plate.
    c.beveled_panel_styled(
        rect(24.0, 12.0, 290.0, 56.0),
        10.0,
        GUNMETAL_TOP,
        GUNMETAL_BOT,
        GUNMETAL_BORDER,
        GUNMETAL_HIGHLIGHT,
        CYAN,
    );
    c.glow_text(
        [42.0, 22.0],
        "STRATA ENGINE // UI LAB",
        FontFace::DisplayBold,
        14.0,
        ICE_CYAN,
        [52, 226, 212, 165],
        3.2,
    );
    c.text(
        [42.0, 44.0],
        "TTF VECTOR  |  GPU SURFACE SHADERS",
        FontFace::Monospace,
        9.5,
        STEEL_TEXT,
    );

    // Center floating gunmetal compass strip.
    c.beveled_panel_styled(
        rect(332.0, 10.0, 616.0, 60.0),
        12.0,
        GUNMETAL_TOP,
        GUNMETAL_BOT,
        GUNMETAL_BORDER,
        GUNMETAL_HIGHLIGHT,
        AMBER,
    );
    let compass_well = rect(354.0, 18.0, 572.0, 44.0);
    c.fill_rect_linear_gradient(compass_well, [8, 12, 17, 235], [14, 20, 26, 235]);
    c.technical_border(
        compass_well,
        LineStyle {
            color: [56, 76, 92, 180],
            width_px: 1.0,
        },
    );
    c.compass_ticks(
        rect(362.0, 40.0, 556.0, 16.0),
        284.0,
        90.0,
        LineStyle {
            color: [108, 178, 188, 220],
            width_px: 1.25,
        },
    );

    // Compass heading labels aligned to the 284° heading across 90° span.
    let labels = [
        (240.0, "240"),
        (255.0, "255"),
        (270.0, "W"),
        (285.0, "285"),
        (300.0, "300"),
        (315.0, "NW"),
    ];
    for (deg, text) in labels {
        let frac = (deg - (284.0 - 45.0)) / 90.0;
        let x = 362.0 + frac * 556.0;
        let cardinal = matches!(text, "W" | "NW");
        let face = if cardinal {
            FontFace::DisplayBold
        } else {
            FontFace::Monospace
        };
        let size = if cardinal { 12.0 } else { 9.5 };
        let tw = VectorCanvas::text_width(text, face, size);
        c.text(
            [x - tw * 0.5, 24.0],
            text,
            face,
            size,
            if cardinal { ICE_CYAN } else { STEEL_TEXT },
        );
    }

    // Active heading pill centered at x = 640.
    let pill = rect(596.0, 19.0, 88.0, 22.0);
    c.beveled_panel(
        pill,
        5.0,
        [20, 28, 34, 245],
        LineStyle {
            color: AMBER,
            width_px: 1.25,
        },
    );
    let hdg_txt = "284° WNW";
    let hdg_w = VectorCanvas::text_width(hdg_txt, FontFace::MonospaceBold, 11.0);
    c.glow_text(
        [640.0 - hdg_w * 0.5, 24.5],
        hdg_txt,
        FontFace::MonospaceBold,
        11.0,
        AMBER,
        [248, 174, 46, 170],
        3.0,
    );
    c.glow_line([640.0, 42.0], [640.0, 58.0], AMBER, 1.8, 3.0);

    // Right status / flight telemetry plate.
    c.beveled_panel_styled(
        rect(966.0, 12.0, 290.0, 56.0),
        10.0,
        GUNMETAL_TOP,
        GUNMETAL_BOT,
        GUNMETAL_BORDER,
        GUNMETAL_HIGHLIGHT,
        EMERALD,
    );
    c.text(
        [984.0, 22.0],
        "ALT 142.8M   VEL 18.4 M/S",
        FontFace::MonospaceBold,
        11.5,
        WHITE_INK,
    );
    c.glow_text(
        [984.0, 43.0],
        "SYS NOMINAL  //  4X MSAA",
        FontFace::Monospace,
        9.5,
        EMERALD,
        [64, 224, 136, 140],
        2.5,
    );

    Ok(c)
}

fn render_left_holo_panel() -> Result<VectorCanvas, String> {
    let mut c = VectorCanvas::new(286, 326)?;
    c.clear([0, 0, 0, 0]);

    // Header band inside translucent HolographicGlass pane.
    c.glow_text(
        [16.0, 16.0],
        "TELEMETRY FEED",
        FontFace::DisplayBold,
        14.0,
        ICE_CYAN,
        [52, 226, 212, 165],
        3.2,
    );
    c.beveled_panel(
        rect(222.0, 14.0, 48.0, 18.0),
        4.0,
        [14, 52, 46, 200],
        LineStyle {
            color: EMERALD,
            width_px: 1.0,
        },
    );
    c.text([232.0, 18.5], "LIVE", FontFace::MonospaceBold, 9.0, EMERALD);
    c.glow_line([16.0, 38.0], [270.0, 38.0], [52, 226, 212, 180], 1.2, 2.5);

    // Tabular telemetry rows verifying multiple real TTF weights & crisp alignment.
    let rows = [
        ("CHASSIS BUS", "48.2 V", WHITE_INK),
        ("OPTICS GAIN", "1.42 X", ICE_CYAN),
        ("COOLANT FLOW", "94.1 %", EMERALD),
        ("CAPACITOR CHG", "78.0 %", AMBER),
        ("FRAME SYNC", "0.04 MS", STEEL_TEXT),
    ];
    for (idx, (label, val, col)) in rows.iter().enumerate() {
        let y = 50.0 + idx as f32 * 23.0;
        c.text([18.0, y], label, FontFace::Sans, 10.5, STEEL_TEXT);
        let vw = VectorCanvas::text_width(val, FontFace::MonospaceBold, 11.0);
        c.text([268.0 - vw, y], val, FontFace::MonospaceBold, 11.0, *col);
        c.line(
            [18.0, y + 16.5],
            [268.0, y + 16.5],
            LineStyle {
                color: [72, 148, 166, 48],
                width_px: 1.0,
            },
        );
    }

    // Smooth multi-stop load bar.
    c.text(
        [18.0, 174.0],
        "LOAD PROFILE",
        FontFace::Display,
        10.0,
        STEEL_TEXT,
    );
    c.text([232.0, 174.0], "78%", FontFace::MonospaceBold, 10.5, AMBER);
    c.gradient_bar(rect(18.0, 190.0, 250.0, 12.0), 0.78, 0, &THERMAL_STOPS);

    // Keycap binding cluster.
    c.text(
        [18.0, 214.0],
        "CONTROL BINDINGS",
        FontFace::DisplayBold,
        10.5,
        ICE_CYAN,
    );
    let bindings = [
        ("C", "OPTICS", true, CYAN, 18.0, 234.0),
        ("G", "RADAR", false, CYAN, 152.0, 234.0),
        ("E", "INTERACT", true, AMBER, 18.0, 270.0),
        ("TAB", "GRAPH", false, STEEL_TEXT, 152.0, 270.0),
    ];
    for (key, desc, active, col, x, y) in bindings {
        c.keycap_badge([x, y], key, active, col);
        let kw = (VectorCanvas::text_width(key, FontFace::MonospaceBold, 11.5) + 14.0).max(24.0);
        c.text(
            [x + kw + 8.0, y + 5.5],
            desc,
            FontFace::Sans,
            10.0,
            if active { WHITE_INK } else { STEEL_TEXT },
        );
    }

    Ok(c)
}

fn render_right_holo_panel() -> Result<VectorCanvas, String> {
    let mut c = VectorCanvas::new(314, 326)?;
    c.clear([0, 0, 0, 0]);

    c.glow_text(
        [16.0, 16.0],
        "SYSTEM NODE GRAPH",
        FontFace::DisplayBold,
        14.0,
        ICE_CYAN,
        [52, 226, 212, 165],
        3.2,
    );
    let tier_pill = rect(228.0, 14.0, 70.0, 19.0);
    c.beveled_panel(
        tier_pill,
        4.0,
        [54, 38, 12, 210],
        LineStyle {
            color: AMBER,
            width_px: 1.0,
        },
    );
    let tier_w = VectorCanvas::text_width("TIER III", FontFace::MonospaceBold, 8.8);
    c.text(
        [
            tier_pill.left() + (tier_pill.width() - tier_w) * 0.5,
            tier_pill.top() + 5.0,
        ],
        "TIER III",
        FontFace::MonospaceBold,
        8.8,
        AMBER,
    );
    c.glow_line([16.0, 38.0], [298.0, 38.0], [52, 226, 212, 180], 1.2, 2.5);

    // 3-tier node positions: Tier 1 -> Tier 2 (2 nodes) -> Tier 3 (3 nodes).
    let n_core = rect(16.0, 134.0, 68.0, 44.0);
    let n_opt = rect(118.0, 82.0, 74.0, 44.0);
    let n_drv = rect(118.0, 184.0, 74.0, 44.0);
    let n_arr = rect(224.0, 56.0, 74.0, 42.0);
    let n_shd = rect(224.0, 134.0, 74.0, 42.0);
    let n_pls = rect(224.0, 212.0, 74.0, 42.0);

    let right_mid = |r: Rect| [r.right(), (r.top() + r.bottom()) * 0.5];
    let left_mid = |r: Rect| [r.left(), (r.top() + r.bottom()) * 0.5];

    // Glowing node-graph connectors drawn behind node cards.
    c.graph_connector(right_mid(n_core), left_mid(n_opt), CYAN, 2.0, true);
    c.graph_connector(right_mid(n_core), left_mid(n_drv), AMBER, 2.0, true);
    c.graph_connector(right_mid(n_opt), left_mid(n_arr), CYAN, 2.0, true);
    c.graph_connector(right_mid(n_opt), left_mid(n_shd), CYAN, 1.6, false);
    c.graph_connector(right_mid(n_drv), left_mid(n_shd), AMBER, 1.6, false);
    c.graph_connector(right_mid(n_drv), left_mid(n_pls), AMBER, 2.0, true);

    let draw_node =
        |canvas: &mut VectorCanvas, r: Rect, title: &str, sub: &str, accent: Rgba, active: bool| {
            let top = if active {
                [24, 42, 52, 232]
            } else {
                [18, 24, 30, 195]
            };
            let bot = if active {
                [11, 22, 28, 240]
            } else {
                [10, 14, 18, 200]
            };
            let border = if active { accent } else { [72, 92, 108, 145] };
            let corner = if active { accent } else { [92, 114, 130, 110] };
            canvas.beveled_panel_styled(r, 6.0, top, bot, border, [160, 215, 225, 110], corner);
            let tw = VectorCanvas::text_width(title, FontFace::DisplayBold, 9.5);
            canvas.text(
                [r.left() + (r.width() - tw) * 0.5, r.top() + 9.0],
                title,
                FontFace::DisplayBold,
                9.5,
                if active { WHITE_INK } else { STEEL_TEXT },
            );
            let sw = VectorCanvas::text_width(sub, FontFace::Monospace, 8.0);
            canvas.text(
                [r.left() + (r.width() - sw) * 0.5, r.top() + 25.0],
                sub,
                FontFace::Monospace,
                8.0,
                if active { accent } else { [112, 134, 150, 175] },
            );
        };

    draw_node(&mut c, n_core, "CORE I", "ONLINE", CYAN, true);
    draw_node(&mut c, n_opt, "OPTICS II", "SYNCED", CYAN, true);
    draw_node(&mut c, n_drv, "DRIVE II", "BOOST", AMBER, true);
    draw_node(&mut c, n_arr, "ARRAY III", "LOCKED", CYAN, true);
    draw_node(&mut c, n_shd, "SHIELD III", "STBY", STEEL_TEXT, false);
    draw_node(&mut c, n_pls, "PULSE III", "ARMED", AMBER, true);

    // Bottom graph status & segmented allocation bar.
    c.text(
        [16.0, 272.0],
        "SYNC: 4/6 NODES ACTIVE",
        FontFace::MonospaceBold,
        9.5,
        ICE_CYAN,
    );
    c.text(
        [252.0, 272.0],
        "67%",
        FontFace::MonospaceBold,
        10.0,
        EMERALD,
    );
    c.gradient_bar(rect(16.0, 290.0, 282.0, 14.0), 0.67, 14, &THERMAL_STOPS);

    Ok(c)
}

fn render_center_reticle() -> Result<VectorCanvas, String> {
    let mut c = VectorCanvas::new(384, 268)?;
    c.clear([0, 0, 0, 0]);

    let center = [192.0, 136.0];
    c.reticle_dynamic(center, 22.0, 56.0, 0.78, 0.64, true, CYAN, AMBER);

    let lock_txt = "TARGET LOCK // 412M";
    let lw = VectorCanvas::text_width(lock_txt, FontFace::DisplayBold, 11.5);
    c.glow_text(
        [center[0] - lw * 0.5, 42.0],
        lock_txt,
        FontFace::DisplayBold,
        11.5,
        AMBER,
        [248, 174, 46, 175],
        3.5,
    );

    c.glow_text(
        [62.0, 130.0],
        "CHG 78%",
        FontFace::MonospaceBold,
        10.0,
        ICE_CYAN,
        [52, 226, 212, 150],
        2.6,
    );
    c.glow_text(
        [270.0, 130.0],
        "TMP 64%",
        FontFace::MonospaceBold,
        10.0,
        AMBER,
        [248, 174, 46, 150],
        2.6,
    );

    let sub = "ELEV +02.4°   RANGE LOCKED";
    let sw = VectorCanvas::text_width(sub, FontFace::Monospace, 9.5);
    c.text(
        [center[0] - sw * 0.5, 222.0],
        sub,
        FontFace::Monospace,
        9.5,
        [206, 226, 238, 225],
    );

    Ok(c)
}

fn render_lower_console() -> Result<VectorCanvas, String> {
    let mut c = VectorCanvas::new(1280, 284)?;
    c.clear([0, 0, 0, 0]);

    // Contoured armored console backing deck with chamfered upper shoulders.
    c.beveled_panel_styled(
        rect(6.0, 14.0, 1268.0, 268.0),
        22.0,
        [30, 38, 46, 248],
        [10, 14, 19, 254],
        GUNMETAL_BORDER,
        GUNMETAL_HIGHLIGHT,
        [92, 132, 150, 180],
    );

    // --- BAY 01: Left Schematic CRT + Thermal Gradient Bar + Keycap Row ---
    c.beveled_panel_styled(
        rect(18.0, 18.0, 392.0, 254.0),
        12.0,
        BAY_TOP,
        BAY_BOT,
        GUNMETAL_BORDER,
        GUNMETAL_HIGHLIGHT,
        CYAN,
    );
    c.text(
        [34.0, 24.0],
        "BAY 01 // CHASSIS DIAGNOSTIC",
        FontFace::DisplayBold,
        10.5,
        ICE_CYAN,
    );
    // Thermal gradient bar beneath Left CRT (CRT occupies y = 40..196).
    c.text(
        [32.0, 204.0],
        "THERMAL BUS",
        FontFace::Display,
        9.5,
        STEEL_TEXT,
    );
    c.glow_text(
        [358.0, 204.0],
        "74%",
        FontFace::MonospaceBold,
        10.0,
        AMBER,
        [248, 174, 46, 150],
        2.5,
    );
    c.gradient_bar(rect(30.0, 219.0, 368.0, 14.0), 0.74, 22, &THERMAL_STOPS);

    // Quick-action keycaps along the bottom lip of Bay 01.
    let bay_keys = [
        ("C", "SCAN", true, CYAN, 32.0),
        ("G", "GRID", false, CYAN, 150.0),
        ("E", "DIAG", true, AMBER, 268.0),
    ];
    for (k, lbl, active, col, x) in bay_keys {
        c.keycap_badge([x, 242.0], k, active, col);
        c.text(
            [x + 34.0, 247.5],
            lbl,
            FontFace::MonospaceBold,
            10.0,
            STEEL_TEXT,
        );
    }

    // --- BAY 02: Center Command Deck (Dual Analog Gauges + 4 Backlit Pushbuttons) ---
    c.beveled_panel_styled(
        rect(424.0, 6.0, 432.0, 270.0),
        14.0,
        GUNMETAL_TOP,
        GUNMETAL_BOT,
        [102, 124, 144, 240],
        GUNMETAL_HIGHLIGHT,
        AMBER,
    );
    let hdr = "BAY 02 // REACTOR & COMMAND DECK";
    let hw = VectorCanvas::text_width(hdr, FontFace::DisplayBold, 11.0);
    c.glow_text(
        [640.0 - hw * 0.5, 16.0],
        hdr,
        FontFace::DisplayBold,
        11.0,
        AMBER,
        [248, 174, 46, 140],
        2.8,
    );

    // Dual realistic backlit circular analog gauges.
    c.analog_gauge([526.0, 108.0], 64.0, 0.74, "REACTOR", "74%", CYAN, 0.82);
    c.analog_gauge([754.0, 108.0], 64.0, 0.88, "THERMAL", "88%", AMBER, 0.80);

    // Center annunciator column between the two gauges.
    c.beveled_panel(
        rect(606.0, 48.0, 68.0, 120.0),
        6.0,
        [10, 15, 20, 235],
        LineStyle {
            color: [66, 86, 102, 185],
            width_px: 1.0,
        },
    );
    let lamps = [
        ("PWR", EMERALD, true),
        ("AUX", CYAN, true),
        ("HYD", AMBER, true),
        ("COM", CRIMSON, false),
    ];
    for (i, (tag, col, on)) in lamps.iter().enumerate() {
        let y = 60.0 + i as f32 * 25.0;
        let dot_col = if *on { *col } else { [46, 56, 66, 220] };
        c.fill_rect(rect(616.0, y + 2.0, 8.0, 8.0), dot_col);
        c.text(
            [630.0, y + 1.0],
            tag,
            FontFace::MonospaceBold,
            9.5,
            if *on { WHITE_INK } else { [102, 118, 132, 180] },
        );
    }

    // 4 industrial backlit pushbuttons across the lower deck.
    let buttons = [
        ("ENGAGE", AMBER, true),
        ("SHIELD", CYAN, true),
        ("PURGE", CRIMSON, true),
        ("WINCH", EMERALD, false),
    ];
    let btn_w = 92.0;
    let btn_gap = 10.0;
    let start_x = 640.0 - (4.0 * btn_w + 3.0 * btn_gap) * 0.5;
    for (i, (label, col, lit)) in buttons.iter().enumerate() {
        let x = start_x + i as f32 * (btn_w + btn_gap);
        c.pushbutton_backlit(rect(x, 194.0, btn_w, 64.0), label, *col, *lit);
    }

    // --- BAY 03: Right Tactical Grid Radar CRT + Status Footer ---
    c.beveled_panel_styled(
        rect(870.0, 18.0, 392.0, 254.0),
        12.0,
        BAY_TOP,
        BAY_BOT,
        GUNMETAL_BORDER,
        GUNMETAL_HIGHLIGHT,
        CYAN,
    );
    c.text(
        [886.0, 24.0],
        "BAY 03 // TACTICAL RADAR & RANGE",
        FontFace::DisplayBold,
        10.5,
        ICE_CYAN,
    );
    // Status footer beneath Right CRT (CRT occupies y = 40..228).
    let footer_bar = rect(882.0, 236.0, 368.0, 26.0);
    c.beveled_panel(
        footer_bar,
        5.0,
        [10, 15, 20, 235],
        LineStyle {
            color: [56, 78, 92, 190],
            width_px: 1.0,
        },
    );
    let radar_footer = "RNG 500M  |  TRACKS: 05  |  SWEEP 1.2 HZ";
    let rf_w = VectorCanvas::text_width(radar_footer, FontFace::MonospaceBold, 9.5);
    c.text(
        [
            footer_bar.left() + (footer_bar.width() - rf_w) * 0.5,
            footer_bar.top() + 8.0,
        ],
        radar_footer,
        FontFace::MonospaceBold,
        9.5,
        ICE_CYAN,
    );

    Ok(c)
}

fn render_crt_schematic() -> Result<VectorCanvas, String> {
    let mut c = VectorCanvas::new(368, 156)?;
    c.clear([0, 0, 0, 0]);
    let full = rect(0.0, 0.0, 368.0, 156.0);
    c.crt_frame(full, [44, 54, 66, 255], CYAN);

    // Rasterize neutral SVG wireframe schematic with embedded Chakra Petch & IBM Plex Mono fonts.
    let mut engine = SvgSchematicEngine::default();
    engine.insert("chassis", SCHEMATIC_SVG)?;
    let mut state = SchematicState::default();
    state.set_color("frame", [58, 228, 208]);
    state.set_color("core", [246, 178, 50]);
    state.set_color("port_arm", [64, 224, 146]);
    state.set_color("starboard_arm", [246, 72, 62]);
    let pix = engine.rasterize("chassis", &state, 328, 134)?;
    c.blit(&pix, 20, 11);

    // Subtle CRT header overlay tag.
    c.glow_text(
        [16.0, 14.0],
        "CRT-01 // SVG",
        FontFace::MonospaceBold,
        8.5,
        ICE_CYAN,
        [52, 226, 212, 155],
        2.2,
    );

    Ok(c)
}

fn render_crt_radar() -> Result<VectorCanvas, String> {
    let mut c = VectorCanvas::new(368, 188)?;
    c.clear([0, 0, 0, 0]);
    let full = rect(0.0, 0.0, 368.0, 188.0);
    c.crt_frame(full, [44, 54, 66, 255], EMERALD);

    let well = VectorCanvas::crt_inner_rect(full).expect("valid CRT inner rect");
    // Fine phosphor tactical grid inside CRT glass well.
    let grid_col = LineStyle {
        color: [34, 118, 102, 56],
        width_px: 1.0,
    };
    let mut gx = well.left() + 18.0;
    while gx < well.right() - 4.0 {
        c.line([gx, well.top() + 2.0], [gx, well.bottom() - 2.0], grid_col);
        gx += 18.0;
    }
    let mut gy = well.top() + 18.0;
    while gy < well.bottom() - 4.0 {
        c.line([well.left() + 2.0, gy], [well.right() - 2.0, gy], grid_col);
        gy += 18.0;
    }

    // Concentric range radar centered in left half of CRT.
    let r_center = [108.0, 96.0];
    let r_rad = 68.0;
    for frac in [0.25, 0.5, 0.75, 1.0] {
        c.arc(
            ArcGeometry {
                center: r_center,
                radius: r_rad * frac,
                start: 0.0,
                sweep: TAU,
            },
            LineStyle {
                color: [52, 216, 168, if frac == 1.0 { 165 } else { 88 }],
                width_px: if frac == 1.0 { 1.35 } else { 1.0 },
            },
        );
    }

    // Radar sweep sector glow.
    let sweep_ang = -0.62;
    for step in 0..8 {
        let a = sweep_ang - step as f32 * 0.075;
        let alpha = (68.0 * (1.0 - step as f32 / 8.0)) as u8;
        c.line(
            r_center,
            [r_center[0] + a.cos() * r_rad, r_center[1] + a.sin() * r_rad],
            LineStyle {
                color: [64, 232, 162, alpha],
                width_px: 4.5,
            },
        );
    }
    c.glow_line(
        r_center,
        [
            r_center[0] + sweep_ang.cos() * r_rad,
            r_center[1] + sweep_ang.sin() * r_rad,
        ],
        EMERALD,
        1.8,
        3.5,
    );

    // Base radar contacts + crisp icons.
    let contacts = [
        RadarContact {
            position: [0.42, -0.46],
            color: CRIMSON,
        },
        RadarContact {
            position: [-0.52, -0.28],
            color: AMBER,
        },
        RadarContact {
            position: [0.18, 0.55],
            color: CYAN,
        },
        RadarContact {
            position: [-0.25, 0.40],
            color: EMERALD,
        },
        RadarContact {
            position: [0.64, 0.14],
            color: CRIMSON,
        },
    ];
    c.radar(
        r_center,
        r_rad,
        LineStyle {
            color: [54, 186, 152, 95],
            width_px: 1.0,
        },
        &contacts,
    );

    // Accentuate primary targets with glowing rings / vector ticks.
    for (idx, contact) in contacts.iter().enumerate() {
        let px = r_center[0] + contact.position[0] * r_rad;
        let py = r_center[1] + contact.position[1] * r_rad;
        if idx == 0 || idx == 4 {
            // Hostile diamond target marker.
            let d = 5.0;
            c.glow_line([px, py - d], [px + d, py], CRIMSON, 1.3, 2.5);
            c.glow_line([px + d, py], [px, py + d], CRIMSON, 1.3, 2.5);
            c.glow_line([px, py + d], [px - d, py], CRIMSON, 1.3, 2.5);
            c.glow_line([px - d, py], [px, py - d], CRIMSON, 1.3, 2.5);
        } else {
            c.glow_arc(
                ArcGeometry {
                    center: [px, py],
                    radius: 4.5,
                    start: 0.0,
                    sweep: TAU,
                },
                contact.color,
                1.2,
                2.0,
            );
        }
    }

    // Center self-position chevron.
    c.glow_line(
        [r_center[0], r_center[1] - 5.0],
        [r_center[0] + 4.0, r_center[1] + 4.0],
        ICE_CYAN,
        1.4,
        2.0,
    );
    c.glow_line(
        [r_center[0], r_center[1] - 5.0],
        [r_center[0] - 4.0, r_center[1] + 4.0],
        ICE_CYAN,
        1.4,
        2.0,
    );

    // Compass cardinal glyphs around radar rim.
    for (ang, lbl) in [(-FRAC_PI_2, "N"), (0.0, "E"), (FRAC_PI_2, "S"), (PI, "W")] {
        let tx = r_center[0] + ang.cos() * (r_rad + 9.0) - 3.0;
        let ty = r_center[1] + ang.sin() * (r_rad + 9.0) - 4.0;
        c.text([tx, ty], lbl, FontFace::MonospaceBold, 8.0, EMERALD);
    }

    // Right-column live target telemetry inside the Radar CRT.
    let col_x = 200.0;
    c.glow_text(
        [col_x, 18.0],
        "TARGET QUEUE",
        FontFace::DisplayBold,
        10.5,
        EMERALD,
        [64, 224, 136, 150],
        2.4,
    );
    c.line(
        [col_x, 34.0],
        [350.0, 34.0],
        LineStyle {
            color: [64, 224, 136, 120],
            width_px: 1.0,
        },
    );
    let tracks = [
        ("TRK-01", "285M  042°", "CLOSING", CRIMSON),
        ("TRK-02", "412M  318°", "HOLDING", AMBER),
        ("TRK-03", "194M  166°", "ESCORT", CYAN),
    ];
    for (i, (id, rng, status, col)) in tracks.iter().enumerate() {
        let y = 44.0 + i as f32 * 40.0;
        c.glow_text(
            [col_x, y],
            id,
            FontFace::MonospaceBold,
            9.5,
            *col,
            [col[0], col[1], col[2], 130],
            2.0,
        );
        c.text([col_x + 56.0, y], rng, FontFace::Monospace, 9.0, WHITE_INK);
        c.text(
            [col_x, y + 14.0],
            status,
            FontFace::Display,
            8.5,
            STEEL_TEXT,
        );
        c.gradient_bar(
            rect(col_x + 56.0, y + 15.0, 92.0, 6.0),
            match i {
                0 => 0.88,
                1 => 0.62,
                _ => 0.38,
            },
            8,
            &THERMAL_STOPS,
        );
    }

    Ok(c)
}
