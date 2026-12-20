use strata_asset::{
    deform_lod, DeformError, DeformInput, DeformMeshView, DeformReport, LodRange48B, MorphDelta16B,
    MorphTargetScale16B, Str2Mesh, Vertex44B, LOD_FLAG_MORPHS,
};

const SOURCE: Vertex44B = Vertex44B {
    position: [1.25, -0.75, -0.75],
    normal: [0.0, 0.0, 1.0],
    tangent: [i16::MIN, 0, 0, i16::MIN],
    uv: [f32::from_bits(0x7fc0_1234), -0.0],
    surface: [0x12, 0x34, 0x56, 0x78],
};

const SUFFIX: Vertex44B = Vertex44B {
    position: [-2.0, 3.0, 4.0],
    normal: [0.0, 0.0, 1.0],
    tangent: [32767, 0, 0, 32767],
    uv: [0.25, 0.75],
    surface: [9, 8, 7, 6],
};

const IDENTITY: [f32; 12] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
const PALETTE: [[f32; 12]; 4] = [
    [0.0; 12],
    [
        0.0, 0.0, 0.0, 0.0625, 0.0, 1.0, 0.0, 0.25, 0.0, 0.0, 1.0, 0.0,
    ],
    [
        1.0, 0.0, 0.0, 0.0625, 0.0, -2.0, 0.0, 0.25, 0.0, 0.0, 1.0, 0.0,
    ],
    IDENTITY,
];

const MORPH_WEIGHTS: [f32; 12] = [1.0, 1.0, 1.0, 1.0, 0.5, 0.0, 0.0, 0.0, 0.0, -0.25, 0.0, 0.0];

const LOD: LodRange48B = LodRange48B {
    vertex_start: 1,
    vertex_count: 2,
    morph_vertex_count: 1,
    index_start: 0,
    index_count: 0,
    span_start: 2,
    delta_start: 1,
    delta_count: 2,
    world_error_m: 0.0,
    groom_start: 0,
    groom_count: 0,
    flags: LOD_FLAG_MORPHS,
};

fn pair(lo: i16, hi: i16) -> u32 {
    u32::from(lo as u16) | (u32::from(hi as u16) << 16)
}

fn delta(target: u16, [x, y, z]: [i16; 3], [nx, ny, nz]: [i16; 3]) -> MorphDelta16B {
    MorphDelta16B {
        id_dpx: pair(target as i16, x),
        dpy_dpz: pair(y, z),
        dnx_dny: pair(nx, ny),
        dnz_reserved: pair(nz, 0),
    }
}

fn fixture(influence_words: u32) -> Str2Mesh {
    let mut influences = vec![u32::MAX; influence_words as usize];
    let blended = u32::from_le_bytes([0, 1, 255, 255]);
    let rigid = u32::from_le_bytes([2, 255, 255, 255]);
    match influence_words {
        2 => influences.extend([blended, u32::from_le_bytes([170, 85, 0, 0]), rigid, 255]),
        3 => influences.extend([blended, 43690 | (21845 << 16), 0, rigid, 65535, 0]),
        _ => unreachable!(),
    }

    let mut scales = vec![
        MorphTargetScale16B {
            pos_scale: [1.0, 0.5, 0.25],
            nrm_scale: 2.0,
        };
        6
    ];
    scales[5].pos_scale = [0.5, 0.25, 0.375];
    Str2Mesh {
        vertices: vec![SUFFIX, SOURCE, SUFFIX],
        influences,
        influence_words,
        spans: vec![0, 1, 0, 2],
        deltas: vec![
            delta(0xffff, [32767; 3], [32767; 3]),
            delta(0, [32767, i16::MIN, 32767], [0, 32767, 0]),
            delta(5, [i16::MIN, 32767, i16::MIN], [0, 0, i16::MIN]),
        ],
        scales,
        lods: vec![
            LodRange48B {
                vertex_start: 0,
                vertex_count: 1,
                span_start: 0,
                delta_start: 0,
                delta_count: 1,
                ..LOD
            },
            LOD,
        ],
        ..Default::default()
    }
}

fn input(mesh: &Str2Mesh) -> DeformInput<'_> {
    DeformInput {
        mesh: mesh.view(),
        lod: 1,
        palette: &PALETTE[1..],
        morph_weights: &MORPH_WEIGHTS[4..],
    }
}

fn assert_vector(actual: [f32; 3], expected: [f32; 3]) {
    for (actual, expected) in actual.into_iter().zip(expected) {
        assert!((actual - expected).abs() <= 1e-6, "{actual} != {expected}");
    }
}

