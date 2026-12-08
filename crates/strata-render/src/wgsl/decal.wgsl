// Projected World-Space 4x2 Atlas Decals (read-only GreaterEqual depth, front-face culled unit boxes).
struct DecalGpu {
    // xyz: center world position, w: yaw (radians)
    pos_yaw: vec4f,
    // xyz: half extents, w: atlas slot (0..7)
    extents_slot: vec4f,
    // x: opacity, y: emissive_gain, zw: reserved
    params: vec4f,
}

struct DecalMeta {
    // xy: atlas cols/rows (default 4x2), zw: reserved
    grid: vec4f,
}

@group(1) @binding(0) var<storage, read> decals: array<DecalGpu>;
@group(1) @binding(1) var decal_albedo: texture_2d<f32>;
@group(1) @binding(2) var decal_normal: texture_2d<f32>;
@group(1) @binding(3) var decal_arm: texture_2d<f32>;
@group(1) @binding(4) var decal_emissive: texture_2d<f32>;
@group(1) @binding(5) var<uniform> decal_meta: DecalMeta;
@group(1) @binding(6) var decal_sampler: sampler;

struct DecalVary {
    @builtin(position) pos: vec4f,
    @location(0) @interpolate(flat) index: u32,
}

@vertex fn decal_vs(v: Vertex, @builtin(instance_index) i: u32) -> DecalVary {
    let d = decals[i];
    let c = cos(d.pos_yaw.w);
    let s = sin(d.pos_yaw.w);
    let scaled = v.pos * d.extents_slot.xyz;
    let rotated = vec3f(
        scaled.x * c - scaled.z * s,
        scaled.y,
        scaled.x * s + scaled.z * c,
    );
    let w = d.pos_yaw.xyz + rotated;
    return DecalVary(f.vp * vec4f(w, 1.0), i);
}

