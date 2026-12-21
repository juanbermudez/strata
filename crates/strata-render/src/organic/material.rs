//! Organic material registration and the two stage-specific Group 1 layouts.

use super::pipelines::OrganicLayouts;
pub use strata_asset::abi::OrganicMat256B;
use wgpu::{self as g, util::DeviceExt};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum OrganicModel {
    Skin = 1,
    FurBase,
    Card,
    Eye,
    EyeFilm,
}

impl OrganicModel {
    fn optics(self) -> [f32; 2] {
        match self {
            Self::Skin => [1.4, 0.028],
            Self::FurBase | Self::Card => [1.55, 0.0465],
            Self::Eye => [1.376, 0.025],
            Self::EyeFilm => [1.333, 0.0204],
        }
    }

    pub fn material(self) -> OrganicMat256B {
        let mut s = [[0.; 4]; 16];
        let [ior, f0] = self.optics();
        s[0] = [self as u8 as f32, 480., 180., 0.];
        s[1] = [1., 1., 1., 0.72];
        s[2] = [1., ior, f0, 0.25];
        s[12] = [1.333, 0.42, 0.68, 2.];
        match self {
            Self::Skin => {
                s[3] = [1., 0.36, 0.22, 1.];
                s[4] = [0.8, 0.16, 0.35, 2.];
            }
            Self::FurBase | Self::Card => {
                s[5] = [1., 0.45, 0.05236, 0.19];
                s[6] = [0.32, 1., 0.45, 0.];
                if self == Self::FurBase {
                    s[7] = [6., 3., 0.024, 8.];
                }
                s[8] = [0.6, 12., 0.85, 0.02];
                s[9] = [1., f32::from(self == Self::Card), 0., 0.];
                s[13] = furnace_slot(&s);
            }
            Self::Eye | Self::EyeFilm => {
                s[10] = [0.0058, 0.002, 0.16, 0.65];
                s[11] = [0.09, 0.7, 0.6, 0.85];
            }
        }
        OrganicMat256B { slots: s }
    }
}

pub(crate) fn absorption(eu: f32, pheo: f32) -> [f32; 3] {
    [
        0.419 * eu + 0.187 * pheo,
        0.697 * eu + 0.400 * pheo,
        1.370 * eu + 1.050 * pheo,
    ]
}

/// Integrate unit incident radiance over projected cylinder width and longitudinal angle.
/// Sum internal paths beyond TRT as a geometric series, then sum inter-fiber returns
/// with the cosine-weighted probability of scattering back into the coat.
pub fn compute_fiber_ms(
    eumelanin: f32,
    pheomelanin: f32,
    alpha_rad: f32,
    beta_l: f32,
    beta_a: f32,
) -> [f32; 3] {
    let sigma = absorption(eumelanin, pheomelanin);
    let mut single = [0.; 3];
    let mut higher = [0.; 3];
    const N: usize = 48;
    for i in 0..N {
        let sin_theta = (i as f32 + 0.5) * 2. / N as f32 - 1.;
        let theta = sin_theta.asin() + alpha_rad;
        let cos_t = (1. - (theta.sin() / 1.55).powi(2)).sqrt();
        for j in 0..N {
            let h = (j as f32 + 0.5) * 2. / N as f32 - 1.;
            let cos_i = theta.cos().abs() * (1. - h * h).sqrt();
            let f = 0.0465 + 0.9535 * (1. - cos_i).powi(5);
            let path = 2. * (1. - (h * theta.cos() / (1.55 * cos_t)).powi(2)).sqrt() / cos_t;
            for c in 0..3 {
                let t = (-sigma[c] * path).exp();
                let tt = (1. - f).powi(2) * t;
                let ft = f * t;
                single[c] += (f + tt * (1. + ft)) / (N * N) as f32;
                higher[c] += tt * ft * ft / (1. - ft).max(1e-6) / (N * N) as f32;
            }
        }
    }
    let back =
        0.5 * (1. - (-0.5 * (beta_l * beta_l + beta_a * beta_a)).exp() * (2. * alpha_rad).cos());
    std::array::from_fn(|c| {
        let albedo = (single[c] + higher[c]).min(1.);
        (higher[c] + albedo * albedo * back / (1. - albedo * back).max(1e-6)).min(1.)
    })
}

fn furnace_slot(s: &[[f32; 4]; 16]) -> [f32; 4] {
    let [eu, pheo, tilt, width] = s[5];
    let [r, g, b] = compute_fiber_ms(eu, pheo, tilt, width, s[6][0]);
    [r, g, b, 0.]
}

