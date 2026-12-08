// Stage 4: 6-Point Directional Lightmap (RLT + BBF) + Blackbody Emission (Fire)
// Flipbooks & Screen-Space Heat-Haze Shockwave Refraction Ring.

struct PyroParams {
    // x: grid_cols, y: grid_rows, zw: reserved
    grid: vec4f,
}

@group(1) @binding(0) var<uniform> pyro: PyroParams;
@group(1) @binding(1) var explo_rlt: texture_2d<f32>;
@group(1) @binding(2) var explo_bbf: texture_2d<f32>;
@group(1) @binding(3) var explo_fire: texture_2d<f32>;
@group(1) @binding(4) var smoke_rlt: texture_2d<f32>;
@group(1) @binding(5) var smoke_bbf: texture_2d<f32>;
@group(1) @binding(6) var pyro_sampler: sampler;

// Physically motivated Planckian blackbody ramp in linear HDR (1100K crimson -> 2400K orange -> 5500K white-hot).
fn kelvin_to_rgb(temp_k: f32) -> vec3f {
    let t = clamp((temp_k - 1050.0) / 4550.0, 0.0, 1.0);
    let c0 = vec3f(0.95, 0.045, 0.004); // ~1100K deep crimson ember
    let c1 = vec3f(1.00, 0.24, 0.018);  // ~2100K rich flame orange
    let c2 = vec3f(1.00, 0.68, 0.28);   // ~3600K incandescent gold
    let c3 = vec3f(0.98, 0.96, 0.94);   // ~5500K white-hot detonation core
    var chroma = mix(c0, c1, smoothstep(0.0, 0.30, t));
    chroma = mix(chroma, c2, smoothstep(0.30, 0.68, t));
    chroma = mix(chroma, c3, smoothstep(0.68, 1.0, t));
    let radiance = pow(t, 2.2) * 14.5;
    return chroma * radiance;
}

// Energy-preserving 6-point directional lightmap lookup in billboard tangent space:
// RLT = (+X Right, -X Left, +Y Top), BBF = (-Y Bottom, -Z Back transmission, +Z Front).
fn eval_six_way(l_ts: vec3f, rlt: vec3f, bbf: vec3f) -> f32 {
    let h_map = select(rlt.g, rlt.r, l_ts.x >= 0.0);
    let v_map = select(bbf.r, rlt.b, l_ts.y >= 0.0);
    let z_map = select(bbf.g, bbf.b, l_ts.z >= 0.0);
    let w = l_ts * l_ts;
    return w.x * h_map + w.y * v_map + w.z * z_map;
}

fn flipbook_uv(frame_idx: u32, local_uv: vec2f, cols: u32, rows: u32, inset: vec2f) -> vec2f {
    let c = f32(frame_idx % cols);
    let r = f32(frame_idx / cols);
    let clamped = clamp(local_uv, inset, 1.0 - inset);
    return (vec2f(c, r) + clamped) / vec2f(f32(cols), f32(rows));
}

