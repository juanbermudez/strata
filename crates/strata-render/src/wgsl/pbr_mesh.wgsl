fn shade(i: Vary, ground: bool) -> Output {
    if f.misc.x==1. && i.world.y<f.horizon.w {
        discard;
    }
    let p = poses[i.index];
    let world_tri = mat.factors.w < 0. || ground;
    let space = select(i.local, i.world, world_tri);
    let uv = i.uv;
    let ns = normalize(i.n);
    let t = normalize(i.t.xyz);
    let bt = cross(ns, t)*i.t.w;
    var tex = textureSample(albedo, surf_sampler, uv);
    if !ground && mat.maps.w > 0.0 && tex.a < mat.maps.w {
        discard;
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
    let metal = mat.factors.y*select(mra.b, mra.r, mat.maps.z>0.5);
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
        base*=mix(0.36, 1.0, cracks)*(0.6+0.4*grain)*i.ao;
        rough = mix(0.62, 0.10, wet);
    }

    let z = distance_z(i.world);
    // Diagnostic PBR Albedo Luminance Calibration mode (--debug-albedo).
    if f.extra.y > 0.5 {
        return output(albedo_calibration_color(base, metal), 0.0, z, 1.0);
    }

    let v = normalize(f.eye.xyz-i.world);
    if !ground && mat.maps.w > 0.0 && dot(n, v) < 0.0 {
        n = -n;
    }
    let nv = max(dot(n, v), 0.001);
    let l = f.sun_dir.xyz;
    let ss_ao_contact = sample_ao_contact(i.pos.xy);
    let csm_vis = visibility(i.world, n, max(dot(n, l), 0.), z, i.pos.xy);
    let sun_vis = csm_vis * ss_ao_contact.y;
    var color = direct(n, v, l, base, metal, rough)*f.sun.rgb*sun_vis;

    // Foliage / Thin-Surface Subsurface Scattering (Wrap Diffuse + View-Dependent Backlit Transmission).
    let sss = clamp(mat.detail.z, 0.0, 2.0);
    if sss > 0.001 {
        let wrap = 0.45 * sss;
        let nl_raw = dot(n, l);
        let wrap_nl = clamp((nl_raw + wrap) / ((1.0 + wrap) * (1.0 + wrap)), 0.0, 1.0);
        let wrap_diffuse = (1.0 - metal) * base / 3.14159 * max(wrap_nl - max(nl_raw, 0.0), 0.0) * sss * 0.65;
        let back_dir = normalize(l + n * 0.35);
        let back_trans = (pow(clamp(dot(-l, v), 0.0, 1.0), 3.0) * 0.75 + pow(clamp(dot(-back_dir, v), 0.0, 1.0), 3.0) * 0.25) * sss * base;
        color += (wrap_diffuse + back_trans) * f.sun.rgb * mix(0.28, 1.0, sun_vis);
    }

    for (var j = 0u;j<arrayLength(&lights);j++) {
        let light = lights[j];
        let d = light.pr.xyz-i.world;
        let len = length(d);
        if len<light.pr.w && len>0.0001 {
            let dir = d/len;
            let spot = select(1., smoothstep(light.dc.w, min(1., light.dc.w+0.08), dot(-dir, light.dc.xyz)), dot(light.dc.xyz, light.dc.xyz)>0.);
            color+=direct(n, v, dir, base, metal, rough)*light.ci.rgb*light.ci.w*pow(1.-pow(len/light.pr.w, 4.), 2.)/(1.+len*len)*spot;
        }
    }
    let ao = i.ao*mix(1., select(textureSample(occlusion, surf_sampler, surf_uv).r, mra.b, mat.maps.z>0.5), mat.maps.y);
    let spec = textureSampleLevel(env, clamp_sampler, reflect(-v, n), rough*5.).rgb;
    let brdf = textureSampleLevel(lut, clamp_sampler, vec2f(nv, rough), 0.0).rg;
    let indirect_ao = vec3f(ao) * gtao_multibounce(ss_ao_contact.x, base);
    color += indirect_ao * (base*(1.-metal)*irradiance(n)/3.14159 + spec*(mix(vec3f(0.04), base, metal)*brdf.x+brdf.y));
    var ssr_weight = 0.0;
    if ground {
        let refl_weight = wet*(0.14+0.78*pow(1.-nv, 3.));
        if f.extra.x > 0.5 {
            let ripple = vec2f(sin(i.world.z*33.+f.eye.w), cos(i.world.x*41.-f.eye.w))*0.0015*f.weather.w;
            color = mix(color, textureSampleLevel(planar, clamp_sampler, i.pos.xy/f.viewport.xy+ripple+n.xz*0.025, 0.0).rgb, refl_weight);
        } else {
            let puddle_refl = puddle_ibl_reflection(i.world, n, v, rough, wet);
            color = mix(color, puddle_refl, refl_weight * 0.85);
            ssr_weight = clamp(refl_weight * 0.85, 0.0, 0.92);
        }
    } else if f.misc.x == 0.0 && rough < 0.28 {
        let f0_luma = mix(0.04, dot(base, vec3f(0.2126, 0.7152, 0.0722)), metal);
        let fres = f0_luma + (1.0 - f0_luma) * pow(1.0 - nv, 4.0);
        ssr_weight = clamp((1.0 - smoothstep(0.05, 0.28, rough)) * fres * 0.55, 0.0, 0.65);
    }
    let emission_map = textureSample(emissive, surf_sampler, uv).rgb;
    color+=mat.emission.rgb*emission_map;
    // The accent mask opts a surface into per-instance emission.
    let accent_tint = select(base, mat.emission.rgb, any(mat.emission.rgb>vec3f(0)));
    color+=accent_tint*emission_map*max(p.m1.w, 0.)*i.accent;
    color*=mix(0.72, 1., clamp(ao, 0., 1.));
    var heat = max(mat.factors.z, p.m0.z);
    for (var j = 0u;j<arrayLength(&scars);j++) {
        let s = scars[j];
        if s.pr.w>0. && s.owner==u32(p.m1.z) && s.part==u32(p.m0.x) {
            let d = length(i.local-s.pr.xyz)/s.pr.w;
            let face = smoothstep(0., 0.6, dot(normalize(i.local_n), s.n.xyz));
            let pit = (1.-smoothstep(0.65, 1., d))*face;
            let ember = pit*s.heat*exp(-s.age*0.12)*(0.4+0.6*lattice_noise(i.local*38.));
            color = mix(color, color*0.07, pit)+vec3f(7., 0.85, 0.045)*ember;
            heat = max(heat, ember);
        }
    }
    if p.m1.y>3.5 {
        let crack = 1.-smoothstep(0.012, 0.055, abs(lattice_fbm(space*9.)-0.51));
        color = color*0.18+vec3f(4, 0.43, 0.02)*crack;
        heat = max(heat, crack);
    }
    color = apply_atmosphere_fog(i.world, color, z);
    return output_ssr(color, heat, z, ssr_weight, 1.);
}

@fragment fn pbr(i: Vary) -> Output {
    return shade(i, false);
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