pub fn validate_material(mat: &OrganicMat256B) -> Result<OrganicModel, &'static str> {
    use OrganicModel::*;
    let s = &mat.slots;
    let model = match s[0][0] {
        1. => Skin,
        2. => FurBase,
        3. => Card,
        4. => Eye,
        5. => EyeFilm,
        _ => return Err("organic model"),
    };
    let hair = matches!(model, FurBase | Card);
    let eye = matches!(model, Eye | EyeFilm);
    let unit = |v: f32| (0.0..=1.).contains(&v);
    if !s.iter().flatten().all(|x| x.is_finite())
        || s[0][1..3] != [480., 180.]
        || s[0][3].fract() != 0.
        || s[0][3] < 0.
        || s[1][3] != 0.72
        || s[1][..3].iter().any(|x| *x < 0.)
        || s[2][1..3] != model.optics()
        || s[2][0] <= 0.
        || s[2][3] < 0.
        || s[12][0] != 1.333
        || !unit(s[12][1])
        || s[12][2] <= 0.
        || s[12][3] < 0.
    {
        return Err("organic surface parameters");
    }
    if s[9][2..] != [0.; 2]
        || s[13][3] != 0.
        || s[14..] != [[0.; 4]; 2]
        || (model != Skin && s[3..5] != [[0.; 4]; 2])
        || (!eye && s[10..12] != [[0.; 4]; 2])
        || (model != FurBase && s[7] != [0.; 4])
        || (!hair && (s[5..10] != [[0.; 4]; 5] || s[13] != [0.; 4]))
    {
        return Err("unused organic parameters");
    }
    if model == Skin && (s[4][2] >= s[4][3] || s[3..5].iter().flatten().any(|x| *x < 0.)) {
        return Err("skin parameters");
    }
    if hair
        && (s[5][0] < 0.
            || s[5][1] < 0.
            || s[5][3] <= 0.
            || s[6][0] <= 0.
            || s[6][1] < 0.
            || !unit(s[6][2])
            || !unit(s[6][3])
            || !unit(s[8][0])
            || s[8][1] < 0.
            || s[8][2] < 0.
            || s[8][3] != 0.02
            || !s[9][..2].iter().all(|x| matches!(*x, 0. | 1.))
            || !s[13].iter().copied().all(unit))
    {
        return Err("fiber parameters");
    }
    if model == FurBase
        && (!matches!(s[7][0], 6. | 7. | 8.)
            || !matches!(s[7][1], 3. | 4.)
            || s[7][2] <= 0.
            || s[7][3] < 0.)
    {
        return Err("shell parameters");
    }
    if eye
        && (s[10][0] <= 0.
            || s[10][1] < 0.
            || !unit(s[10][2])
            || s[10][2] > s[10][3]
            || s[10][3] >= 1.
            || !unit(s[11][0])
            || s[11][1] < 0.
            || !unit(s[11][2])
            || !unit(s[11][3]))
    {
        return Err("eye parameters");
    }
    Ok(model)
}

pub struct OrganicTextures<'a> {
    pub albedo_alpha: &'a g::TextureView,
    pub normal_map: &'a g::TextureView,
    pub orm_thick: &'a g::TextureView,
    pub aux_a: &'a g::TextureView,
    pub aux_b: &'a g::TextureView,
    pub surf_sampler: &'a g::Sampler,
    pub env: &'a g::TextureView,
    pub shading_luts: &'a g::TextureView,
    pub sh: &'a g::Buffer,
}

pub struct OrganicMaterialBindings {
    pub material_organic: g::BindGroup,
    pub material_organic_shell: Option<g::BindGroup>,
}

impl OrganicMaterialBindings {
    pub fn new(
        d: &g::Device,
        layouts: &OrganicLayouts,
        mut mat: OrganicMat256B,
        tex: &OrganicTextures<'_>,
    ) -> Result<Self, &'static str> {
        let model = validate_material(&mat)?;
        if matches!(model, OrganicModel::FurBase | OrganicModel::Card) {
            mat.slots[13] = furnace_slot(&mat.slots);
        }
        let params = d.create_buffer_init(&g::util::BufferInitDescriptor {
            label: Some("OrganicMat256B"),
            usage: g::BufferUsages::UNIFORM,
            contents: bytemuck::bytes_of(&mat),
        });
        use g::BindingResource::{Sampler, TextureView};
        let resources = [
            params.as_entire_binding(),
            TextureView(tex.albedo_alpha),
            TextureView(tex.normal_map),
            TextureView(tex.orm_thick),
            TextureView(tex.aux_a),
            TextureView(tex.aux_b),
            Sampler(tex.surf_sampler),
            TextureView(tex.env),
            TextureView(tex.shading_luts),
            tex.sh.as_entire_binding(),
        ];
        let entries: [_; 10] = std::array::from_fn(|i| g::BindGroupEntry {
            binding: i as u32,
            resource: resources[i].clone(),
        });
        let bind = |label, layout| {
            d.create_bind_group(&g::BindGroupDescriptor {
                label: Some(label),
                layout,
                entries: &entries,
            })
        };
        Ok(Self {
            material_organic: bind("material_organic", &layouts.material),
            material_organic_shell: (model == OrganicModel::FurBase)
                .then(|| bind("material_organic_shell", &layouts.shell)),
        })
    }
}
