//! Ordered vector UI, packet routing and linear transmission diagnostics on the native backend.
use glam::{Mat4, Vec2, Vec3, Vec4};
use strata_render::{geometry::*, *};

fn open() -> WgpuRenderer {
    let gpu = WgpuRenderer::open().expect("renderer must open for the pixel proof");
    #[cfg(target_os = "macos")]
    assert_eq!(
        gpu.adapter.backend,
        wgpu::Backend::Metal,
        "{:?}",
        gpu.adapter
    );
    gpu
}

fn scaled(gpu: &mut WgpuRenderer, scale: f32, msaa: u32) {
    gpu.set_render_scale_config(RenderScaleConfig {
        scale_factor: scale,
        msaa_samples: msaa,
        ..Default::default()
    });
}

fn decode(u: u8) -> f32 {
    let s = f32::from(u) / 255.;
    if s <= 0.04045 {
        s / 12.92
    } else {
        ((s + 0.055) / 1.055).powf(2.4)
    }
}

fn encode(l: f32) -> u8 {
    let l = l.clamp(0., 1.);
    let s = if l <= 0.003_130_8 {
        12.92 * l
    } else {
        1.055 * l.powf(1. / 2.4) - 0.055
    };
    (s * 255.).round() as u8
}

/// Premultiplied linear source-over.
fn over(src: [f32; 4], dst: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|c| src[c] + dst[c] * (1. - src[3]))
}

fn px(p: &[u8], w: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * w + x) * 4) as usize;
    [p[i], p[i + 1], p[i + 2], p[i + 3]]
}

#[track_caller]
fn assert_px(p: &[u8], w: u32, x: u32, y: u32, linear: [f32; 3], label: &str) {
    let got = px(p, w, x, y);
    let want = linear.map(encode);
    for c in 0..3 {
        assert!(
            got[c].abs_diff(want[c]) <= 2,
            "{label}: pixel ({x},{y}) channel {c}: got {got:?}, want {want:?}"
        );
    }
}

fn camera(w: u32, h: u32) -> CameraDesc {
    CameraDesc::perspective(
        Vec3::new(0., 1.5, 6.),
        Vec3::new(0., 1., 0.),
        0.8,
        w as f32 / h as f32,
        0.1,
        60.,
    )
}

fn packet<'a>(w: u32, h: u32) -> FramePacket<'a> {
    let mut f = FramePacket::scene(camera(w, h));
    f.optics.bloom = 0.;
    f.optics.anamorphic = 0.;
    f.optics.aberration = 0.;
    f
}

fn paint(rgba: [f32; 4]) -> UiPaint {
    UiPaint { rgba, clip: None }
}

fn quad(rect: [f32; 4], rgba: [f32; 4]) -> UiSdfCmd {
    UiSdfCmd::Quad {
        rect,
        radius: 0.,
        paint: paint(rgba),
    }
}

const GRAY: [f32; 4] = [0.2, 0.2, 0.2, 1.];

fn render_ui(
    gpu: &mut WgpuRenderer,
    f: &FramePacket,
    ui: &UiComposition,
    w: u32,
    h: u32,
) -> Vec<u8> {
    gpu.validated(|g| g.render_offscreen_rgba_with_ui(f, ui, w, h))
        .unwrap()
}

fn telemetry_delta(
    gpu: &mut WgpuRenderer,
    f: &FramePacket,
    ui: &UiComposition,
    w: u32,
    h: u32,
) -> (i64, i64) {
    render_ui(gpu, f, &UiComposition::default(), w, h);
    let base = gpu.telemetry();
    render_ui(gpu, f, ui, w, h);
    let with = gpu.telemetry();
    (
        i64::from(with.draw_calls) - i64::from(base.draw_calls),
        with.triangle_count as i64 - base.triangle_count as i64,
    )
}

/// Cockpit camera at the origin looking down -Z.
fn cockpit_camera(w: u32, h: u32) -> CameraDesc {
    CameraDesc::perspective(Vec3::ZERO, -Vec3::Z, 0.9, w as f32 / h as f32, 0.05, 50.)
}

fn cockpit<'a>(w: u32, h: u32) -> CockpitPassDesc<'a> {
    CockpitPassDesc {
        camera: cockpit_camera(w, h),
        poses: &[],
        mesh_ranges: &[],
        lights: &[],
        canopy: None,
        canopy_rain: 0.,
        displays: &[],
    }
}

/// Pixel position of a canvas point on a panel.
fn project(w: u32, h: u32, transform: Mat4, canvas: [f32; 2], p: [f32; 2]) -> Vec2 {
    let c = cockpit_camera(w, h);
    let plane = Vec4::new(
        2. * p[0] / canvas[0] - 1.,
        1. - 2. * p[1] / canvas[1],
        0.,
        1.,
    );
    let clip = c.proj * c.view * transform * plane;
    let ndc = clip.truncate() / clip.w;
    Vec2::new((ndc.x + 1.) * 0.5 * w as f32, (1. - ndc.y) * 0.5 * h as f32)
}

fn pose(m: Mat4) -> PoseInstance80B {
    let r = m.transpose();
    PoseInstance80B {
        row0: r.x_axis.into(),
        row1: r.y_axis.into(),
        row2: r.z_axis.into(),
        meta0: [0.; 4],
        meta1: [0.; 4],
    }
}

fn white_texture(gpu: &mut WgpuRenderer) -> TextureHandle {
    gpu.upload_ui_rgba_texture(1, 1, &[255; 4]).unwrap()
}

