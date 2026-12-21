//! Layer-major split-sum, skin diffusion and fiber scattering tables.

use std::f32::consts::{PI, TAU};
use wgpu::{self as g, util::DeviceExt};

pub const SHADING_LUTS_EDGE: u32 = 128;
pub const SHADING_LUTS_LAYERS: u32 = 3;
pub const SHADING_LUTS_BYTES: usize = 393_216;
pub const NOISE_256_BYTES: usize = 262_144;
pub use SHADING_LUTS_BYTES as SHADING_LUT_BYTES;
pub use SHADING_LUTS_EDGE as SHADING_LUT_EDGE;
pub use SHADING_LUTS_LAYERS as SHADING_LUT_LAYERS;

const SAMPLES: u32 = 64;

fn dfg(nv: f32, rough: f32) -> [f32; 4] {
    let mut sum = [0.; 2];
    let a2 = rough.powi(4);
    let smith = |x: f32| 2. * x / (x + (a2 + (1. - a2) * x * x).sqrt());
    for i in 0..SAMPLES {
        let phi = TAU * i as f32 / SAMPLES as f32;
        let u = i.reverse_bits() as f32 / 4294967296.;
        let nh = ((1. - u) / (1. - u + a2 * u)).sqrt();
        let vh = (nv * nh + ((1. - nv * nv) * (1. - nh * nh)).max(0.).sqrt() * phi.cos()).max(0.);
        let nl = 2. * vh * nh - nv;
        if nl > 0. {
            let vis = smith(nl) * smith(nv) * vh / (nh * nv);
            let fc = (1. - vh).powi(5);
            sum[0] += vis * (1. - fc) / SAMPLES as f32;
            sum[1] += vis * fc / SAMPLES as f32;
        }
    }
    [sum[0], sum[1], 0., 1.]
}

/// Convolve clamped cosine on a circular cross section with an RGB diffusion profile.
/// The distance along the chord is in millimeters.
fn penner(nl: f32, curvature: f32) -> [f32; 4] {
    let mut rgb = [0.; 3];
    let mut norm = [0.; 3];
    let radius = 1. / curvature;
    let theta = nl.acos();
    for i in 0..SAMPLES {
        let angle = TAU * i as f32 / SAMPLES as f32 - PI;
        let distance = (2. * radius * (angle * 0.5).sin()).abs();
        let light = (theta + angle).cos().max(0.);
        for (c, width) in [1.4, 0.55, 0.32].into_iter().enumerate() {
            let x = distance / width;
            let w = (-x).exp() + (-x / 3.).exp();
            norm[c] += w;
            rgb[c] += w * light;
        }
    }
    [rgb[0] / norm[0], rgb[1] / norm[1], rgb[2] / norm[2], 1.]
}

/// Azimuthal path transmission at a given longitudinal sine and melanin concentration.
fn fiber(sine: f32, concentration: f32) -> [f32; 4] {
    let sigma = super::material::absorption(concentration, 0.);
    let mut sum = [0.; 3];
    for i in 0..SAMPLES {
        let h = (i as f32 + 0.5) / SAMPLES as f32;
        let path = 2. * ((1. - (h / 1.55).powi(2)) / (1. - (sine / 1.55).powi(2))).sqrt();
        for c in 0..3 {
            sum[c] += (-sigma[c] * path).exp() / SAMPLES as f32;
        }
    }
    [sum[0], sum[1], sum[2], 1.]
}

pub fn generate_shading_luts_f16() -> Vec<u8> {
    let mut bytes = Vec::with_capacity(SHADING_LUTS_BYTES);
    let coord = |i| (i as f32 + 0.5) / SHADING_LUTS_EDGE as f32;
    for layer in 0..SHADING_LUTS_LAYERS {
        for y in 0..SHADING_LUTS_EDGE {
            for x in 0..SHADING_LUTS_EDGE {
                let (u, v) = (coord(x), coord(y));
                let rgba = match layer {
                    0 => dfg(u, v),
                    1 => penner(2. * u - 1., v),
                    _ => fiber(u, v * 4.),
                };
                for channel in rgba {
                    bytes.extend_from_slice(&crate::f32_to_f16_bits(channel).to_le_bytes());
                }
            }
        }
    }
    bytes
}

pub fn generate_noise_256_rgba8() -> Vec<u8> {
    let mut seed = 0x9e3779b9_u32;
    let mut bytes = Vec::with_capacity(NOISE_256_BYTES);
    for _ in 0..256 * 256 {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        bytes.extend_from_slice(&seed.to_le_bytes());
    }
    bytes
}

fn upload(
    d: &g::Device,
    q: &g::Queue,
    label: &str,
    edge: u32,
    layers: u32,
    format: g::TextureFormat,
    data: &[u8],
) -> g::TextureView {
    let texture = d.create_texture_with_data(
        q,
        &g::TextureDescriptor {
            label: Some(label),
            size: g::Extent3d {
                width: edge,
                height: edge,
                depth_or_array_layers: layers,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: g::TextureDimension::D2,
            format,
            usage: g::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        },
        g::util::TextureDataOrder::LayerMajor,
        data,
    );
    texture.create_view(&g::TextureViewDescriptor {
        dimension: Some(if layers > 1 {
            g::TextureViewDimension::D2Array
        } else {
            g::TextureViewDimension::D2
        }),
        ..Default::default()
    })
}

pub fn upload_shading_luts(d: &g::Device, q: &g::Queue) -> g::TextureView {
    upload(
        d,
        q,
        "shading_luts",
        SHADING_LUTS_EDGE,
        SHADING_LUTS_LAYERS,
        g::TextureFormat::Rgba16Float,
        &generate_shading_luts_f16(),
    )
}

pub fn upload_noise_256(d: &g::Device, q: &g::Queue) -> g::TextureView {
    upload(
        d,
        q,
        "noise_256",
        256,
        1,
        g::TextureFormat::Rgba8Unorm,
        &generate_noise_256_rgba8(),
    )
}
