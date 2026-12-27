use super::view as view_of;
use super::*;
use ui_sdf::{DisplayRef, PlanStep, ScreenRef, UiSdfPass};

/// Borrowed per-frame UI state shared by every seam.
pub(super) struct UiDraw<'a> {
    pub plan: &'a UiPlan,
    pub src: UiSource<'a>,
    pub group: Option<&'a g::BindGroup>,
}

/// Unique quad-uniform cache slots for every textured/line draw in one frame. Slots 0..=5
/// stay reserved for frame bindings, so no slot is rewritten before submit.
pub(super) struct QuadSlots(usize);
impl QuadSlots {
    pub fn new() -> Self {
        Self(6)
    }
    pub fn next(&mut self) -> usize {
        self.0 += 1;
        self.0 - 1
    }
}

fn overlay_matrix(ui: &UiOverlayQuad) -> Mat4 {
    if let Some(corners) = ui.corners {
        quad_homography_matrix(corners)
    } else {
        let [x, y, w, h] = ui.rect;
        Mat4::from_translation(Vec3::new(2. * x + w - 1., 1. - 2. * y - h, 0.))
            * Mat4::from_scale(Vec3::new(w, h, 1.))
    }
}

/// Normalized endpoints and a physical-pixel width as a unit-quad transform.
fn line_matrix(line: &UiLine2D, surface_size: [u32; 2]) -> Option<Mat4> {
    let pixels = Vec2::new(surface_size[0] as f32, surface_size[1] as f32);
    let ndc = Vec2::new(1., -1.);
    let start = Vec2::from(line.start);
    let end = Vec2::from(line.end);
    let delta = end - start;
    let unit = (delta * pixels).try_normalize()?;
    if !line.thickness_px.is_finite() || line.thickness_px <= 0. {
        return None;
    }
    let along = delta * ndc;
    let across = -unit.perp() * line.thickness_px / pixels * ndc;
    let center = (start + end - Vec2::ONE) * ndc;
    Some(Mat4::from_cols(
        along.extend(0.).extend(0.),
        across.extend(0.).extend(0.),
        Vec4::Z,
        center.extend(0.).extend(1.),
    ))
}

fn begin<'a>(
    e: &'a mut g::CommandEncoder,
    label: &str,
    colors: &[Option<g::RenderPassColorAttachment>],
    depth: Option<(&g::TextureView, g::LoadOp<f32>)>,
) -> g::RenderPass<'a> {
    e.begin_render_pass(&g::RenderPassDescriptor {
        label: Some(label),
        color_attachments: colors,
        depth_stencil_attachment: depth.map(|(view, load)| g::RenderPassDepthStencilAttachment {
            view,
            depth_ops: Some(g::Operations {
                load,
                store: g::StoreOp::Store,
            }),
            stencil_ops: None,
        }),
        occlusion_query_set: None,
        timestamp_writes: None,
    })
}
fn color(
    v: &g::TextureView,
    load: g::LoadOp<g::Color>,
) -> [Option<g::RenderPassColorAttachment<'_>>; 1] {
    [Some(g::RenderPassColorAttachment {
        view: v,
        resolve_target: None,
        ops: g::Operations {
            load,
            store: g::StoreOp::Store,
        },
    })]
}
const CLEAR: g::LoadOp<g::Color> = g::LoadOp::Clear(g::Color::TRANSPARENT);
struct Groups<'a> {
    camera: &'a g::BindGroup,
    scene: &'a g::BindGroup,
    world: &'a g::BindGroup,
}
struct WorldViews<'a> {
    ground: &'a g::TextureView,
    shadow: &'a g::TextureView,
    spot_shadow: &'a g::TextureView,
    refl: &'a g::TextureView,
    depth: &'a g::TextureView,
    ao_contact: &'a g::TextureView,
}
impl Graph {
    fn validate_packet(&self, f: &FramePacket) -> Result<(), String> {
        let ranges = |poses: &[PoseInstance80B], ranges: &[MeshRange]| -> Result<(), String> {
            for (m, start, n) in ranges {
                if m.0 >= self.meshes.len()
                    || start
                        .checked_add(*n)
                        .is_none_or(|v| v as usize > poses.len())
                {
                    return Err("invalid mesh or instance range".into());
                }
            }
            Ok(())
        };
        for camera in f
            .camera_desc
            .into_iter()
            .chain(f.cockpit.as_ref().map(|c| c.camera))
        {
            if !camera.eye_pos.is_finite()
                || !camera.view.is_finite()
                || !camera.proj.is_finite()
                || !camera.inv_proj.is_finite()
                || !camera.near.is_finite()
                || !camera.far.is_finite()
                || camera.near <= 0.
                || camera.far <= camera.near
            {
                return Err("invalid camera or clipping range".into());
            }
        }
        if let Some(g) = f.ground_field {
            if self.textures.get(g.texture.0).is_none_or(|t| !t.is_hdr())
                || g.size.iter().any(|s| !s.is_finite() || *s <= 0.)
            {
                return Err("invalid ground field texture or bounds".into());
            }
        }
        ranges(f.poses, f.mesh_ranges)?;
        if f.scars.len() > MAX_BONE_SCARS
            || f.scars.iter().any(|s| {
                !s.age.is_finite()
                    || !s.heat.is_finite()
                    || !s
                        .local_normal
                        .iter()
                        .chain(&s.local_position_radius)
                        .all(|x| x.is_finite())
                    || (s.local_normal[3] != 0.
                        && (s.local_position_radius[3] <= 0.
                            || !Vec3::from_slice(&s.local_normal).is_normalized()))
            })
        {
            return Err("invalid impact scar or exceeded scar capacity".into());
        }
        if f.lights.len() > 32 {
            return Err("more than 32 world lights".into());
        }
        if f.sky.panorama.is_some_and(|h| h.0 >= self.textures.len())
            || f.sky.backdrop.is_some_and(|h| h.0 >= self.textures.len())
            || f.terrain.is_some_and(|t| t.mesh.0 >= self.meshes.len())
        {
            return Err("unknown environment resource".into());
        }
        if let Some(c) = &f.cockpit {
            ranges(c.poses, c.mesh_ranges)?;
            if c.lights.len() > 32
                || c.displays.len() > 8
                || c.displays
                    .iter()
                    .any(|q| q.texture.0 >= self.textures.len())
                || c.canopy
                    .is_some_and(|(m, j)| m.0 >= self.meshes.len() || j as usize >= c.poses.len())
            {
                return Err("invalid cockpit packet".into());
            }
        }
        if f.ui_overlays
            .iter()
            .any(|q| q.texture.0 >= self.textures.len())
        {
            return Err("unknown overlay texture".into());
        }
        Ok(())
    }
    fn ibl_frame_binding(
        &self,
        d: &g::Device,
        u: &Uniform,
        panorama: &g::TextureView,
        equirect: bool,
    ) -> g::BindGroup {
        let buf = upload(
            d,
            "frame",
            std::slice::from_ref(u),
            g::BufferUsages::UNIFORM,
        );
        crate::ibl::bind_frame_sky(
            d,
            &self.layouts.frame_sky,
            &buf,
            panorama,
            if equirect {
                &self.equirect
            } else {
                &self.clamp
            },
        )
    }
    #[allow(clippy::too_many_arguments)]
    fn frame_binding(
        &self,
        d: &g::Device,
        q: &g::Queue,
        slot: usize,
        texture: TextureHandle,
        equirect: bool,
        bytes: &[u8],
    ) -> FrameGroups {
        let texture = &self.textures[texture.0].view;
        let mut bindings = self.bindings.lock().unwrap();
        if bindings.len() <= slot {
            bindings.resize_with(slot + 1, || None);
        }
        let entry = &mut bindings[slot];
        if let Some(b) = entry {
            if &b.texture == texture && b.equirect == equirect && b.bytes.len() == bytes.len() {
                if b.bytes != bytes {
                    q.write_buffer(&b.uniform, 0, bytes);
                    b.bytes.copy_from_slice(bytes);
                }
                return b.groups.clone();
            }
        }
        let uniform = upload(
            d,
            "frame binding",
            bytes,
            g::BufferUsages::UNIFORM | g::BufferUsages::COPY_DST,
        );
        let mesh_group = bind(d, &self.layouts.frame_mesh, &[uniform.as_entire_binding()]);
        let sky_group = crate::ibl::bind_frame_sky(
            d,
            &self.layouts.frame_sky,
            &uniform,
            texture,
            if equirect {
                &self.equirect
            } else {
                &self.clamp
            },
        );
        let groups = FrameGroups {
            uniform: uniform.clone(),
            mesh_group,
            sky_group,
        };
        *entry = Some(FrameBinding {
            texture: texture.clone(),
            equirect,
            uniform,
            groups: groups.clone(),
            bytes: bytes.to_vec(),
        });
        groups
    }
    #[allow(clippy::too_many_arguments)]
    fn scene(
        &self,
        d: &g::Device,
        q: &g::Queue,
        slot: usize,
        poses: &[PoseInstance80B],
        lights: &[PointLight3D],
        scars: &[BoneScar3D],
        pass_data: &[u8],
    ) -> Result<g::BindGroup, String> {
        let pose_slice = if poses.is_empty() {
            std::slice::from_ref(&IDENTITY)
        } else {
            poses
        };
        let empty_light = [PointLight3D::default()];
        let empty_scar = [BoneScar3D::default()];
        let empty_fx = [EffectRaw::default()];
        let slices: [&[u8]; 4] = [
            bytemuck::cast_slice(pose_slice),
            bytemuck::cast_slice(if lights.is_empty() {
                &empty_light
            } else {
                lights
            }),
            bytemuck::cast_slice(if scars.is_empty() { &empty_scar } else { scars }),
            if pass_data.is_empty() { bytemuck::cast_slice(&empty_fx) } else { pass_data },
        ];
        if slices
            .iter()
            .any(|s| s.len() > d.limits().max_storage_buffer_binding_size as usize)
        {
            return Err("scene storage exceeds binding limit".into());
        }
        let mut pool = self.uploads[slot].lock().unwrap();
        let lengths = slices.map(<[u8]>::len);
        for (binding, bytes) in pool.slots.iter_mut().zip(slices) {
            let needed = bytes.len() as u64;
            if binding.as_ref().is_none_or(|b| b.size() < needed) {
                *binding = Some(d.create_buffer(&g::BufferDescriptor {
                    label: Some("scene storage"),
                    size: needed.next_power_of_two().min(d.limits().max_buffer_size),
                    usage: g::BufferUsages::STORAGE | g::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                }));
            }
            q.write_buffer(binding.as_ref().unwrap(), 0, bytes);
        }
        if pool.lengths != lengths {
            let entries = std::array::from_fn::<_, 4, _>(|i| {
                g::BindingResource::Buffer(g::BufferBinding {
                    buffer: pool.slots[i].as_ref().unwrap(),
                    offset: 0,
                    size: g::BufferSize::new(lengths[i] as u64),
                })
            });
            pool.group = Some(bind(d, &self.layouts.scene, &entries));
            pool.lengths = lengths;
        }
        Ok(pool.group.as_ref().unwrap().clone())
    }
    fn world(&self, d: &g::Device, v: WorldViews<'_>) -> g::BindGroup {
        self.world_in(d, &self.layouts.world, false, v)
    }

