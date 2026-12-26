fn wind_offset(v: Vertex, origin: vec3f) -> vec3f {
    if all(mat.natural.zw == vec2f(0.)) || f.landscape.w == 0. { return vec3f(0.); }
    let phase = dot(origin.xz, vec2f(0.17, 0.11)) + v.surface.w * 6.28318;
    let gust = 1. + f.wind.z * sin(f.wind.w * 0.37 + phase);
    let bend = mat.natural.z * max(v.pos.y, 0.) * sin(f.wind.w + phase);
    let flutter = mat.natural.w * v.surface.z * sin(3.7*f.wind.w + 2.3*phase + v.pos.y);
    let offset = f.wind.xy * (bend + flutter) * gust;
    return vec3f(offset.x, flutter * gust * 0.2, offset.y);
}

fn wind_position(v: Vertex, i: u32) -> vec3f {
    let p = poses[i];
    return transform(p, v.pos) + wind_offset(v, vec3f(p.r0.w, p.r1.w, p.r2.w));
}

@vertex fn mesh_wind(v: Vertex, @builtin(instance_index) i: u32) -> Vary {
    return mesh_at(v, i, wind_position(v, i));
}
@vertex fn shadow_alpha_vertex_wind(v: Vertex, @builtin(instance_index) i: u32) -> ShadowAlphaVary {
    return shadow_alpha_at(v, vec4f(wind_position(v, i), 1.));
}

// Slope of small wind-and-current ripples at p, from a metre long down to a hand's
// width. Each size fades out before it shrinks below a pixel.
fn ripple_slope(p: vec2f, pixel_m: f32) -> vec2f {
    let turn = mat2x2f(0.80, 0.60, -0.60, 0.80);
    var slope = vec2f(0.);
    var q = p;
    var back = mat2x2f(1., 0., 0., 1.);
    var freq = 0.9;
    var gain = 0.085;
    for (var octave = 0; octave < 4; octave++) {
        let keep = 1. - smoothstep(0.25, 0.9, pixel_m * freq);
        slope += back * noise2d_grad_xy(q * freq + 17.3 * f32(octave)).yz * gain * keep;
        q = turn * q;
        back = back * transpose(turn);
        freq *= 2.3;
        gain *= 0.80;
    }
    return slope;
}

