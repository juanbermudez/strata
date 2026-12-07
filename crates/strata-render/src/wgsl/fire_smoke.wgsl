fn cloud(i: FxVary, e: Effect) -> vec4f {
    let kind = i32(e.param.x);
    var p = i.local.xy;
    if kind==3 {
        p.x*=1.+max(p.y, 0.)*1.8;
        p.y = p.y*0.82+0.12;
    }
    let seed = e.origin.xyz*7.1;
    let t = e.param.y;
    var density = 0.;
    var glow = 0.;
    for (var j = 0;j<8;j++) {
        let z = (f32(j)+0.5)*0.25-1.;
        let q = vec3f(p, z);
        let n = lattice_fbm(q*2.6+seed+vec3f(0, -t*0.8, 0)+0.7*lattice_noise(q*3.+t));
        let d = max(0., 1.-length(q)+0.87*(n-0.52));
        density+=d*0.37;
        glow+=d*d*(0.4+n)*0.65;
    }
    let border = 1.-smoothstep(0.86, 1., max(abs(i.local.x), abs(i.local.y)));
    let a = (1.-exp(-density*3.5))*e.color.a*border;
    if kind==4||kind==5 {
        var illum = f.horizon.rgb+f.sun.rgb*(0.06+0.13*max(0., p.y));
        for (var j = 0u;j<arrayLength(&lights);j++) {
            let l = lights[j];
            let dist = distance(i.w, l.pr.xyz);
            illum+=l.ci.rgb*l.ci.w*max(0., 1.-dist/max(l.pr.w, 0.001))/(1.+dist*dist);
        }
        return vec4f(e.color.rgb*illum*exp(-density), a);
    }
    return vec4f(e.color.rgb*(vec3f(1.8, 0.14, 0.012)+vec3f(4.5, 2., 0.25)*glow+vec3f(1.5, 3., 2.)*glow*glow), a);
}
