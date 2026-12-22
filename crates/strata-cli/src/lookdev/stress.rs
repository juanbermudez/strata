use super::{geometry_checks::intersections, strict::Result};
use crate::cook::pose_suite::Pose;
use glam::{Mat4, Quat, Vec3};
use strata_asset::*;
use strata_render::organic::{
    build_draw_rows, DeformInstance, DeformMeshHandle, DrawVariant, LodDrawDecision, LodState,
    ViewTime,
};

pub const NAMES: [&str; 8] = [
    "rest",
    "full_blink",
    "max_jaw_open",
    "asymmetric_expression",
    "overhead_reach",
    "deep_crouch",
    "max_neck_twist",
    "max_wrist_twist",
];
pub fn suite(m: &Str2Mesh) -> Vec<Pose> {
    let mut poses = Vec::new();
    for name in NAMES.into_iter().chain(["singular_blend"]) {
        let mut world: Vec<Mat4> = Vec::new();
        let mut palette = Vec::new();
        let around = |point: Vec3, op: Mat4| {
            Mat4::from_translation(point) * op * Mat4::from_translation(-point)
        };
        for (i, (joint, bind)) in m.joints.iter().zip(&m.inverse_binds).enumerate() {
            let local = Mat4::from_scale_rotation_translation(
                joint.rest_s.into(),
                Quat::from_array(joint.rest_r),
                joint.rest_t.into(),
            );
            let parent = if joint.parent == NO_PARENT {
                Mat4::IDENTITY
            } else {
                world[joint.parent as usize]
            };
            let movement = match (name, i) {
                ("full_blink", 2 | 3) => {
                    let shift = if i == 2 { -0.3125 } else { 0.3125 };
                    Mat4::from_translation(Vec3::Y * shift)
                        * around(Vec3::Y * 0.58, Mat4::from_scale(Vec3::new(1., 4., 1.)))
                }
                ("max_jaw_open", 4) => Mat4::from_translation(-Vec3::Y * 0.073),
                ("overhead_reach", 5) => {
                    around(Vec3::new(0.49, 0.11, 0.), Mat4::from_rotation_z(2.9))
                }
                ("deep_crouch", 0) => {
                    around(-Vec3::Y * 0.91, Mat4::from_scale(Vec3::new(1., 0.58, 1.)))
                }
                ("max_neck_twist", 1) => Mat4::from_rotation_y(1.2),
                ("max_wrist_twist", 6) => {
                    around(Vec3::new(0.49, -0.49, 0.035), Mat4::from_rotation_y(1.56))
                }
                ("singular_blend", 7) => {
                    around(-Vec3::X * 0.12, Mat4::from_scale(Vec3::new(-2., 1., 1.)))
                }
                _ => Mat4::IDENTITY,
            };
            let bind = Mat4::from_cols(
                bind.rows[0].into(),
                bind.rows[1].into(),
                bind.rows[2].into(),
                glam::Vec4::W,
            )
            .transpose();
            let global = parent * local * movement;
            world.push(global);
            palette.push(
                (global * bind).transpose().to_cols_array()[..12]
                    .try_into()
                    .unwrap(),
            );
        }
        poses.push(Pose {
            name: name.into(),
            palette,
            morph_weights: vec![if name == "asymmetric_expression" {
                1.
            } else {
                0.
            }],
        });
    }
    poses
}