#[test]
fn plain_packet_ui_renders_through_every_submission_family() {
    let (w, h) = (256, 128);
    let mut gpu = open();
    scaled(&mut gpu, 0.5, 1);
    let a = [0.5, 0., 0., 0.5];
    let b = [0., 0., 0.4, 0.4];
    let cmds = [
        quad([0., 0., w as f32, h as f32], GRAY),
        quad([40., 30., 80., 50.], a),
        quad([90., 50., 80., 50.], b),
    ];
    let mut list = UiDisplayList::default();
    let range = list.push_commands(&cmds).unwrap();
    list.push_screen(UiScreenOp::Shapes(range)).unwrap();
    let empty = packet(w, h);
    let mut with_list = packet(w, h);
    with_list.ui = Some(&list);

    // Plain submit_frame + wait_frame.
    let target = gpu.create_frame_target(w, h).unwrap();
    for _ in 0..2 {
        let fence = gpu.validated(|g| g.submit_frame(&empty, &target)).unwrap();
        gpu.wait_frame(fence);
    }
    let base = gpu.telemetry();
    let fence = gpu
        .validated(|g| g.submit_frame(&with_list, &target))
        .unwrap();
    gpu.wait_frame(fence);
    let t = gpu.telemetry();
    assert_eq!(t.draw_calls, base.draw_calls + 1, "submit_frame draw calls");
    assert_eq!(
        t.triangle_count,
        base.triangle_count + 6,
        "submit_frame triangles"
    );
    assert_eq!(t.scene_size, [128, 64]);

    // Plain render_offscreen_rgba.
    gpu.validated(|g| g.render_offscreen_rgba(&empty, w, h))
        .unwrap();
    let base = gpu.telemetry();
    let pixels = gpu
        .validated(|g| g.render_offscreen_rgba(&with_list, w, h))
        .unwrap();
    let t = gpu.telemetry();
    assert_eq!(t.draw_calls, base.draw_calls + 1, "offscreen draw calls");
    assert_eq!(
        t.triangle_count,
        base.triangle_count + 6,
        "offscreen triangles"
    );

    let bp = [0.2; 3];
    assert_px(&pixels, w, 60, 40, over(a, bp), "A interior");
    assert_px(&pixels, w, 150, 90, over(b, bp), "B interior");
    assert_px(
        &pixels,
        w,
        100,
        70,
        over(b, over(a, bp)),
        "overlap source-over",
    );
    // Crisp native edge on integer coordinates despite the half-resolution scene.
    assert_px(&pixels, w, 39, 40, bp, "left of A");
    assert_px(&pixels, w, 40, 40, over(a, bp), "A first column");

    // The equivalent borrowed composition alone is byte-identical.
    let screen = [UiScreenItem::Shapes(&cmds)];
    let explicit = UiComposition {
        screen: &screen,
        ..Default::default()
    };
    assert_eq!(render_ui(&mut gpu, &empty, &explicit, w, h), pixels);
    // Both populated sources fail; an empty counterpart defers to the populated one.
    let err = gpu
        .render_offscreen_rgba_with_ui(&with_list, &explicit, w, h)
        .unwrap_err();
    assert!(err.contains("multiple UI sources"), "{err}");
    assert!(gpu
        .submit_frame_with_ui(&with_list, &explicit, &target)
        .is_err());
    let empty_list = UiDisplayList::default();
    let mut deferring = packet(w, h);
    deferring.ui = Some(&empty_list);
    assert_eq!(render_ui(&mut gpu, &deferring, &explicit, w, h), pixels);
    assert_eq!(
        render_ui(&mut gpu, &with_list, &UiComposition::default(), w, h),
        pixels
    );

    // Clear and rebuild: capacities survive, ranges are checked, no stale pixels remain.
    let caps = list.capacities();
    list.clear();
    assert!(list.is_empty());
    assert_eq!(list.capacities(), caps);
    let range = list.push_commands(&cmds[..2]).unwrap();
    assert!(list.push_screen(UiScreenOp::Shapes(0..3)).is_err());
    assert!(list
        .push_display(UiDisplayOp::Shapes {
            panel: 0,
            commands: range.clone()
        })
        .is_err());
    assert_eq!(list.lengths(), [2, 0, 0, 0]);
    list.push_screen(UiScreenOp::Shapes(range)).unwrap();
    let mut with_list = packet(w, h);
    with_list.ui = Some(&list);
    let rebuilt = gpu
        .validated(|g| g.render_offscreen_rgba(&with_list, w, h))
        .unwrap();
    assert_px(&rebuilt, w, 150, 90, bp, "stale B removed");
    assert_px(&rebuilt, w, 60, 40, over(a, bp), "A kept");
    // Orphan scratch commands alone render nothing and keep the list empty.
    let mut orphan = UiDisplayList::default();
    orphan.push_commands(&cmds).unwrap();
    assert!(orphan.is_empty());
}

