fn brass_casing(i: FxVary, e: Effect, pixel_width: vec2f) -> FxSample {
    let x = i.local.x;
    let rim_groove = smoothstep(-0.91, -0.87, x) * (1.0 - smoothstep(-0.76, -0.70, x));
    let shoulder = smoothstep(0.37, 0.57, x);
    let bevel = smoothstep(0.88, 0.96, abs(x));
    let half_width = 0.96 - 0.19 * shoulder - 0.16 * rim_groove - 0.13 * bevel;
    let end_edge = abs(x) - 0.96;
    let side_edge = abs(i.local.y) - half_width;
    let edge = max(end_edge, side_edge);
    let aa = clamp(select(pixel_width.y + pixel_width.x * 0.48, pixel_width.x, end_edge > side_edge) * 0.5, 0.006, 0.22);
    let coverage = 1.0 - smoothstep(-aa, aa, edge);

    let y = clamp(i.local.y / half_width, -1.0, 1.0);
    let z = sqrt(max(0.02, 1.0 - y * y));
    let basis = casing_basis(e.param.y * 9.0);
    let n = normalize(basis * vec3f(sign(x) * bevel * 0.6, y, z));
    let view_dir = normalize(f.eye.xyz - i.w);
    let sun_dir = f.sun_dir.xyz;
    let half_vec = view_dir + sun_dir;
    let h = half_vec / max(length(half_vec), 1e-5);
    let ndl = max(dot(n, sun_dir), 0.0);
    let ndv = max(dot(n, view_dir), 0.0);
    let ndh = max(dot(n, h), 0.0);
    let sheen = pow(ndh, 14.0) * (0.35 + 0.65 * ndl);
    let glint = pow(ndh, 58.0) * (0.45 + 0.55 * ndl);

    let brass = clamp(e.color.rgb, vec3f(0.08, 0.05, 0.02), vec3f(0.84, 0.62, 0.26));
    let tarnish = max(rim_groove, 0.40 * smoothstep(0.76, 0.94, x));
    let metal = brass * mix(vec3f(1.0), vec3f(0.46, 0.32, 0.18), tarnish);
    let reflected = reflect(-view_dir, n);
    let sky_env = max(mix(f.horizon.rgb, f.zenith.rgb, smoothstep(0.0, 0.85, reflected.y)), vec3f(0.18, 0.20, 0.22));
    let ground_env = max(f.horizon.rgb * vec3f(0.14, 0.11, 0.09), vec3f(0.03, 0.025, 0.02));
    let environment = mix(ground_env, sky_env * 1.75, smoothstep(-0.22, 0.24, reflected.y));
    let fresnel_col = mix(metal, vec3f(0.96, 0.86, 0.64), pow(1.0 - ndv, 3.0) * 0.45);
    let spec_band = mix(metal, vec3f(1.0, 0.93, 0.74), 0.45) * (0.58 * sheen + 2.10 * glint);
    let sun_lit = max(f.sun.rgb, vec3f(0.95, 0.88, 0.76));
    let radiance = fresnel_col * environment + sun_lit * (metal * 0.12 * ndl + spec_band * 0.65);
    let alpha = coverage * clamp(e.color.a, 0.0, 1.0);
    let warmth = mix(0.64, 0.20, clamp(e.param.y * 0.45, 0.0, 1.0));
    let thermal_profile = mix(0.46, 0.92, z * z * z);
    let heat = warmth * thermal_profile * alpha;
    return FxSample(vec4f(radiance, alpha), heat);
}

fn ribbon(i: FxVary, e: Effect) -> vec4f {
    let k = i32(e.param.x);
    let x = abs(i.local.x);
    let u = i.uv.y;
    if k == 11 || k == 6 {
        // Crisp velocity-stretched HDR incandescent ballistic embers (8.0-24.0 linear peak driving filmic bloom trails).
        let hot = smoothstep(0.10, 0.94, u);
        let transverse = (i.local.x - 4.0 * u * (1.0 - u) * i.local.z) / mix(0.16, 1.0, u);
        let taper = max(0.0, 1.0 - transverse * transverse);
        let core = pow(taper, 3.0) * pow(hot, 2.2);
        let tail_col = vec3f(3.2, 0.42, 0.04);
        let head_col = vec3f(22.0, 16.5, 8.8);
        let tint = mix(tail_col, head_col, core);
        return vec4f(e.color.rgb * tint, e.color.a * taper * taper * hot * (1.0 - smoothstep(0.92, 1.0, u)));
    }
    let phase = e.param.y;
    let filament = lattice_noise(vec3f(u*26.-phase, i.local.x*2.1, phase*0.17));
    let ripple = sin(u*96.-phase*5.+filament*5.);
    let axis = i.local.x+0.045*ripple;
    let core = pow(max(0., 1.-abs(axis)/max(0.02, e.core.w)), 9.)*7.5;
    let sheath = exp(-axis*axis*7.2)*(0.40+0.60*filament);
    let flare = exp(-u*u*2200.)*(0.30+0.65*exp(-x*x*4.5));
    let fade = smoothstep(0., 0.015, u)*(1.-smoothstep(0.90, 1., u));
    let tint = e.color.rgb*(sheath+flare*0.65)+e.core.rgb*(core+1.6*flare);
    return vec4f(tint, fade*min(1.,max(e.color.r,max(e.color.g,e.color.b)))*(1.-smoothstep(0.62, 1., x)));

}