fn thruster_plume(i: FxVary, e: Effect, pixel_width: vec2f) -> FxSample {
    let u = clamp(i.uv.y, 0.0, 1.0);
    let r = abs(i.local.x);
    let end_on = i.local.z;

    // Under-expanded rocket-booster barrel swell at the nozzle exit, pinching into supersonic shock cells.
    let flicker = 0.06 * sin(f.eye.w * 38.0 + e.param.y * 16.0);
    let cell_u = u * 4.2 - flicker;
    let pinch = 0.055 * cos(cell_u * 6.2831853) * (1.0 - smoothstep(0.65, 0.96, u));
    let barrel = 0.12 * sin(3.14159 * smoothstep(0.0, 0.26, u));
    let width = clamp(mix(0.54, 0.16, pow(u, 0.88)) + barrel + pinch, 0.10, 0.72);
    let core_w = width * 0.62;
    let fade = 1.0 - smoothstep(0.66, 1.0, u);

    let edge_noise = lattice_fbm(vec3f(u * 26.0 - f.eye.w * 24.0, r * 9.0, e.origin.x + e.origin.z));
    let shear_w = width * (1.34 + 0.24 * edge_noise);
    let shear = (1.0 - smoothstep(width * 0.50, shear_w, r)) * (0.70 + 0.30 * edge_noise);
    let core_body = 1.0 - smoothstep(core_w * 0.30, core_w, r);
    // Bright rocket nozzle throat ignition flare right at the bell exit.
    let throat = (1.0 - smoothstep(0.18, 0.56, r)) * (1.0 - smoothstep(0.01, 0.16, u));

    // 4 unmistakable standing Mach shock diamonds separated by translucent expansion fans.
    let axial = abs(fract(cell_u) - 0.5) * 1.90;
    let diamond = r / max(core_w * 0.92, 0.06) + axial;
    let aa = clamp((pixel_width.x / max(core_w, 0.06) + pixel_width.y * 6.2) * 0.50, 0.03, 0.26);
    let resolved = 1.0 - smoothstep(0.14, 0.34, pixel_width.y);
    let cell_env = smoothstep(0.03, 0.08, u) * (1.0 - smoothstep(0.72, 0.88, u));
    let shock = (1.0 - smoothstep(0.76 - aa, 0.76 + aa, diamond)) * cell_env * resolved;
    let apex = shock * mix(0.65, 1.35, 1.0 - smoothstep(0.05, 0.58, diamond));
    let cell_dip = mix(0.48, 1.0, shock + throat);

    let cap_r = length(vec2f(i.local.x, u * 2.0 - 1.0));
    let cap_core = 1.0 - smoothstep(0.16, 0.44, cap_r);
    let cap_shear = 1.0 - smoothstep(0.36, 0.70, cap_r);
    let core_intensity = mix(max(throat * 1.15, apex) * fade, cap_core * 1.1, end_on);
    let inner = mix(core_body * cell_dip * fade, cap_core, end_on);
    let outer = mix(shear * fade, cap_shear, end_on);

    let tint = max(e.color.rgb, vec3f(0.0));
    let warm = smoothstep(0.02, 0.70, tint.r - tint.b);
    // Authentic small rocket-ship booster spectrum: incandescent gold-white Mach diamonds
    // pulsing inside a rich sapphire-blue / warm amber supersonic exhaust cone.
    let nozzle_hot = mix(vec3f(1.0, 0.94, 0.84), vec3f(1.0, 0.88, 0.62), warm);
    let diamond_col = mix(vec3f(1.0, 0.76, 0.34), vec3f(1.0, 0.62, 0.18), warm) * 7.2;
    let hot = mix(diamond_col, nozzle_hot * 8.2, clamp(throat + 0.22 * (1.0 - u), 0.0, 1.0));
    let blue_sheath = vec3f(0.18, 0.44, 1.55);
    let amber_tail = vec3f(1.45, 0.48, 0.10);
    let sheath_col = mix(blue_sheath, amber_tail, smoothstep(0.28, 0.92, u) * (0.62 + 0.38 * warm));
    let veil = mix(tint * 0.55, sheath_col, 0.68) * outer;
    let radiance = veil + mix(tint, sheath_col * 1.25, 0.45) * (inner * 1.45) + hot * core_intensity;
    let alpha = clamp((outer * 0.46 + inner * 0.42 + core_intensity * 0.32) * e.color.a, 0.0, 1.0);
    return FxSample(vec4f(radiance, alpha), clamp(max(core_intensity, inner * 0.85) * 1.25, 0.0, 1.0));
}

