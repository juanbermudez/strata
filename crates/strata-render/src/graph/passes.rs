use super::*;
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
        ranges(f.poses, f.mesh_ranges)?;
        if f.lights.len() > 32 {
            return Err("more than 32 world lights".into());
        }
        if f.sky.panorama.is_some_and(|h| h.0 >= self.textures.len())
            || f.terrain.is_some_and(|t| t.mesh.0 >= self.meshes.len())
        {
            return Err("unknown environment resource".into());
        }
        if let Some(c) = &f.cockpit {
            ranges(c.poses, c.mesh_ranges)?;
            if c.lights.len() > 32
                || c.displays.len() > 4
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
    fn frame(&self, d: &g::Device, u: &Uniform, panorama: &g::TextureView) -> g::BindGroup {
        let buf = upload(
            d,
            "frame",
            std::slice::from_ref(u),
            g::BufferUsages::UNIFORM,
        );
        bind(
            d,
            &self.layouts.frame,
            &[
                buf.as_entire_binding(),
                view(panorama),
                g::BindingResource::Sampler(&self.clamp),
            ],
        )
    }
    fn frame_binding(
        &self,
        d: &g::Device,
        q: &g::Queue,
        slot: usize,
        texture: TextureHandle,
        bytes: &[u8],
    ) -> g::BindGroup {
        let texture = &self.textures[texture.0].view;
        let mut bindings = self.bindings.lock().unwrap();
        if bindings.len() <= slot {
            bindings.resize_with(slot + 1, || None);
        }
        let entry = &mut bindings[slot];
        if let Some(b) = entry {
            if &b.texture == texture && b.bytes.len() == bytes.len() {
                if b.bytes != bytes {
                    q.write_buffer(&b.uniform, 0, bytes);
                    b.bytes.copy_from_slice(bytes);
                }
                return b.group.clone();
            }
        }
        let uniform = upload(
            d,
            "frame binding",
            bytes,
            g::BufferUsages::UNIFORM | g::BufferUsages::COPY_DST,
        );
        let group = bind(
            d,
            &self.layouts.frame,
            &[
                uniform.as_entire_binding(),
                view(texture),
                g::BindingResource::Sampler(&self.clamp),
            ],
        );
        *entry = Some(FrameBinding {
            texture: texture.clone(),
            uniform,
            group: group.clone(),
            bytes: bytes.to_vec(),
        });
        group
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
        fx: &[EffectRaw],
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
            bytemuck::cast_slice(if fx.is_empty() { &empty_fx } else { fx }),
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
    fn world(
        &self,
        d: &g::Device,
        shadow: &g::TextureView,
        refl: &g::TextureView,
        depth: &g::TextureView,
    ) -> g::BindGroup {
        bind(
            d,
            &self.layouts.world,
            &[
                view(shadow),
                g::BindingResource::Sampler(&self.cmp),
                view(refl),
                g::BindingResource::Sampler(&self.clamp),
                view(depth),
                view(&self.lattice),
            ],
        )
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
        counts: &mut Counts,
    ) {
        let mut key = [0; 13];
        key[0] = f.sky.panorama.map_or(0, |h| h.0 as u32 + 1);
        for (out, v) in key[1..]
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
            f.sky.panorama.map(|h| &self.textures[h.0].levels[0]),
        );
        q.write_buffer(&env.sh, 0, bytemuck::cast_slice(&coeff));
        if env.key.is_none() {
            let b = self.frame(d, &u, panorama);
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
                let b = self.frame(d, &u, panorama);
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
    pub fn encode(
        &self,
        d: &g::Device,
        q: &g::Queue,
        e: &mut g::CommandEncoder,
        f: &FramePacket,
        c: CameraDesc,
        size: [u32; 2],
        out: &g::TextureView,
    ) -> Result<Counts, String> {
        self.validate_packet(f)?;
        if let Some(t) = f.terrain {
            if let Some(patch) = &t.dirty {
                self.meshes[t.mesh.0].patch(q, patch)?;
            }
        }
        let mut cache = self.targets.lock().unwrap();
        if cache.as_ref().is_none_or(|t| t.size != size) {
            *cache = Some(Targets::new(d, size, self.samples));
        }
        let targets = cache.as_ref().unwrap();
        let mut env = self.environment.lock().unwrap();
        let mut counts = Counts::default();
        let dummy = &self.textures[0].view;
        let pano = f.sky.panorama.map_or(dummy, |h| &self.textures[h.0].view);
        let shadow = shadow_matrix(c, f.lighting);
        let uniform = Uniform::new(f, c, size, shadow, 0.);
        let sky_texture = f.sky.panorama.unwrap_or(TextureHandle(0));
        let main = self.frame_binding(d, q, 0, sky_texture, bytemuck::bytes_of(&uniform));
        let reflected = Uniform::new(f, c, size.map(|n| n.div_ceil(2)), shadow, 1.);
        let reflection = self.frame_binding(d, q, 1, sky_texture, bytemuck::bytes_of(&reflected));
        let mut fx = self.effects.lock().unwrap();
        effect_data(&mut fx, f, c);
        let scene = self.scene(d, q, 0, f.poses, f.lights, f.scars, &fx)?;
        let ground = self.scene(d, q, 1, &[], f.lights, &[], &[])?;
        self.environment(d, q, e, &mut env, f, uniform, pano, &mut counts);
        let shadow_bind = self.world(d, &self.dummy_depth, dummy, dummy);
        {
            let mut p = begin(
                e,
                "directional shadow",
                &[],
                Some((&targets.shadow, g::LoadOp::Clear(1.))),
            );
            p.set_pipeline(&self.p.shadow);
            self.bind_world(
                &mut p,
                Groups {
                    camera: &main,
                    scene: &scene,
                    world: &shadow_bind,
                },
            );
            self.ranges(&mut p, f.mesh_ranges, &mut counts);
            if let Some(t) = f.terrain {
                p.set_bind_group(2, &ground, &[]);
                counts.draw(&mut p, &self.meshes[t.mesh.0], 0, 1);
            }
        }
        // Thin rain uses the hardware depth test. On tile GPUs it can stay
        // in the opaque pass without storing multisample attachments to RAM.
        let needs_soft_depth = fx.iter().any(|e| !matches!(e[3][0] as u32, 8 | 12));
        for mirrored in [true, false] {
            let (layer, pipes, camera, refl) = if mirrored {
                (&targets.mirror, &self.p.mirror, &reflection, dummy)
            } else {
                (&targets.main, &self.p.main, &main, &targets.mirror.hdr)
            };
            let world = self.world(d, &targets.shadow, refl, dummy);
            {
                let mut p = begin(
                    e,
                    "opaque HDR",
                    &layer.colors(CLEAR, !needs_soft_depth),
                    Some((&layer.depth, g::LoadOp::Clear(1.))),
                );
                p.set_pipeline(&pipes.sky);
                self.bind_world(
                    &mut p,
                    Groups {
                        camera,
                        scene: &scene,
                        world: &world,
                    },
                );
                counts.simple(&mut p, 3);
                p.set_pipeline(&pipes.mesh);
                self.ranges(&mut p, f.mesh_ranges, &mut counts);
                if !mirrored {
                    if let Some(t) = f.terrain {
                        let mesh = &self.meshes[t.mesh.0];
                        p.set_pipeline(&pipes.terrain);
                        p.set_bind_group(1, &self.materials[mesh.material.0].binding, &[]);
                        p.set_bind_group(2, &ground, &[]);
                        counts.draw(&mut p, mesh, 0, 1);
                    }
                }
                if !needs_soft_depth && !fx.is_empty() {
                    p.set_pipeline(&pipes.fx);
                    p.set_bind_group(2, &scene, &[]);
                    counts.draw(&mut p, &self.quad, 0, fx.len() as u32);
                }
            }
            if !needs_soft_depth {
                continue;
            }
            if let (Some(msaa), Some(nearest)) = (&layer.msaa, &self.p.nearest) {
                let group = bind(d, &nearest.get_bind_group_layout(0), &[view(&msaa[1])]);
                let mut p = begin(
                    e,
                    "nearest linear depth",
                    &color(&layer.frozen, CLEAR),
                    None,
                );
                p.set_pipeline(nearest);
                p.set_bind_group(0, &group, &[]);
                counts.simple(&mut p, 3);
            } else {
                layer.freeze(e);
            }
            let world = self.world(d, &targets.shadow, refl, &layer.frozen);
            let mut p = begin(
                e,
                "transmissive and emissive volumes",
                &layer.colors(g::LoadOp::Load, true),
                Some((&layer.depth, g::LoadOp::Load)),
            );
            self.bind_world(
                &mut p,
                Groups {
                    camera,
                    scene: &scene,
                    world: &world,
                },
            );
            let mut first = 0usize;
            while first < fx.len() {
                let idx = first as u32;
                let kind = fx[first][3][0] as u32;
                first += 1;
                match kind {
                    0 => {
                        for pipe in [&pipes.back, &pipes.front] {
                            p.set_pipeline(pipe);
                            counts.draw(&mut p, &self.sphere, idx, 1);
                        }
                    }
                    1 => {
                        p.set_pipeline(&pipes.cone);
                        counts.draw(&mut p, &self.cone, idx, 1);
                    }
                    _ => {
                        p.set_pipeline(&pipes.fx);
                        while first < fx.len() && fx[first][3][0] >= 2. {
                            first += 1;
                        }
                        counts.draw(&mut p, &self.quad, idx, first as u32 - idx);
                    }
                }
            }
        }
        let cabin_groups = if let Some(cabin) = &f.cockpit {
            let mut cabin_frame = Uniform::new(f, cabin.camera, size, shadow, 2.);
            let sun = c
                .view
                .transform_vector3(f.lighting.direction)
                .normalize_or(Vec3::Y);
            cabin_frame.sun_dir = sun.extend(0.).into();
            let camera = self.frame_binding(d, q, 2, sky_texture, bytemuck::bytes_of(&cabin_frame));
            let local = self.scene(d, q, 2, cabin.poses, cabin.lights, &[], &[])?;
            if matches!(f.optics.mode, OpticsMode::Standard) {
                let world = self.world(d, &self.dummy_depth, dummy, dummy);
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
            }
            Some((camera, local))
        } else {
            None
        };
        let post_bind = |source: &g::TextureView,
                         aux: &g::TextureView,
                         bloom: &g::TextureView,
                         glare: &g::TextureView| {
            bind(
                d,
                &self.layouts.post,
                &[
                    view(source),
                    view(aux),
                    view(bloom),
                    g::BindingResource::Sampler(&self.clamp),
                    view(glare),
                ],
            )
        };
        let draw_screen = |e: &mut g::CommandEncoder,
                           pipe: &g::RenderPipeline,
                           dest: &g::TextureView,
                           group: g::BindGroup,
                           counts: &mut Counts| {
            let mut p = begin(e, "exterior processing", &color(dest, CLEAR), None);
            p.set_pipeline(pipe);
            p.set_bind_group(0, &main, &[]);
            p.set_bind_group(1, &self.empty, &[]);
            p.set_bind_group(2, &self.empty, &[]);
            p.set_bind_group(3, &group, &[]);
            counts.simple(&mut p, 3);
        };
        let mut prev = targets.main.hdr.clone();
        for mip in 0..targets.bloom.mip_level_count() {
            let dest = subview(&targets.bloom, mip, 0);
            draw_screen(
                e,
                if mip == 0 {
                    &self.p.extract
                } else {
                    &self.p.down
                },
                &dest,
                post_bind(&prev, &targets.main.aux, dummy, dummy),
                &mut counts,
            );
            prev = dest;
        }
        let pyramid = targets.bloom.create_view(&Default::default());
        // All glare taps read the half-resolution bloom pyramid. Filter at its
        // native size before the full-resolution lens and optics pass.
        draw_screen(
            e,
            &self.p.glare,
            &targets.glare,
            post_bind(dummy, dummy, &pyramid, dummy),
            &mut counts,
        );
        draw_screen(
            e,
            &self.p.post,
            if f.cockpit.is_some() {
                &targets.exterior
            } else {
                out
            },
            post_bind(
                &targets.main.hdr,
                &targets.main.aux,
                &pyramid,
                &targets.glare,
            ),
            &mut counts,
        );
        if let (Some(cabin), Some((camera, local))) = (&f.cockpit, cabin_groups) {
            let hdr = matches!(f.optics.mode, OpticsMode::Standard);
            draw_screen(
                e,
                &self.p.copy,
                out,
                post_bind(&targets.exterior, dummy, dummy, dummy),
                &mut counts,
            );
            let bindings = self.world(d, &self.dummy_depth, &targets.exterior, dummy);
            let mut p = begin(
                e,
                "near field",
                &color(out, g::LoadOp::Load),
                Some((
                    &targets.near,
                    if hdr {
                        g::LoadOp::Load
                    } else {
                        g::LoadOp::Clear(1.)
                    },
                )),
            );
            p.set_pipeline(&self.p.cabin);
            self.bind_world(
                &mut p,
                Groups {
                    camera: &camera,
                    scene: &local,
                    world: &bindings,
                },
            );
            if !hdr {
                self.ranges(&mut p, cabin.mesh_ranges, &mut counts);
            }
            if let Some((m, idx)) = cabin.canopy {
                p.set_pipeline(&self.p.canopy);
                counts.draw(&mut p, &self.meshes[m.0], idx, 1);
            }
            p.set_pipeline(&self.p.display);
            for (i, display) in cabin.displays.iter().enumerate() {
                let group = self.quad_group(
                    d,
                    q,
                    3 + i,
                    cabin.camera.proj * cabin.camera.view * display.transform,
                    [1.; 4],
                    display.texture,
                    f.sky.time,
                );
                p.set_bind_group(0, &group, &[]);
                counts.simple(&mut p, 6);
            }
        }
        if !f.ui_overlays.is_empty() {
            let mut p = begin(e, "UI", &color(out, g::LoadOp::Load), None);
            p.set_pipeline(&self.p.ui);
            for (i, ui) in f.ui_overlays.iter().enumerate() {
                let [x, y, w, h] = ui.rect;
                let m = Mat4::from_translation(Vec3::new(2. * x + w - 1., 1. - 2. * y - h, 0.))
                    * Mat4::from_scale(Vec3::new(w, h, 1.));
                let group = self.quad_group(d, q, 7 + i, m, ui.tint, ui.texture, f.sky.time);
                p.set_bind_group(0, &group, &[]);
                counts.simple(&mut p, 6);
            }
        }
        Ok(counts)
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
        let (tw, th) = tex
            .levels
            .first()
            .map_or((1, 1), image::RgbaImage::dimensions);
        let mut data = [0.0f32; 28];
        data[..16].copy_from_slice(&transform.to_cols_array());
        data[16..20].copy_from_slice(&tint);
        data[20..24].copy_from_slice(&tex.ui_style.to_uniform_vec4());
        data[24..28].copy_from_slice(&[tw as f32, th as f32, time, 0.0]);
        self.frame_binding(d, q, slot, id, bytemuck::cast_slice(&data))
    }
}
const IDENTITY: PoseInstance80B = PoseInstance80B {
    row0: [1., 0., 0., 0.],
    row1: [0., 1., 0., 0.],
    row2: [0., 0., 1., 0.],
    meta0: [0.; 4],
    meta1: [0.; 4],
};
