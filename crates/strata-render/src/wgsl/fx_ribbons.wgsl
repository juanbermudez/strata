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

// Light bent by one wall of a thin shell of squeezed air. `b` is how far the ray passes from the
// middle. The path through the shell is sqrt(R2-b2) - sqrt(r2-b2), and light bends by its slope.
fn wall_bend(b: f32, outer: f32, inner: f32) -> f32 {
    let soft = outer*outer*0.014;
    let slope = b/sqrt(max(outer*outer-b*b, 0.)+soft);
    if b >= inner { return -slope * (1. - smoothstep(inner, outer, b)); }
    return b/sqrt(max(inner*inner-b*b, 0.)+soft) - slope;
}

// Threads of plasma across the sheet: staggered rows, each thread along the electric field.
fn plasma_threads(n: vec3f, axis: vec3f, radius: f32, cell: f32, seed: f32) -> f32 {
    let side = normalize(cross(axis, select(vec3f(0, 1, 0), vec3f(1, 0, 0), abs(axis.y)>0.95)));
    let along = cross(side, axis);
    let forward = max(dot(n, axis), 0.05);
    let at = vec2f(atan2(dot(n, side), forward), asin(clamp(dot(n, along), -1., 1.)))*radius;
    // Neighbouring rows sit half a gap apart, with every thread off its mark by its own amount.
    let column = floor(at.x/cell);
    let own = lattice_noise(vec3f(column*3.17, seed, 1.7));
    let long = cell*(2.2+4.5*own);
    let y = at.y/long+0.5*fract(column*0.5)*2.+own*5.;
    let row = floor(y);
    let wild = lattice_noise(vec3f(column*1.37+seed, row*2.71, seed*3.1)*1.9);
    // A discharge steps from side to side. Small jogs on large ones, no two alike.
    let run = vec3f(at.y/cell, column*5.3+row*2.1, seed);
    let jog = (lattice_noise(run*vec3f(0.8, 1., 1.))-0.5)*0.75+(lattice_noise(run*vec3f(3.1, 1., 1.))-0.5)*0.34;
    let x = fract(at.x/cell)-0.5+jog;
    let blur = fwidth(at.x/cell);
    let width = max(0.022, blur*0.55);
    let taper = smoothstep(0., 0.3, fract(y))*(1.-smoothstep(0.55, 1., fract(y)));
    // Few are bright, most are faint.
    let power = pow(smoothstep(0.42, 0.9, wild), 2.4);
    let line = exp(-x*x/(width*width))*0.022/width+0.055*exp(-x*x*14.);
    return line*taper*power*7.;
}

