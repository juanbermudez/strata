@group(3) @binding(0) var source: texture_2d<f32>;
@group(3) @binding(1) var thermal: texture_2d<f32>;
@group(3) @binding(2) var bloom: texture_2d<f32>;
@group(3) @binding(3) var linear: sampler;
@group(3) @binding(4) var filtered_glare: texture_2d<f32>;
fn sample_src(uv: vec2f) -> vec3f {
    return textureSampleLevel(source, linear, uv, 0.0).rgb;
}

fn luma(c: vec3f) -> f32 {
    return dot(c, vec3f(0.2126, 0.7152, 0.0722));
}

fn downsample(i: Screen, first: bool) -> vec4f {
    let px = 0.5/vec2f(textureDimensions(source));
    var total = vec3f(0);
    var wt = 0.;
    var heat = 0.;
    for (var j = 0u;j<4u;j++) {
        let o = vec2f(f32(j&1u), f32(j>>1u))*2.-1.;
        var s = sample_src(i.uv+o*px);
        if first && f.optics.x!=1. {
            let peak = max(s.r,max(s.g,s.b));
            s*=max(0.,peak-1.8)/max(peak,0.001);
        }
        let w = 1./(1.+0.035*luma(s));
        total+=s*w;
        wt+=w;
        heat+=select(textureSampleLevel(source, linear, i.uv+o*px, 0.0).a, textureSampleLevel(thermal, linear, i.uv+o*px, 0.0).r, first)*0.25;
    }
    return vec4f(total/wt, heat);
}

@fragment fn extract(i: Screen) -> @location(0) vec4f {
    return downsample(i, true);
}

@fragment fn down(i: Screen) -> @location(0) vec4f {
    return downsample(i, false);
}

fn iron(h: f32) -> vec3f {
    var c = mix(vec3f(4, 2, 18), vec3f(20, 8, 58), smoothstep(0., 0.16, h));
    c = mix(c, vec3f(76, 14, 108), smoothstep(0.16, 0.38, h));
    c = mix(c, vec3f(181, 38, 88), smoothstep(0.38, 0.62, h));
    c = mix(c, vec3f(239, 104, 20), smoothstep(0.62, 0.76, h));
    c = mix(c, vec3f(255, 214, 54), smoothstep(0.76, 0.89, h));
    c = mix(c, vec3f(255, 254, 242), smoothstep(0.89, 0.98, h))/255.;
    return select(pow((c+0.055)/1.055, vec3f(2.4)), c/12.92, c<=vec3f(0.04045));
}
// Quality edge search with subpixel blending. Estimate contrast in perceptual luminance.
fn edge_luma(uv: vec2f) -> f32 {
    return sqrt(max(luma(sample_src(uv)), 0.));
}

fn filtered(uv: vec2f) -> vec3f {
    let px = 1./f.viewport.xy;
    let dx = vec2f(px.x, 0);
    let dy = vec2f(0, px.y);
    let m = edge_luma(uv);
    let n = edge_luma(uv-dy);
    let s = edge_luma(uv+dy);
    let w = edge_luma(uv-dx);
    let e = edge_luma(uv+dx);
    let hi = max(m, max(max(n, s), max(w, e)));
    let lo = min(m, min(min(n, s), min(w, e)));
    let contrast = hi-lo;
    if contrast<max(0.0312, hi*0.125) {
        return sample_src(uv);
    }
    let nw = edge_luma(uv-dx-dy);
    let ne = edge_luma(uv+dx-dy);
    let sw = edge_luma(uv-dx+dy);
    let se = edge_luma(uv+dx+dy);
    let horiz = abs(nw+sw-2.*w)+2.*abs(n+s-2.*m)+abs(ne+se-2.*e);
    let vert = abs(nw+ne-2.*n)+2.*abs(w+e-2.*m)+abs(sw+se-2.*s);
    let horizontal = horiz>=vert;
    let a = select(w, n, horizontal);
    let b = select(e, s, horizontal);
    let negative = abs(a-m)>=abs(b-m);
    let neighbor = select(b, a, negative);
    let normal = select(dx, dy, horizontal)*select(1., -1., negative);
    let tangent = select(dy, dx, horizontal);
    let average = (m+neighbor)*0.5;
    let threshold = abs(m-neighbor)*0.25;
    let base = uv+normal*0.5;
    var left = 1.;
    var right = 1.;
    var dl = edge_luma(base-tangent)-average;
    var dright = edge_luma(base+tangent)-average;
    let steps = array<f32, 9>(1.5, 2., 2., 2., 2., 2., 2., 4., 8.);
    for (var j = 0;j<9;j++) {
        if abs(dl)<threshold {
            left+=steps[j];
            dl = edge_luma(base-left*tangent)-average;
        }
        if abs(dright)<threshold {
            right+=steps[j];
            dright = edge_luma(base+right*tangent)-average;
        }
        if abs(dl)>=threshold && abs(dright)>=threshold {
            break;
        }
    }
    let residual = select(dright, dl, left<right);
    let edge = select(0., 0.5-min(left, right)/(left+right), (residual<0.)!=(m-average<0.));
    let local = (2.*(n+s+w+e)+nw+ne+sw+se)/12.;
    let fraction = smoothstep(0., 1., abs(local-m)/contrast);
    return sample_src(uv+normal*max(edge, 0.75*fraction*fraction));
}

