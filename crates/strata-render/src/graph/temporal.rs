//! Blends each frame with the ones before it, so edges and thin lines stop crawling.
//!
//! The camera is nudged by part of a pixel every frame. `wgsl/temporal.wgsl` finds where each pixel
//! was a frame ago and mixes it in. Still surfaces follow the camera through the depth. Whatever
//! moved by itself is drawn once more into a small motion image, so no material has to know.
use super::*;
use glam::{DMat4, Mat3};

const MOTION: g::TextureFormat = g::TextureFormat::Rg16Float;
/// Marks a pixel nothing moved on. Larger than any distance across the screen.
const STILL: g::Color = g::Color { r: 9., g: 9., b: 0., a: 0. };
/// How far an instance may go in a frame and still be the same one.
const LEAP_M: f32 = 4.;
/// How much an instance may tumble in a frame, as a change of its axes over their length. Past this
/// the last frame shows another side of it, or another instance, so it is drawn from this one alone.
const TUMBLE: f32 = 0.3;
/// Where an instance was when that says nothing about how it looks now.
const NOWHERE: Rows = [[0.; 4]; 3];
/// Most pairs worth comparing when a mesh gains or loses instances.
const MATCH_LIMIT: usize = 4096;

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct FrameData {
    vp: [f32; 16],
    before_vp: [f32; 16],
    back: [f32; 16],
    jitter: [f32; 4],
    state: [f32; 4],
}

type Rows = [[f32; 4]; 3];
fn rows(p: &PoseInstance80B) -> Rows {
    [p.row0, p.row1, p.row2]
}
fn place(p: &PoseInstance80B) -> Vec3 {
    Vec3::new(p.row0[3], p.row1[3], p.row2[3])
}

fn tumbled(a: &PoseInstance80B, b: &PoseInstance80B) -> bool {
    let axes = |p: &PoseInstance80B| Mat3::from_cols_array_2d(&rows(p).map(|[x, y, z, _]| [x, y, z])).transpose();
    let (a, b) = (axes(a), axes(b));
    (0..3).any(|k| a.col(k).distance(b.col(k)) > TUMBLE * a.col(k).length())
}

struct Sized2 {
    size: [u32; 2],
    history: [g::Texture; 2],
    motion: g::TextureView,
}

pub(super) struct Temporal {
    motion: g::RenderPipeline,
    resolve: g::RenderPipeline,
    uniform: g::Buffer,
    targets: Option<Sized2>,
    poses: Vec<PoseInstance80B>,
    ranges: Vec<MeshRange>,
    camera: Option<(Mat4, Vec3, OpticsMode, f32)>,
    frame: u32,
}

/// Where inside a pixel each frame looks, from its middle. Eight points that cover it evenly.
fn offset(frame: u32) -> Vec2 {
    let halton = |base: u32| {
        let (mut i, mut f, mut r) = (frame % 8 + 1, 1., 0.);
        while i > 0 {
            f /= base as f32;
            r += f * (i % base) as f32;
            i /= base;
        }
        r - 0.5
    };
    Vec2::new(halton(2), halton(3))
}

fn nudge(c: CameraDesc, ndc: Vec2) -> CameraDesc {
    CameraDesc {
        proj: Mat4::from_translation(ndc.extend(0.)) * c.proj,
        inv_proj: c.inv_proj * Mat4::from_translation(-ndc.extend(0.)),
        ..c
    }
}