// Trace the analytic torus inside its bounding sphere. This also preserves
// the tube silhouette when viewing the ring edge-on.
fn shock_ring(i: FxVary, e: Effect, opaque_z: f32) -> vec4f {
    let axis = e.axis.xyz-e.origin.xyz;
    let radius = max(length(axis), 0.0001);
    let n = axis/radius;
    let eye = f.eye.xyz-e.origin.xyz;
    let rd = normalize(i.w-f.eye.xyz);
    let tube = max(e.origin.w, 0.001);
    let bound = radius+3.*tube;
    let mid = -dot(eye, rd);
    let half_chord = sqrt(max(0., bound*bound-dot(eye+rd*mid, eye+rd*mid)));
    var t = max(0., mid-half_chord);
    var closest = bound;
    var hit = t;
    for (var j=0; j<40; j++) {
        let p = eye+rd*t;
        let axial = dot(p,n);
        let d = length(vec2f(length(p-axial*n)-radius, axial));
        if d<closest { closest=d; hit=t; }
        if d<tube*0.3 || t>mid+half_chord { break; }
        t+=max(tube*0.2, d-tube*0.25);
    }
    let p = eye+rd*hit;
    let axial = dot(p,n);
    let normal = normalize(p-radius*normalize(p-n*axial+vec3f(0.000001))+vec3f(0.000001));
    let rim = pow(1.-abs(dot(normal,rd)), 2.2);
    let wisp = 0.62 + 0.55 * lattice_noise(p * 3.8 + vec3f(0.0, f.eye.w * 2.5, 0.0));
    let glow = exp(-closest*closest/(tube*tube*0.85)) * wisp;
    let z = distance_z(f.eye.xyz+rd*hit);
    let vapor_col = e.color.rgb * (0.78 + 0.72 * rim + 0.95 * glow);
    let vapor_alpha = clamp(glow * 0.40, 0.0, 0.62) * smoothstep(0., tube, opaque_z-z);
    return vec4f(vapor_col, vapor_alpha);
}

fn effect_color(i: FxVary) -> Output {
    let pixel_width = fwidth(i.local.xy);
    let e = effects[i.index];
    let k = i32(e.param.x);
    if f.misc.x==1. && i.w.y<f.horizon.w {
        discard;
    }
    let z = distance_z(i.w);
    if k==8 || k==12 {
        let rain = rain_streak(i,e);
        return Output(rain, vec4f(0.11, FLEETING, 0., rain.a));
    }
    let uv = i.pos.xy/f.viewport.xy;
    let scene_z = textureSampleLevel(depths, clamp_sampler, uv, 0.0).g;
    var c: vec4f;
    var heat = 0.12;
    if k==0 {
        c = shield_surface(i, e);
    } else if k==1 {
        c = cone(i, e, scene_z);
    } else if k==13 {
        c = shock_ring(i,e,scene_z);
        heat = 0.78;
    } else if k==14 {
        let plume = thruster_plume(i, e, pixel_width);
        c = plume.color;
        heat = plume.heat;
    } else if k==7 {
        let casing = brass_casing(i, e, pixel_width);
        c = casing.color;
        heat = casing.heat;
    } else if k<6 || k>=14 {
        c = cloud(i, e);
        heat = select(select(0.18, 0.015, k==5), 0.96, k<4||k==15);
    } else {
        c = ribbon(i, e);
        heat = 0.94;
    }
    if k != 1 && k != 13 && f.misc.x != 1.0 {
        let soft_radius = select(max(0.08, e.origin.w * 0.35), max(0.008, e.origin.w * 0.06), k==7||k==14);
        c.a *= smoothstep(0.0, soft_radius, scene_z - z);
    }
    if c.a<0.003 {
        discard;
    }
    let fleeting = k >= 6 && k < 13;
    return Output(c, vec4f(heat, select(0., FLEETING, fleeting), 0., c.a));
}

@fragment fn fx(i: FxVary) -> Output {
    return effect_color(i);
}

@fragment fn cone_volume(i: FxVary) -> Output {
    return effect_color(i);
}