#[derive(Default)]
pub struct Stress {
    pub positions: Vec<Vec<Vertex44B>>,
    pub names: Vec<String>,
    pub max_error: f64,
    pub landmark_error: f64,
    pub min_dot: f32,
    pub singular: usize,
    pub singular_pose: Option<usize>,
    pub rest_fallback: usize,
    pub intersections: u32,
    pub seal: bool,
    pub problems: Vec<(usize, &'static str)>,
}

fn eyelids(m: &Str2Mesh, v: &[Vertex44B]) -> Option<(Vec<u32>, Vec<u32>)> {
    let lod = m.lods[0];
    let mut upper = Vec::new();
    let mut lower = Vec::new();
    for i in 0..v.len() {
        let row = (i + lod.vertex_start as usize) * m.influence_words as usize;
        let joint = &m.joints[m.influences[row] as u8 as usize];
        if joint.flags & JOINT_FLAG_EYELID_UPPER != 0 {
            upper.push(i as u32)
        }
        if joint.flags & JOINT_FLAG_EYELID_LOWER != 0 {
            lower.push(i as u32)
        }
    }
    (!upper.is_empty() && !lower.is_empty()).then_some((upper, lower))
}
fn sealed(v: &[Vertex44B], upper: &[u32], lower: &[u32], tolerance: f32) -> bool {
    let point = |i: u32| Vec3::from(v[i as usize].position);
    let rim = |ids: &[u32], sign: f32| {
        let y = ids
            .iter()
            .map(|&i| sign * point(i).y)
            .fold(f32::INFINITY, f32::min);
        ids.iter()
            .map(|&i| point(i))
            .filter(|p| sign * p.y <= y + tolerance)
            .collect::<Vec<_>>()
    };
    let top = rim(upper, 1.);
    let bottom = rim(lower, -1.);
    let fits = |a: &[Vec3], b: &[Vec3]| {
        a.len() >= 2
            && a.iter()
                .all(|p| b.iter().any(|q| p.distance(*q) <= tolerance))
    };
    fits(&top, &bottom) && fits(&bottom, &top)
}

pub fn evaluate(
    m: &Str2Mesh,
    mut poses: Vec<Pose>,
    extent: f32,
    mut dispatch: impl FnMut(&DeformInput<'_>) -> Result<Vec<Vertex44B>>,
) -> Result<Stress> {
    let mut result = Stress {
        min_dot: 1.,
        ..Default::default()
    };
    for target in 0..m.scales.len() {
        for weight in [0.25, 0.5, 0.75, 1.] {
            let mut weights = vec![0.; m.scales.len()];
            weights[target] = weight;
            poses.push(Pose {
                name: format!("sweep_{target}_{weight}"),
                palette: poses[0].palette.clone(),
                morph_weights: weights,
            });
        }
    }
    let mut base = vec![std::collections::BTreeSet::new(); m.lods.len()];
    for (index, mut pose) in poses.into_iter().enumerate() {
        if pose.palette.len() != m.joints.len()
            || pose
                .palette
                .iter()
                .flatten()
                .chain(&pose.morph_weights)
                .any(|v| !v.is_finite())
        {
            return Err("invalid stress palette".into());
        }
        pose.morph_weights
            .resize(m.scales.len().next_multiple_of(4), 0.);
        result.names.push(pose.name.clone());
        for (lod, range) in m.lods.iter().enumerate() {
            let input = DeformInput {
                mesh: m.view(),
                lod: lod as u32,
                palette: &pose.palette,
                morph_weights: &pose.morph_weights,
            };
            let mut cpu = Vec::new();
            let report = deform_lod(&input, &mut cpu)?;
            let gpu = dispatch(&input)?;
            let mut error = 0f64;
            let mut dot = 1f32;
            let mut landmark = 0f64;
            for (vertex, (a, b)) in cpu.iter().zip(&gpu).enumerate() {
                let d = Vec3::from(a.position).distance(b.position.into()) * 1000. / extent;
                let n = Vec3::from(a.normal).dot(b.normal.into());
                if !d.is_finite() || !n.is_finite() {
                    return Err("non-finite deform readback".into());
                }
                error = error.max(d as f64);
                dot = dot.min(n);
                let row = (vertex + range.vertex_start as usize) * m.influence_words as usize;
                let joint = &m.joints[m.influences[row] as u8 as usize];
                if joint.flags != 0
                    || report
                        .singular_blend
                        .binary_search(&(vertex as u32))
                        .is_ok()
                {
                    landmark = landmark.max(d as f64);
                }
            }
            result.min_dot = result.min_dot.min(dot);
            result.max_error = result.max_error.max(error);
            result.landmark_error = result.landmark_error.max(landmark);
            if lod == 0 && !report.singular_blend.is_empty() {
                result.singular_pose.get_or_insert(index);
                result.singular += report.singular_blend.len();
            }
            result.rest_fallback += report.rest_fallback.len();
            let start = range.index_start as usize;
            let pairs = intersections(&cpu, &m.indices[start..start + range.index_count as usize]);
            if index == 0 {
                base[lod] = pairs.clone()
            }
            let new = pairs.difference(&base[lod]).count() as u32;
            result.intersections += new;
            for (bad, check) in [
                (new > 0, "pose_unapproved_intersections"),
                (!report.rest_fallback.is_empty(), "RIG_REST_FALLBACK"),
                (dot <= 0., "normal_dot"),
                (error > 0.05, "gpu_vs_cpu_max_err_mm_per_m"),
                (landmark > 0.5, "protected_landmark_err_mm_per_m"),
            ] {
                if bad {
                    result.problems.push((index, check))
                }
            }
            if lod == 0 {
                if pose.name == "full_blink" {
                    result.seal = eyelids(m, &gpu)
                        .is_some_and(|(a, b)| sealed(&gpu, &a, &b, extent * 0.0005));
                    if !result.seal {
                        result.problems.push((index, "eyelid_seal_complete"))
                    }
                }
                result.positions.push(gpu);
            }
        }
    }
    if result.singular == 0 {
        result.problems.push((0, "singular_blend_vertices"))
    }
    Ok(result)
}

pub fn reversal() -> (f64, bool) {
    let mut state = LodState::new(0);
    let instance = DeformInstance {
        instance_key: 1,
        mesh: DeformMeshHandle(0),
        pose_index: 0,
        pose_generation: 0,
        palette: &[],
        morph_weights: &[],
        organic: Default::default(),
        lod_bias_px: 0.,
        casts_shadow: false,
    };
    let mut flipped = false;
    let mut completed = None;
    for frame in 0..=20u64 {
        let now = frame * 1_000_000 / 60;
        let error = match frame {
            0..=4 => 0.7,
            5 => 1.3,
            _ => 1.,
        };
        let time = ViewTime { micros: now };
        let previous = if frame == 5 {
            match state.update(time, &[0., 1.], |_, _| true) {
                LodDrawDecision::Crossfade {
                    resident: 0,
                    target: 1,
                    t,
                } => t,
                _ => return (0., false),
            }
        } else {
            0.
        };
        let decision = state.update(time, &[0., error], |_, _| true);
        if frame == 5 {
            flipped = matches!(
                decision,
                LodDrawDecision::Crossfade {
                    resident: 1,
                    target: 0,
                    t
                } if (previous+t-1.).abs()<1e-6
            )
        }
        if frame > 5
            && decision == LodDrawDecision::Steady(0)
            && decision.variant() == DrawVariant::Steady
            && build_draw_rows(&instance, decision, 0)
                .map(|(lod, row)| (lod, row.coat[0]))
                .eq([(0, 0.)])
        {
            completed.get_or_insert(now);
        } else if completed.is_some() {
            return (now as f64 / 1000., false);
        }
    }
    let elapsed = (completed.unwrap_or(333_333) - 5 * 1_000_000 / 60) as f64 / 1000.;
    (
        elapsed,
        flipped && completed.is_some() && elapsed <= 180. + 1000. / 60.,
    )
}