/// The instances that moved since `before`, by their index now, with where they were.
fn moved(now: &[PoseInstance80B], ranges: &[MeshRange], before: &[PoseInstance80B], old: &[MeshRange]) -> Vec<(u32, Rows)> {
    let mut out = vec![];
    for (k, &(mesh, first, n)) in ranges.iter().enumerate() {
        // The same mesh may be listed more than once.
        let nth = ranges[..k].iter().filter(|r| r.0 == mesh).count();
        let Some(&(_, from, count)) = old.iter().filter(|r| r.0 == mesh).nth(nth) else {
            continue;
        };
        let new = &now[first as usize..(first + n) as usize];
        let was = &before[from as usize..(from + count) as usize];
        if bytemuck::cast_slice::<_, u8>(new) == bytemuck::cast_slice::<_, u8>(was) {
            continue;
        }
        if n != count && new.len() * was.len() > MATCH_LIMIT {
            continue;
        }
        for (i, p) in new.iter().enumerate() {
            let far = |q: &&PoseInstance80B| place(q).distance_squared(place(p));
            let same = if n == count { was.get(i) } else { was.iter().min_by(|a, b| far(a).total_cmp(&far(b))) };
            if let Some(q) = same.filter(|q| far(q) < LEAP_M * LEAP_M && rows(q) != rows(p)) {
                out.push((first + i as u32, if tumbled(p, q) { NOWHERE } else { rows(q) }));
            }
        }
    }
    // Spans may be listed in any order, and more than once. The motion pass searches this by index.
    out.sort_unstable_by_key(|m| m.0);
    out.dedup_by_key(|m| m.0);
    out
}