@fragment fn glare_filter(i: Screen) -> @location(0) vec4f {
    let uv = i.uv;
    var glow = vec3f(0);
    for (var j = 0;j<4;j++) {
        let b = textureSampleLevel(bloom, linear, uv, f32(j)).rgb;
        glow+=max(b-select(0.,0.28,f.optics.x==1.),vec3f(0))*(0.14+0.075*f32(j));
    }
    var streak = vec3f(0);
    for (var j = 1;j<=6;j++) {
        let off = vec2f(f32(j*j)*2./f.viewport.x, 0);
        streak+=max(vec3f(0), (textureSampleLevel(bloom, linear, uv+off, 2.0).rgb+textureSampleLevel(bloom, linear, uv-off, 2.0).rgb)*0.5-select(0.,0.65,f.optics.x==1.))*(7.-f32(j))/21.;
    }
    return vec4f(glow*f.lens.y+streak*f.lens.z, 1.);
}

@fragment fn post(i: Screen) -> @location(0) vec4f {
    let uv = i.uv;
    let r = uv-0.5;
    let ca = r*dot(r, r)*f.lens.w;
    var c = filtered(uv);
    c+=vec3f(sample_src(uv+ca).r-sample_src(uv).r, 0, sample_src(uv-ca).b-sample_src(uv).b);
    c = max(c, vec3f(0));
    c = (c+textureSampleLevel(filtered_glare, linear, uv, 0.).rgb)*f.optics.y;
    let avg = luma(textureSampleLevel(bloom, linear, uv, 3.0).rgb);
    let gain = f.optics.z/clamp(0.12+avg, 0.18, 1.8);
    if f.optics.x<0.5 {
        c = pow(max(vec3f(0), aces(c)-0.00042), vec3f(1.04));
    } else if f.optics.x<1.5 {
        let d = length(vec2f(min(abs(uv.x-0.31), abs(uv.x-0.69))*1.6, r.y));
        c = vec3f(0.16, 0.93, 0.27)*(1.-exp(-luma(c)*gain*3.))*(1.-smoothstep(0.39, 0.57, d))*(0.96+0.06*noise(vec3f(i.pos.xy, f.eye.w)));
    } else {
        // Estimate the operating range using only radiometric samples.
        var mean = 0.;
        var square = 0.;
        for (var j = 0u;j<16u;j++) {
            let meter = (vec2f(f32(j%4u), f32(j/4u))+0.5)*0.25;
            let heat = textureSampleLevel(bloom, linear, meter, 3.0).a;
            mean+=heat/16.;
            square+=heat*heat/16.;
        }
        let span = clamp(0.55+2.8*sqrt(max(0., square-mean*mean)), 0.55, 1.35);
        let black = clamp(mean*0.13, 0.01, 0.08);
        let h = clamp((textureSampleLevel(thermal, linear, uv, 0.0).r-black)*f.optics.z/span, 0., 1.);
        c = select(vec3f(h*h), iron(h), f.optics.x>2.5);
        if f.optics.w>0. {
            c*=1.-0.85*(1.-smoothstep(0., 0.035, abs(uv.y-f.optics.w)));
        }
    }
    return vec4f(c*(1.-f.lens.x*smoothstep(0.25, 0.72, length(r))), 1);
}

@fragment fn copy_color(i: Screen) -> @location(0) vec4f {
    return vec4f(sample_src(i.uv), 1);
}