#[test]
fn ordered_sequences_paint_in_caller_order_and_batch_by_run() {
    let (w, h) = (256, 128);
    let mut gpu = open();
    let white = white_texture(&mut gpu);
    let bp = [0.2; 3];
    let a = [0.5, 0., 0., 0.5];
    let b = [0., 0.3, 0., 0.3];
    let c = [0., 0., 0.4, 0.4];
    let dd = [0.3, 0.3, 0.3, 0.3];
    let first = [
        quad([0., 0., w as f32, h as f32], GRAY),
        quad([60., 30., 120., 60.], a),
    ];
    let last = [quad([100., 50., 60., 30.], dd)];
    let overlay = UiOverlayQuad::new(
        [
            80. / w as f32,
            40. / h as f32,
            100. / w as f32,
            50. / h as f32,
        ],
        white,
        b,
    );
    let line = UiLine2D {
        start: [0., 64. / h as f32],
        end: [1., 64. / h as f32],
        thickness_px: 16.,
        tint: c,
    };
    let forward = [
        UiScreenItem::Shapes(&first),
        UiScreenItem::Overlay(overlay),
        UiScreenItem::Line(line),
        UiScreenItem::Shapes(&last),
    ];
    let reversed = [forward[0], forward[2], forward[1], forward[3]];
    let f = packet(w, h);
    let p = render_ui(&mut gpu, &f, &comp(&forward), w, h);
    assert_px(
        &p,
        w,
        120,
        64,
        over(dd, over(c, over(b, over(a, bp)))),
        "A,B,C,D",
    );
    let r = render_ui(&mut gpu, &f, &comp(&reversed), w, h);
    assert_px(
        &r,
        w,
        120,
        64,
        over(dd, over(b, over(c, over(a, bp)))),
        "A,C,B,D",
    );
    // Two SDF runs split by the overlay and line barriers, each barrier one draw.
    assert_eq!(
        telemetry_delta(&mut gpu, &f, &comp(&forward), w, h),
        (4, 2 * 2 + 2 + 2 + 2)
    );

    // N adjacent simple instances: +1 call, +2N triangles; adjacent Shapes coalesce.
    let n: Vec<_> = (0..7)
        .map(|i| quad([10. + 20. * i as f32, 10., 12., 12.], [0.1, 0.1, 0.1, 0.1]))
        .collect();
    let whole = [UiScreenItem::Shapes(&n)];
    assert_eq!(telemetry_delta(&mut gpu, &f, &comp(&whole), w, h), (1, 14));
    let split = [UiScreenItem::Shapes(&n[..3]), UiScreenItem::Shapes(&n[3..])];
    assert_eq!(telemetry_delta(&mut gpu, &f, &comp(&split), w, h), (1, 14));
    let barrier = [
        UiScreenItem::Shapes(&n[..3]),
        UiScreenItem::Overlay(overlay),
        UiScreenItem::Shapes(&n[3..]),
    ];
    assert_eq!(
        telemetry_delta(&mut gpu, &f, &comp(&barrier), w, h),
        (3, 16)
    );
    // Fully clipped or empty streams issue zero SDF draws.
    let clipped = [UiSdfCmd::Quad {
        rect: [10., 10., 20., 20.],
        radius: 0.,
        paint: UiPaint {
            rgba: [1.; 4],
            clip: Some([100., 100., 5., 5.]),
        },
    }];
    let clipped = [UiScreenItem::Shapes(&clipped)];
    assert_eq!(telemetry_delta(&mut gpu, &f, &comp(&clipped), w, h), (0, 0));

    // Display seam at equal Z: Shapes -> textured display -> Shapes on one plane.
    let canvas = [400., 200.];
    let transform =
        Mat4::from_translation(Vec3::new(0., 0., -2.)) * Mat4::from_scale(Vec3::new(1., 0.5, 1.));
    let tex = gpu.upload_ui_rgba_texture(1, 1, &[0, 0, 128, 128]).unwrap();
    let mut stored = [0u8; 4];
    encode_ui_rgba(&[0, 0, 128, 128], &mut stored);
    let t = [
        decode(stored[0]),
        decode(stored[1]),
        decode(stored[2]),
        f32::from(stored[3]) / 255.,
    ];
    let s1 = [
        quad([0., 0., 400., 200.], GRAY),
        quad([100., 50., 200., 100.], a),
    ];
    let s2 = [quad([150., 75., 100., 50.], dd)];
    let panels = [UiSdfPanel {
        transform,
        canvas,
        standard_glow: &[],
    }];
    let display = DisplayQuad {
        transform,
        texture: tex,
    };
    let forward = [
        UiDisplayItem::Shapes {
            panel: 0,
            commands: &s1,
        },
        UiDisplayItem::Texture(display),
        UiDisplayItem::Shapes {
            panel: 0,
            commands: &s2,
        },
    ];
    let reversed = [forward[0], forward[2], forward[1]];
    let mut fc = packet(w, h);
    fc.cockpit = Some(cockpit(w, h));
    let center = project(w, h, transform, canvas, [200., 100.]);
    let (cx, cy) = (center.x as u32, center.y as u32);
    let disp = |displays| UiComposition {
        panels: &panels,
        displays,
        ..Default::default()
    };
    let p = render_ui(&mut gpu, &fc, &disp(&forward), w, h);
    assert_px(
        &p,
        w,
        cx,
        cy,
        over(dd, over(t, over(a, bp))),
        "display A,T,D",
    );
    let r = render_ui(&mut gpu, &fc, &disp(&reversed), w, h);
    assert_px(
        &r,
        w,
        cx,
        cy,
        over(t, over(dd, over(a, bp))),
        "display A,D,T",
    );
    assert_eq!(
        telemetry_delta(&mut gpu, &fc, &disp(&forward), w, h),
        (3, 2 * 2 + 2 + 2)
    );
    // More than eight textured displays plus panels is an input error.
    let many = [UiDisplayItem::Texture(display); 8];
    assert!(gpu
        .render_offscreen_rgba_with_ui(&fc, &disp(&many), w, h)
        .is_err());
    // Panels and displays require a cockpit; any UI requires a scene camera.
    assert!(gpu
        .render_offscreen_rgba_with_ui(&packet(w, h), &disp(&forward), w, h)
        .is_err());
    let flat = FramePacket::triangles(
        &[[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
        [0., 0., 0., 1.],
    );
    let tiny = forward_screen();
    assert!(gpu
        .render_offscreen_rgba_with_ui(&flat, &comp(&tiny), w, h)
        .is_err());
    let bad_panel = [UiDisplayItem::Shapes {
        panel: 3,
        commands: &s2,
    }];
    assert!(gpu
        .render_offscreen_rgba_with_ui(&fc, &disp(&bad_panel), w, h)
        .is_err());
}

fn comp<'a>(screen: &'a [UiScreenItem<'a>]) -> UiComposition<'a> {
    UiComposition {
        screen,
        ..Default::default()
    }
}

fn forward_screen() -> [UiScreenItem<'static>; 1] {
    const Q: [UiSdfCmd; 1] = [UiSdfCmd::Quad {
        rect: [0., 0., 4., 4.],
        radius: 0.,
        paint: UiPaint {
            rgba: [1.; 4],
            clip: None,
        },
    }];
    [UiScreenItem::Shapes(&Q)]
}

#[test]
fn arcs_and_progress_bars_cover_their_specified_intervals() {
    let (w, h) = (256, 160);
    let mut gpu = open();
    let f = packet(w, h);
    let black = [0., 0., 0., 1.];
    let fill = [0.9, 0.9, 0.9, 1.];
    let bg = [quad([0., 0., w as f32, h as f32], black)];
    let shot = |gpu: &mut WgpuRenderer, cmds: &[UiSdfCmd]| {
        let screen = [UiScreenItem::Shapes(&bg), UiScreenItem::Shapes(cmds)];
        render_ui(
            gpu,
            &f,
            &UiComposition {
                screen: &screen,
                ..Default::default()
            },
            w,
            h,
        )
    };
    let arc = |start: f32, sweep: f32, cap| UiSdfCmd::Arc {
        center: [128., 80.],
        radius: 50.,
        width: 16.,
        start_rad: start.to_radians(),
        sweep_rad: sweep.to_radians(),
        cap,
        paint: paint(fill),
    };
    let at = |deg: f32| {
        let a = deg.to_radians();
        ((128. + 50. * a.cos()) as u32, (80. + 50. * a.sin()) as u32)
    };
    for cap in [UiCap::Butt, UiCap::Round] {
        let p = shot(&mut gpu, &[arc(350., 30., cap)]);
        let (x, y) = at(0.);
        assert_px(&p, w, x, y, [0.9; 3], "0 deg inside");
        let (x, y) = at(10.);
        assert_px(&p, w, x, y, [0.9; 3], "10 deg inside");
        let (x, y) = at(180.);
        assert_px(&p, w, x, y, [0.; 3], "180 deg outside");
        let (x, y) = at(90.);
        assert_px(&p, w, x, y, [0.; 3], "90 deg outside");
        assert_eq!(p, shot(&mut gpu, &[arc(20., -30., cap)]), "reverse sweep");
        assert_eq!(
            p,
            shot(&mut gpu, &[arc(350. - 720., 30., cap)]),
            "wrapped start"
        );
    }
    // Butt caps stop at the end angle; round caps extend by the half width.
    let (butt, round) = (
        shot(&mut gpu, &[arc(0., 90., UiCap::Butt)]),
        shot(&mut gpu, &[arc(0., 90., UiCap::Round)]),
    );
    let beyond = (178, 75);
    assert_px(&butt, w, beyond.0, beyond.1, [0.; 3], "butt arc cap");
    assert_px(&round, w, beyond.0, beyond.1, [0.9; 3], "round arc cap");
    let ring = UiSdfCmd::Ring {
        center: [128., 80.],
        radius: 50.,
        width: 16.,
        paint: paint(fill),
    };
    assert_eq!(
        shot(&mut gpu, &[arc(33., 360., UiCap::Butt)]),
        shot(&mut gpu, &[ring]),
        "full turn"
    );
    assert_eq!(
        shot(&mut gpu, &[arc(33., 0., UiCap::Round)]),
        shot(&mut gpu, &[]),
        "zero turn"
    );

    let track = [0.25, 0.25, 0.25, 1.];
    let green = [0., 0.6, 0., 1.];
    let bar = |progress| UiSdfCmd::Bar {
        rect: [40., 40., 160., 40.],
        radius: 8.,
        progress,
        track: paint(track),
        fill: paint(green),
    };
    let zero = shot(&mut gpu, &[bar(0.)]);
    assert_px(&zero, w, 60, 60, [0.25; 3], "progress 0 track only");
    let one = shot(&mut gpu, &[bar(1.)]);
    assert_px(&one, w, 60, 60, [0., 0.6, 0.], "progress 1 fill");
    assert_px(&one, w, 196, 60, [0., 0.6, 0.], "progress 1 right end");
    assert_px(&one, w, 41, 41, [0.; 3], "rounded outer corner excluded");
    assert_px(&one, w, 46, 46, [0., 0.6, 0.], "rounded corner interior");
    let half = shot(&mut gpu, &[bar(0.5)]);
    assert_px(&half, w, 41, 60, [0., 0.6, 0.], "fill left end");
    assert_px(&half, w, 118, 60, [0., 0.6, 0.], "fill right end");
    assert_px(&half, w, 121, 60, [0.25; 3], "track beyond fill");
    assert_px(&half, w, 180, 60, [0.25; 3], "right half track");
    assert_px(
        &half,
        w,
        41,
        41,
        [0.; 3],
        "partial fill keeps the rounded outline",
    );
}

/// Coverage profile along a row in decoded linear luminance of a white-on-black image.
fn coverage(p: &[u8], w: u32, x: u32, y: u32) -> f32 {
    decode(px(p, w, x, y)[1])
}

fn classify(values: impl Iterator<Item = f32>) -> (usize, usize, usize) {
    values.fold((0, 0, 0), |(bg, edge, inner), v| {
        if v < 0.05 {
            (bg + 1, edge, inner)
        } else if v > 0.95 {
            (bg, edge, inner + 1)
        } else {
            (bg, edge + 1, inner)
        }
    })
}

#[test]
fn antialiasing_projection_clip_and_depth() {
    let (w, h) = (512, 256);
    let mut gpu = open();
    let black = [0., 0., 0., 1.];
    let white = [1.; 4];
    let bg = [quad([0., 0., w as f32, h as f32], black)];
    let stroke = [UiSdfCmd::Line {
        start: [40., 40.],
        end: [470., 200.],
        width: 2.,
        cap: UiCap::Round,
        paint: paint(white),
    }];
    let screen = [UiScreenItem::Shapes(&bg), UiScreenItem::Shapes(&stroke)];
    let comp = UiComposition {
        screen: &screen,
        ..Default::default()
    };
    let f = packet(w, h);
    let native = render_ui(&mut gpu, &f, &comp, w, h);
    let (bg_n, edge_n, inner_n) = classify(
        (100..400)
            .flat_map(|x| (0..h).map(move |y| (x, y)))
            .map(|(x, y)| coverage(&native, w, x, y)),
    );
    assert!(
        bg_n > 100 && edge_n >= 1 && inner_n >= 1,
        "screen stroke profile {bg_n}/{edge_n}/{inner_n}"
    );
    // Fractional scene scale: the native stroke on an opaque backplate keeps its profile.
    scaled(&mut gpu, 0.5, 1);
    assert_eq!(
        render_ui(&mut gpu, &f, &comp, w, h),
        native,
        "native stroke at scale 0.5"
    );
    scaled(&mut gpu, 1., 1);

    // Caps and clip edges on screen.
    let caps = |cap| {
        [UiSdfCmd::Line {
            start: [50., 100.],
            end: [150., 100.],
            width: 10.,
            cap,
            paint: paint(white),
        }]
    };
    let (butt, round) = (caps(UiCap::Butt), caps(UiCap::Round));
    for (cmds, beyond, label) in [(&butt, 0., "butt"), (&round, 1., "round")] {
        let s = [UiScreenItem::Shapes(&bg), UiScreenItem::Shapes(cmds)];
        let p = render_ui(
            &mut gpu,
            &f,
            &UiComposition {
                screen: &s,
                ..Default::default()
            },
            w,
            h,
        );
        assert_px(&p, w, 148, 100, [1.; 3], label);
        assert_px(&p, w, 152, 100, [beyond; 3], label);
    }
    let clipped = [UiSdfCmd::Quad {
        rect: [20., 20., 100., 40.],
        radius: 0.,
        paint: UiPaint {
            rgba: white,
            clip: Some([0., 0., 60., 256.]),
        },
    }];
    let s = [UiScreenItem::Shapes(&bg), UiScreenItem::Shapes(&clipped)];
    let p = render_ui(
        &mut gpu,
        &f,
        &UiComposition {
            screen: &s,
            ..Default::default()
        },
        w,
        h,
    );
    assert_px(&p, w, 59, 30, [1.; 3], "inside clip right edge");
    assert_px(&p, w, 60, 30, [0.; 3], "clip right edge is exclusive");

    // 65 degree yawed panel with a wide slanted stroke, internal scale 1.
    let canvas = [400., 200.];
    let transform = Mat4::from_translation(Vec3::new(0., 0., -2.))
        * Mat4::from_rotation_y(65f32.to_radians())
        * Mat4::from_scale(Vec3::new(1.2, 0.6, 1.));
    let panel_cmds = [
        quad([0., 0., 400., 200.], black),
        UiSdfCmd::Line {
            start: [120., 0.],
            end: [280., 200.],
            width: 30.,
            cap: UiCap::Butt,
            paint: paint(white),
        },
    ];
    let panels = [UiSdfPanel {
        transform,
        canvas,
        standard_glow: &[],
    }];
    let displays = [UiDisplayItem::Shapes {
        panel: 0,
        commands: &panel_cmds,
    }];
    let pc = UiComposition {
        panels: &panels,
        displays: &displays,
        ..Default::default()
    };
    let mut fc = packet(w, h);
    fc.cockpit = Some(cockpit(w, h));
    let panel_img = render_ui(&mut gpu, &fc, &pc, w, h);
    let row = project(w, h, transform, canvas, [200., 100.]).y as u32;
    let (x0, x1) = (
        project(w, h, transform, canvas, [20., 100.]).x as u32,
        project(w, h, transform, canvas, [380., 100.]).x as u32,
    );
    let (lo, hi) = (x0.min(x1), x0.max(x1));
    let (bg_p, edge_p, inner_p) = classify((lo..hi).map(|x| coverage(&panel_img, w, x, row)));
    assert!(
        bg_p >= 4 && edge_p >= 1 && inner_p >= 2,
        "panel stroke profile {bg_p}/{edge_p}/{inner_p} over {lo}..{hi}"
    );

    // A foreground cabin mesh covering the left half of the view hides that half of the plane.
    let flat =
        Mat4::from_translation(Vec3::new(0., 0., -2.)) * Mat4::from_scale(Vec3::new(1., 0.5, 1.));
    let half_w = 0.45f32.tan() * w as f32 / h as f32;
    let cab_mat = gpu.register_material(MaterialDesc::default()).unwrap();
    let mut boxb = MeshBuilder::default();
    boxb.add_beveled_box(Vec3::new(half_w / 2., 1., 0.05), 0.002);
    let cab = gpu.register_mesh(boxb, cab_mat).unwrap();
    let cab_poses = [pose(Mat4::from_translation(Vec3::new(
        -half_w / 2.,
        0.,
        -1.,
    )))];
    let cab_ranges = [(cab, 0, 1)];
    let flat_panels = [UiSdfPanel {
        transform: flat,
        canvas,
        standard_glow: &[],
    }];
    let flat_comp = UiComposition {
        panels: &flat_panels,
        displays: &displays,
        ..Default::default()
    };
    let mut hidden = packet(w, h);
    hidden.cockpit = Some(CockpitPassDesc {
        poses: &cab_poses,
        mesh_ranges: &cab_ranges,
        ..cockpit(w, h)
    });
    let with_panel = render_ui(&mut gpu, &hidden, &flat_comp, w, h);
    let without = render_ui(&mut gpu, &hidden, &UiComposition::default(), w, h);
    let rows = h / 2 - 10..h / 2 + 10;
    let column = |p: &[u8], x: u32| rows.clone().map(|y| px(p, w, x, y)).collect::<Vec<_>>();
    assert_eq!(
        column(&with_panel, w / 2 - 20),
        column(&without, w / 2 - 20),
        "cabin hides panel"
    );
    assert_ne!(
        column(&with_panel, w / 2 + 20),
        column(&without, w / 2 + 20),
        "uncovered half shows the panel"
    );

    // A second coplanar display drawn later passes where only prior display color exists.
    let red = [0.8, 0., 0., 1.];
    let blue = [0., 0., 0.5, 0.5];
    let one = [quad([0., 0., 400., 200.], red)];
    let two = [quad([100., 50., 200., 100.], blue)];
    let panels2 = [
        UiSdfPanel {
            transform: flat,
            canvas,
            standard_glow: &[],
        },
        UiSdfPanel {
            transform: flat,
            canvas,
            standard_glow: &[],
        },
    ];
    let displays2 = [
        UiDisplayItem::Shapes {
            panel: 0,
            commands: &one,
        },
        UiDisplayItem::Shapes {
            panel: 1,
            commands: &two,
        },
    ];
    let p = render_ui(
        &mut gpu,
        &fc,
        &UiComposition {
            panels: &panels2,
            displays: &displays2,
            ..Default::default()
        },
        w,
        h,
    );
    let c = project(w, h, flat, canvas, [200., 100.]);
    assert_px(
        &p,
        w,
        c.x as u32,
        c.y as u32,
        over(blue, [0.8, 0., 0.]),
        "coplanar second display",
    );
}

#[test]
fn crisp_ui_is_isolated_from_optics_and_glow_only_feeds_standard() {
    let (w, h) = (192, 128);
    let modes = [
        OpticsMode::Standard,
        OpticsMode::NightVision,
        OpticsMode::ThermalWhiteHot,
        OpticsMode::ThermalIronbow,
    ];
    let mut gpu = open();
    let canopy_mat = gpu.register_material(MaterialDesc::default()).unwrap();
    let mut pane = MeshBuilder::default();
    pane.add_beveled_box(Vec3::new(2., 1., 0.01), 0.001);
    let canopy = gpu.register_mesh(pane, canopy_mat).unwrap();
    let canopy_poses = [pose(Mat4::from_translation(Vec3::new(0., 0., -1.)))];
    let canvas = [200., 100.];
    let transform = Mat4::from_translation(Vec3::new(0.6, 0., -2.))
        * Mat4::from_scale(Vec3::new(0.5, 0.25, 1.));
    let patch = [0.1, 0.6, 0.3, 1.];
    let panel_cmds = [quad([0., 0., 200., 100.], patch)];
    let screen_cmds = [quad([10., 10., 40., 30.], patch)];
    let glow = [quad([60., 30., 80., 40.], [40., 40., 40., 1.])];
    let screen = [UiScreenItem::Shapes(&screen_cmds)];
    let displays = [UiDisplayItem::Shapes {
        panel: 0,
        commands: &panel_cmds,
    }];
    let panels = |glow: &'static [UiSdfCmd]| {
        [UiSdfPanel {
            transform,
            canvas,
            standard_glow: glow,
        }]
    };
    let lit: &'static [UiSdfCmd] = Box::leak(Box::new(glow));
    let p_plain = panels(&[]);
    let p_glow = panels(lit);
    let comp = |panels| UiComposition {
        screen: &screen,
        panels,
        displays: &displays,
    };
    let center = project(w, h, transform, canvas, [100., 50.]);
    let (cx, cy) = (center.x as u32, center.y as u32);
    for msaa in [1, 4] {
        for scale in [1., 0.5] {
            scaled(&mut gpu, scale, msaa);
            for with_canopy in [false, true] {
                for mode in modes {
                    let mut f = packet(w, h);
                    f.optics.mode = mode;
                    f.cockpit = Some(CockpitPassDesc {
                        poses: &canopy_poses,
                        canopy: with_canopy.then_some((canopy, 0)),
                        ..cockpit(w, h)
                    });
                    let label = format!("{mode:?} canopy={with_canopy} scale={scale} msaa={msaa}");
                    let p = render_ui(&mut gpu, &f, &comp(&p_plain), w, h);
                    assert_px(&p, w, 30, 25, [0.1, 0.6, 0.3], &format!("native {label}"));
                    // Scaled near patches: probe well inside, away from the upscaler footprint.
                    assert_px(&p, w, cx, cy, [0.1, 0.6, 0.3], &format!("display {label}"));
                    // Outside a crisp native patch the frame equals an empty-UI frame.
                    let bare = render_ui(
                        &mut gpu,
                        &f,
                        &UiComposition {
                            panels: &p_plain,
                            displays: &displays,
                            ..Default::default()
                        },
                        w,
                        h,
                    );
                    for (x, y) in [(70, 25), (5, 60), (30, 50)] {
                        assert_eq!(
                            px(&p, w, x, y),
                            px(&bare, w, x, y),
                            "{label} outside native patch"
                        );
                    }
                    let glowing = render_ui(&mut gpu, &f, &comp(&p_glow), w, h);
                    if mode == OpticsMode::Standard {
                        f.optics.bloom = 0.13;
                        let a = render_ui(&mut gpu, &f, &comp(&p_plain), w, h);
                        let b = render_ui(&mut gpu, &f, &comp(&p_glow), w, h);
                        let roi = (cy - 20..cy + 20).flat_map(|y| [(cx.saturating_sub(48), y)]);
                        assert!(
                            roi.clone().any(|(x, y)| px(&a, w, x, y) != px(&b, w, x, y)),
                            "{label}: glow must reach the exterior through bloom"
                        );
                    } else {
                        assert_eq!(glowing, p, "{label}: sensor modes skip glow");
                    }
                }
            }
        }
    }
    // Exposure history is unaffected by native UI on fresh renderers with matched timelines.
    let mut with_ui = open();
    let mut without_ui = open();
    for frame in 0..4 {
        let mut f = packet(w, h);
        f.optics.auto_exposure = 2.;
        f.sky.time = frame as f32 / 30.;
        let a = render_ui(
            &mut with_ui,
            &f,
            &UiComposition {
                screen: &screen,
                ..Default::default()
            },
            w,
            h,
        );
        let b = render_ui(&mut without_ui, &f, &UiComposition::default(), w, h);
        for (x, y) in [(70, 25), (100, 100), (150, 60)] {
            assert_eq!(
                px(&a, w, x, y),
                px(&b, w, x, y),
                "frame {frame} outside patch"
            );
        }
        assert_px(&a, w, 30, 25, [0.1, 0.6, 0.3], "patch under auto exposure");
    }
}

#[test]
fn shorter_lists_and_resized_targets_never_draw_stale_instances() {
    let mut gpu = open();
    let many: Vec<_> = (0..40)
        .map(|i| {
            quad(
                [(i % 10) as f32 * 20., (i / 10) as f32 * 20., 16., 16.],
                [0.4, 0.1, 0.1, 0.5],
            )
        })
        .collect();
    let few = [quad([0., 0., 16., 16.], [0.1, 0.4, 0.1, 0.5])];
    let shot = |gpu: &mut WgpuRenderer, cmds: &[UiSdfCmd], w, h| {
        let screen = [UiScreenItem::Shapes(cmds)];
        render_ui(
            gpu,
            &packet(w, h),
            &UiComposition {
                screen: &screen,
                ..Default::default()
            },
            w,
            h,
        )
    };
    shot(&mut gpu, &many, 200, 100);
    let reused = shot(&mut gpu, &few, 256, 128);
    let mut fresh = open();
    assert_eq!(reused, shot(&mut fresh, &few, 256, 128));
}

// ---------------------------------------------------------------------------------------------
// Linear transmission calibration.
// ---------------------------------------------------------------------------------------------

fn luminance(v: [f32; 4]) -> f32 {
    0.2126 * v[0] + 0.7152 * v[1] + 0.0722 * v[2]
}

struct Calibration {
    w: u32,
    h: u32,
    t: Vec<f32>,
}

impl Calibration {
    fn roi(&self, x: (f32, f32), y: (f32, f32)) -> impl Iterator<Item = (u32, u32, f32)> + '_ {
        let (x0, x1) = ((x.0 * self.w as f32) as u32, (x.1 * self.w as f32) as u32);
        let (y0, y1) = ((y.0 * self.h as f32) as u32, (y.1 * self.h as f32) as u32);
        (y0..y1).flat_map(move |yy| {
            (x0..x1).map(move |xx| (xx, yy, self.t[(yy * self.w + xx) as usize]))
        })
    }
    #[track_caller]
    fn expect(&self, x: (f32, f32), y: (f32, f32), want: f32, label: &str) {
        let mut n = 0;
        for (xx, yy, t) in self.roi(x, y) {
            assert!(
                (t - want).abs() <= 0.002,
                "{label}: T({xx},{yy}) = {t}, want {want}"
            );
            n += 1;
        }
        assert!(n > 0, "{label}: empty ROI");
    }
}

fn transmission(
    gpu: &mut WgpuRenderer,
    f: &mut FramePacket,
    open_f: &mut FramePacket,
    w: u32,
    h: u32,
) -> Calibration {
    let mut capture = |f: &mut FramePacket, rgb: [f32; 3]| {
        f.diagnostic_exterior = Some(rgb);
        let v = gpu
            .validated(|g| g.render_offscreen_linear_rgba16f(f, w, h))
            .unwrap();
        assert_eq!(v.len(), (w * h) as usize);
        v
    };
    let (black, white) = (capture(f, [0.; 3]), capture(f, [1.; 3]));
    let (open_black, open_white) = (capture(open_f, [0.; 3]), capture(open_f, [1.; 3]));
    let t = (0..black.len())
        .map(|i| {
            let num = luminance(std::array::from_fn(|c| white[i][c] - black[i][c]));
            let den = luminance(std::array::from_fn(|c| open_white[i][c] - open_black[i][c]));
            assert!(
                den.is_finite() && den > 1e-6,
                "calibration denominator at {i}: {den}"
            );
            num / den
        })
        .collect();
    Calibration { w, h, t }
}

/// Layout for the cockpit camera (fov 0.9, aspect ~2) at w=257, h=129:
/// occluder at uv x 0.05..0.25, canopy pane at uv x 0.3..0.7 / y 0.2..0.8,
/// glass panel at uv x 0.75..0.95 / y 0.3..0.7, native matte at uv x 0.4..0.6 / y 0.85..0.95.
#[test]
fn linear_transmission_calibration_recovers_known_layers() {
    let (w, h) = (257u32, 129u32);
    let aspect = w as f32 / h as f32;
    let half = |depth: f32| Vec2::new(depth * 0.45f32.tan() * aspect, depth * 0.45f32.tan());
    let mut gpu = open();
    let cab_mat = gpu.register_material(MaterialDesc::default()).unwrap();
    let box_mesh = |gpu: &mut WgpuRenderer, extent: Vec3| {
        let mut b = MeshBuilder::default();
        b.add_beveled_box(extent, 0.002);
        gpu.register_mesh(b, cab_mat).unwrap()
    };
    let (o, c, g) = (half(1.5), half(3.), half(2.));
    let occluder = box_mesh(&mut gpu, Vec3::new(0.2 * o.x, 0.5 * o.y, 0.05));
    let pane = box_mesh(&mut gpu, Vec3::new(0.4 * c.x, 0.6 * c.y, 0.005));
    let occluder_at = |ndc_x: f32| pose(Mat4::from_translation(Vec3::new(ndc_x * o.x, 0., -1.5)));
    let canopy_pose = pose(Mat4::from_translation(Vec3::new(0., 0., -3.)));
    let glass_t = Mat4::from_translation(Vec3::new(0.7 * g.x, 0., -2.))
        * Mat4::from_scale(Vec3::new(0.2 * g.x, 0.4 * g.y, 1.));
    let glass_cmds = [quad([0., 0., 100., 100.], [0., 0., 0., 0.10])];
    let matte_cmds = [quad(
        [
            w as f32 * 0.4,
            h as f32 * 0.85,
            w as f32 * 0.2,
            h as f32 * 0.1,
        ],
        [0.3, 0.3, 0.3, 1.],
    )];
    let mut list = UiDisplayList::default();
    let glass = list.push_commands(&glass_cmds).unwrap();
    let matte = list.push_commands(&matte_cmds).unwrap();
    let panel = list
        .push_panel(UiSdfPanelDesc {
            transform: glass_t,
            canvas: [100., 100.],
            standard_glow: 0..0,
        })
        .unwrap();
    list.push_display(UiDisplayOp::Shapes {
        panel,
        commands: glass,
    })
    .unwrap();
    list.push_screen(UiScreenOp::Shapes(matte)).unwrap();
    let ranges = [(occluder, 0, 1)];
    let clear_poses = [occluder_at(-0.7), canopy_pose];
    let blocked_poses = [occluder_at(0.7), canopy_pose];

    for mode in [OpticsMode::Standard, OpticsMode::ThermalWhiteHot] {
        for scale in [1., 0.5] {
            scaled(&mut gpu, scale, 1);
            let label = format!("{mode:?} scale {scale}");
            let mut open_f = FramePacket::scene(camera(w, h));
            open_f.optics.mode = mode;
            let mut f = FramePacket::scene(camera(w, h));
            f.optics.mode = mode;
            f.ui = Some(&list);
            f.cockpit = Some(CockpitPassDesc {
                poses: &clear_poses,
                mesh_ranges: &ranges,
                canopy: Some((pane, 1)),
                ..cockpit(w, h)
            });
            let cal = transmission(&mut gpu, &mut f, &mut open_f, w, h);
            cal.expect((0.42, 0.58), (0.03, 0.12), 1.0, &format!("open {label}"));
            cal.expect(
                (0.10, 0.20),
                (0.35, 0.65),
                0.0,
                &format!("occluder {label}"),
            );
            cal.expect((0.80, 0.90), (0.38, 0.62), 0.90, &format!("glass {label}"));
            cal.expect(
                (0.46, 0.54),
                (0.42, 0.58),
                1.0,
                &format!("canopy centre {label}"),
            );
            cal.expect((0.42, 0.58), (0.87, 0.93), 0.0, &format!("matte {label}"));
            if scale == 1. {
                // Off-centre pane ROI follows the authored edge attenuation.
                for (x, y, t) in cal.roi((0.64, 0.68), (0.66, 0.74)) {
                    let uv = Vec2::new((x as f32 + 0.5) / w as f32, (y as f32 + 0.5) / h as f32);
                    let s = (((uv - 0.5).length() - 0.12) / 0.43).clamp(0., 1.);
                    let want = 1. - 0.04 * s * s * (3. - 2. * s);
                    assert!(want < 0.997, "probe must sit in the attenuated band");
                    assert!(
                        (t - want).abs() <= 0.002,
                        "{label} pane ({x},{y}) T={t} want {want}"
                    );
                }
            }
            // A near occluder in front of the glass wins the depth test.
            f.cockpit = Some(CockpitPassDesc {
                poses: &blocked_poses,
                mesh_ranges: &ranges,
                canopy: Some((pane, 1)),
                ..cockpit(w, h)
            });
            let blocked = transmission(&mut gpu, &mut f, &mut open_f, w, h);
            blocked.expect(
                (0.80, 0.90),
                (0.38, 0.62),
                0.0,
                &format!("occluded glass {label}"),
            );
        }
    }
}

#[test]
fn diagnostic_capture_is_linear_oriented_validated_and_history_free() {
    let (w, h) = (257, 64);
    let mut gpu = open();
    scaled(&mut gpu, 1., 1);
    let mut f = FramePacket::scene(camera(w, h));
    f.diagnostic_exterior = Some([2.0, 0.25, 0.5]);
    let v = gpu
        .validated(|g| g.render_offscreen_linear_rgba16f(&f, w, h))
        .unwrap();
    assert_eq!(v.len(), (w * h) as usize);
    for p in [&v[0], &v[(w * h / 2) as usize], v.last().unwrap()] {
        for (c, want) in [2.0, 0.25, 0.5, 1.0].into_iter().enumerate() {
            assert!((p[c] - want).abs() <= 0.002, "{p:?}");
        }
    }
    // Top-left orientation: a native patch in the top-left corner lands at index 0.
    let corner = [quad([0., 0., 8., 4.], [0., 0., 0., 1.])];
    let screen = [UiScreenItem::Shapes(&corner)];
    let mut list = UiDisplayList::default();
    let r = list.push_commands(&corner).unwrap();
    list.push_screen(UiScreenOp::Shapes(r)).unwrap();
    f.ui = Some(&list);
    let v = gpu.render_offscreen_linear_rgba16f(&f, w, h).unwrap();
    assert_eq!(v[0][0], 0.);
    assert_eq!(v[3 * w as usize + 7][0], 0.);
    assert!((v[8][0] - 2.).abs() < 0.002 && (v[4 * w as usize][0] - 2.).abs() < 0.002);
    let _ = screen;
    // Byte APIs accept the override and encode the float image for inspection.
    f.ui = None;
    f.diagnostic_exterior = Some([0.5; 3]);
    let bytes = gpu.render_offscreen_rgba(&f, w, h).unwrap();
    assert!(px(&bytes, w, 100, 30)[..3]
        .iter()
        .all(|&b| b.abs_diff(encode(0.5)) <= 1));
    // Invalid overrides and missing prerequisites are input errors.
    f.diagnostic_exterior = Some([f32::NAN, 0., 0.]);
    assert!(gpu.render_offscreen_linear_rgba16f(&f, w, h).is_err());
    assert!(gpu.render_offscreen_rgba(&f, w, h).is_err());
    f.diagnostic_exterior = None;
    assert!(gpu.render_offscreen_linear_rgba16f(&f, w, h).is_err());
    let mut flat = FramePacket::triangles(
        &[[0., 0., 0.], [1., 0., 0.], [0., 1., 0.]],
        [0., 0., 0., 1.],
    );
    flat.diagnostic_exterior = Some([1.; 3]);
    assert!(gpu.render_offscreen_linear_rgba16f(&flat, w, h).is_err());
    assert!(gpu.render_offscreen_rgba(&flat, w, h).is_err());
    // Values are clamped to the binary16 range.
    f.diagnostic_exterior = Some([1e9, -3., 0.]);
    let v = gpu.render_offscreen_linear_rgba16f(&f, w, h).unwrap();
    assert_eq!([v[0][0], v[0][1]], [65504., 0.]);

    // Production histories: diagnostic captures between frames change nothing.
    let production = |frame: u32| {
        let mut p = packet(w, h);
        p.optics.auto_exposure = 2.;
        p.sky.time = frame as f32 / 30.;
        p
    };
    let a = open();
    let b = open();
    let first_a = a.render_offscreen_rgba(&production(0), w, h).unwrap();
    let first_b = b.render_offscreen_rgba(&production(0), w, h).unwrap();
    assert_eq!(first_a, first_b);
    let mut diag = production(1);
    diag.diagnostic_exterior = Some([1.; 3]);
    b.render_offscreen_linear_rgba16f(&diag, w, h).unwrap();
    b.render_offscreen_rgba(&diag, w, h).unwrap();
    assert_eq!(
        a.render_offscreen_rgba(&production(1), w, h).unwrap(),
        b.render_offscreen_rgba(&production(1), w, h).unwrap()
    );
}