impl Temporal {
    pub fn new(d: &g::Device) -> Self {
        let shader = module(d, TEMPORAL);
        let pipeline = |label, vs, fs, buffers: &[g::VertexBufferLayout], format, depth: bool| {
            d.create_render_pipeline(&g::RenderPipelineDescriptor {
                label: Some(label),
                layout: None,
                vertex: g::VertexState { module: &shader, entry_point: Some(vs), compilation_options: Default::default(), buffers },
                primitive: Default::default(),
                depth_stencil: depth.then(|| g::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: false,
                    depth_compare: g::CompareFunction::LessEqual,
                    stencil: Default::default(),
                    // The same surface as the one already drawn, so let it win the tie.
                    bias: g::DepthBiasState { constant: -8, slope_scale: -1., clamp: 0. },
                }),
                multisample: Default::default(),
                fragment: Some(g::FragmentState {
                    module: &shader,
                    entry_point: Some(fs),
                    compilation_options: Default::default(),
                    targets: &[Some(g::ColorTargetState { format, blend: None, write_mask: g::ColorWrites::ALL })],
                }),
                multiview: None,
                cache: None,
            })
        };
        let vertex = g::VertexBufferLayout {
            array_stride: size_of::<Vertex44B>() as u64,
            step_mode: g::VertexStepMode::Vertex,
            attributes: &g::vertex_attr_array![0 => Float32x3],
        };
        Self {
            motion: pipeline("motion", "motion_vs", "motion_fs", &[vertex], MOTION, true),
            resolve: pipeline("temporal resolve", "screen", "resolve", &[], HDR, false),
            uniform: d.create_buffer(&g::BufferDescriptor {
                label: Some("temporal frame"),
                size: size_of::<FrameData>() as u64,
                usage: g::BufferUsages::UNIFORM | g::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }),
            targets: None,
            poses: vec![],
            ranges: vec![],
            camera: None,
            frame: 0,
        }
    }

    /// The camera this frame draws with.
    pub fn aim(&self, c: CameraDesc, size: [u32; 2]) -> CameraDesc {
        nudge(c, self.ndc(size))
    }
    fn ndc(&self, size: [u32; 2]) -> Vec2 {
        offset(self.frame) * Vec2::new(2. / size[0] as f32, -2. / size[1] as f32)
    }

    /// Mixes the past into `layer`, which was drawn with `aim(c)`, and remembers the result.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve(
        &mut self,
        d: &g::Device,
        q: &g::Queue,
        e: &mut g::CommandEncoder,
        f: &FramePacket,
        c: CameraDesc,
        layer: &Layer,
        surfaces: &[(&Mesh, u32, u32)],
        clamp: &g::Sampler,
        counts: &mut Counts,
    ) {
        let extent = layer.hdr_tex.size();
        let size = [extent.width, extent.height];
        let fresh = self.targets.as_ref().is_none_or(|t| t.size != size);
        if fresh {
            let make = |label, format| image_target(d, label, size, format, 1, 1, 1);
            self.targets = Some(Sized2 {
                size,
                history: [make("temporal history a", HDR), make("temporal history b", HDR)],
                motion: make("motion", MOTION).create_view(&Default::default()),
            });
        }
        let vp = c.proj * c.view;
        let ahead = -c.view.row(2).truncate();
        // A cut to another view has no past. Neither has another kind of picture.
        let past = self.camera.filter(|(old, eye, mode, time)| {
            let turned = -(c.proj.inverse() * *old).row(2).truncate().normalize_or_zero();
            !fresh
                && *mode == f.optics.mode
                && eye.distance(c.eye_pos) < 6.
                && (0. ..0.5).contains(&(f.sky.time - time))
                && turned.dot(ahead.normalize_or_zero()) > 0.8
        });
        let ndc = self.ndc(size);
        let aimed = nudge(c, ndc);
        let before_vp = past.map_or(vp, |p| p.0);
        let to_world = c.view.as_dmat4().inverse() * aimed.inv_proj.as_dmat4();
        let data = FrameData {
            vp: (aimed.proj * aimed.view).to_cols_array(),
            before_vp: before_vp.to_cols_array(),
            back: (before_vp.as_dmat4() * to_world as DMat4).as_mat4().to_cols_array(),
            jitter: offset(self.frame).extend(ndc.x).extend(ndc.y).into(),
            state: [f32::from(past.is_none()), 0., 0., 0.],
        };
        q.write_buffer(&self.uniform, 0, bytemuck::bytes_of(&data));

        let list = if past.is_some() { moved(f.poses, f.mesh_ranges, &self.poses, &self.ranges) } else { vec![] };
        let t = self.targets.as_ref().unwrap();
        {
            let packed: Vec<[Rows; 2]> = list.iter().map(|&(i, was)| [rows(&f.poses[i as usize]), was]).collect();
            let buffer = (!packed.is_empty()).then(|| upload(d, "moved instances", &packed, g::BufferUsages::STORAGE));
            let mut p = e.begin_render_pass(&g::RenderPassDescriptor {
                label: Some("motion"),
                color_attachments: &[Some(g::RenderPassColorAttachment {
                    view: &t.motion,
                    resolve_target: None,
                    ops: g::Operations { load: g::LoadOp::Clear(STILL), store: g::StoreOp::Store },
                })],
                depth_stencil_attachment: Some(g::RenderPassDepthStencilAttachment {
                    view: &layer.depth,
                    depth_ops: Some(g::Operations { load: g::LoadOp::Load, store: g::StoreOp::Store }),
                    stencil_ops: None,
                }),
                occlusion_query_set: None,
                timestamp_writes: None,
            });
            if let Some(buffer) = &buffer {
                p.set_pipeline(&self.motion);
                p.set_bind_group(
                    0,
                    &bind_some(d, &self.motion, &[(0, self.uniform.as_entire_binding()), (1, buffer.as_entire_binding())]),
                    &[],
                );
                for &(mesh, first, n) in surfaces {
                    let from = list.partition_point(|m| m.0 < first);
                    let to = list.partition_point(|m| m.0 < first + n);
                    counts.draw(&mut p, mesh, from as u32, (to - from) as u32);
                }
            }
        }
        let [now, before] = [self.frame as usize % 2, (self.frame as usize + 1) % 2];
        let read = |x: &g::Texture| x.create_view(&Default::default());
        let old = read(&t.history[before]);
        let group = bind_some(
            d,
            &self.resolve,
            &[
                (0, self.uniform.as_entire_binding()),
                (2, view(&layer.hdr)),
                (3, view(&old)),
                (4, view(&t.motion)),
                (5, view(&layer.depth)),
                (6, g::BindingResource::Sampler(clamp)),
                (7, view(&layer.aux)),
            ],
        );
        {
            let out = read(&t.history[now]);
            let mut p = e.begin_render_pass(&g::RenderPassDescriptor {
                label: Some("temporal resolve"),
                color_attachments: &[Some(g::RenderPassColorAttachment {
                    view: &out,
                    resolve_target: None,
                    ops: g::Operations { load: g::LoadOp::Clear(g::Color::BLACK), store: g::StoreOp::Store },
                })],
                depth_stencil_attachment: None,
                occlusion_query_set: None,
                timestamp_writes: None,
            });
            p.set_pipeline(&self.resolve);
            p.set_bind_group(0, &group, &[]);
            counts.simple(&mut p, 3);
        }
        e.copy_texture_to_texture(t.history[now].as_image_copy(), layer.hdr_tex.as_image_copy(), extent);

        self.poses.clear();
        self.poses.extend_from_slice(f.poses);
        self.ranges.clear();
        self.ranges.extend_from_slice(f.mesh_ranges);
        self.camera = Some((vp, c.eye_pos, f.optics.mode, f.sky.time));
        self.frame = self.frame.wrapping_add(1);
    }
}

