#![cfg(not(target_arch = "wasm32"))]

use strata_render::{
    pipeline::{
        binding_ledger, build_boot_pipelines, build_pipeline, legacy_pipeline_state_table,
        vertex_group3_textures, ColorTargetDesc, CoverageMode, DepthMode, LayoutId, PipelineDesc,
        PipelineError, StageBindings, VertexLayout, LAYOUT_DESCS, PIPELINE_LAYOUTS,
    },
    shading,
};
use wgpu as g;

fn adapter() -> g::Adapter {
    let instance = g::Instance::default();
    pollster::block_on(instance.request_adapter(&g::RequestAdapterOptions::default()))
        .expect("WebGPU adapter")
}

fn empty_features_device(adapter: &g::Adapter) -> (g::Device, g::Queue) {
    pollster::block_on(adapter.request_device(
        &g::DeviceDescriptor {
            label: Some("empty feature pipeline verification"),
            required_features: g::Features::empty(),
            required_limits: g::Limits::default(),
            memory_hints: Default::default(),
        },
        None,
    ))
    .expect("device with default WebGPU limits and no optional features")
}

const fn stage(
    sampled_textures: u32,
    samplers: u32,
    storage_buffers: u32,
    uniform_buffers: u32,
) -> StageBindings {
    StageBindings {
        sampled_textures,
        samplers,
        storage_buffers,
        uniform_buffers,
    }
}

#[test]
fn binding_ledger_within_webgpu_limits() {
    use LayoutId::*;
    let ledger = binding_ledger();
    assert_eq!(ledger.len(), PIPELINE_LAYOUTS.len());
    for (index, row) in ledger.iter().enumerate() {
        assert!(!ledger[..index]
            .iter()
            .any(|other| other.pipeline == row.pipeline));
        for bindings in [row.vertex, row.fragment, row.compute] {
            assert!(bindings.sampled_textures <= 15, "{row:?}");
            assert!(bindings.samplers <= 16, "{row:?}");
            assert!(bindings.storage_buffers <= 8, "{row:?}");
        }
    }
    let check = |name, groups, vertex, fragment, compute| {
        let row = ledger
            .iter()
            .find(|r| r.pipeline == name)
            .unwrap_or_else(|| panic!("missing {name}"));
        assert_eq!(row.groups, groups, "{name}");
        assert_eq!(row.vertex, vertex, "{name}");
        assert_eq!(row.fragment, fragment, "{name}");
        assert_eq!(row.compute, compute, "{name}");
    };
    let empty = StageBindings::default();
    for name in ["pbr_opaque", "terrain"] {
        check(
            name,
            [FrameMesh, Material, Scene, World],
            stage(0, 0, 4, 3),
            stage(15, 3, 4, 3),
            empty,
        );
    }
    check(
        "terrain_layered",
        [FrameMesh, TerrainLayers, Scene, World],
        stage(0, 0, 4, 3),
        stage(15, 3, 4, 3),
        empty,
    );
    for name in [
        "organic_skin",
        "organic_skin_dither",
        "organic_fur_base",
        "organic_fur_base_dither",
        "organic_card",
        "organic_card_dither",
        "organic_card_core",
        "organic_card_core_dither",
        "organic_card_fringe",
        "organic_card_fringe_dither",
        "organic_eye",
        "organic_eye_dither",
        "organic_eye_film",
        "organic_eye_film_dither",
    ] {
        check(
            name,
            [FrameMesh, MaterialOrganic, SceneOrganic, World],
            stage(0, 0, 5, 3),
            stage(15, 3, 5, 3),
            empty,
        );
    }
    check(
        "organic_shell",
        [FrameMesh, MaterialOrganicShell, SceneOrganic, World],
        stage(1, 1, 5, 3),
        stage(15, 3, 5, 3),
        empty,
    );
    check(
        "decal",
        [FrameMesh, DecalAtlas, Scene, World],
        stage(0, 0, 5, 3),
        stage(14, 3, 5, 3),
        empty,
    );
    check(
        "sky",
        [FrameSky, Empty, Empty, SkyCloud],
        stage(0, 0, 0, 1),
        stage(2, 2, 0, 1),
        empty,
    );
    check(
        "ibl",
        [FrameSky, Empty, Empty, Empty],
        stage(0, 0, 0, 1),
        stage(1, 1, 0, 1),
        empty,
    );
    check(
        "deform",
        [Empty, Empty, Empty, DeformG3],
        empty,
        empty,
        stage(0, 0, 6, 1),
    );
    check(
        "ui_scene",
        [UiSceneG0, UiSceneG1, Empty, UiSceneG3],
        stage(0, 0, 2, 1),
        stage(4, 2, 2, 1),
        empty,
    );

    let layout = |id| LAYOUT_DESCS.iter().find(|d| d.id == id).unwrap().entries;
    assert_eq!(layout(FrameMesh).len(), 1);
    assert_eq!(
        layout(FrameMesh)[0].visibility,
        g::ShaderStages::VERTEX_FRAGMENT
    );
    assert_eq!(layout(World).len(), 10);
    for entry in layout(World) {
        assert_eq!(entry.visibility, g::ShaderStages::FRAGMENT);
    }
    for binding in [4, 6] {
        assert_eq!(
            layout(MaterialOrganicShell)[binding].visibility,
            g::ShaderStages::VERTEX_FRAGMENT
        );
        assert_eq!(
            layout(MaterialOrganic)[binding].visibility,
            g::ShaderStages::FRAGMENT
        );
    }
    let hits = vertex_group3_textures();
    assert!(
        hits.is_empty(),
        "vertex entry points use Group 3 textures: {hits:?}"
    );
}