fn assert_singular_blend(influence_words: u32) {
    let mesh = fixture(influence_words);
    let mut out = vec![SUFFIX; 3];
    let report = deform_lod(&input(&mesh), &mut out).unwrap();

    assert_eq!(report.singular_blend, [0]);
    assert!(report.rest_fallback.is_empty());
    assert_eq!(out.len(), 2);
    assert_vector(out[0].position, [0.6875, 0.25, -0.53125]);
    let length = 10.0_f32.sqrt();
    assert_vector(out[0].normal, [0.0, -1.0 / length, 3.0 / length]);
    assert_eq!(out[0].tangent, [-32767, 0, 0, 32767]);
    assert_eq!(out[0].uv.map(f32::to_bits), SOURCE.uv.map(f32::to_bits));
    assert_eq!(out[0].surface, SOURCE.surface);
    assert_eq!(out[1], SUFFIX);
}

#[test]
fn singular_blend_with_u8_influences() {
    assert_singular_blend(2);
}

#[test]
fn singular_blend_with_u16_influences() {
    assert_singular_blend(3);
}

#[test]
fn skips_morphs_at_both_weight_thresholds() {
    let mesh = fixture(2);
    let mut out = Vec::new();
    let mut weights = MORPH_WEIGHTS;
    for weight in [-1e-4, 1e-4] {
        weights[9] = weight;
        let request = DeformInput {
            morph_weights: &weights[4..],
            ..input(&mesh)
        };
        deform_lod(&request, &mut out).unwrap();
        assert_vector(out[0].position, [1.75 / 3.0 + 0.0625, 0.25, -0.625]);
        let length = 5.0_f32.sqrt();
        assert_vector(out[0].normal, [0.0, -1.0 / length, 2.0 / length]);
    }
}

#[test]
fn rest_fallback_preserves_blended_position() {
    let mesh = fixture(2);
    let mut palette = PALETTE;
    palette[2][10] = 0.0;
    let request = DeformInput {
        palette: &palette[1..],
        ..input(&mesh)
    };
    let mut out = Vec::new();
    let report = deform_lod(&request, &mut out).unwrap();

    assert!(report.singular_blend.is_empty());
    assert_eq!(report.rest_fallback, [0]);
    assert_vector(out[0].position, [0.6875, 0.25, -0.53125 * (2.0 / 3.0)]);
    let length = 13.0_f32.sqrt();
    assert_vector(out[0].normal, [0.0, 2.0 / length, 3.0 / length]);
    assert_eq!(out[0].tangent, [-32767, 0, 0, -32767]);
}

#[test]
fn accumulation_and_fallback_stop_at_the_first_zero_weight() {
    let mut mesh = fixture(2);
    mesh.influences[2] = u32::from_le_bytes([0, 255, 2, 255]);
    mesh.influences[3] = u32::from_le_bytes([170, 0, 85, 0]);
    let mut out = Vec::new();
    let report = deform_lod(&input(&mesh), &mut out).unwrap();
    assert!(report.singular_blend.is_empty());
    assert_eq!(report.rest_fallback, [0]);
    let weight = 2.0 / 3.0;
    assert_vector(
        out[0].position,
        [0.0625 * weight, -0.8125 * weight, -0.53125 * weight],
    );

    mesh.influences[2] = u32::from_le_bytes([0, 255, 3, 255]);
    assert_eq!(
        deform_lod(&input(&mesh), &mut out),
        Err(DeformError::PaletteLength {
            expected: 4,
            actual: 3
        })
    );
}

#[test]
fn cofactor_and_tangent_under_shear_with_four_influences() {
    let matrix = [2.0, 1.0, 0.0, 0.0, 0.0, 3.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0];
    let mut palette = [matrix; 4];
    palette[3][3] = 8.0;
    let mesh = Str2Mesh {
        vertices: vec![Vertex44B {
            position: [1.0, 2.0, 3.0],
            tangent: [32767, 0, 32767, 32767],
            ..SUFFIX
        }],
        influences: vec![
            u32::from_le_bytes([0, 1, 2, 3]),
            32768 | (16384 << 16),
            8192 | (8191 << 16),
        ],
        influence_words: 3,
        lods: vec![LodRange48B {
            vertex_start: 0,
            vertex_count: 1,
            flags: 0,
            ..LOD
        }],
        ..Default::default()
    };
    let request = DeformInput {
        lod: 0,
        palette: &palette,
        morph_weights: &[],
        ..input(&mesh)
    };
    let mut out = Vec::new();
    assert_eq!(
        deform_lod(&request, &mut out).unwrap(),
        DeformReport::default()
    );
    assert_vector(out[0].position, [4.0 + 8.0 * (8191.0 / 65535.0), 6.0, 4.0]);
    let length = 46.0_f32.sqrt();
    assert_vector(out[0].normal, [-3.0 / length, 1.0 / length, 6.0 / length]);
    let tangent_length = 3818.0_f32.sqrt();
    let tangent = [55.0, -3.0, 28.0].map(|v| (v / tangent_length * 32767.0).round() as i16);
    assert_eq!(out[0].tangent, [tangent[0], tangent[1], tangent[2], 32767]);
}

