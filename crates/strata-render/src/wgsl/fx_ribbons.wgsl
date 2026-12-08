fn ribbon(i: FxVary, e: Effect) -> vec4f {
    let k = i32(e.param.x);
    let x = abs(i.local.x);
    if k==7 {
        let body = (1.-smoothstep(0.72, 1., x))*(1.-smoothstep(0.8, 1., abs(i.local.y)));
        return vec4f(e.color.rgb*vec3f(0.9, 0.51, 0.14)*(0.2+pow(max(0., 1.-abs(i.local.y-0.2)), 8.)*2.), body);
    }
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
    let e = effects[i.index];
    let k = i32(e.param.x);
    if f.misc.x==1. && i.w.y<f.horizon.w {
        discard;
    }
    let z = distance_z(i.w);
    if k==8 || k==12 {
        let rain = rain_streak(i,e);
        return output(rain.rgb,0.11,z,rain.a);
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
    } else if k<6 || k>=14 {
        c = cloud(i, e);
        heat = select(select(0.18, 0.015, k==5), 0.96, k<4||k==14||k==15);
    } else {
        c = ribbon(i, e);
        heat = select(0.94, 0.11, k==7);
    }
    if k != 1 && k != 13 && f.misc.x != 1.0 {
        let soft_radius = max(0.08, e.origin.w * 0.35);
        c.a *= smoothstep(0.0, soft_radius, scene_z - z);
    }
    if c.a<0.003 {
        discard;
    }
    return output(c.rgb, heat, z, c.a);
}

@fragment fn fx(i: FxVary) -> Output {
    return effect_color(i);
}

@fragment fn cone_volume(i: FxVary) -> Output {
    return effect_color(i);
}
