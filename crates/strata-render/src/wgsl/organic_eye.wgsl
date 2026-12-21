fn iris_parallax(uv: vec2f, view: vec3f) -> vec2f {
    let eta = 1./mat.optics.y;
    let guard = 1.-eta*eta*(1.-view.z*view.z);
    if guard <= 0. || view.z <= 0. { return uv; }
    let depth = mat.iris.y*(1.+0.24*saturate(1.-dot(uv,uv)));
    return uv - view.xy*eta*depth/(mat.iris.x*max(sqrt(guard),0.001));
}

fn eye(s: Surface) -> Output {
    let row = draw_rows[s.index];
    let basis = tbn(s);
    let n = basis[2];
    let v = unit3(f.eye.xyz-s.world);
    let l = f.sun_dir.xyz;
    let dx = dpdx(s.uv);
    let dy = dpdy(s.uv);
    let aa = min(mat.optics.w*variance(n),0.16);
    let rough = sqrt(sqrt(0.03*0.03*0.03*0.03+aa));
    let sclera = textureSample(albedo_alpha,surf_sampler,s.uv).rgb;
    let uv = (s.uv-0.5)*3.;
    let p = iris_parallax(uv,transpose(basis)*v);
    let r = length(p);
    let pupil = mix(mat.iris.z,mat.iris.w,row.state.w);
    let radial = p/max(r,0.0001);
    let remap = 0.32+0.68*saturate((r-pupil)/(1.-pupil));
    let iris = textureSampleGrad(albedo_alpha,surf_sampler,0.5+radial*remap/3.,dx,dy).rgb;
    let key = (transpose(basis)*l).xy;
    let opposite = saturate(dot(-key,radial));
    let caustic = mat.sclera.y*opposite*opposite*smoothstep(pupil,1.,r);
    let limbal = 1.-0.75*smoothstep(1.-max(0.001,mat.sclera.x),1.,r);
    let disc = iris*limbal*(1.+caustic)*smoothstep(pupil-0.015,pupil+0.015,r);
    let nl = dot(n,l);
    let diffuse = mix(vec3f(saturate(nl)),lut_sample(vec2f(nl*0.5+0.5,0.55),1),mat.sclera.z);
    let rim = smoothstep(0.98,1.02,r);
    let pigment = mix(disc,sclera,rim)*mat.tint.rgb;
    let lid = smoothstep(0.25,1.4,uv.y+1.8*row.state.z);
    let ao = 1.-mat.sclera.w*saturate(lid+row.coat.w);
    let sun = f.sun.rgb*shadow_visibility_fast(s.world,distance_z(s.world));
    let ambient = ambient_irradiance(n,ground_at(s.world));
    let body = pigment*(ambient+sun*mix(vec3f(saturate(nl)),diffuse,rim))*0.31830989;
    let cornea = sun*ggx(n,v,l,rough,mat.optics.z)+reflection_ibl(n,v,rough,mat.optics.z);
    return output(min(vec3f(65504.),ao*(body*(1.-fresnel(dot(n,v),mat.optics.z))+cornea)),0.,0.,1.);
}

fn meniscus(s: Surface) -> Output {
    let n = unit3(s.n);
    let v = unit3(f.eye.xyz-s.world);
    let a = textureSample(albedo_alpha,surf_sampler,s.uv).a;
    let rough = specular_aa(n,0.04);
    let band = 1.-smoothstep(0.05,0.5,abs(s.uv.y-0.5));
    let alpha = band*a*(0.15+0.85*fresnel(dot(n,v),mat.optics.z));
    let sheen = reflection_ibl(n,v,rough,mat.optics.z)+f.sun.rgb*ggx(n,v,f.sun_dir.xyz,rough,mat.optics.z);
    return output(min(vec3f(65504.),sheen*alpha),0.,0.,alpha);
}

@fragment fn organic_eye(s: Surface) -> Output { return eye(s); }
@fragment fn organic_eye_film(s: Surface) -> Output { return meniscus(s); }

@fragment fn organic_eye_dither(s: Surface) -> Output {
    let o = eye(s);
    if dither_should_discard(s) { discard; }
    return o;
}

@fragment fn organic_eye_film_dither(s: Surface) -> Output {
    let o = meniscus(s);
    if dither_should_discard(s) { discard; }
    return o;
}