@fragment fn decal_fs(i: DecalVary) -> @location(0) vec4f {
    let d = decals[i.index];
    let screen_uv = i.pos.xy / max(f.viewport.xy, vec2f(1.0));
    let scene_z = textureSampleLevel(depths, clamp_sampler, screen_uv, 0.0).g;

    // Reconstruct world position from full-res frozen linear view depth.
    let r_ws = ray(screen_uv);
    let r_vs = (f.view * vec4f(r_ws, 0.0)).xyz;
    let world = f.eye.xyz + r_ws * (scene_z / max(-r_vs.z, 0.0001));

    // Compute screen-space geometric normal BEFORE any non-uniform discard!
    let dpdx_w = dpdx(world);
    let dpdy_w = dpdy(world);
    let v = normalize(f.eye.xyz - world);
    var surf_n = cross(dpdy_w, dpdx_w);
    let sn_len = length(surf_n);
    surf_n = select(vec3f(0.0, 1.0, 0.0), surf_n / sn_len, sn_len > 1e-6);
    if dot(surf_n, v) < 0.0 {
        surf_n = -surf_n;
    }

    if scene_z >= f.viewport.w * 0.99 || d.params.x <= 0.001 {
        discard;
    }

    // Transform world position into oriented decal box local space [-1, 1]^3.
    let rel = world - d.pos_yaw.xyz;
    let c = cos(d.pos_yaw.w);
    let s = sin(d.pos_yaw.w);
    let local_rot = vec3f(
        rel.x * c + rel.z * s,
        rel.y,
        -rel.x * s + rel.z * c,
    );
    let local = local_rot / max(d.extents_slot.xyz, vec3f(0.001));
    if any(abs(local) > vec3f(1.0)) {
        discard;
    }

    let y_fade = 1.0 - smoothstep(0.65, 1.0, abs(local.y));
    let box_uv = local.xz * 0.5 + 0.5;
    let cols = max(u32(decal_meta.grid.x + 0.5), 1u);
    let rows = max(u32(decal_meta.grid.y + 0.5), 1u);
    let slot = u32(d.extents_slot.w + 0.5) % max(cols * rows, 1u);
    let col = f32(slot % cols);
    let row = f32(slot / cols);
    let atlas_uv = (vec2f(col, row) + clamp(box_uv, vec2f(0.003), vec2f(0.997))) / vec2f(f32(cols), f32(rows));

    let alb_sample = textureSampleLevel(decal_albedo, decal_sampler, atlas_uv, 0.0);
    let n_ts = textureSampleLevel(decal_normal, decal_sampler, atlas_uv, 0.0).xyz * 2.0 - 1.0;
    let arm = textureSampleLevel(decal_arm, decal_sampler, atlas_uv, 0.0).rgb;
    let em_sample = textureSampleLevel(decal_emissive, decal_sampler, atlas_uv, 0.0).rgb;

    let alpha = clamp(alb_sample.a * d.params.x * y_fade, 0.0, 1.0);
    let em_power = max(em_sample.r, max(em_sample.g, em_sample.b)) * max(d.params.y, 0.0);
    if alpha < 0.004 && em_power < 0.004 {
        discard;
    }

    // Build decal tangent frame aligned to decal yaw and projected onto the underlying surface normal.
    let raw_t = vec3f(c, 0.0, s);
    let t_proj = raw_t - surf_n * dot(raw_t, surf_n);
    let t_dir = select(vec3f(1.0, 0.0, 0.0), normalize(t_proj), dot(t_proj, t_proj) > 1e-5);
    let b_dir = normalize(cross(surf_n, t_dir));
    let n = normalize(surf_n * max(n_ts.z, 0.05) + t_dir * n_ts.x + b_dir * n_ts.y);

    let base = alb_sample.rgb;
    let ao = clamp(arm.r, 0.08, 1.0);
    let rough = clamp(arm.g, 0.045, 1.0);
    let metal = clamp(arm.b, 0.0, 1.0);
    let nv = max(dot(n, v), 0.001);
    let l = f.sun_dir.xyz;

    let ss_ao_contact = sample_ao_contact(i.pos.xy);
    let sun_vis = visibility(world, n, max(dot(n, l), 0.0), scene_z, i.pos.xy) * ss_ao_contact.y;
    var color = direct(n, v, l, base, metal, rough) * f.sun.rgb * sun_vis;

    for (var j = 0u; j < arrayLength(&lights); j++) {
        let light = lights[j];
        let delta = light.pr.xyz - world;
        let len = length(delta);
        if len < light.pr.w && len > 0.0001 {
            let dir = delta / len;
            let spot = select(1.0, smoothstep(light.dc.w, min(1.0, light.dc.w + 0.08), dot(-dir, light.dc.xyz)), dot(light.dc.xyz, light.dc.xyz) > 0.0);
            color += direct(n, v, dir, base, metal, rough) * light.ci.rgb * light.ci.w * pow(1.0 - pow(len / light.pr.w, 4.0), 2.0) / (1.0 + len * len) * spot;
        }
    }

    let spec = textureSampleLevel(env, clamp_sampler, reflect(-v, n), rough * 5.0).rgb;
    let brdf = textureSampleLevel(lut, clamp_sampler, vec2f(nv, rough), 0.0).rg;
    let indirect_ao = vec3f(ao) * gtao_multibounce(ss_ao_contact.x, base);
    color += indirect_ao * (base * (1.0 - metal) * irradiance(n) / 3.14159 + spec * (mix(vec3f(0.04), base, metal) * brdf.x + brdf.y));

    // HDR emissive ember glow (boosted cleanly even if dark char albedo has low diffuse reflectance).
    let out_alpha = max(alpha, clamp(em_power * y_fade * 0.5, 0.0, 1.0));
    color += em_sample * max(d.params.y, 0.0) * y_fade / max(out_alpha, 0.15);
    color = apply_atmosphere_fog(world, color, scene_z);
    return vec4f(color, out_alpha);
}