fn bind_some(d: &g::Device, p: &g::RenderPipeline, entries: &[(u32, g::BindingResource)]) -> g::BindGroup {
    let entries: Vec<_> = entries.iter().map(|(binding, r)| g::BindGroupEntry { binding: *binding, resource: r.clone() }).collect();
    d.create_bind_group(&g::BindGroupDescriptor { label: Some("temporal"), layout: &p.get_bind_group_layout(0), entries: &entries })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f32) -> PoseInstance80B {
        PoseInstance80B { row0: [1., 0., 0., x], row1: [0., 1., 0., 0.], row2: [0., 0., 1., 0.], ..Default::default() }
    }

    #[test]
    fn offsets_stay_inside_the_pixel_and_average_to_its_middle() {
        let all: Vec<_> = (0..8).map(offset).collect();
        assert!(all.iter().all(|o| o.abs().max_element() <= 0.5));
        let mean = all.iter().sum::<Vec2>() / 8.;
        assert!(mean.length() < 0.09, "{mean}");
    }

    #[test]
    fn a_nudged_camera_moves_the_picture_by_that_much_and_still_inverts() {
        let c = CameraDesc::perspective(Vec3::new(0., 2., 9.), Vec3::ZERO, 1., 1.6, 0.1, 500.);
        let by = Vec2::new(0.01, -0.02);
        let n = nudge(c, by);
        let see = |c: CameraDesc| (c.proj * c.view).project_point3(Vec3::new(1., 0.5, -3.)).truncate();
        assert!((see(n) - see(c) - by).length() < 1e-5);
        assert!((n.proj * n.inv_proj).abs_diff_eq(Mat4::IDENTITY, 1e-4));
    }

    #[test]
    fn only_what_moved_is_listed_and_a_jump_is_not_motion() {
        let (a, b) = (MeshHandle(1), MeshHandle(2));
        let before = [at(0.), at(10.), at(20.), at(30.)];
        let now = [at(0.), at(10.5), at(20.), at(90.)];
        let ranges = [(a, 0, 2), (b, 2, 2)];
        let list = moved(&now, &ranges, &before, &ranges);
        assert_eq!(list, vec![(1, rows(&at(10.)))]);
    }

    #[test]
    fn spans_listed_out_of_order_still_give_a_sorted_list() {
        let (a, b) = (MeshHandle(1), MeshHandle(2));
        let ranges = [(b, 1, 1), (a, 0, 1), (b, 1, 1)];
        let list = moved(&[at(0.5), at(10.5)], &ranges, &[at(0.), at(10.)], &ranges);
        assert_eq!(list, vec![(0, rows(&at(0.))), (1, rows(&at(10.)))]);
    }

    #[test]
    fn a_tumbling_piece_has_no_past() {
        let mesh = [(MeshHandle(1), 0, 1)];
        let turned = |by: f32| {
            let (s, c) = by.sin_cos();
            PoseInstance80B { row0: [c, -s, 0., 1.], row1: [s, c, 0., 0.], ..at(1.) }
        };
        assert_eq!(moved(&[turned(0.1)], &mesh, &[at(0.)], &mesh), vec![(0, rows(&at(0.)))]);
        assert_eq!(moved(&[turned(1.)], &mesh, &[at(0.)], &mesh), vec![(0, NOWHERE)]);
    }

    #[test]
    fn instances_keep_their_past_when_one_disappears() {
        let mesh = MeshHandle(1);
        let list = moved(&[at(10.5), at(20.5)], &[(mesh, 0, 2)], &[at(0.), at(10.), at(20.)], &[(mesh, 0, 3)]);
        assert_eq!(list, vec![(0, rows(&at(10.))), (1, rows(&at(20.)))]);
    }
}
