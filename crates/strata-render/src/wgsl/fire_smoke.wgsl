fn cloud(i: FxVary, e: Effect) -> vec4f {
    let kind = i32(e.param.x);
    var p = i.local.xy;
    let r = length(p);
    if kind==16 {
        let ring = exp(-pow((r-0.82)*14.,2.));
        return vec4f(e.color.rgb*(1.+ring), e.color.a*ring);
    }
    if kind==15 {
        let a = atan2(p.y,p.x+0.00001);
        let spokes = pow(abs(cos(a*3.+e.param.y)), 14.);
        let burst = exp(-r*(9.-5.5*spokes));
        return vec4f(e.color.rgb*(2.+burst*8.), burst*e.color.a*(1.-smoothstep(0.70,1.,r)));
    }
    if kind==14 {
        let u = i.uv.y;
        let shock = abs(fract(u*4.-0.08*sin(f.eye.w*28.))-0.5)*2.;
        let width = 0.22+0.4*shock+0.20*u;
        let column = exp(-4.*p.x*p.x/(width*width));
        let diamonds = exp(-7.*abs(abs(p.x)-0.24*shock));
        return vec4f(e.color.rgb*(1.5+diamonds*3.)+vec3f(1.4)*column, column*e.color.a*smoothstep(0.,0.25,u)*(1.-smoothstep(0.94,1.,u)));
    }
    if kind==3 {
        p.x*=1.+max(p.y, 0.)*1.8;
        p.y = p.y*0.82+0.12;
    }
    let seed = e.origin.xyz*7.1;
    let t = e.param.y;
    var transmission = 1.;
    var radiance = vec3f(0);
    let smoke = kind==4 || kind==5;
    for (var j = 0; j<10; j++) {
        let q = vec3f(p, 1.-(f32(j)+0.5)*0.2);
        let advected = q*2.9+seed-vec3f(0,t*1.5,0);
        let warp = lattice_noise(advected*0.72)*2.6;
        let turbulence = lattice_fbm(advected+warp);
        let depth = 0.82-length(q)+(turbulence-0.5)*1.35;
        let optical = clamp(depth*2.8,0.,0.86);
        if !smoke {
            // A cooler, absorbing skin in front of narrow incandescent pockets.
            let fuel = clamp(depth*0.95+(turbulence-0.32)*1.2-t*0.42,0.,1.);
            let rim = mix(vec3f(0.065,0.012,0.009),vec3f(0.88,0.061,0.01),smoothstep(0.12,0.52,fuel));
            let flame = mix(rim,vec3f(3.7,0.72,0.055),smoothstep(0.47,0.81,fuel));
            let hot = mix(flame,vec3f(7.5,5.5,2.9),smoothstep(0.79,0.98,fuel));
            radiance+=transmission*optical*hot;
        }
        transmission*=1.-optical;
    }
    let border = 1.-smoothstep(0.45,1.,r);
    let a = (1.-transmission)*e.color.a*border;
    if smoke {
        var illum = f.horizon.rgb+f.sun.rgb*(0.06+0.13*max(0., p.y));
        for (var j = 0u;j<arrayLength(&lights);j++) {
            let l = lights[j];
            let dist = distance(i.w, l.pr.xyz);
            illum+=l.ci.rgb*l.ci.w*max(0., 1.-dist/max(l.pr.w, 0.001))/(1.+dist*dist);
        }
        return vec4f(e.color.rgb*illum*(0.17+0.51*transmission+0.25*smoothstep(-0.6,0.7,p.y)), a);
    }
    return vec4f(e.color.rgb*radiance/max(0.001,1.-transmission), a);
}
