fn cone(i: FxVary, e: Effect, zmax: f32) -> vec4f {
    let rd = normalize(i.w-f.eye.xyz);
    let end = min(distance(i.w, f.eye.xyz), zmax/max(-dot(rd, vec3f(f.view[0].z, f.view[1].z, f.view[2].z)), 0.01));
    let start = max(0., distance(e.origin.xyz, f.eye.xyz)-e.axis.w-e.origin.w);
    let step = max(0., end-start)/20.;
    var optical = 0.;
    let axis = normalize(e.axis.xyz);
    for (var j = 0;j<20;j++) {
        let w = f.eye.xyz+rd*(start+(f32(j)+0.5)*step);
        let rel = w-e.origin.xyz;
        let h = dot(axis, rel)/e.axis.w;
        if h>0. && h<1. {
            let r = length(rel-axis*h*e.axis.w)/max(0.001, h*e.origin.w);
            let wet = max(f.sun_dir.w,step(2.,f.weather.x));
            let mist = lattice_noise(w*3.7+vec3f(0., f.eye.w, 0.));
            let streak = lattice_noise(vec3f((w.x-w.y*0.18)*24.,w.y*1.7+f.eye.w*13.,w.z*18.));
            optical+=step*(0.83+0.34*mist+wet*0.42*smoothstep(0.64,0.89,streak))*(1.-smoothstep(0.58, 1., r))*exp(-3.*h)*(0.3+0.7*lattice_fbm(w*1.4+f.eye.w*0.12));
        }
    }
    let g = 0.58;
    let mie = (1.-g*g)/pow(max(0.05, 1.+g*g+2.*g*dot(rd, axis)), 1.5);
    return vec4f(e.color.rgb*(0.25+mie), 1.-exp(-optical*e.color.a));
}

fn rain_streak(i: FxVary, e: Effect) -> vec4f {
    let glint = exp(-9.*i.local.x*i.local.x)*(1.-smoothstep(0.18, 1., abs(i.local.y)));
    var scatter = f.horizon.rgb+f.sun.rgb*0.1;
    for (var j=0u; j<arrayLength(&lights); j++) {
        let l = lights[j];
        let delta = i.w-l.pr.xyz;
        let d = length(delta);
        let spot = select(1., smoothstep(l.dc.w,l.dc.w+0.08,dot(delta/max(0.001,d),l.dc.xyz)),any(l.dc.xyz!=vec3f(0)));
        scatter+=l.ci.rgb*l.ci.w*spot*max(0.,1.-d/max(0.001,l.pr.w))/(1.+d*d);
    }
    return vec4f(e.color.rgb*(0.4+scatter), glint*e.color.a);
}
