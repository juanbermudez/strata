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
            optical+=step*(1.-smoothstep(0.58, 1., r))*exp(-3.*h)*(0.3+0.7*lattice_fbm(w*1.4+f.eye.w*0.12));
        }
    }
    let g = 0.58;
    let mie = (1.-g*g)/pow(max(0.05, 1.+g*g+2.*g*dot(rd, axis)), 1.5);
    return vec4f(e.color.rgb*(0.25+mie), 1.-exp(-optical*e.color.a));
}