fn cloud(i: FxVary, e: Effect) -> vec4f {
    let kind = i32(e.param.x);
    var p = i.local.xy;
    let r = length(p);

    // Kind 16 (ShockDisc / HeatHaze): Screen-space radial heat-haze shockwave refraction + subtle dusty rim.
    if kind == 16 {
        let age = clamp(e.param.y, 0.0, 1.0);
        let turb = lattice_fbm(i.w * 1.45 + vec3f(0.0, f.eye.w * 2.2, 0.0));
        let r_warped = r + (turb - 0.5) * 0.13;
        let ring_pos = 0.78;
        let band = exp(-pow((r_warped - ring_pos) * 8.5, 2.0));
        let inner = (1.0 - smoothstep(0.0, ring_pos, r_warped)) * 0.24;
        let fade = (1.0 - age * 0.55);
        let wave_alpha = clamp((band * (0.62 + 0.38 * turb) + inner * 0.28) * e.color.a * fade, 0.0, 0.90);
        if wave_alpha < 0.004 {
            return vec4f(0.0);
        }
        let dust_wisp = band * smoothstep(0.28, 0.82, turb) * fade;
        let dust_rim = dust_wisp * (0.20 * f.horizon.rgb + 0.10 * f.sun.rgb + 0.035 * e.color.rgb);
        if f.misc.x != 1.0 && f.stage3b.w > 0.5 {
            let screen_uv = i.pos.xy / max(f.viewport.xy, vec2f(1.0));
            let radial = normalize(p + vec2f(1e-5, 0.0));
            let refract_amp = (band * 0.026 + inner * 0.006) * e.color.a * fade * (0.7 + 0.6 * turb);
            let uv_r = clamp(screen_uv + radial * refract_amp * 1.08, vec2f(0.002), vec2f(0.998));
            let uv_g = clamp(screen_uv + radial * refract_amp, vec2f(0.002), vec2f(0.998));
            let uv_b = clamp(screen_uv + radial * refract_amp * 0.92, vec2f(0.002), vec2f(0.998));
            let refracted = vec3f(
                textureSampleLevel(planar, clamp_sampler, uv_r, 0.0).r,
                textureSampleLevel(planar, clamp_sampler, uv_g, 0.0).g,
                textureSampleLevel(planar, clamp_sampler, uv_b, 0.0).b,
            );
            return vec4f(refracted + dust_rim, wave_alpha);
        }
        return vec4f(dust_rim * 1.4, wave_alpha * 0.38);
    }

    if kind == 15 {
        let a = atan2(p.y, p.x + 0.00001);
        let spokes = pow(abs(cos(a * 3.0 + e.param.y)), 14.0);
        let burst = exp(-r * (9.0 - 5.5 * spokes));
        return vec4f(e.color.rgb * (2.0 + burst * 8.0), burst * e.color.a * (1.0 - smoothstep(0.70, 1.0, r)));
    }
    // 6-Point Directional Lightmap Flipbook Pyro (Blast=2, Flame=3, Smoke=4, ColdMist=5).
    if r >= 0.995 || e.color.a <= 0.004 {
        return vec4f(0.0);
    }
    let is_smoke = kind == 4 || kind == 5;
    let age = clamp(e.param.y, 0.0, 0.999);

    // Deterministic per-particle billboard rotation (synced with tangent basis so 6-way lighting stays world-locked).
    let rot_angle = e.param.z + e.param.w * age;
    let cr = cos(rot_angle);
    let sr = sin(rot_angle);
    var p_rot = vec2f(p.x * cr - p.y * sr, p.x * sr + p.y * cr);
    if kind == 3 {
        p_rot.x *= 1.0 + max(p_rot.y, 0.0) * 0.35;
    }
    let local_uv = vec2f(p_rot.x * 0.5 + 0.5, 0.5 - p_rot.y * 0.5);
    if any(local_uv < vec2f(0.0)) || any(local_uv > vec2f(1.0)) {
        return vec4f(0.0);
    }

    let cols = max(u32(pyro.grid.x + 0.5), 1u);
    let rows = max(u32(pyro.grid.y + 0.5), 1u);
    let total_frames = max(cols * rows, 1u);
    // For Blast & Flame, skip the smooth featureless ignition sphere (frames 0..4 of explo03)
    // and linger through the turbulent fiery fireball core (frames 5..15) before billowing into charcoal smoke.
    let last_f = f32(total_frames - 1u);
    var frame_f = age * last_f;
    if is_smoke && total_frames >= 16u {
        // Give every smoke puff a birth-stable starting frame and advance calmly across a 12-frame
        // slice of the looping sheet so plumes billow heavily instead of racing through 64 frames.
        let start_f = fract(abs(e.param.z) * 7.31 + 0.13) * f32(total_frames);
        frame_f = start_f + age * 12.0;
    } else if !is_smoke && total_frames >= 32u {
        let start_f = 5.0;
        if kind == 3 {
            // Flame tongues stay inside the active incandescent turbulent frames (5..14).
            frame_f = start_f + age * 9.0;
        } else {
            // Nonlinear fire-preserving progression: frames 5..14 during active fireball (age 0..0.42),
            // transitioning smoothly into full billowing black soot (frames 15..58) as the blast expands.
            frame_f = start_f + pow(age, 1.55) * (last_f - start_f - 4.0);
        }
    }
    let idx0 = select(min(u32(floor(frame_f)), total_frames - 1u), u32(floor(frame_f)) % total_frames, is_smoke);
    let idx1 = select(min(idx0 + 1u, total_frames - 1u), (idx0 + 1u) % total_frames, is_smoke);
    let blend = fract(frame_f);

    let dimensions = select(min(min(textureDimensions(explo_rlt), textureDimensions(explo_bbf)), textureDimensions(explo_fire)),
                            min(textureDimensions(smoke_rlt), textureDimensions(smoke_bbf)), is_smoke);
    let inset = clamp(0.5 * vec2f(f32(cols), f32(rows)) / vec2f(dimensions), vec2f(0.015), vec2f(0.5));
    var uv0 = flipbook_uv(idx0, local_uv, cols, rows, inset);
    var uv1 = flipbook_uv(idx1, local_uv, cols, rows, inset);

    let border = select(1.0 - smoothstep(0.76, 1.0, r), 1.0 - smoothstep(0.56, 0.98, r), is_smoke);
    // Sample RLT first and early-out transparent cell margins BEFORE optical-flow resampling, BBF, Fire, or lights!
    var rlt: vec4f;
    if is_smoke {
        let s0 = textureSampleLevel(smoke_rlt, pyro_sampler, uv0, 0.0);
        let s1 = textureSampleLevel(smoke_rlt, pyro_sampler, uv1, 0.0);
        if max(s0.a, s1.a) * e.color.a * border < 0.004 {
            return vec4f(0.0);
        }
        // Symmetric dual-frame tangent advection eliminates integer-frame stepping pops without pre-early-out BBF reads.
        let f0 = vec2f(s0.r - s0.g, 0.5 - s0.b);
        let f1 = vec2f(s1.r - s1.g, 0.5 - s1.b);
        let flow = 0.5 * (f0 + f1) * 0.016;
        uv0 = flipbook_uv(idx0, local_uv + blend * flow, cols, rows, inset);
        uv1 = flipbook_uv(idx1, local_uv + (blend - 1.0) * flow, cols, rows, inset);
        rlt = mix(
            textureSampleLevel(smoke_rlt, pyro_sampler, uv0, 0.0),
            textureSampleLevel(smoke_rlt, pyro_sampler, uv1, 0.0),
            blend,
        );
    } else {
        rlt = mix(
            textureSampleLevel(explo_rlt, pyro_sampler, uv0, 0.0),
            textureSampleLevel(explo_rlt, pyro_sampler, uv1, 0.0),
            blend,
        );
    }

    let alpha = clamp(rlt.a * e.color.a * border, 0.0, 1.0);
    if alpha < 0.005 {
        return vec4f(0.0);
    }

    var bbf: vec4f;
    var fire_sample = vec4f(0.0);
    if is_smoke {
        bbf = mix(
            textureSampleLevel(smoke_bbf, pyro_sampler, uv0, 0.0),
            textureSampleLevel(smoke_bbf, pyro_sampler, uv1, 0.0),
            blend,
        );
    } else {
        bbf = mix(
            textureSampleLevel(explo_bbf, pyro_sampler, uv0, 0.0),
            textureSampleLevel(explo_bbf, pyro_sampler, uv1, 0.0),
            blend,
        );
        fire_sample = mix(
            textureSampleLevel(explo_fire, pyro_sampler, uv0, 0.0),
            textureSampleLevel(explo_fire, pyro_sampler, uv1, 0.0),
            blend,
        );
    }

    // Reconstruct billboard camera-space tangent frame rotated by the exact same angle as UVs.
    let cam_right = vec3f(f.view[0].x, f.view[1].x, f.view[2].x);
    let cam_up = vec3f(f.view[0].y, f.view[1].y, f.view[2].y);
    let cam_fwd = normalize(f.eye.xyz - i.w); // +Z points toward camera (Front)
    let t_right = normalize(cam_right * cr - cam_up * sr);
    let t_up = normalize(cam_right * sr + cam_up * cr);

    // 1. Directional sun 6-way transmission (deep charcoal shadow contrast + crisp HG silver-lining crest).
    let sun_ts = normalize(vec3f(dot(f.sun_dir.xyz, t_right), dot(f.sun_dir.xyz, t_up), dot(f.sun_dir.xyz, cam_fwd)));
    let sun_6way_raw = eval_six_way(sun_ts, rlt.rgb, bbf.rgb);
    let sun_6way = pow(clamp(sun_6way_raw, 0.0, 1.0), 1.75);
    let view_dir = -cam_fwd;
    let hg_rim = clamp(henyey_greenstein(dot(view_dir, f.sun_dir.xyz), 0.70), 0.0, 2.6);
    let edge_thin = (1.0 - smoothstep(0.22, 0.88, alpha)) * (0.45 + 0.55 * bbf.g);
    let sun_light = f.sun.rgb * (sun_6way * 0.95 + bbf.g * 0.28 * (0.35 + hg_rim * 0.55));
    // Crisp bright backlit silver-lining rim around thin sunlit smoke wisps (BF6 Shot #3 contrast!).
    let silver_rim = vec3f(0.068, 0.066, 0.064) * f.sun.rgb * edge_thin * (0.40 + hg_rim * 0.90);

    // 2. Hemisphere sky/ground 6-way ambient bounce (low floor keeps shadowed soot bellies deep charcoal!).
    let up_ts = normalize(vec3f(dot(vec3f(0.0, 1.0, 0.0), t_right), dot(vec3f(0.0, 1.0, 0.0), t_up), dot(vec3f(0.0, 1.0, 0.0), cam_fwd)));
    let sky_tint = mix(f.horizon.rgb, max(f.zenith.rgb * 1.4, f.horizon.rgb), 0.35);
    let ground_tint = f.horizon.rgb * vec3f(0.28, 0.25, 0.22);
    let up_6way = pow(clamp(eval_six_way(up_ts, rlt.rgb, bbf.rgb), 0.0, 1.0), 1.50);
    let down_6way = pow(clamp(eval_six_way(-up_ts, rlt.rgb, bbf.rgb), 0.0, 1.0), 1.50);
    let ambient_light = sky_tint * up_6way * 0.24 + ground_tint * down_6way * 0.08;

    // 3. Up to 4 strongest nearby dynamic explosion point lights scattering through dense smoke puffs.
    var top_idx = array<u32, 4>(0u, 0u, 0u, 0u);
    var top_pwr = array<f32, 4>(0.0, 0.0, 0.0, 0.0);
    let n_lights = arrayLength(&lights);
    for (var j = 0u; j < n_lights; j++) {
        let l = lights[j];
        if l.ci.w <= 0.01 || l.pr.w <= 0.01 {
            continue;
        }
        let delta = l.pr.xyz - i.w;
        let d2 = dot(delta, delta);
        let r2 = l.pr.w * l.pr.w;
        if d2 < r2 {
            let atten = pow(1.0 - d2 / r2, 2.0) / (0.65 + d2);
            let pwr = l.ci.w * atten;
            // Insert into 4-slot min-tracked top list.
            var min_slot = 0u;
            var min_val = top_pwr[0];
            if top_pwr[1] < min_val { min_val = top_pwr[1]; min_slot = 1u; }
            if top_pwr[2] < min_val { min_val = top_pwr[2]; min_slot = 2u; }
            if top_pwr[3] < min_val { min_val = top_pwr[3]; min_slot = 3u; }
            if pwr > min_val {
                top_pwr[min_slot] = pwr;
                top_idx[min_slot] = j;
            }
        }
    }

    var point_light = vec3f(0.0);
    for (var k = 0u; k < 4u; k++) {
        if top_pwr[k] > 0.0001 {
            let l = lights[top_idx[k]];
            let l_dir = normalize(l.pr.xyz - i.w + vec3f(1e-5, 0.0, 0.0));
            let l_ts = normalize(vec3f(dot(l_dir, t_right), dot(l_dir, t_up), dot(l_dir, cam_fwd)));
            let scatter = pow(clamp(eval_six_way(l_ts, rlt.rgb, bbf.rgb), 0.0, 1.0), 1.35) + bbf.g * 0.22;
            point_light += l.ci.rgb * top_pwr[k] * scatter;
        }
    }

    // Physically bounded internal scatter transfer so 300+ intensity blast lights cast fiery orange under-glow
    // onto smoke bellies without bleaching entire charcoal clouds into pale beige oatmeal!
    let pl_peak = max(point_light.r, max(point_light.g, point_light.b));
    let bounded_pl = point_light * (0.065 / (1.0 + 0.018 * pl_peak));

    // True physical linear charcoal soot reflectance (~1.8%-3.5% linear albedo so shadowed lobes stay deep black
    // under AgX Punchy while sunlit lobes & fiery under-glows carve dramatic volumetric relief!).
    let soot_albedo = select(vec3f(0.019, 0.018, 0.018), e.color.rgb * 0.40, is_smoke);
    var radiance = soot_albedo * (sun_light + ambient_light + bounded_pl) + silver_rim;

    let lamp = primary_spot_sample(i.w);
    if lamp.w > 0.0 {
        let l_ts = vec3f(dot(lamp.xyz, t_right), dot(lamp.xyz, t_up), dot(lamp.xyz, cam_fwd));
        let spot_scatter = eval_six_way(l_ts, rlt.rgb, bbf.rgb) + bbf.g * 0.22;
        let bounded_spot = lamp.w * (0.18 / (1.0 + 0.042 * lamp.w));
        radiance += soot_albedo * spot_scatter
            * f.spot_color_int.rgb * bounded_spot * spot_shadow_fast(i.w);
    }

    if !is_smoke {
        // 4. Fractured turbulent Planckian Blackbody Emission: 3D FBM + 6-way occlusion tears dark charcoal soot
        // bands across incandescent orange-white veins so even t=0.0 detonations look like roiling BF6 fireballs!
        let fire_mask = max(fire_sample.r, max(fire_sample.g, fire_sample.b));
        let fbm_vein = lattice_fbm(i.w * 1.35 + vec3f(0.0, -f.eye.w * 2.4, 0.0));
        let soot_rip = smoothstep(0.20, 0.78, fbm_vein * 0.72 + (1.0 - rlt.g) * 0.48);
        let edge_cool = 1.0 - smoothstep(0.34, 0.90, r);
        let cool = clamp(1.12 - age * 0.80, 0.0, 1.0);
        let heat = clamp(pow(fire_mask, 1.30) * mix(0.20, 1.28, soot_rip) * mix(0.45, 1.0, edge_cool) * cool, 0.0, 1.0);
        let temp_k = mix(1150.0, 5200.0, heat);
        let bb = kelvin_to_rgb(temp_k) * smoothstep(0.06, 0.34, heat);
        let tint_gain = max(e.color.r, max(e.color.g, e.color.b));
        let tint_norm = mix(vec3f(1.0), e.color.rgb / max(tint_gain, 0.001), 0.38);
        radiance += bb * tint_norm * clamp(tint_gain, 0.55, 2.2);
    }

    return vec4f(radiance, alpha);
}