#[test]
fn tangent_pack_rounds_half_to_even() {
    let mesh = fixture(2);
    let mut lod = LOD;
    lod.flags = 0;
    lod.vertex_count = 1;
    let lods = [lod];
    let base = input(&mesh);
    let request_mesh = DeformMeshView {
        influences: &[0, 0, 0, 255],
        lods: &lods,
        ..base.mesh
    };
    let mut out = Vec::new();
    for (scaled_x, expected_x) in [(2.5, -2), (-2.5, 2), (3.5, -4), (-3.5, 4)] {
        let palette = [[
            scaled_x / 32767.0,
            -1.0,
            0.0,
            0.0,
            1.0,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
        ]];
        let request = DeformInput {
            mesh: request_mesh,
            lod: 0,
            palette: &palette,
            morph_weights: &[],
        };
        deform_lod(&request, &mut out).unwrap();
        assert_eq!(out[0].tangent, [expected_x, -32767, 0, -32767]);
    }
}

#[test]
fn rejects_invalid_lod_and_stream_ranges() {
    let mesh = fixture(3);
    let request = input(&mesh);
    let mut out = vec![SUFFIX];
    assert_eq!(
        deform_lod(&DeformInput { lod: 2, ..request }, &mut out),
        Err(DeformError::InvalidLod(2))
    );
    for (view, expected) in [
        (
            DeformMeshView {
                influence_words: 4,
                ..request.mesh
            },
            DeformError::InfluenceWords(4),
        ),
        (
            DeformMeshView {
                vertices: &mesh.vertices[..2],
                ..request.mesh
            },
            DeformError::OutOfBounds("vertices"),
        ),
        (
            DeformMeshView {
                influences: &mesh.influences[..8],
                ..request.mesh
            },
            DeformError::OutOfBounds("influences"),
        ),
        (
            DeformMeshView {
                spans: &mesh.spans[..3],
                ..request.mesh
            },
            DeformError::OutOfBounds("spans"),
        ),
        (
            DeformMeshView {
                spans: &[0, 1, 2, 1],
                ..request.mesh
            },
            DeformError::OutOfBounds("spans"),
        ),
        (
            DeformMeshView {
                spans: &[0, 1, 0, 3],
                ..request.mesh
            },
            DeformError::OutOfBounds("deltas"),
        ),
        (
            DeformMeshView {
                deltas: &mesh.deltas[..2],
                ..request.mesh
            },
            DeformError::OutOfBounds("deltas"),
        ),
        (
            DeformMeshView {
                scales: &mesh.scales[..5],
                ..request.mesh
            },
            DeformError::OutOfBounds("scales"),
        ),
    ] {
        let invalid = DeformInput {
            mesh: view,
            ..request
        };
        assert_eq!(deform_lod(&invalid, &mut out), Err(expected));
        assert_eq!(out, [SUFFIX]);
    }
}

#[test]
fn rejects_short_palette_and_morph_weights() {
    let mesh = fixture(2);
    let request = input(&mesh);
    let mut out = vec![SUFFIX];
    let short_palette = DeformInput {
        palette: &PALETTE[1..3],
        ..request
    };
    assert_eq!(
        deform_lod(&short_palette, &mut out),
        Err(DeformError::PaletteLength {
            expected: 3,
            actual: 2
        })
    );
    assert_eq!(out, [SUFFIX]);
    let short_weights = DeformInput {
        morph_weights: &request.morph_weights[..5],
        ..request
    };
    assert_eq!(
        deform_lod(&short_weights, &mut out),
        Err(DeformError::MorphWeightsShort {
            expected: 8,
            actual: 5
        })
    );
    assert_eq!(out, [SUFFIX]);
}