// Shallow running water: ripples ride the current, the bed shows through by depth, and
// the sheet thins to wet ground at the bank.
fn stream_surface(i: Vary, v: vec3f, dist: f32, z: f32, g: GroundSample) -> Output {
    let flow = mat.water_flow;
    let depth = clamp(i.uv.y, 0., 1.) * flow.y;
    let p = i.world.xz;
    let dx = dpdx(p);
    let dy = dpdy(p);
    let pixel_m = max(length(dx), length(dy));
    let down = normalize(i.t.xz + vec2f(1e-6, 0.));

    // Two copies of the pattern slide a stretch downstream and swap while unseen.
    let reach = 1.5;
    let phase = fract(f.eye.w * flow.x + noise2d_grad_xy(p * 0.11).x);
    let half_phase = fract(phase + 0.5);
    let swap = abs(2. * phase - 1.);
    var slope = mix(ripple_slope(p - down * phase * reach, pixel_m),
                    ripple_slope(p - down * half_phase * reach + 41.7, pixel_m), swap);
    // Fast over the shallows, glassy over the pools.
    let riffle = smoothstep(0.35, 0.75, noise2d_grad_xy(p * 0.19 + 5.1).x) * (1. - smoothstep(0.12, 0.60, depth));
    slope -= down * dot(slope, down) * 0.40;
    slope *= mat.water.y * mix(0.50, 1.60, riffle);
    let n = normalize(vec3f(-slope.x, 1., -slope.y));

    // Look down the bent ray to the bed.
    let bent = refract(-v, n, 0.752);
    let path = depth / max(-bent.y, 0.35);
    let scale = mat.water.x;
    let bed_uv = (p + bent.xz * path) * scale;
    // At the bank the sheet is only wet ground, in uneven laps.
    let film = smoothstep(0.01, 0.13, depth + 0.05 * (noise2d_grad_xy(p * 1.7).x - 0.5));
    let wet = mix(0.95, 0.55, smoothstep(0., 0.12, depth));
    let bed = textureSampleGrad(albedo, surf_sampler, bed_uv, dx * scale, dy * scale).rgb * mat.water_bed.rgb * wet;
    if f.extra.y > 0.5 {
        return output(bed, 0., z, 1.);
    }
    let sun = f.sun_dir.xyz;
    var shadow = cloud_shadow(i.world);
    if z < f.shadow_splits.z * 0.95 {
        shadow = visibility(i.world, vec3f(0., 1., 0.), max(sun.y, 0.), z, i.pos.xy);
    }
    let sunlight = f.sun.rgb * max(sun.y, 0.) * shadow;
    let ambient = ambient_irradiance(vec3f(0., 1., 0.), g) / 3.14159;
    // Ripples focus sunlight into a faint moving net on the bed.
    let net = 1. - abs(2. * noise2d_grad_xy((p + slope * 2.) * 2.6).x - 1.);
    let caustic = 1. + (net * net * 1.4 - 0.45) * smoothstep(0.03, 0.25, depth) * (1. - smoothstep(12., 40., dist));
    let clear = exp(-vec3f(0.85, 0.58, 0.95) * mat.water.z * (depth + path));
    let murk = mat.color.rgb * (ambient + sunlight * 0.35);
    var under = bed * (ambient + sunlight * caustic) * clear + murk * (1. - clear);

    // Broken water where it runs thin and fast.
    let foam_a = p - down * phase * reach;
    let foam_b = p - down * half_phase * reach + 9.4;
    let lace = mix(noise2d_grad_xy(foam_a * 3.1).x * 0.6 + noise2d_grad_xy(foam_a * 11.).x * 0.4,
                   noise2d_grad_xy(foam_b * 3.1).x * 0.6 + noise2d_grad_xy(foam_b * 11.).x * 0.4, swap);
    let foam = flow.w * riffle * smoothstep(0.03, 0.12, depth) * smoothstep(0.50, 0.82, lace);
    under = mix(under, vec3f(0.62) * (ambient + sunlight), clamp(foam, 0., 0.75));

    let rough = mix(0.045, 0.16, smoothstep(10., 160., dist));
    let mirror = reflect(-v, n);
    var reflection = f.landscape.z * textureSampleLevel(env, clamp_sampler, vec3f(mirror.x, max(mirror.y, 0.02), mirror.z), rough * 5.).rgb;
    if f.extra.x > 0.5 && f.misc.x == 0.0 {
        let uv = i.pos.xy / f.viewport.xy + n.xz * 0.05;
        let border = min(uv, 1. - uv);
        let valid = smoothstep(0., 0.02, min(border.x, border.y)) * (1. - smoothstep(0.08, 0.5, abs(i.world.y - f.horizon.w)));
        reflection = mix(reflection, textureSampleLevel(planar, clamp_sampler, uv, 0.).rgb, valid);
    }
    // Up to the skyline (flow.z, as the sine of its elevation) a stream mirrors what grows
    // along its banks, and only above that the sky. The ripples break up the line.
    let skyline = flow.z;
    let banks = mat.color.rgb * 1.3 * (ambient + sunlight * 0.45);
    reflection = mix(banks, reflection, smoothstep(skyline * 0.55, skyline * 1.25 + 1e-3, mirror.y));
    let fresnel = (0.0204 + 0.9796 * pow(1. - clamp(dot(n, v), 0., 1.), 5.)) * film * (1. - clamp(foam, 0., 0.75));
    let f0 = vec3f(0.0204);
    var glint = direct(n, v, sun, f0, 1., rough) * f.sun.rgb * shadow;
    if dist < 160. {
        glint += local_lighting(i.world, n, v, f0, 1., rough, i.pos.xy);
    }
    var color = mix(under, reflection, fresnel) + glint * mat.water.w * film;
    color = surface_media(i.world, color, g.height);
    return output_ssr(color, 0.092 - 0.02 * depth, z, clamp(fresnel * 0.92, 0., 1.), 1.);
}

