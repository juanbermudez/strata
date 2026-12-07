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
    let overlays = [UiOverlayQuad {
        texture: handle,
        rect: [0., 0., 1., 1.],
        tint: [1.; 4],
    }];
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
