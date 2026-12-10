fn radical(i: u32) -> f32 {
    return f32(reverseBits(i))*2.3283064365386963e-10;
}

fn half_dir(n: vec3f, j: u32, r: f32, count: u32) -> vec3f {
    let a = r*r;
    let phi = 6.2831853*f32(j)/f32(count);
    let v = radical(j);
    let ct = sqrt((1.-v)/(1.+(a*a-1.)*v));
    let st = sqrt(max(0., 1.-ct*ct));
    let t = normalize(cross(select(vec3f(0, 0, 1), vec3f(1, 0, 0), abs(n.z)>0.99), n));
    return normalize(t*st*cos(phi)+cross(n, t)*st*sin(phi)+n*ct);
}

fn ibl_sample(d: vec3f) -> vec3f {
    // Preserve true 10:1-50:1 outdoor HDR sun contrast while preventing single-pixel fireflies.
    return min(max(sky_color(d, false, 0.).rgb, vec3f(0.0)), vec3f(64.0));
}

@fragment fn prefilter(i: Screen) -> @location(0) vec4f {
    let uv = i.uv*2.-1.;
    let dirs = array<vec3f, 6>(vec3f(1, -uv.y, -uv.x), vec3f(-1, -uv.y, uv.x), vec3f(uv.x, 1, uv.y), vec3f(uv.x, -1, -uv.y), vec3f(uv.x, -uv.y, 1), vec3f(-uv.x, -uv.y, -1));
    let n = normalize(dirs[u32(f.misc.y)]);
    let rough = f.misc.z;
    if rough<0.01 {
        return vec4f(ibl_sample(n), 1);
    }
    var sum = vec3f(0);
    var wt = 0.;
    for (var j = 0u;j<128u;j++) {
        let h = half_dir(n, j, rough, 128u);
        let l = reflect(-n, h);
        let nl = max(0., dot(n, l));
        sum+=ibl_sample(l)*nl;
        wt+=nl;
    }
    return vec4f(sum/max(wt, 0.001), 1);
}

@fragment fn integrate(i: Screen) -> @location(0) vec4f {
    let nv = max(i.uv.x, 0.001);
    let r = max(i.uv.y, 0.001);
    let n = vec3f(0, 0, 1);
    let v = vec3f(sqrt(1.-nv*nv), 0, nv);
    let k = r*r*0.5;
    var sum = vec2f(0);
    for (var j = 0u;j<128u;j++) {
        let h = half_dir(n, j, r, 128u);
        let l = reflect(-v, h);
        let nl = max(l.z, 0.);
        let vh = max(dot(v, h), 0.);
        if nl>0. {
            let vis = nl/(nl*(1.-k)+k)*nv/(nv*(1.-k)+k)*vh/max(h.z*nv, 0.0001);
            let fc = pow(1.-vh, 5.);
            sum+=vec2f(1.-fc, fc)*vis;
        }
    }
    return vec4f(sum/128., 0, 1);
}