fn water_surface(i: Vary) -> Output {
    let to_eye = f.eye.xyz - i.world;
    let dist = length(to_eye);
    let v = to_eye / max(dist, 0.0001);
    let z = distance_z(i.world);
    let g = ground_at(i.world);
    if mat.water_flow.y > 0.001 {
        return stream_surface(i, v, dist, z, g);
    }
    let n = water_wave_normal(i.world.xz, f.eye.w, dist, mat.water.x, mat.water.y);
    let fresnel = 0.0204 + 0.9796 * pow(1.0 - clamp(dot(n, v), 0.0, 1.0), 5.0);
    // An absent depth channel (constant zero UV) represents open water.
    let depth = select(1.0, clamp(i.uv.y, 0.0, 1.0), i.uv.y > 0.0 || fwidth(i.uv.y) > 0.0);
    let trans = exp(-vec3f(2.2, 1.2, 0.75) * max(mat.water.z, 0.0) * depth * 18.0);
    let body = mix(vec3f(0.009, 0.026, 0.052), vec3f(0.10, 0.19, 0.17), trans) * mat.color.rgb * 2.0;
    if f.extra.y > 0.5 {
        return output(body, 0.0, z, 1.0);
    }

    let rough = mix(0.055, 0.12, smoothstep(14.0, 260.0, dist));
    let reflection_dir = reflect(-v, n);
    var reflection = f.landscape.z * textureSampleLevel(env, clamp_sampler, reflection_dir, rough * 5.0).rgb;
    if f.extra.x > 0.5 && f.misc.x == 0.0 {
        let uv = i.pos.xy / f.viewport.xy + n.xz * 0.027;
        let border = min(uv, 1.0 - uv);
        let valid = smoothstep(0.0, 0.02, min(border.x, border.y))
                  * (1.0 - smoothstep(0.08, 0.5, abs(i.world.y - f.horizon.w)));
        reflection = mix(reflection, textureSampleLevel(planar, clamp_sampler, uv, 0.0).rgb, valid);
    }
    let sun = f.sun_dir.xyz;
    // Skip expensive 16-tap CSM PCF beyond the far shadow cascade radius where open fjord water is unshadowed.
    var shadow = cloud_shadow(i.world);
    if z < f.shadow_splits.z * 0.95 {
        shadow = visibility(i.world, vec3f(0., 1., 0.), max(sun.y, 0.), z, i.pos.xy);
    }
    // A pure specular GGX lobe with the air/water normal-incidence reflectance.
    let f0 = vec3f(0.0204);
    var direct_glint = direct(n, v, sun, f0, 1.0, rough) * f.sun.rgb * shadow;
    if dist < 160.0 {
        direct_glint += local_lighting(i.world, n, v, f0, 1.0, rough, i.pos.xy);
    }
    let wash = 0.5 + 0.5 * sin(depth * 93.0 - f.eye.w * 1.7 + n.x * 3.0);
    let foam = (1.0 - smoothstep(0.012, 0.080, depth)) * smoothstep(0.5, 0.95, wash);
    let chop_crest = smoothstep(0.12, 0.28, length(n.xz)) * (1.0 - smoothstep(55.0, 260.0, dist)) * 0.20;
    let trough_ao = 0.58 + 0.42 * clamp(n.y, 0.0, 1.0);
    let wave_slope_shade = clamp(0.76 + 0.48 * dot(n.xz, normalize(sun.xz + vec2f(0.001))), 0.45, 1.35);
    let ambient = f.landscape.z * irradiance(n);
    let illumination = (ambient / 3.14159 + f.sun.rgb * max(dot(n, sun), 0.0) * shadow) * trough_ao * wave_slope_shade;
    let water_body = mix(body, vec3f(0.62, 0.70, 0.72), clamp(foam * 0.58 + chop_crest, 0.0, 0.68));
    var color = mix(water_body * illumination, reflection * trough_ao * 0.92, fresnel * 0.88)
              + direct_glint * max(mat.water.w, 0.0) * 1.55;
    if celestial_enabled() {
        // Anisotropic wave-stretched glitter path: tight horizontal azimuth column broken into
        // crisp horizontal fiery wave glints stretching across the dark fjord surface.
        let axis = f.celestial_dir_rad.xyz;
        let axis_xz = normalize(axis.xz + vec2f(1e-6));
        let refl_xz = normalize(reflection_dir.xz + vec2f(1e-6));
        let az_ang = atan2(axis_xz.x * refl_xz.y - axis_xz.y * refl_xz.x, dot(axis_xz, refl_xz));
        let elev_ang = reflection_dir.y - axis.y;
        let rad = max(f.celestial_dir_rad.w, 0.01);
        let nx_spread = rad * 1.45 + rough * 0.24;
        let ny_spread = rad * 4.8 + rough * 1.65;
        let aniso_r2 = (az_ang / nx_spread) * (az_ang / nx_spread)
            + (elev_ang / ny_spread) * (elev_ang / ny_spread);
        let streak_wave = 0.45 + 0.55 * smoothstep(-0.04, 0.14, abs(n.z) + 0.4 * abs(n.x));
        let hot_core = exp(-2.4 * aniso_r2) * streak_wave;
        let soft_column = exp(-0.45 * (az_ang / (nx_spread * 2.2)) * (az_ang / (nx_spread * 2.2)))
            * exp(-0.42 * (elev_ang / (ny_spread * 1.5)) * (elev_ang / (ny_spread * 1.5)));
        let glint = hot_core * 1.55 + soft_column * 0.28;
        color += f.celestial_col_str.rgb * f.celestial_col_str.w * glint * (0.28 + 0.72 * fresnel) * 2.8;
    }
    let horizon_ray = normalize(vec3f(-v.x, 0.002, -v.z));
    // Sample prefiltered sky cube right at the shoreline veil so distant water dissolves seamlessly into horizon mist.
    let env_horizon = textureSampleLevel(env, clamp_sampler, horizon_ray, 1.2).rgb;
    let horizon_col = mix(f.horizon.rgb, env_horizon, 0.82 * sky_daylight());
    let dist_fade = clamp(1.0 - exp(-max(dist - 190.0, 0.0) * 0.0018), 0.0, 0.90) * mix(0.24, 1.0, pow(1.0 - clamp(v.y, 0.0, 1.0), 2.5));
    let edge_fade = smoothstep(560.0, 1320.0, dist);
    let horizon_fade = clamp(max(dist_fade, edge_fade), 0.0, 1.0);
    color = surface_media(i.world, mix(color, horizon_col, horizon_fade), g.height);
    let wave_th = (n.x * 0.016 + n.z * 0.009) * (1.0 - smoothstep(45.0, 320.0, dist));
    let water_heat = mix(0.098 - 0.014 * depth + wave_th, 0.062, fresnel * 0.55);
    let heat = mix(water_heat, 0.072, horizon_fade);
    return output_ssr(color, heat, z, clamp(fresnel * (1.0 - horizon_fade) * 0.92, 0., 1.), 1.);
}