    fn world_in(
        &self,
        d: &g::Device,
        layout: &g::BindGroupLayout,
        marked: bool,
        v: WorldViews<'_>,
    ) -> g::BindGroup {
        bind(
            d,
            layout,
            &[
                view(v.shadow),
                g::BindingResource::Sampler(&self.cmp),
                view(v.refl),
                g::BindingResource::Sampler(&self.clamp),
                view(v.depth),
                view(&self.lattice),
                view(&self.packed_detail),
                view(v.ground),
                view(v.ao_contact),
                view(v.spot_shadow),
                self.decals.grid(marked),
                self.decals.boxes.as_entire_binding(),
            ],
        )
    }
    /// Everything transparent, far to near. Particle slabs go between the sorted effects.
    #[allow(clippy::too_many_arguments)]
    fn draw_effects(
        &self,
        p: &mut g::RenderPass,
        pipes: &WorldPipes,
        groups: Groups,
        fx: &[EffectRaw],
        c: CameraDesc,
        particles: Option<&(&ParticleSystem, ParticleDrawGroups)>,
        counts: &mut Counts,
    ) {
        let slab_of = |e: &EffectRaw| particle_slab(effect_depth(e, c));
        let mut first = 0;
        for slab in 0..PARTICLE_SLABS {
            let last = if particles.is_none() {
                fx.len()
            } else {
                first + fx[first..].partition_point(|e| slab_of(e) <= slab)
            };
            if first < last {
                p.set_bind_group(0, groups.camera, &[]);
                p.set_bind_group(1, &self.pyro_binding, &[]);
                p.set_bind_group(2, groups.scene, &[]);
                p.set_bind_group(3, groups.world, &[]);
            }
            while first < last {
                let idx = first as u32;
                let kind = fx[first][3][0] as u32;
                first += 1;
                match kind {
                    0 => {
                        for pipe in [&pipes.back, &pipes.front] {
                            p.set_pipeline(pipe);
                            counts.draw(p, &self.sphere, idx, 1);
                        }
                    }
                    1 => {
                        p.set_pipeline(&pipes.cone);
                        counts.draw(p, &self.cone, idx, 1);
                    }
                    _ => {
                        p.set_pipeline(&pipes.fx);
                        while first < last && fx[first][3][0] >= 2. {
                            first += 1;
                        }
                        counts.draw(p, &self.quad, idx, first as u32 - idx);
                    }
                }
            }
            let Some((pool, draw)) = particles else { break };
            pool.draw(p, draw, groups.scene, slab);
            counts.calls += 1;
        }
    }
    fn bind_world(&self, p: &mut g::RenderPass, g: Groups) {
        p.set_bind_group(0, g.camera, &[]);
        p.set_bind_group(1, &self.materials[0].binding, &[]);
        p.set_bind_group(2, g.scene, &[]);
        p.set_bind_group(3, g.world, &[]);
    }
    fn ranges(&self, p: &mut g::RenderPass, ranges: &[MeshRange], counts: &mut Counts) {
        for &(h, start, n) in ranges {
            let m = &self.meshes[h.0];
            p.set_bind_group(1, &self.materials[m.material.0].binding, &[]);
            counts.draw(p, m, start, n);
        }
    }
    fn ranges_world<'a>(
        &self,
        p: &mut g::RenderPass,
        opaque_pipe: &g::RenderPipeline,
        cutout_pipe: &g::RenderPipeline,
        ranges: impl Iterator<Item = (&'a Mesh, u32, u32)> + Clone,
        counts: &mut Counts,
    ) {
        let mut has_cutout = false;
        p.set_pipeline(opaque_pipe);
        for (m, start, n) in ranges.clone() {
            let mat = &self.materials[m.material.0];
            if mat.desc.alpha_cutoff > 0.0 {
                has_cutout = true;
                continue;
            }
            p.set_bind_group(1, &mat.binding, &[]);
            counts.draw(p, m, start, n);
        }
        if has_cutout {
            p.set_pipeline(cutout_pipe);
            for (m, start, n) in ranges {
                let mat = &self.materials[m.material.0];
                if mat.desc.alpha_cutoff <= 0.0 {
                    continue;
                }
                p.set_bind_group(1, &mat.binding, &[]);
                counts.draw(p, m, start, n);
            }
        }
    }
    fn ranges_depth_only<'a>(
        &self,
        p: &mut g::RenderPass,
        cutout_pipe: &g::RenderPipeline,
        ranges: impl Iterator<Item = (&'a Mesh, u32, u32)> + Clone,
        counts: &mut Counts,
    ) {
        let mut has_cutout = false;
        for (m, start, n) in ranges.clone() {
            if self.materials[m.material.0].desc.alpha_cutoff > 0.0 {
                has_cutout = true;
                continue;
            }
            counts.draw(p, m, start, n);
        }
        if has_cutout {
            p.set_pipeline(cutout_pipe);
            for (m, start, n) in ranges {
                let mat = &self.materials[m.material.0];
                if mat.desc.alpha_cutoff <= 0.0 {
                    continue;
                }
                p.set_bind_group(1, &mat.binding, &[]);
                counts.draw(p, m, start, n);
            }
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn environment(
        &self,
        d: &g::Device,
        q: &g::Queue,
        e: &mut g::CommandEncoder,
        env: &mut Environment,
        f: &FramePacket,
        u: Uniform,
        panorama: &g::TextureView,
        is_hdr: bool,
        counts: &mut Counts,
    ) {
        let mut key = [0; 24];
        key[15] = u.landscape[2].to_bits();
        key[16..20].copy_from_slice(&u.celestial_dir_rad.map(f32::to_bits));
        key[20..24].copy_from_slice(&u.celestial_col_str.map(f32::to_bits));
        key[13] = u.landscape[0].to_bits();
        key[14] = u.landscape[1].to_bits();
        key[0] = f.sky.panorama.map_or(0, |h| h.0 as u32 + 1);
        for (out, v) in key[1..13]
            .chunks_exact_mut(3)
            .zip([u.horizon, u.zenith, u.sun_dir, u.sun])
        {
            out.copy_from_slice(&[v[0].to_bits(), v[1].to_bits(), v[2].to_bits()]);
        }
        if env.key.as_ref() == Some(&key) {
            return;
        }
        let coeff = crate::ibl::diffuse(
            &f.sky,
            &f.lighting,
            f.sky.panorama.map(|h| self.textures[h.0].panorama_source()),
        );
        let sh = coeff.map(|v| Vec3::new(v[0], v[1], v[2]));
        env.ambient_dc = sh[0] * (0.282095 / std::f32::consts::PI);
        env.sky_horizontal =
            (sh[0] * 0.282095 + sh[1] * 0.488603 - sh[6] * 0.315392 - sh[8] * 0.546274)
                .max(Vec3::ZERO);
        q.write_buffer(&env.sh, 0, bytemuck::cast_slice(&coeff));
        if env.key.is_none() {
            let b = self.ibl_frame_binding(d, &u, panorama, is_hdr);
            let mut p = begin(e, "integrate reflectance", &color(&env.brdf, CLEAR), None);
            p.set_pipeline(&self.p.integrate);
            p.set_bind_group(0, &b, &[]);
            counts.simple(&mut p, 3);
        }
        for mip in 0..6 {
            for face in 0..6 {
                let mut u = u;
                u.misc[1] = face as f32;
                u.misc[2] = mip as f32 / 5.;
                let b = self.ibl_frame_binding(d, &u, panorama, is_hdr);
                let dest = subview(&env.cube, mip, face);
                let mut p = begin(e, "prefilter environment", &color(&dest, CLEAR), None);
                p.set_pipeline(&self.p.prefilter);
                p.set_bind_group(0, &b, &[]);
                counts.simple(&mut p, 3);
            }
        }
        env.key = Some(key)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_near_field(
        &self,
        d: &g::Device,
        q: &g::Queue,
        e: &mut g::CommandEncoder,
        f: &FramePacket,
        cabin: &CockpitPassDesc,
        camera: &g::BindGroup,
        local: &g::BindGroup,
        dest: &g::TextureView,
        exterior: &g::TextureView,
        near_depth: &g::TextureView,
        pipes: &OutputPipes,
        ui: &UiDraw,
        slots: &mut QuadSlots,
        counts: &mut Counts,
    ) {
        let hdr = matches!(f.optics.mode, OpticsMode::Standard);
        let bindings = self.world(
            d,
            WorldViews {
                ground: &self.default_ground,
                shadow: &self.dummy_depth,
                spot_shadow: &self.dummy_spot_depth,
                refl: exterior,
                depth: &self.textures[0].view,
                ao_contact: &self.white_ao,
            },
        );
        let mut p = begin(
            e,
            "near field",
            &color(dest, g::LoadOp::Load),
            Some((
                near_depth,
                if hdr {
                    g::LoadOp::Load
                } else {
                    g::LoadOp::Clear(1.)
                },
            )),
        );
        p.set_pipeline(&pipes.cabin);
        self.bind_world(
            &mut p,
            Groups {
                camera,
                scene: local,
                world: &bindings,
            },
        );
        if !hdr {
            self.ranges(&mut p, cabin.mesh_ranges, counts);
        }
        if let Some((m, idx)) = cabin.canopy {
            p.set_pipeline(&pipes.canopy);
            counts.draw(&mut p, &self.meshes[m.0], idx, 1);
        }
        self.draw_displays(d, q, &mut p, f, cabin, pipes, ui, slots, counts);
    }

    /// Display seam: legacy cockpit displays, then the ordered display stream exactly once.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_displays(
        &self,
        d: &g::Device,
        q: &g::Queue,
        p: &mut g::RenderPass,
        f: &FramePacket,
        cabin: &CockpitPassDesc,
        pipes: &OutputPipes,
        ui: &UiDraw,
        slots: &mut QuadSlots,
        counts: &mut Counts,
    ) {
        let view_proj = cabin.camera.proj * cabin.camera.view;
        let mut textured = |p: &mut g::RenderPass, display: &DisplayQuad, counts: &mut Counts| {
            p.set_pipeline(&pipes.display);
            let group = self.quad_group(
                d,
                q,
                slots.next(),
                view_proj * display.transform,
                [1.; 4],
                display.texture,
                f.sky.time,
            );
            p.set_bind_group(0, &group, &[]);
            counts.simple(p, 6);
        };
        for display in cabin.displays {
            textured(p, display, counts);
        }
        for step in &ui.plan.display {
            match step {
                PlanStep::Op(i) => {
                    if let DisplayRef::Texture(display) = ui.src.display(*i as usize) {
                        textured(p, display, counts);
                    }
                }
                PlanStep::Sdf(run) => {
                    self.draw_sdf(d, p, pipes.format, UiSdfPass::Display, ui, run, counts);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_sdf(
        &self,
        d: &g::Device,
        p: &mut g::RenderPass,
        format: g::TextureFormat,
        pass: UiSdfPass,
        ui: &UiDraw,
        run: &core::ops::Range<u32>,
        counts: &mut Counts,
    ) {
        let Some(group) = ui.group else {
            return;
        };
        let pipe = self.ui_gpu.lock().unwrap().pipeline(d, format, pass);
        p.set_pipeline(&pipe);
        p.set_bind_group(0, group, &[]);
        counts.sdf(p, run);
    }

    /// Native seam: legacy overlays, legacy lines, then the ordered screen stream exactly once.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_screen_ui(
        &self,
        d: &g::Device,
        q: &g::Queue,
        e: &mut g::CommandEncoder,
        f: &FramePacket,
        out: &g::TextureView,
        pipes: &OutputPipes,
        surface_size: [u32; 2],
        ui: &UiDraw,
        slots: &mut QuadSlots,
        counts: &mut Counts,
    ) {
        if f.ui_overlays.is_empty() && f.ui_lines.is_empty() && ui.plan.screen.is_empty() {
            return;
        }
        let mut p = begin(e, "UI", &color(out, g::LoadOp::Load), None);
        let mut quad = |p: &mut g::RenderPass,
                        m: Mat4,
                        tint: [f32; 4],
                        tex: TextureHandle,
                        time: f32,
                        counts: &mut Counts| {
            p.set_pipeline(&pipes.ui);
            let group = self.quad_group(d, q, slots.next(), m, tint, tex, time);
            p.set_bind_group(0, &group, &[]);
            counts.simple(p, 6);
        };
        for o in f.ui_overlays {
            quad(
                &mut p,
                overlay_matrix(o),
                o.tint,
                o.texture,
                f.sky.time,
                counts,
            );
        }
        for l in f.ui_lines {
            if let Some(m) = line_matrix(l, surface_size) {
                quad(&mut p, m, l.tint, TextureHandle(0), 0., counts);
            }
        }
        for step in &ui.plan.screen {
            match step {
                PlanStep::Op(i) => match ui.src.screen(*i as usize) {
                    ScreenRef::Overlay(o) => quad(
                        &mut p,
                        overlay_matrix(o),
                        o.tint,
                        o.texture,
                        f.sky.time,
                        counts,
                    ),
                    ScreenRef::Line(l) => {
                        if let Some(m) = line_matrix(l, surface_size) {
                            quad(&mut p, m, l.tint, TextureHandle(0), 0., counts);
                        }
                    }
                    ScreenRef::Shapes(_) => {}
                },
                PlanStep::Sdf(run) => {
                    self.draw_sdf(d, &mut p, pipes.format, UiSdfPass::Native, ui, run, counts);
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn encode(
        &self,
        d: &g::Device,
        q: &g::Queue,
        e: &mut g::CommandEncoder,
        f: &FramePacket,
        c: CameraDesc,
        scene_size: [u32; 2],
        surface_size: [u32; 2],
        out: &g::TextureView,
        out_format: g::TextureFormat,
        planar_reflections: bool,
        ui_source: UiSource,
    ) -> Result<Counts, String> {
        let diagnostic = self.validate_frame(f, ui_source)?;
        let (plan_guard, ui_group) = self.prepare_ui(d, q, f, ui_source, surface_size)?;
        let plan: &UiPlan = &plan_guard;
        let ui = UiDraw {
            plan,
            src: ui_source,
            group: ui_group.as_ref(),
        };
        let mut slots = QuadSlots::new();
        if let Some(rgb) = diagnostic {
            let present = Some((out, out_format));
            return self
                .encode_diagnostic(d, q, e, f, c, [scene_size, surface_size], rgb, &ui, present)
                .map(|(counts, _)| counts);
        }
        if let Some(t) = f.terrain {
            if let Some(patch) = &t.dirty {
                self.meshes[t.mesh.0].patch(q, patch)?;
            }
        }
        let upscaling = scene_size != surface_size;
        let has_canopy = f.cockpit.as_ref().is_some_and(|c| c.canopy.is_some());
        let mut cache = self.targets.lock().unwrap();
        if cache
            .as_ref()
            .is_none_or(|t| t.size != scene_size || t.samples != self.samples)
        {
            *cache = Some(Targets::new(
                d,
                scene_size,
                self.samples,
                planar_reflections,
            ));
        }
        let targets = cache.as_mut().unwrap();
        if planar_reflections {
            targets.ensure_mirror(d);
        }
        if upscaling && has_canopy {
            targets.ensure_scene_composed(d);
        }
        let targets: &Targets = targets;

        let still = c;
        let mut temporal = self.temporal.lock().unwrap();
        if self.temporal_aa && self.samples == 1 && !f.debug_albedo {
            temporal.get_or_insert_with(|| temporal::Temporal::new(d));
        } else {
            *temporal = None;
        }
        let c = temporal.as_ref().map_or(c, |t| t.aim(c, scene_size));

        let mut env = self.environment.lock().unwrap();
        let mut counts = Counts::default();
        let dummy = &self.textures[0].view;
        let ground_view = f
            .ground_field
            .map_or(&self.default_ground, |g| &self.textures[g.texture.0].view);
        let (pano, is_hdr, ibl_pano_mode) = match f.sky.panorama {
            None => (dummy, false, 0.0),
            Some(h) => {
                let tex = &self.textures[h.0];
                let hdr = tex.is_hdr();
                (&tex.view, hdr, if hdr { 2.0 } else { 1.0 })
            }
        };
        let (sky_texture, sky_equirect, sky_pano_mode, plate_aspect) = self.sky_source(f);

        let auto_exp_active = f.optics.auto_exposure > 0.0001
            && matches!(
                f.optics.mode,
                OpticsMode::Standard | OpticsMode::NightVision
            );
        let (dt_sec, prev_exp_idx, curr_exp_idx, reset_exposure) = {
            let mut st = self.exposure_state.lock().unwrap();
            let mode = auto_exp_active.then_some(f.optics.mode);
            let reset = st.mode != mode;
            if reset {
                st.parity = 0;
                st.last_time = None;
            }
            st.mode = mode;
            let dt = match st.last_time {
                Some(prev) => {
                    let raw = f.sky.time - prev;
                    if raw > 0.0001 && raw <= 0.5 {
                        raw
                    } else {
                        1.0 / 60.0
                    }
                }
                None => 1.0 / 60.0,
            };
            let prev = st.parity;
            let curr = prev ^ 1;
            if auto_exp_active {
                st.last_time = Some(f.sky.time);
                st.parity = curr;
            }
            (dt, prev, curr, reset)
        };

        let mut fx = self.effects.lock().unwrap();
        effect_data(&mut fx, f, c);
        let has_shockwave = fx.iter().any(bends_view);
        let bloom_levels = targets.bloom.mip_level_count();

        let cascades = compute_shadow_cascades(still, f.lighting);
        let ibl_uniform = Uniform::new(
            f,
            c,
            scene_size,
            cascades,
            0.,
            ibl_pano_mode,
            plate_aspect,
            planar_reflections,
            dt_sec,
            bloom_levels,
            has_shockwave,
        );
        self.environment(d, q, e, &mut env, f, ibl_uniform, pano, is_hdr, &mut counts);
        let mut uniform = Uniform::new(
            f,
            c,
            scene_size,
            cascades,
            0.,
            sky_pano_mode,
            plate_aspect,
            planar_reflections,
            dt_sec,
            bloom_levels,
            has_shockwave,
        );
        let local_volumes = f.optics.volumetric_fog > 0.001
            && (!f.lights.is_empty() || uniform.spot.color_int[3] > 0.);
        // The cabin is drawn after the frames are blended, so its edges still need the filter.
        uniform.highlight_tint[3] = f32::from(temporal.is_some() && f.cockpit.is_none());
        uniform.media_ambient = (env.ambient_dc * uniform.landscape[2])
            .extend(f32::from(local_volumes))
            .into();
        if let Some(g) = f.ground_field {
            let sun_horizontal = f.lighting.sun * uniform.sun_dir[1].max(0.);
            uniform.ground_bounce = (Vec3::from(g.mean_albedo)
                * (sun_horizontal * 0.5 + env.sky_horizontal * uniform.landscape[2]))
                .extend(0.)
                .into();
        }
        let main = self.frame_binding(
            d,
            q,
            0,
            sky_texture,
            sky_equirect,
            bytemuck::bytes_of(&uniform),
        );
        let shadow_c1 = {
            let mut u1 = uniform;
            u1.shadow_splits[3] = 1.0;
            self.frame_binding(d, q, 3, sky_texture, sky_equirect, bytemuck::bytes_of(&u1))
        };
        let shadow_c2 = {
            let mut u2 = uniform;
            u2.shadow_splits[3] = 2.0;
            self.frame_binding(d, q, 4, sky_texture, sky_equirect, bytemuck::bytes_of(&u2))
        };
        let reflection = planar_reflections.then(|| {
            let mut reflected = Uniform::new(
                f,
                c,
                scene_size.map(|n| n.div_ceil(2)),
                cascades,
                1.,
                sky_pano_mode,
                plate_aspect,
                true,
                dt_sec,
                bloom_levels,
                false,
            );
            reflected.media_ambient = uniform.media_ambient;
            reflected.ground_bounce = uniform.ground_bounce;
            self.frame_binding(
                d,
                q,
                1,
                sky_texture,
                sky_equirect,
                bytemuck::bytes_of(&reflected),
            )
        });

        // Ascending ownership lets unrelated surfaces leave the fragment loop immediately.
        let mut scars = f.scars.to_vec();
        scars.sort_by_key(|s| (s.owner, s.part));
        let scene = self.scene(
            d,
            q,
            0,
            f.poses,
            f.lights,
            &scars,
            bytemuck::cast_slice(&fx),
        )?;
        let mut pool = self.particles.lock().unwrap();
        if pool.is_none() && !f.particles.is_empty() {
            *pool = Some(ParticleSystem::new(d, &self.layouts.scene, self.samples));
        }
        if let Some(pool) = pool.as_mut() {
            pool.schedule(q, f.sky.time, f.particles);
        }
        let particles = pool.as_ref().filter(|p| p.live() && !f.debug_albedo);
        let mut fogs = self.fog_volumes.lock().unwrap();
        if fogs.is_none() && !f.fog_volumes.is_empty() {
            *fogs = Some(FogVolumes::new(d, self.samples));
        }
        if let Some(fogs) = fogs.as_mut() {
            let wind = f.sky.wind.velocity();
            fogs.prepare(q, f.fog_volumes, f.lights, wind, c.eye_pos);
        }
        let fogs = fogs.as_ref().filter(|v| v.live() && !f.debug_albedo);
        let imprint = match f.terrain {
            Some(t) if !f.ground_marks.is_empty() => {
                self.meshes[t.mesh.0].imprinted(d, c.eye_pos, f.ground_marks)?
            }
            _ => None,
        };
        let terrain_mesh = |id: MeshHandle| imprint.as_ref().map_or(&self.meshes[id.0], |m| &m.mesh);
        let channels = imprint.as_ref().map_or(&[][..], |m| bytemuck::cast_slice(&m.channels));
        let ground = self.scene(d, q, 1, &[], f.lights, &[], channels)?;
        counts.deform_dispatches += crate::deform::encode_pass0(e, 0);

        let shadow_bind = self.world(
            d,
            WorldViews {
                ground: ground_view,
                shadow: &self.dummy_depth,
                spot_shadow: &self.dummy_spot_depth,
                refl: dummy,
                depth: dummy,
                ao_contact: &self.white_ao,
            },
        );
        let is_water = |mesh: MeshHandle| {
            self.materials[self.meshes[mesh.0].material.0]
                .desc
                .surface_kind
                == SurfaceKind::Water
        };
        let variants = self.damage.lock().unwrap().prepare(self, d, f, c.eye_pos)?;
        let surfaces = self.draw_ranges(f.mesh_ranges, &variants);
        let casts_shadow = |mesh: &Mesh| {
            let desc = &self.materials[mesh.material.0].desc;
            desc.surface_kind != SurfaceKind::Water && !desc.no_shadow
        };
        let world_ranges = |omit_water: bool| {
            surfaces.iter().copied().filter(move |(mesh, _, _)| {
                !omit_water
                    || self.materials[mesh.material.0].desc.surface_kind != SurfaceKind::Water
            })
        };
        let shadow_ranges = || {
            surfaces
                .iter()
                .map(|&(mesh, first, n)| {
                    (mesh.shadow.map_or(mesh, |by| &self.meshes[by.0]), first, n)
                })
                .filter(|(mesh, _, _)| casts_shadow(mesh))
        };
        let spot_frame = (uniform.spot.params[3] > 0.).then(|| {
            let mut spot = uniform;
            spot.shadow_splits[3] = 3.;
            self.frame_binding(
                d,
                q,
                5,
                sky_texture,
                sky_equirect,
                bytemuck::bytes_of(&spot),
            )
        });
        let directional = [&main, &shadow_c1, &shadow_c2]
            .into_iter()
            .zip(&targets.shadow_layers)
            .map(|(camera, target)| (camera, target, "directional shadow csm"));
        let spotlight = spot_frame
            .as_ref()
            .map(|camera| (camera, &targets.spot_shadow, "spotlight shadow"));
        for (shadow_cam, target, label) in spotlight.into_iter().chain(directional) {
            let mut p = begin(e, label, &[], Some((target, g::LoadOp::Clear(1.))));
            p.set_pipeline(&self.p.shadow);
            self.bind_world(
                &mut p,
                Groups {
                    camera: &shadow_cam.mesh_group,
                    scene: &scene,
                    world: &shadow_bind,
                },
            );
            self.ranges_depth_only(&mut p, &self.p.shadow_cutout, shadow_ranges(), &mut counts);
            if let Some(t) = f.terrain.filter(|t| !is_water(t.mesh)) {
                p.set_pipeline(&self.p.shadow);
                p.set_bind_group(2, &ground, &[]);
                counts.draw(&mut p, terrain_mesh(t.mesh), 0, 1);
            }
        }

        let spot_depth = if spot_frame.is_some() {
            &targets.spot_shadow
        } else {
            &self.dummy_spot_depth
        };
        let post_bind = |source: &g::TextureView,
                         aux: &g::TextureView,
                         bloom: &g::TextureView,
                         glare: &g::TextureView,
                         exposure: &g::TextureView| {
            bind(
                d,
                &self.layouts.post,
                &[
                    view(source),
                    view(aux),
                    view(bloom),
                    g::BindingResource::Sampler(&self.clamp),
                    view(glare),
                    view(exposure),
                ],
            )
        };
        let draw_screen = |e: &mut g::CommandEncoder,
                           pipe: &g::RenderPipeline,
                           dest: &g::TextureView,
                           group: g::BindGroup,
                           counts: &mut Counts| {
            let mut p = begin(e, "screen pass", &color(dest, CLEAR), None);
            p.set_pipeline(pipe);
            p.set_bind_group(0, &main.mesh_group, &[]);
            p.set_bind_group(1, &self.empty, &[]);
            p.set_bind_group(2, &self.empty, &[]);
            p.set_bind_group(3, &group, &[]);
            counts.simple(&mut p, 3);
        };

        let needs_soft_depth = fx.iter().any(|e| !matches!(e[3][0] as u32, 8 | 12));
        let marked = !f.debug_albedo && self.decals.upload(q, &c, scene_size, f.decals)?;
        let has_media =
            !f.debug_albedo && (uniform.mist[0] > 0. || uniform.haze[..3].iter().any(|v| *v > 0.));
        let has_volumetrics =
            has_media && uniform.optics[0] < 1.5 && f.optics.volumetric_fog > 0.001;
        let has_wet_ground = f.terrain.is_some_and(|t| {
            t.wetness.max(f.sky.weather.wetness) > 0.02 || f.ground_field.is_some()
        });
        let has_glossy_mesh = f.mesh_ranges.iter().any(|&(m, _, n)| {
            if n == 0 {
                return false;
            }
            let material = &self.materials[self.meshes[m.0].material.0];
            let mat = &material.desc;
            mat.surface_kind == SurfaceKind::Water
                || mat.roughness < 0.28
                || mat.metal_rough.is_some()
                || material
                    .response
                    .is_some_and(|r| r.substrate_roughness < 0.28)
        });
        let has_ssr = !planar_reflections
            && matches!(f.optics.mode, OpticsMode::Standard)
            && !f.debug_albedo
            && f.optics.ssr_strength > 0.001
            && (has_wet_ground || has_glossy_mesh || f.terrain.is_some_and(|t| is_water(t.mesh)));
        let gtao_active = !f.debug_albedo
            && f.optics.gtao_strength > 0.001
            && (f.terrain.is_some() || !f.mesh_ranges.is_empty());

        let passes: &[bool] = if planar_reflections {
            &[true, false]
        } else {
            &[false]
        };

        for &mirrored in passes {
            let (layer, pipes, frame, refl) = if mirrored {
                (
                    targets.mirror.as_ref().unwrap(),
                    &self.p.mirror,
                    reflection.as_ref().unwrap(),
                    dummy,
                )
            } else {
                (
                    &targets.main,
                    &self.p.main,
                    &main,
                    targets.mirror.as_ref().map_or(dummy, |m| &m.hdr),
                )
            };

            let camera = &frame.mesh_group;
            let pass_has_vol = !mirrored && has_volumetrics;
            let pass_has_ssr = !mirrored && has_ssr;
            let need_frozen_depth = !mirrored
                && (has_media || needs_soft_depth || particles.is_some() || fogs.is_some());

            let ao_view: &g::TextureView = if !mirrored {
                let prepass_world = self.world(
                    d,
                    WorldViews {
                        ground: ground_view,
                        shadow: &self.dummy_depth,
                        spot_shadow: &self.dummy_spot_depth,
                        refl: dummy,
                        depth: dummy,
                        ao_contact: &self.white_ao,
                    },
                );
                {
                    let mut p = begin(
                        e,
                        "depth prepass",
                        &[],
                        Some((&layer.depth, g::LoadOp::Clear(1.))),
                    );
                    p.set_pipeline(&pipes.depth_prepass);
                    self.bind_world(
                        &mut p,
                        Groups {
                            camera,
                            scene: &scene,
                            world: &prepass_world,
                        },
                    );
                    self.ranges_depth_only(
                        &mut p,
                        &pipes.depth_prepass_cutout,
                        surfaces.iter().copied(),
                        &mut counts,
                    );
                    crate::organic::encode_prepass(&mut p, 0);
                    if let Some(t) = f.terrain {
                        p.set_pipeline(&pipes.depth_prepass);
                        p.set_bind_group(2, &ground, &[]);
                        counts.draw(&mut p, terrain_mesh(t.mesh), 0, 1);
                    }
                }
                if gtao_active || has_volumetrics || has_ssr || need_frozen_depth {
                    let depth_layout = if self.samples > 1 {
                        &self.layouts.depth_msaa
                    } else {
                        &self.layouts.depth_1x
                    };
                    if gtao_active || has_volumetrics || has_ssr || particles.is_some() {
                        let depth_grp = bind(d, depth_layout, &[view(&layer.depth)]);
                        draw_screen(
                            e,
                            &self.p.depth_downsample,
                            &targets.half_gbuf,
                            depth_grp,
                            &mut counts,
                        );
                    }
                    if need_frozen_depth {
                        let depth_grp = bind(d, depth_layout, &[view(&layer.depth)]);
                        draw_screen(e, &self.p.nearest, &layer.frozen, depth_grp, &mut counts);
                    }
                }
                if let Some(pool) = particles {
                    let world = self.world_in(
                        d,
                        &pool.world_layout,
                        false,
                        WorldViews {
                            ground: ground_view,
                            shadow: &self.dummy_depth,
                            spot_shadow: &self.dummy_spot_depth,
                            refl: dummy,
                            depth: &targets.half_gbuf,
                            ao_contact: &self.white_ao,
                        },
                    );
                    pool.simulate(d, e, &frame.uniform, &world);
                }
                if gtao_active {
                    draw_screen(
                        e,
                        &self.p.gtao_contact,
                        &targets.ao_raw,
                        post_bind(&targets.half_gbuf, dummy, dummy, dummy, dummy),
                        &mut counts,
                    );
                    draw_screen(
                        e,
                        &self.p.gtao_blur_h,
                        &targets.ao_temp,
                        post_bind(&targets.ao_raw, &targets.half_gbuf, dummy, dummy, dummy),
                        &mut counts,
                    );
                    draw_screen(
                        e,
                        &self.p.gtao_blur_v,
                        &targets.ao_blurred,
                        post_bind(&targets.ao_temp, &targets.half_gbuf, dummy, dummy, dummy),
                        &mut counts,
                    );
                    &targets.ao_blurred
                } else {
                    &self.white_ao
                }
            } else {
                &self.white_ao
            };

            if pass_has_vol {
                let vol_world = self.world(
                    d,
                    WorldViews {
                        ground: ground_view,
                        shadow: &targets.shadow_array,
                        spot_shadow: spot_depth,
                        refl: dummy,
                        depth: &targets.half_gbuf,
                        ao_contact: &self.white_ao,
                    },
                );
                let mut p = begin(
                    e,
                    "volumetric fog raymarch",
                    &[&targets.volumetric, &targets.vol_local].map(|v| {
                        let [attachment] = color(v, CLEAR);
                        attachment
                    }),
                    None,
                );
                p.set_pipeline(&self.p.volumetric_raymarch);
                p.set_bind_group(0, camera, &[]);
                p.set_bind_group(1, &self.empty, &[]);
                p.set_bind_group(2, &scene, &[]);
                p.set_bind_group(3, &vol_world, &[]);
                counts.simple(&mut p, 3);
            }

            let vol_up_grp = (!mirrored && has_media).then(|| {
                post_bind(
                    if pass_has_vol {
                        &targets.volumetric
                    } else {
                        &self.default_ratios
                    },
                    &layer.frozen,
                    &targets.half_gbuf,
                    if pass_has_vol {
                        &targets.vol_local
                    } else {
                        &self.black_tex
                    },
                    ground_view,
                )
            });
            let split_fx = needs_soft_depth && (mirrored || has_shockwave);
            let air_world = |layout| {
                self.world_in(
                    d,
                    layout,
                    false,
                    WorldViews {
                        ground: ground_view,
                        shadow: &targets.shadow_array,
                        spot_shadow: spot_depth,
                        refl: if pass_has_vol {
                            &targets.volumetric
                        } else {
                            &self.default_ratios
                        },
                        depth: &layer.frozen,
                        ao_contact: &self.white_ao,
                    },
                )
            };
            let layer_fogs = fogs.filter(|_| !mirrored).map(|fogs| {
                let world = air_world(&fogs.world_layout);
                fogs.simulate(d, e, &frame.uniform, &env.sh, &world);
                (fogs, fogs.draw_groups(d, &frame.uniform, &env.sh, world))
            });
            let layer_particles = particles.filter(|_| !mirrored).map(|pool| {
                let groups = pool.draw_groups(
                    d,
                    &frame.uniform,
                    &self.pyro_views,
                    &self.clamp,
                    &env.sh,
                    fogs.map_or(&self.clear_fog, FogVolumes::grid),
                    air_world(&pool.world_layout),
                );
                (pool, groups)
            });
            let fx_inline = !split_fx && (!fx.is_empty() || layer_particles.is_some());
            let fx_inline_world = (fx_inline && needs_soft_depth).then(|| {
                self.world(
                    d,
                    WorldViews {
                        ground: ground_view,
                        shadow: &targets.shadow_array,
                        spot_shadow: spot_depth,
                        refl,
                        depth: &layer.frozen,
                        ao_contact: ao_view,
                    },
                )
            });

            let world = self.world_in(
                d,
                &self.layouts.world,
                marked && !mirrored,
                WorldViews {
                    ground: ground_view,
                    shadow: &targets.shadow_array,
                    spot_shadow: spot_depth,
                    refl,
                    depth: dummy,
                    ao_contact: ao_view,
                },
            );
            {
                let depth_load = if mirrored {
                    g::LoadOp::Clear(1.)
                } else {
                    g::LoadOp::Load
                };
                let mut p = begin(
                    e,
                    "opaque HDR",
                    &layer.colors(CLEAR, true, !split_fx),
                    Some((&layer.depth, depth_load)),
                );
                p.set_pipeline(&pipes.sky);
                p.set_bind_group(0, &frame.sky_group, &[]);
                p.set_bind_group(1, &self.empty, &[]);
                p.set_bind_group(2, &self.empty, &[]);
                p.set_bind_group(3, &self.sky_cloud, &[]);
                counts.simple(&mut p, 3);
                p.set_bind_group(1, &self.materials[0].binding, &[]);
                p.set_bind_group(2, &scene, &[]);
                p.set_bind_group(3, &world, &[]);
                p.set_bind_group(0, &frame.mesh_group, &[]);
                self.ranges_world(
                    &mut p,
                    &pipes.mesh,
                    &pipes.mesh_cutout,
                    world_ranges(mirrored),
                    &mut counts,
                );
                crate::organic::encode_main(&mut p, 0);
                if !mirrored {
                    if let Some(t) = f.terrain {
                        let mesh = &self.meshes[t.mesh.0];
                        let layers = mesh
                            .terrain_layers_gpu
                            .as_ref()
                            .filter(|_| !is_water(t.mesh));
                        if let Some(layered) = layers {
                            p.set_pipeline(&pipes.terrain_layered);
                            p.set_bind_group(1, &layered.binding, &[]);
                        } else {
                            p.set_pipeline(&pipes.terrain);
                            p.set_bind_group(1, &self.materials[mesh.material.0].binding, &[]);
                        }
                        p.set_bind_group(2, &ground, &[]);
                        counts.draw(&mut p, terrain_mesh(t.mesh), 0, 1);
                    }
                }
                if let Some(up_grp) = &vol_up_grp {
                    p.set_pipeline(&pipes.volumetric_upsample);
                    p.set_bind_group(0, camera, &[]);
                    p.set_bind_group(1, &self.empty, &[]);
                    p.set_bind_group(2, &self.empty, &[]);
                    p.set_bind_group(3, up_grp, &[]);
                    counts.simple(&mut p, 3);
                }
                if let Some((fogs, groups)) = &layer_fogs {
                    fogs.draw(&mut p, groups);
                    counts.calls += 1;
                }
                if fx_inline {
                    self.draw_effects(
                        &mut p,
                        pipes,
                        Groups {
                            camera,
                            scene: &scene,
                            world: fx_inline_world.as_ref().unwrap_or(&world),
                        },
                        &fx,
                        c,
                        layer_particles.as_ref(),
                        &mut counts,
                    );
                }
            }

            if split_fx {
                if mirrored {
                    let depth_grp = bind(d, &self.layouts.depth_1x, &[view(&layer.depth)]);
                    draw_screen(e, &self.p.nearest_1x, &layer.frozen, depth_grp, &mut counts);
                }
                let fx_bg = if !mirrored && has_shockwave {
                    layer.freeze_hdr(e);
                    &layer.hdr_copy_view
                } else {
                    refl
                };
                let fx_world = self.world(
                    d,
                    WorldViews {
                        ground: ground_view,
                        shadow: &targets.shadow_array,
                        spot_shadow: spot_depth,
                        refl: fx_bg,
                        depth: &layer.frozen,
                        ao_contact: ao_view,
                    },
                );
                let mut p = begin(
                    e,
                    "transmissive and emissive volumes",
                    &layer.colors(g::LoadOp::Load, true, true),
                    Some((&layer.depth, g::LoadOp::Load)),
                );
                self.draw_effects(
                    &mut p,
                    pipes,
                    Groups {
                        camera,
                        scene: &scene,
                        world: &fx_world,
                    },
                    &fx,
                    c,
                    layer_particles.as_ref(),
                    &mut counts,
                );
            }

            if pass_has_ssr {
                let ssr_grp = post_bind(&layer.hdr, &layer.aux, &targets.half_gbuf, dummy, dummy);
                draw_screen(e, &self.p.ssr, &targets.ssr, ssr_grp, &mut counts);
                let comp_grp = post_bind(&targets.ssr, &layer.aux, dummy, dummy, dummy);
                let mut p = begin(
                    e,
                    "ssr composite",
                    &color(&layer.hdr, g::LoadOp::Load),
                    None,
                );
                p.set_pipeline(&self.p.ssr_composite);
                p.set_bind_group(0, camera, &[]);
                p.set_bind_group(1, &self.empty, &[]);
                p.set_bind_group(2, &self.empty, &[]);
                p.set_bind_group(3, &comp_grp, &[]);
                counts.simple(&mut p, 3);
            }
        }

        if let Some(t) = temporal.as_mut() {
            t.resolve(d, q, e, f, still, &targets.main, &surfaces, &self.clamp, &mut counts);
        }

        let cabin_groups = if let Some(cabin) = &f.cockpit {
            let mut cabin_frame = Uniform::new(
                f,
                cabin.camera,
                scene_size,
                cascades,
                2.,
                sky_pano_mode,
                plate_aspect,
                false,
                dt_sec,
                bloom_levels,
                false,
            );
            let sun = c
                .view
                .transform_vector3(f.lighting.direction)
                .normalize_or(Vec3::Y);
            cabin_frame.sun_dir = sun.extend(0.).into();
            cabin_frame.ground_field = [0.; 4];
            let camera = self
                .frame_binding(
                    d,
                    q,
                    2,
                    sky_texture,
                    sky_equirect,
                    bytemuck::bytes_of(&cabin_frame),
                )
                .mesh_group;
            let local = self.scene(d, q, 2, cabin.poses, cabin.lights, &[], &[])?;
            if matches!(f.optics.mode, OpticsMode::Standard) {
                let world = self.world(
                    d,
                    WorldViews {
                        ground: &self.default_ground,
                        shadow: &self.dummy_depth,
                        spot_shadow: &self.dummy_spot_depth,
                        refl: dummy,
                        depth: dummy,
                        ao_contact: &self.white_ao,
                    },
                );
                let mut p = begin(
                    e,
                    "near field radiance",
                    &color(&targets.main.hdr, g::LoadOp::Load),
                    Some((&targets.near, g::LoadOp::Clear(1.))),
                );
                p.set_pipeline(&self.p.cabin_hdr);
                self.bind_world(
                    &mut p,
                    Groups {
                        camera: &camera,
                        scene: &local,
                        world: &world,
                    },
                );
                self.ranges(&mut p, cabin.mesh_ranges, &mut counts);
                if !plan.glow.is_empty() {
                    let hdr = crate::shading::scene_hdr(d);
                    self.draw_sdf(
                        d,
                        &mut p,
                        hdr,
                        UiSdfPass::Glow,
                        &ui,
                        &plan.glow,
                        &mut counts,
                    );
                }
            }
            Some((camera, local))
        } else {
            None
        };

        let mut prev = targets.main.hdr.clone();
        for mip in 0..bloom_levels {
            let dest = subview(&targets.bloom, mip, 0);
            draw_screen(
                e,
                if mip == 0 {
                    &self.p.extract
                } else {
                    &self.p.down
                },
                &dest,
                post_bind(&prev, &targets.main.aux, dummy, dummy, dummy),
                &mut counts,
            );
            prev = dest;
        }
        let pyramid = targets.bloom.create_view(&Default::default());

        let active_exposure = if auto_exp_active {
            draw_screen(
                e,
                &self.p.adapt_exposure,
                &self.exposure_views[curr_exp_idx],
                post_bind(
                    if reset_exposure {
                        &self.black_tex
                    } else {
                        &self.exposure_views[prev_exp_idx]
                    },
                    dummy,
                    &pyramid,
                    dummy,
                    dummy,
                ),
                &mut counts,
            );
            &self.exposure_views[curr_exp_idx]
        } else {
            &self.exposure_views[0]
        };

        let bloom_top = if bloom_levels <= 1 {
            subview(&targets.bloom, 0, 0)
        } else {
            let mut coarser = subview(&targets.bloom, bloom_levels - 1, 0);
            for mip in (0..bloom_levels - 1).rev() {
                let curr_down = subview(&targets.bloom, mip, 0);
                let dest = subview(&targets.bloom_up, mip, 0);
                draw_screen(
                    e,
                    &self.p.bloom_upsample,
                    &dest,
                    post_bind(&coarser, &curr_down, dummy, dummy, dummy),
                    &mut counts,
                );
                coarser = dest;
            }
            coarser
        };

        draw_screen(
            e,
            &self.p.glare,
            &targets.glare,
            post_bind(&bloom_top, dummy, &pyramid, dummy, dummy),
            &mut counts,
        );

        let dest_pipes = self.output_pipes(d, out_format);
        let srgb_pipes = &self.p.srgb_out;
        let post_inputs = post_bind(
            &targets.main.hdr,
            &targets.main.aux,
            &pyramid,
            &targets.glare,
            active_exposure,
        );

        if !upscaling {
            if has_canopy {
                draw_screen(
                    e,
                    &srgb_pipes.post,
                    &targets.exterior,
                    post_inputs,
                    &mut counts,
                );
                draw_screen(
                    e,
                    &dest_pipes.copy,
                    out,
                    post_bind(&targets.exterior, dummy, dummy, dummy, dummy),
                    &mut counts,
                );
            } else {
                draw_screen(e, &dest_pipes.post, out, post_inputs, &mut counts);
            }
            if let (Some(cabin), Some((camera, local))) = (&f.cockpit, cabin_groups) {
                self.render_near_field(
                    d,
                    q,
                    e,
                    f,
                    cabin,
                    &camera,
                    &local,
                    out,
                    &targets.exterior,
                    &targets.near,
                    &dest_pipes,
                    &ui,
                    &mut slots,
                    &mut counts,
                );
            }
        } else {
            draw_screen(
                e,
                &srgb_pipes.post,
                &targets.exterior,
                post_inputs,
                &mut counts,
            );
            let upscale_src =
                if let (Some(cabin), Some((camera, local))) = (&f.cockpit, cabin_groups) {
                    if has_canopy {
                        let composed = targets.scene_composed.as_ref().unwrap();
                        draw_screen(
                            e,
                            &srgb_pipes.copy,
                            composed,
                            post_bind(&targets.exterior, dummy, dummy, dummy, dummy),
                            &mut counts,
                        );
                        self.render_near_field(
                            d,
                            q,
                            e,
                            f,
                            cabin,
                            &camera,
                            &local,
                            composed,
                            &targets.exterior,
                            &targets.near,
                            srgb_pipes,
                            &ui,
                            &mut slots,
                            &mut counts,
                        );
                        composed
                    } else {
                        self.render_near_field(
                            d,
                            q,
                            e,
                            f,
                            cabin,
                            &camera,
                            &local,
                            &targets.exterior,
                            dummy,
                            &targets.near,
                            srgb_pipes,
                            &ui,
                            &mut slots,
                            &mut counts,
                        );
                        &targets.exterior
                    }
                } else {
                    &targets.exterior
                };
            draw_screen(
                e,
                &dest_pipes.upscale,
                out,
                post_bind(upscale_src, dummy, dummy, dummy, dummy),
                &mut counts,
            );
        }

        crate::portrait::encode_portrait(e, 0);
        self.draw_screen_ui(
            d,
            q,
            e,
            f,
            out,
            &dest_pipes,
            surface_size,
            &ui,
            &mut slots,
            &mut counts,
        );
        let ui_scene_plan = crate::ui_scene::UiScenePlan::default();
        if !ui_scene_plan.is_empty() {
            let mut p = begin(e, "ui_scene", &color(out, g::LoadOp::Load), None);
            crate::ui_scene::encode_ui_scene(&mut p, &ui_scene_plan);
        }
        Ok(counts)
    }
    /// Visual sky texture, equirect sampling, sky mode and plate aspect for frame uniforms.
    fn sky_source(&self, f: &FramePacket) -> (TextureHandle, bool, f32, f32) {
        let (is_hdr, ibl_pano_mode) = match f.sky.panorama {
            None => (false, 0.0),
            Some(h) => {
                let hdr = self.textures[h.0].is_hdr();
                (hdr, if hdr { 2.0 } else { 1.0 })
            }
        };
        let visual_backdrop = f
            .sky
            .backdrop
            .or_else(|| f.sky.panorama.and_then(|h| self.textures[h.0].backdrop));
        match visual_backdrop {
            Some(bh) => {
                let (tw, th) = self.textures[bh.0].dimensions();
                let aspect = tw as f32 / th.max(1) as f32;
                (bh, false, 3.0, aspect)
            }
            None => (
                f.sky.panorama.unwrap_or(TextureHandle(0)),
                is_hdr,
                ibl_pano_mode,
                16.0 / 9.0,
            ),
        }
    }

    /// All packet, UI and diagnostic input checks, before any GPU write or history change.
    fn validate_frame(&self, f: &FramePacket, ui: UiSource) -> Result<Option<[f32; 3]>, String> {
        self.validate_packet(f)?;
        self.validate_ui(f, ui)?;
        f.diagnostic_exterior.map(clamp_exterior).transpose()
    }

    /// Build the painter-order plan and upload its records (skipped when there are none).
    fn prepare_ui(
        &self,
        d: &g::Device,
        q: &g::Queue,
        f: &FramePacket,
        ui: UiSource,
        surface_size: [u32; 2],
    ) -> Result<(std::sync::MutexGuard<'_, UiPlan>, Option<g::BindGroup>), String> {
        let limits = d.limits();
        let storage_limit =
            u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
        let mut plan = self.ui_plan.lock().unwrap();
        plan.build(f, ui, surface_size, storage_limit)?;
        let group = self.ui_gpu.lock().unwrap().prepare(d, q, &plan)?;
        Ok((plan, group))
    }

    /// Encode a transmission diagnostic frame and return the native linear float image.
    #[allow(clippy::too_many_arguments)]
    pub fn encode_linear(
        &self,
        d: &g::Device,
        q: &g::Queue,
        e: &mut g::CommandEncoder,
        f: &FramePacket,
        c: CameraDesc,
        scene_size: [u32; 2],
        surface_size: [u32; 2],
        ui_source: UiSource,
    ) -> Result<(Counts, g::Texture), String> {
        let rgb = self
            .validate_frame(f, ui_source)?
            .ok_or("linear float readback requires a diagnostic exterior")?;
        let (plan, group) = self.prepare_ui(d, q, f, ui_source, surface_size)?;
        let ui = UiDraw {
            plan: &plan,
            src: ui_source,
            group: group.as_ref(),
        };
        self.encode_diagnostic(d, q, e, f, c, [scene_size, surface_size], rgb, &ui, None)
    }

    /// Diagnostic frame: a uniform linear exterior replaces everything after exterior optics.
    /// The real near geometry, canopy transport, displays and native UI are replayed once on
    /// float targets; no exposure, adaptation or history state is read or written.
    #[allow(clippy::too_many_arguments)]
    fn encode_diagnostic(
        &self,
        d: &g::Device,
        q: &g::Queue,
        e: &mut g::CommandEncoder,
        f: &FramePacket,
        c: CameraDesc,
        [scene_size, surface_size]: [[u32; 2]; 2],
        rgb: [f32; 3],
        ui: &UiDraw,
        present: Option<(&g::TextureView, g::TextureFormat)>,
    ) -> Result<(Counts, g::Texture), String> {
        let mut counts = Counts::default();
        let mut slots = QuadSlots::new();
        let mut cache = self.diag_targets.lock().unwrap();
        if cache
            .as_ref()
            .is_none_or(|t| t.scene != scene_size || t.surface != surface_size)
        {
            *cache = Some(DiagTargets::new(d, scene_size, surface_size));
        }
        let t = cache.as_ref().unwrap();
        let float_pipes = self.output_pipes(d, HDR);
        let dummy = &self.textures[0].view;
        let std_optics = matches!(f.optics.mode, OpticsMode::Standard);
        let field = g::Color {
            r: f64::from(rgb[0]),
            g: f64::from(rgb[1]),
            b: f64::from(rgb[2]),
            a: 1.,
        };
        let cascades = compute_shadow_cascades(c, f.lighting);
        let (sky_texture, sky_equirect, sky_pano_mode, plate_aspect) = self.sky_source(f);
        let half = scene_size.map(|n| n.div_ceil(2));
        let bloom_levels = 4.min(half[0].max(half[1]).ilog2() + 1);
        let frame_uniform = |camera: CameraDesc, mode: f32| {
            Uniform::new(
                f,
                camera,
                scene_size,
                cascades,
                mode,
                sky_pano_mode,
                plate_aspect,
                false,
                1. / 60.,
                bloom_levels,
                false,
            )
        };
        let screen_uniform = upload(
            d,
            "diagnostic frame",
            &[frame_uniform(c, 0.)],
            g::BufferUsages::UNIFORM,
        );
        let screen_frame = bind(
            d,
            &self.layouts.frame_mesh,
            &[screen_uniform.as_entire_binding()],
        );

        let near = if let Some(cabin) = &f.cockpit {
            let mut cabin_frame = frame_uniform(cabin.camera, 2.);
            let sun = c
                .view
                .transform_vector3(f.lighting.direction)
                .normalize_or(Vec3::Y);
            cabin_frame.sun_dir = sun.extend(0.).into();
            cabin_frame.ground_field = [0.; 4];
            let camera = self
                .frame_binding(
                    d,
                    q,
                    2,
                    sky_texture,
                    sky_equirect,
                    bytemuck::bytes_of(&cabin_frame),
                )
                .mesh_group;
            let local = self.scene(d, q, 2, cabin.poses, cabin.lights, &[], &[])?;
            Some((cabin, camera, local))
        } else {
            None
        };
        let near_world = |refl: &g::TextureView| {
            self.world(
                d,
                WorldViews {
                    ground: &self.default_ground,
                    shadow: &self.dummy_depth,
                    spot_shadow: &self.dummy_spot_depth,
                    refl,
                    depth: dummy,
                    ao_contact: &self.white_ao,
                },
            )
        };
        {
            let mut p = begin(
                e,
                "diagnostic near geometry",
                &color(&t.comp_view, g::LoadOp::Clear(field)),
                Some((&t.depth, g::LoadOp::Clear(1.))),
            );
            if let Some((cabin, camera, local)) = &near {
                let world = near_world(dummy);
                p.set_pipeline(&self.p.cabin_hdr);
                self.bind_world(
                    &mut p,
                    Groups {
                        camera,
                        scene: local,
                        world: &world,
                    },
                );
                self.ranges(&mut p, cabin.mesh_ranges, &mut counts);
                if std_optics && !ui.plan.glow.is_empty() {
                    self.draw_sdf(
                        d,
                        &mut p,
                        HDR,
                        UiSdfPass::Glow,
                        ui,
                        &ui.plan.glow,
                        &mut counts,
                    );
                }
            }
        }
        if let Some((cabin, camera, local)) = &near {
            if cabin.canopy.is_some() {
                if std_optics {
                    e.copy_texture_to_texture(
                        t.comp.as_image_copy(),
                        t.frozen.as_image_copy(),
                        t.comp.size(),
                    );
                } else {
                    begin(
                        e,
                        "diagnostic exterior",
                        &color(&t.frozen_view, g::LoadOp::Clear(field)),
                        None,
                    );
                }
            }
            let world = near_world(&t.frozen_view);
            let mut p = begin(
                e,
                "diagnostic canopy and displays",
                &color(&t.comp_view, g::LoadOp::Load),
                Some((&t.depth, g::LoadOp::Load)),
            );
            self.bind_world(
                &mut p,
                Groups {
                    camera,
                    scene: local,
                    world: &world,
                },
            );
            if let Some((m, idx)) = cabin.canopy {
                p.set_pipeline(&self.diagnostic_canopy(d));
                counts.draw(&mut p, &self.meshes[m.0], idx, 1);
            }
            self.draw_displays(
                d,
                q,
                &mut p,
                f,
                cabin,
                &float_pipes,
                ui,
                &mut slots,
                &mut counts,
            );
        }
        let native = match &t.native {
            Some((tex, view)) => {
                let group = bind(
                    d,
                    &self.layouts.post,
                    &[
                        view_of(&t.comp_view),
                        view_of(dummy),
                        view_of(dummy),
                        g::BindingResource::Sampler(&self.clamp),
                        view_of(dummy),
                        view_of(dummy),
                    ],
                );
                let mut p = begin(e, "diagnostic upscale", &color(view, CLEAR), None);
                p.set_pipeline(&float_pipes.upscale);
                p.set_bind_group(0, &screen_frame, &[]);
                p.set_bind_group(1, &self.empty, &[]);
                p.set_bind_group(2, &self.empty, &[]);
                p.set_bind_group(3, &group, &[]);
                counts.simple(&mut p, 3);
                (tex, view)
            }
            None => (&t.comp, &t.comp_view),
        };
        self.draw_screen_ui(
            d,
            q,
            e,
            f,
            native.1,
            &float_pipes,
            surface_size,
            ui,
            &mut slots,
            &mut counts,
        );
        if let Some((out, format)) = present {
            let group = bind(
                d,
                &self.layouts.post,
                &[
                    view_of(native.1),
                    view_of(dummy),
                    view_of(dummy),
                    g::BindingResource::Sampler(&self.clamp),
                    view_of(dummy),
                    view_of(dummy),
                ],
            );
            let mut p = begin(e, "diagnostic present", &color(out, CLEAR), None);
            p.set_pipeline(&self.output_pipes(d, format).copy);
            p.set_bind_group(0, &screen_frame, &[]);
            p.set_bind_group(1, &self.empty, &[]);
            p.set_bind_group(2, &self.empty, &[]);
            p.set_bind_group(3, &group, &[]);
            counts.simple(&mut p, 3);
        }
        Ok((counts, native.0.clone()))
    }

    #[allow(clippy::too_many_arguments)]
    fn quad_group(
        &self,
        d: &g::Device,
        q: &g::Queue,
        slot: usize,
        transform: Mat4,
        tint: [f32; 4],
        id: TextureHandle,
        time: f32,
    ) -> g::BindGroup {
        let tex = &self.textures[id.0];
        let (tw, th) = tex.dimensions();
        let mut data = [0.0f32; 28];
        data[..16].copy_from_slice(&transform.to_cols_array());
        data[16..20].copy_from_slice(&tint);
        data[20..24].copy_from_slice(&tex.ui_style.to_uniform_vec4());
        data[24..28].copy_from_slice(&[tw as f32, th as f32, time, 0.0]);
        self.frame_binding(d, q, slot, id, false, bytemuck::cast_slice(&data))
            .sky_group
    }
}
/// Validate and clamp a diagnostic exterior override before any GPU work.
fn clamp_exterior(rgb: [f32; 3]) -> Result<[f32; 3], String> {
    if rgb.iter().any(|v| !v.is_finite()) {
        return Err("non-finite diagnostic exterior".into());
    }
    Ok(rgb.map(|v| v.clamp(0., 65504.)))
}

const IDENTITY: PoseInstance80B = PoseInstance80B {
    row0: [1., 0., 0., 0.],
    row1: [0., 1., 0., 0.],
    row2: [0., 0., 1., 0.],
    meta0: [0.; 4],
    meta1: [0.; 4],
};

/// Closed-form 2D projective homography mapping `ui_compose.wgsl`'s unit quad `[-1, 1]^2`
/// (`uv=(0,0)->TL, (1,0)->TR, (1,1)->BR, (0,1)->BL`) onto arbitrary convex normalized screen
/// corners `[TL, TR, BR, BL]` with hardware perspective-correct UV interpolation.
fn quad_homography_matrix(corners: [[f32; 2]; 4]) -> Mat4 {
    let to_ndc = |p: [f32; 2]| (2.0 * p[0] - 1.0, 1.0 - 2.0 * p[1]);
    let (x3, y3) = to_ndc(corners[0]);
    let (x2, y2) = to_ndc(corners[1]);
    let (x1, y1) = to_ndc(corners[2]);
    let (x0, y0) = to_ndc(corners[3]);

    let dx1 = x1 - x2;
    let dx2 = x3 - x2;
    let dx3 = x0 - x1 + x2 - x3;
    let dy1 = y1 - y2;
    let dy2 = y3 - y2;
    let dy3 = y0 - y1 + y2 - y3;
    let det = dx1 * dy2 - dx2 * dy1;
    let (g, h) = if det.abs() > 1e-8 {
        ((dx3 * dy2 - dx2 * dy3) / det, (dx1 * dy3 - dx3 * dy1) / det)
    } else {
        (0.0, 0.0)
    };
    let a = x1 - x0 + g * x1;
    let b = x3 - x0 + h * x3;
    let c = x0;
    let d = y1 - y0 + g * y1;
    let e = y3 - y0 + h * y3;
    let f = y0;

    let m_uv = Mat4::from_cols(
        Vec4::new(a, d, 0.0, g),
        Vec4::new(b, e, 0.0, h),
        Vec4::Z,
        Vec4::new(c, f, 0.0, 1.0),
    );
    let m_ndc_to_uv = Mat4::from_cols(
        Vec4::new(0.5, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 0.5, 0.0, 0.0),
        Vec4::Z,
        Vec4::new(0.5, 0.5, 0.0, 1.0),
    );
    m_uv * m_ndc_to_uv
}