#[test]
fn boot_pipelines_on_empty_features() {
    let adapter = adapter();
    let (d, q) = empty_features_device(&adapter);
    assert_eq!(d.features(), g::Features::empty());
    let supports_high = [shading::HDR, shading::AUX, shading::DEPTH]
        .into_iter()
        .all(|format| {
            let flags = adapter.get_texture_format_features(format).flags;
            flags.sample_count_supported(4)
                && (format == shading::DEPTH
                    || flags.contains(g::TextureFormatFeatureFlags::MULTISAMPLE_RESOLVE))
        });
    for samples in [1, 4] {
        if samples == 4 && !supports_high {
            continue;
        }
        d.push_error_scope(g::ErrorFilter::Validation);
        build_boot_pipelines(&d, &q, samples);
        let error = pollster::block_on(d.pop_error_scope());
        assert!(error.is_none(), "{samples}× pipeline boot: {error:?}");
    }
}

#[test]
fn legacy_pipeline_state_table_matches_inference() {
    for row in legacy_pipeline_state_table() {
        assert_eq!(row.inferred_state(), row.state, "{row:?}");
    }
}

#[test]
fn build_pipeline_rejects_invalid_coverage() {
    let (d, _q) = empty_features_device(&adapter());
    let module = shading::create_module(
        &d,
        "vertex layout fixture",
        r#"
        struct MeshInput {
            @location(0) position: vec3f,
        }
        struct GroomInput {
            @location(0) position: vec3f,
            @location(5) uv: vec2f,
            @location(6) frame: vec2f,
            @location(7) color: vec4f,
        }
        @vertex fn screen() -> @builtin(position) vec4f { return vec4f(0., 0., 0., 1.); }
        @vertex fn mesh(input: MeshInput) -> @builtin(position) vec4f {
            return vec4f(input.position, 1.);
        }
        @vertex fn groom(input: GroomInput) -> @builtin(position) vec4f {
            return vec4f(input.position + vec3f(input.uv + input.frame, input.color.r), 1.);
        }
        @fragment fn color() -> @location(0) vec4f { return vec4f(1.); }
        "#,
    );
    let layout = d.create_pipeline_layout(&Default::default());
    let mut desc = PipelineDesc {
        label: "explicit pipeline",
        module: &module,
        vertex_entry: "screen",
        fragment_entry: Some("color"),
        layout: &layout,
        vertex_layout: VertexLayout::None,
        depth: DepthMode::Off,
        depth_bias: Default::default(),
        coverage: CoverageMode::AlphaToCoverage,
        sample_count: 1,
        cull_mode: None,
        color_targets: &[ColorTargetDesc {
            format: g::TextureFormat::Rgba8Unorm,
            blend: None,
            write_mask: g::ColorWrites::ALL,
        }],
    };
    d.push_error_scope(g::ErrorFilter::Validation);
    assert!(matches!(
        build_pipeline(&d, &desc),
        Err(PipelineError::InvalidCoverage(_))
    ));
    desc.coverage = CoverageMode::CutoutCoreFringe;
    desc.sample_count = 4;
    assert!(matches!(
        build_pipeline(&d, &desc),
        Err(PipelineError::InvalidCoverage(_))
    ));
    desc.sample_count = 1;
    build_pipeline(&d, &desc).expect("builtins-only vertex entry");
    desc.vertex_entry = "mesh";
    assert!(matches!(
        build_pipeline(&d, &desc),
        Err(PipelineError::VertexLayoutMismatch(_))
    ));
    desc.vertex_layout = VertexLayout::Mesh44PlusGroom16;
    assert!(matches!(
        build_pipeline(&d, &desc),
        Err(PipelineError::VertexLayoutMismatch(_))
    ));
    desc.vertex_entry = "groom";
    build_pipeline(&d, &desc).expect("mesh plus groom vertex stream");
    let error = pollster::block_on(d.pop_error_scope());
    assert!(error.is_none(), "{error:?}");
}

#[test]
fn frame_mesh_rebound_after_sky() {
    let ledger = binding_ledger();
    for (pipeline, frame) in [
        ("sky", LayoutId::FrameSky),
        ("prefilter", LayoutId::FrameSky),
        ("integrate", LayoutId::FrameSky),
        ("pbr_opaque", LayoutId::FrameMesh),
        ("pbr_mirror", LayoutId::FrameMesh),
    ] {
        assert_eq!(
            ledger
                .iter()
                .find(|row| row.pipeline == pipeline)
                .unwrap()
                .groups[0],
            frame
        );
    }
    let passes = include_str!("../src/graph/passes.rs");
    let (_, after_sky) = passes.split_once("p.set_pipeline(&pipes.sky);").unwrap();
    let (before_draw, after_draw) = after_sky.split_once("counts.simple(&mut p, 3);").unwrap();
    assert!(before_draw.contains("p.set_bind_group(0, &frame.sky_group, &[]);"));
    let (before_ranges, _) = after_draw.split_once("self.ranges_world(").unwrap();
    assert!(before_ranges
        .trim_end()
        .ends_with("p.set_bind_group(0, &frame.mesh_group, &[]);"));
}