fn sat(x: f32) -> f32 {
    return clamp(x, 0.0, 1.0);
}

// Double-sided cutouts shade their visible side.
fn facing_normal(n: vec3f, v: vec3f, ground: bool) -> vec3f {
    if !ground && mat.maps.w > 0.0 && dot(n, v) < 0.0 {
        return -n;
    }
    return n;
}

// Natural inputs in fixed order: instance variation -> ground blend -> top cover.
fn natural_inputs(
    base: ptr<function, vec3f>,
    n: ptr<function, vec3f>,
    rough: ptr<function, f32>,
    p: Pose,
    g: GroundSample,
    world: vec3f,
) {
    if mat.natural.y > 0.001 {
        // Things that move carry their own seed; the rest take one from where they stand.
        let placed = fract(sin(dot(vec2f(p.r0.w, p.r2.w), vec2f(12.9898, 78.233))) * 43758.55) * 2.-1.;
        let seed = select(placed, p.m1.y, p.m1.y != 0.);
        *base *= 1. + seed * mat.natural.y * vec3f(0.14, 0.12, 0.09);
    }
    if mat.natural.x > 0.001 && g.height > -5000. {
        let blend = 1.-smoothstep(0., mat.natural.x, world.y - g.height);
        *base = mix(*base, f.ground_tint.rgb, blend);
        *n = normalize(mix(*n, vec3f(0.,1.,0.), blend) + vec3f(1e-6,0.,0.));
    }
    if mat.top_cover.a > 0.001 {
        let amount = smoothstep(0.52, 0.84, (*n).y) * mix(0.55, 1., g.cover) * mat.top_cover.a;
        *base = mix(*base, mat.top_cover.rgb, amount);
        *rough = mix(*rough, 0.90, amount);
    }
}

