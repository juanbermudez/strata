use glam::{Mat4, Vec3};
use strata_app::{Rect, SchematicState, SingleUiSurface, SvgSchematicEngine, VectorCanvas};
use strata_render::{
    geometry::MeshBuilder, CameraDesc, CockpitPassDesc, DisplayQuad, FramePacket, MaterialDesc,
    PoseInstance80B, UiOverlayQuad, WgpuRenderer,
};

const W: u32 = 128;
const H: u32 = 64;

fn pixel(frame: &[u8], x: u32, y: u32) -> &[u8] {
    let start = ((y * W + x) * 4) as usize;
    &frame[start..start + 4]
}

#[test]
fn svg_displays_and_canvas_blend_over_a_pbr_frame() {
    let mut gpu = WgpuRenderer::open().unwrap();
    let camera = CameraDesc::perspective(Vec3::Z * 4., Vec3::ZERO, 1., 2., 0.1, 30.);
    let mut frame = FramePacket::scene(camera);
    let sky = gpu.render_offscreen_rgba(&frame, W, H).unwrap();

    let material = gpu.register_material(MaterialDesc::default()).unwrap();
    let mut mesh = MeshBuilder::default();
    mesh.add_beveled_box(Vec3::ONE, 0.1);
    let mesh = gpu.register_mesh(mesh, material).unwrap();
    let ranges = [(mesh, 0, 1)];
    frame.mesh_ranges = &ranges;
    let poses = [PoseInstance80B {
        row0: [1., 0., 0., 0.],
        row1: [0., 1., 0., 0.],
        row2: [0., 0., 1., 0.],
        ..Default::default()
    }];
    frame.poses = &poses;
    let world = gpu.render_offscreen_rgba(&frame, W, H).unwrap();
    assert_ne!(pixel(&world, 64, 32), pixel(&sky, 64, 32));

    let mut svg = SvgSchematicEngine::default();
    svg.insert("screen", r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect id="panel" width="16" height="16"/></svg>"#).unwrap();
    let colors = [[0, 255, 0], [0, 0, 255], [255, 255, 0], [255, 0, 255]];
    let displays = std::array::from_fn::<_, 4, _>(|i| {
        let mut state = SchematicState::default();
        state.set_color("panel", colors[i]);
        let raster = svg.rasterize("screen", &state, 16, 16).unwrap();
        let texture = gpu.upload_ui_rgba_texture(16, 16, raster.data()).unwrap();
        let center = Vec3::new(-0.75 + i as f32 * 0.5, 0., 0.5);
        DisplayQuad {
            transform: Mat4::from_translation(center)
                * Mat4::from_scale(Vec3::new(0.125, 0.25, 1.)),
            texture,
        }
    });
    frame.cockpit = Some(CockpitPassDesc {
        camera: CameraDesc {
            view: Mat4::IDENTITY,
            proj: Mat4::IDENTITY,
            inv_proj: Mat4::IDENTITY,
            ..camera
        },
        poses: &[],
        mesh_ranges: &[],
        lights: &[],
        canopy: None,
        canopy_rain: 0.,
        displays: &displays,
    });

    let mut hud = VectorCanvas::new(W, H).unwrap();
    let handle = gpu.upload_ui_rgba_texture(W, H, hud.pixels()).unwrap();
    let overlays = [UiOverlayQuad::new([0., 0., 1., 1.], handle, [1.; 4])];
    frame.ui_overlays = &overlays;
    hud.fill_rect(
        Rect::from_xywh(0., 32., W as f32, 1.).unwrap(),
        [255, 0, 0, 128],
    );
    gpu.update_rgba_texture(handle, W, H, hud.pixels()).unwrap();
    let composed = gpu.render_offscreen_rgba(&frame, W, H).unwrap();
    #[cfg(target_os = "macos")]
    assert_eq!(gpu.telemetry().backend_name, "Metal");
    for (i, rgb) in colors.iter().enumerate() {
        let x = 16 + i as u32 * 32;
        for y in [31, 33] {
            assert_eq!(&pixel(&composed, x, y)[..3], rgb);
        }
    }
    // Half-alpha red over opaque green, blended in linear light and encoded as sRGB.
    assert!(pixel(&composed, 16, 32)
        .iter()
        .zip([188, 187, 0, 255])
        .all(|(v, expected)| v.abs_diff(expected) <= 1));
    assert_eq!(pixel(&composed, 64, 31), pixel(&world, 64, 31));

    // Redraw and resize an existing display without replacing its handle in the packet.
    let pixels = [0, 255, 255, 255];
    gpu.update_rgba_texture(displays[0].texture, 1, 1, &pixels)
        .unwrap();
    assert!(gpu
        .update_rgba_texture(displays[0].texture, 1, 1, &pixels[..3])
        .is_err());
    let refreshed = gpu.render_offscreen_rgba(&frame, W, H).unwrap();
    assert_eq!(pixel(&refreshed, 16, 31), &pixels);
}

#[test]
fn gpu_ui_surface_styles_shade_crt_holographic_and_metallic_overlays() {
    use strata_app::FontFace;
    use strata_render::UiSurfaceStyle;

    let mut gpu = WgpuRenderer::open().unwrap();
    let camera = CameraDesc::perspective(Vec3::Z * 4., Vec3::ZERO, 1., 2., 0.1, 30.);
    let mut frame = FramePacket::scene(camera);
    let base_sky = gpu.render_offscreen_rgba(&frame, W, H).unwrap();

    let mut canvas = VectorCanvas::new(W, H).unwrap();
    canvas.clear([14, 22, 28, 255]);
    canvas.fill_rect(Rect::from_xywh(16.0, 16.0, 96.0, 32.0).unwrap(), [48, 220, 200, 255]);
    canvas.text([24.0, 24.0], "TEST", FontFace::DisplayBold, 16.0, [250, 250, 255, 255]);

    let tex = gpu.upload_ui_rgba_texture(W, H, canvas.pixels()).unwrap();
    assert_eq!(gpu.ui_texture_style(tex).unwrap(), UiSurfaceStyle::Standard);
    let overlays = [UiOverlayQuad::new([0., 0., 1., 1.], tex, [1.; 4])];
    frame.ui_overlays = &overlays;
    let standard_frame = gpu.render_offscreen_rgba(&frame, W, H).unwrap();

    // CrtPhosphor applies scanlines + phosphor bloom + barrel vignette.
    gpu.set_ui_texture_style(tex, UiSurfaceStyle::CrtPhosphor)
        .unwrap();
    assert_eq!(gpu.ui_texture_style(tex).unwrap(), UiSurfaceStyle::CrtPhosphor);
    let crt_frame = gpu.render_offscreen_rgba(&frame, W, H).unwrap();
    assert_ne!(standard_frame, crt_frame);

    // MetallicBezel preserves transparent alpha pixels while shading opaque areas.
    let mut transparent_canvas = VectorCanvas::new(W, H).unwrap();
    transparent_canvas.clear([0, 0, 0, 0]);
    transparent_canvas.fill_rect(
        Rect::from_xywh(32.0, 16.0, 64.0, 32.0).unwrap(),
        [96, 112, 128, 255],
    );
    gpu.update_rgba_texture(tex, W, H, transparent_canvas.pixels())
        .unwrap();
    // Updating texture preserves previously assigned style until explicitly changed.
    assert_eq!(gpu.ui_texture_style(tex).unwrap(), UiSurfaceStyle::CrtPhosphor);

    gpu.set_ui_texture_style(tex, UiSurfaceStyle::MetallicBezel)
        .unwrap();
    let metallic_frame = gpu.render_offscreen_rgba(&frame, W, H).unwrap();
    assert_eq!(pixel(&metallic_frame, 2, 2), pixel(&base_sky, 2, 2));
    assert_ne!(pixel(&metallic_frame, 64, 32), pixel(&base_sky, 64, 32));

    // HolographicGlass renders frosted translucent glass + Fresnel edge glow even over transparent canvas.
    gpu.set_ui_texture_style(tex, UiSurfaceStyle::HolographicGlass)
        .unwrap();
    let holo_frame = gpu.render_offscreen_rgba(&frame, W, H).unwrap();
    assert_ne!(pixel(&holo_frame, 2, 2), pixel(&base_sky, 2, 2));
    assert_ne!(holo_frame, metallic_frame);

    // FlatLcd shades opaque matte LCD panels cleanly without distorting transparent borders.
    gpu.set_ui_texture_style(tex, UiSurfaceStyle::FlatLcd).unwrap();
    let lcd_frame = gpu.render_offscreen_rgba(&frame, W, H).unwrap();
    assert_eq!(pixel(&lcd_frame, 2, 2), pixel(&base_sky, 2, 2));
    assert_ne!(pixel(&lcd_frame, 64, 32), pixel(&base_sky, 64, 32));
    assert_ne!(lcd_frame, metallic_frame);

    // LightBloom emits pure additive blurred light (alpha=0) without darkening unlit sky pixels.
    gpu.set_ui_texture_style(tex, UiSurfaceStyle::LightBloom).unwrap();
    let bloom_frame = gpu.render_offscreen_rgba(&frame, W, H).unwrap();
    assert_eq!(pixel(&bloom_frame, 2, 2), pixel(&base_sky, 2, 2));
    let lit = pixel(&bloom_frame, 64, 32);
    let sky = pixel(&base_sky, 64, 32);
    assert!(
        lit[0] >= sky[0] && lit[1] >= sky[1] && lit[2] >= sky[2] && lit != sky,
        "LightBloom should additively brighten center: lit={lit:?} sky={sky:?}"
    );

    // Perspective 4-corner homography maps quad strictly inside its target trapezoid.
    gpu.set_ui_texture_style(tex, UiSurfaceStyle::FlatLcd).unwrap();
    gpu.update_rgba_texture(tex, W, H, canvas.pixels()).unwrap();
    let trap = [UiOverlayQuad::perspective(
        [[0.30, 0.25], [0.70, 0.25], [0.85, 0.85], [0.15, 0.85]],
        tex,
        [1.0; 4],
    )];
    frame.ui_overlays = &trap;
    let trap_frame = gpu.render_offscreen_rgba(&frame, W, H).unwrap();
    assert_eq!(pixel(&trap_frame, 4, 4), pixel(&base_sky, 4, 4));
    assert_ne!(pixel(&trap_frame, 64, 36), pixel(&base_sky, 64, 36));
}