fn pressure_front(i: FxVary, e: Effect, opaque_z: f32) -> FxSample {
    let reach = e.origin.w;
    let axis = e.axis.xyz;
    let rim = e.axis.w;
    let age = e.param.y;
    let eye = f.eye.xyz-e.origin.xyz;
    let rd = normalize(i.w-f.eye.xyz);
    let mid = -dot(eye, rd);
    let closest = eye+rd*mid;
    let b2 = dot(closest, closest);
    if b2 >= reach*reach { return FxSample(vec4f(0.), 0.); }
    let half_chord = sqrt(reach*reach-b2);
    let inner = max(reach-e.color.a, reach*0.5);
    // Real fronts are never a clean ball. Wander the edge and let parts of it fade.
    let edge = normalize(closest+axis*0.001);
    let wander = lattice_fbm(edge*4.3+vec3f(e.origin.x, age*1.6, 0.))-0.5;
    let bend = clamp(wall_bend(sqrt(b2)*(1.+0.045*wander), reach, inner), -2., 2.)
        *smoothstep(-0.22, 0.16, wander+0.05);
    var offset = vec3f(0.);
    var shade = 0.;
    var light = 0.;
    var mist = 0.;
    for (var wall = 0; wall < 2; wall++) {
        let t = mid+select(half_chord, -half_chord, wall==0);
        if t < 0.05 { continue; }
        let p = eye+rd*t;
        let n = p/reach;
        let z = distance_z(f.eye.xyz+rd*t);
        let seen = smoothstep(0., 0.35, opaque_z-z);
        // The rim frays, because the beam that lights the sheet fades towards its edge.
        let ragged = 0.10*(lattice_noise(n*7.+age*2.)-0.5);
        let cap = smoothstep(rim, mix(rim, 1., 0.45), dot(n, axis)+ragged)*seen;
        if cap <= 0. { continue; }
        // Turbulence wrinkles the front as it ages.
        let wrinkle = lattice_fbm(n*reach*1.1+vec3f(0., age*3., 0.))-0.5;
        let push = (bend*0.55+wrinkle*(0.35+age))*cap;
        offset += n*push;
        shade += bend*cap;
        if e.core.y > 0.001 {
            var threads = 0.;
            // New threads form nearer the source, one quarter wave at a time.
            for (var layer = 0; layer < 3; layer++) {
                let r = reach-f32(layer)*e.param.z;
                let gap = r*r-b2;
                if gap <= 0. { continue; }
                let q = eye+rd*(mid+select(sqrt(gap), -sqrt(gap), wall==0));
                threads += plasma_threads(q/r, axis, r, e.param.z, f32(layer)*7.3+e.origin.x)*(1.-0.27*f32(layer));
            }
            // The beam is strongest in its middle, and the air gives way in patches.
            let beam = smoothstep(rim, 1., dot(n, axis));
            let patches = smoothstep(0.50, 0.70, lattice_fbm(n*4.1+vec3f(e.origin.x, 0., reach))+0.13*beam);
            light += (threads*0.8+0.012)*cap*patches*beam*(0.3+1.6*beam);
        }
        let graze = min(1./max(abs(dot(n, rd)), 0.22), 4.5);
        mist += e.core.z*cap*graze*0.42*smoothstep(0.25, 0.8, lattice_fbm(n*reach*0.75+vec3f(3., age, 7.)));
    }
    // Seen from behind its own beam the sheet is thin and dim, and a pilot can look through it.
    light *= mix(0.09, 1., smoothstep(reach*0.6, reach*1.15, length(eye)));
    let glow = e.color.rgb*light*e.core.y;
    let brightness = clamp(1.+shade*0.16*e.core.x, 0.55, 1.6);
    let cover = clamp(mist, 0., 0.5);
    let fog = f.horizon.rgb*0.75+f.sun.rgb*0.12;
    let hot = clamp(light*e.core.y, 0., 1.);
    if f.misc.x != 1.0 && f.stage3b.w > 0.5 {
        let uv = i.pos.xy/max(f.viewport.xy, vec2f(1.));
        let far = distance_z(f.eye.xyz+rd*max(mid, 1.));
        let on_screen = vec2f(dot(offset, vec3f(f.view[0].x, f.view[1].x, f.view[2].x)),
            -dot(offset, vec3f(f.view[0].y, f.view[1].y, f.view[2].y)));
        let shift = on_screen*0.0075*e.core.x*clamp(18./max(far, 4.), 0.35, 1.6);
        let behind = textureSampleLevel(planar, clamp_sampler, clamp(uv+shift, vec2f(0.002), vec2f(0.998)), 0.).rgb;
        let strength = clamp((length(offset)*1.8+abs(shade))*e.core.x, 0., 1.);
        let alpha = max(max(strength, cover), hot);
        if alpha < 0.004 { return FxSample(vec4f(0.), 0.); }
        return FxSample(vec4f(mix(behind*brightness, fog, cover)+glow/max(alpha, 0.05), alpha), hot);
    }
    let alpha = clamp(max(cover, hot), 0., 1.);
    return FxSample(vec4f(mix(fog, glow, hot), alpha), hot);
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
    } else if k==17 {
        let front = pressure_front(i, e, scene_z);
        if front.color.a < 0.004 { discard; }
        return Output(front.color, vec4f(front.heat, FLEETING*step(0.25, front.heat), 0., front.color.a));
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