fn shade_core(i: Vary, ground: bool, tex_in: vec4f) -> Output {
    let p = poses[i.index];
    let g = ground_at(i.world);
    let world_tri = mat.factors.w < 0. || ground;
    let space = select(i.local, i.world, world_tri);
    let uv = i.uv;
    let ns = normalize(i.n);
    let t = normalize(i.t.xyz);
    let bt = cross(ns, t)*i.t.w;
    var tex = tex_in;
    if mat.emission.w > 0.5 {
        return water_surface(i);
    }
    let nt_raw = textureSample(normals, surf_sampler, uv).xyz*2.-1.;
    var nt_ts = normalize(vec3f(nt_raw.xy*mat.maps.x, max(nt_raw.z, 0.001)));
    var n = normalize(ns*nt_ts.z + t*nt_ts.x + bt*nt_ts.y);
    let triplanar = abs(mat.factors.w)>0. || ground;
    var surf_uv = uv;
    if triplanar {
        let tri_scale = select(max(mat.factors.w, 0.3), abs(mat.factors.w), mat.factors.w < 0.);
        let coord = space*tri_scale;
        let ln = normalize(select(i.local_n, i.n, world_tri));
        let weights = pow(abs(ln), vec3f(4));
        let w = weights/max(dot(weights, vec3f(1)), 0.0001);
        let a = coord.zy*vec2f(sign(ln.x), 1);
        let b = coord.xz*vec2f(sign(ln.y), 1);
        let c = coord.xy*vec2f(sign(ln.z), 1);
        surf_uv = select(select(c, b, w.y > w.z), a, w.x > max(w.y, w.z));
        tex = textureSample(albedo, surf_sampler, a)*w.x+textureSample(albedo, surf_sampler, b)*w.y+textureSample(albedo, surf_sampler, c)*w.z;
        let nx = textureSample(normals, surf_sampler, a).xy*2.-1.;
        let ny = textureSample(normals, surf_sampler, b).xy*2.-1.;
        let nz = textureSample(normals, surf_sampler, c).xy*2.-1.;
        let perturb = w.x*vec3f(0, nx.y, nx.x*sign(ln.x))+w.y*vec3f(ny.x*sign(ln.y), 0, ny.y)+w.z*vec3f(nz.x*sign(ln.z), nz.y, 0);
        let local = normalize(ln+(perturb-ln*dot(perturb, ln))*mat.maps.x);
        let m = transpose(mat3x3f(p.r0.xyz, p.r1.xyz, p.r2.xyz));
        let adj = mat3x3f(cross(m[1], m[2]), cross(m[2], m[0]), cross(m[0], m[1]));
        n = select(normalize(adj*local)*sign(determinant(m)), local, world_tri);
    }
    if mat.atlas.z>0. && abs(i.local_n.x)>0.6 {
        let a = textureSample(albedo, surf_sampler, mat.atlas.xy+clamp(i.local.zy*0.5+0.5, vec2f(0), vec2f(1))*mat.atlas.zw);
        tex = vec4f(mix(tex.rgb, a.rgb, a.a), tex.a);
    }
    var base = tex.rgb*mat.color.rgb;
    let mra = textureSample(mr, surf_sampler, surf_uv);
    var metal = mat.factors.y*select(mra.b, mra.r, mat.maps.z>0.5);
    var rough = clamp(mat.factors.x*mra.g, 0.045, 1.);

    // Micro-Detail Normal & Roughness Layering (Reoriented Normal Mapping — RNM).
    // Guarded strictly by uniform `mat.detail.y > 0.0` so dpdx/dpdy stay in uniform control flow.
    if mat.detail.y > 0.0 {
        let det_scale = select(8.0, mat.detail.x, mat.detail.x > 0.0);
        let base_det_uv = select(uv, space.xz + vec2f(space.y * 0.5, space.y * 0.37), triplanar);
        let det = sample_micro_detail(base_det_uv * det_scale, mat.detail.w);
        let cam_dist = length(f.eye.xyz - i.world);
        let dist_fade = 1.0 - smoothstep(14.0, 48.0, cam_dist);
        let eff_strength = clamp(mat.detail.y * dist_fade, 0.0, 2.0);
        if eff_strength > 0.001 {
            let det_ts = normalize(vec3f(det.xy * eff_strength, max(det.z, 0.001)));
            if triplanar {
                let raw_t = t - n * dot(n, t);
                let fallback_t = select(vec3f(1.0, 0.0, 0.0), vec3f(0.0, 0.0, 1.0), abs(n.x) > 0.9);
                let tri_t = normalize(select(fallback_t - n * dot(n, fallback_t), raw_t, dot(raw_t, raw_t) > 1e-6));
                let tri_b = cross(n, tri_t) * i.t.w;
                let rnm = blend_rnm(vec3f(0.0, 0.0, 1.0), det_ts);
                n = normalize(n * rnm.z + tri_t * rnm.x + tri_b * rnm.y);
            } else {
                let rnm = blend_rnm(nt_ts, det_ts);
                n = normalize(ns * rnm.z + t * rnm.x + bt * rnm.y);
            }
            rough = clamp(rough + (det.w - 0.5) * eff_strength * 0.45, 0.04, 1.0);
        }
    }

    var wet = 0.;
    if ground {
        let fine_uv = i.world.xz*max(mat.factors.w, 0.3)*4.7;
        let fine_color = textureSample(albedo, surf_sampler, fine_uv).rgb*mat.color.rgb;
        base = mix(base, fine_color, 0.27);
        let detail = textureSample(normals, surf_sampler, fine_uv).xy*2.-1.;
        n = normalize(n+vec3f(detail.x, 0, detail.y)*mat.maps.x*0.24);
        let grain = lattice_noise(i.world*19.);
        let broad = lattice_fbm(i.world*0.33);
        wet = smoothstep(0.3, 0.66, broad)*f.weather.w;
        let cracks = smoothstep(0.015, 0.085, abs(broad-0.52));
        base*=mix(0.36, 1.0, cracks)*(0.6+0.4*grain);
        rough = mix(0.62, 0.10, wet);
    }

    var ao = i.ao*mix(1., select(textureSample(occlusion, surf_sampler, surf_uv).r, mra.b, mat.maps.z>0.5), mat.maps.y);

    if mat.factors.w < 0.0 && !ground {
        let wall = 1.0 - smoothstep(0.35, 0.85, abs(ns.y));
        if wall > 0.05 {
            // Vertical rainwater/soot streaks, macro tonal patina & deep ground-contact dampness
            // (1 fast lattice lookup + analytic macro wave — breaks up facade tiling & grounds plinths).
            let streak_n = lattice_noise(i.world * vec3f(0.92, 0.16, 0.92) + vec3f(2.1, 0.0, 5.7));
            let patch_n = 0.5 + 0.5 * sin(i.world.x * 0.31 + i.world.y * 0.19) * cos(i.world.z * 0.37 - i.world.x * 0.17);
            let damp = wall * (1.0 - smoothstep(-1.2, 3.8, i.world.y)) * (0.50 + 0.50 * streak_n);
            let ground_skirt = wall * (1.0 - smoothstep(-1.5, 1.4, i.world.y));
            let soot_streak = wall * smoothstep(0.38, 0.82, streak_n) * (0.42 + 0.58 * patch_n) * 0.28;
            let macro_patina = mix(0.84, 1.12, patch_n);
            base *= macro_patina * (1.0 - 0.34 * damp) * (1.0 - 0.22 * ground_skirt) * (1.0 - soot_streak);
            rough = mix(rough, max(0.14, rough * 0.72), damp * 0.75);
            ao *= (1.0 - 0.28 * damp * (1.0 - tex.g)) * (1.0 - 0.22 * ground_skirt) * (1.0 - soot_streak * 0.38);
        }
    }

    let v = normalize(f.eye.xyz-i.world);
    // Response mask: straight RGB drives emission, linear alpha is spatial susceptibility.
    let mask = textureSample(emissive, surf_sampler, uv);
    let response_on = !ground && mat.response_emission.w == 1.0;
    var exposure = 0.0;
    if response_on {
        n = facing_normal(n, v, ground);
        natural_inputs(&base, &n, &rough, p, g, i.world);
        let damage = sat(p.m0.y);
        let wear = sat(p.m1.x);
        exposure = sat(mask.a * (1.0 - (1.0 - sat(mat.response.y * damage))
                                     * (1.0 - sat(mat.response.z * wear))));
        base = mix(base, mat.substrate.rgb, exposure);
        rough = mix(rough, mat.substrate.a, exposure);
        metal = mix(metal, mat.response.x, exposure);
    }

    var scar_glow = 0.0;
    var scar_heat = 0.0;
    for (var j = 0u; j < arrayLength(&scars); j++) {
        let s = scars[j];
        if s.pr.w <= 0.0 || s.owner != u32(p.m1.z) || s.part != u32(p.m0.x) {
            continue;
        }
        let delta = (i.local - s.pr.xyz) / s.pr.w;
        let d = length(delta);
        if d >= 1.5 || dot(s.n.xyz, s.n.xyz) < 1e-8 {
            continue;
        }
        let face = smoothstep(0.18, 0.55, dot(normalize(i.local_n), normalize(s.n.xyz)));
        if face <= 0.0 {
            continue;
        }
        let grain = lattice_noise(delta * 2.5 + s.pr.xyz);
        let r = max(d + 0.22 * (2.0 * grain - 1.0), 0.0);
        let mask = face * (1.0 - smoothstep(1.35, 1.5, d));
        let pit = mask * (1.0 - smoothstep(0.42, 0.76, r));
        let rim = mask * smoothstep(0.52, 0.74, r) * (1.0 - smoothstep(0.84, 1.04, r));
        let soot = mask * (1.0 - smoothstep(0.88, 1.48, r));
        base *= 1.0 - 0.52 * soot;
        base = mix(base, vec3f(0.012, 0.010, 0.010), pit * 0.96);
        base = mix(base, vec3f(0.76, 0.74, 0.70), rim);
        ao *= 1.0 - 0.72 * pit;
        rough = mix(mix(rough, 0.88, pit), 0.20, rim);
        metal = mix(mix(metal, 0.04, pit), 0.94, rim);

        let radial = vec3f(dot(p.r0.xyz, delta), dot(p.r1.xyz, delta), dot(p.r2.xyz, delta));
        let tangent = radial - ns * dot(ns, radial);
        let wall = mask * smoothstep(0.14, 0.44, r) * (1.0 - smoothstep(0.54, 0.78, r));
        n = normalize(n + tangent / max(length(tangent), 0.0001) * (0.28 * rim - 0.44 * wall));
        let core = pit * (1.0 - smoothstep(0.24, 0.72, r)) * max(s.heat, 0.0);
        let age = max(s.age, 0.0);
        scar_glow = max(scar_glow, core * (0.42 + 0.58 * grain) * exp(-age * 0.28));
        scar_heat = max(scar_heat, min(core * 1.15 * exp(-age * 0.06), 1.0));
    }

    let z = distance_z(i.world);
    // Diagnostic PBR Albedo Luminance Calibration mode (--debug-albedo).
    if f.extra.y > 0.5 {
        return output(albedo_calibration_color(base, metal), 0.0, z, 1.0);
    }

    if !response_on {
        n = facing_normal(n, v, ground);
        natural_inputs(&base, &n, &rough, p, g, i.world);
    }
    rough = specular_aa(n, rough);
    let nv = max(dot(n, v), 0.001);
    let l = f.sun_dir.xyz;
    let nl_sun = max(dot(n, l), 0.0);
    let sss = clamp(mat.detail.z, 0.0, 2.0);
    let ss_ao_contact = sample_ao_contact(i.pos.xy);
    var csm_vis = 0.0;
    if nl_sun > 0.0 || sss > 0.001 {
        csm_vis = visibility(i.world, n, nl_sun, z, i.pos.xy);
    }
    let sun_vis = csm_vis * ss_ao_contact.y;
    var color = direct(n, v, l, base, metal, rough) * f.sun.rgb * sun_vis;

    var ambient = ambient_irradiance(n, g);
    if sss > 0.001 {
        let thin = sss * mix(0.35, 1., clamp(i.ao, 0., 1.));
        let lt_dir = normalize(l + n * 0.35);
        let lt = pow(clamp(dot(v, -lt_dir), 0., 1.), 4.) * 1.6 + 0.14;
        color += base * vec3f(1.85, 1.70, 0.58) * f.sun.rgb * sun_vis * lt * thin / 3.14159;
        let back_weight = 0.45 * clamp(thin, 0., 1.);
        ambient = mix(ambient, 0.5 * (ambient + ambient_irradiance(-n, g)), back_weight);
    }

    color += local_lighting(i.world, n, v, base, metal, rough, i.pos.xy);
    let spec = textureSampleLevel(env, clamp_sampler, reflect(-v, n), rough*5.).rgb;
    let brdf = textureSampleLevel(lut, clamp_sampler, vec2f(nv, rough), 0.0).rg;
    let indirect_ao = vec3f(ao) * gtao_multibounce(ss_ao_contact.x, base);
    color += indirect_ao * (base*(1.-metal)*ambient/3.14159 + f.landscape.z * mix(g.sky_vis, 1., 0.22)*spec*(mix(vec3f(0.04), base, metal)*brdf.x+brdf.y));
    var ssr_weight = 0.0;
    if ground {
        let refl_weight = wet*(0.14+0.78*pow(1.-nv, 3.));
        if f.extra.x > 0.5 {
            let ripple = vec2f(sin(i.world.z*33.+f.eye.w), cos(i.world.x*41.-f.eye.w))*0.0015*f.weather.w;
            color = mix(color, textureSampleLevel(planar, clamp_sampler, i.pos.xy/f.viewport.xy+ripple+n.xz*0.025, 0.0).rgb, refl_weight);
        } else {
            let puddle_refl = puddle_ibl_reflection(i.world, n, v, rough, wet);
            color = mix(color, puddle_refl * mix(g.sky_vis, 1., 0.22), refl_weight * 0.85);
            ssr_weight = clamp(refl_weight * 0.85, 0.0, 0.92);
        }
    } else if f.misc.x == 0.0 && rough < 0.28 {
        let f0_luma = mix(0.04, dot(base, vec3f(0.2126, 0.7152, 0.0722)), metal);
        let fres = f0_luma + (1.0 - f0_luma) * pow(1.0 - nv, 4.0);
        ssr_weight = clamp((1.0 - smoothstep(0.05, 0.28, rough)) * fres * 0.55, 0.0, 0.65);
    }
    let emission_map = mask.rgb;
    let base_emit = mat.emission.rgb * emission_map;
    color += base_emit;
    // The accent mask opts a surface into per-instance emission.
    let accent_tint = select(base, mat.emission.rgb, any(mat.emission.rgb>vec3f(0)));
    let inst_emit = accent_tint * emission_map * max(p.m1.w, 0.) * i.accent;
    color += inst_emit;
    let slag_col = mix(vec3f(8.2, 1.05, 0.08), vec3f(14.5, 5.2, 0.85), clamp(scar_glow, 0.0, 1.0));
    color += slag_col * scar_glow;
    // Visible flash is radiance only; it never feeds heat.
    color += select(vec3f(0.0), mat.response_emission.rgb * mask.a * sat(p.m0.w), response_on);
    let ambient_base = select(mat.factors.z, max(mat.factors.z, 0.115), mat.factors.z > 0.04);
    let panel_mod = mix(0.84, 1.08, clamp(dot(tex.rgb, vec3f(0.30, 0.50, 0.20)), 0.0, 1.0));
    let emit_luma = dot(base_emit + inst_emit, vec3f(0.2126, 0.7152, 0.0722));
    let emit_heat = clamp(emit_luma * 0.18, 0.0, 0.42);
    var heat = 0.0;
    if response_on {
        // The mask gates instance heat above baseline; exposure gates the substrate gain.
        let emissivity = thermal_emissivity(n, v, rough, metal, ao) * panel_mod;
        let instance_excess = max(sat(p.m0.z) - ambient_base, 0.0);
        let surf_heat = (ambient_base + mask.a * instance_excess) * emissivity;
        heat = sat(max(scar_heat, surf_heat + emit_heat + mat.response.a * exposure * sat(p.m0.z)));
    } else {
        let surf_heat = max(ambient_base, p.m0.z) * thermal_emissivity(n, v, rough, metal, ao) * panel_mod;
        heat = clamp(max(scar_heat, surf_heat + emit_heat), 0.0, 1.0);
    }
    color = surface_media(i.world, color, g.height);
    return output_ssr(color, heat, z, ssr_weight, 1.);
}

@fragment fn pbr_opaque(i: Vary) -> Output {
    let tex = textureSample(albedo, surf_sampler, i.uv);
    return shade_core(i, false, tex);
}

@fragment fn pbr_mirror(i: Vary) -> Output {
    if i.world.y < f.horizon.w {
        discard;
    }
    let tex = textureSample(albedo, surf_sampler, i.uv);
    if mat.maps.w > 0.0 && tex.a < mat.maps.w {
        discard;
    }
    return shade_core(i, false, tex);
}

@fragment fn depth_alpha_fs(i: Vary) {
    if f.misc.x == 1.0 && i.world.y < f.horizon.w {
        discard;
    }
    let a = textureSample(albedo, surf_sampler, i.uv).a;
    if mat.maps.w > 0.0 && a < mat.maps.w {
        discard;
    }
}

@fragment fn shadow_alpha_fs(i: ShadowAlphaVary) {
    let a = textureSample(albedo, surf_sampler, i.uv).a;
    if mat.maps.w > 0.0 && a < mat.maps.w {
        discard;
    }
}
