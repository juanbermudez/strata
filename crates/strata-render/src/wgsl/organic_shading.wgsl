struct OrganicMat256B {
    model: vec4f,
    tint: vec4f,
    optics: vec4f,
    scatter: vec4f,
    detail: vec4f,
    pigment: vec4f,
    fiber: vec4f,
    shells: vec4f,
    groom: vec4f,
    coverage: vec4f,
    iris: vec4f,
    sclera: vec4f,
    wet: vec4f,
    fiber_ms: vec4f,
    reserved0: vec4f,
    reserved1: vec4f,
}

struct OrganicDraw64 {
    indices: vec4u,
    state: vec4f,
    wrinkles: vec4f,
    coat: vec4f,
}

@group(1) @binding(0) var<uniform> mat: OrganicMat256B;
@group(1) @binding(1) var albedo_alpha: texture_2d<f32>;
@group(1) @binding(2) var normal_map: texture_2d<f32>;
@group(1) @binding(3) var orm_thick: texture_2d<f32>;
@group(1) @binding(4) var aux_a: texture_2d<f32>;
@group(1) @binding(5) var aux_b: texture_2d<f32>;
@group(1) @binding(6) var surf_sampler: sampler;
@group(1) @binding(8) var shading_luts: texture_2d_array<f32>;
@group(2) @binding(4) var<storage, read> draw_rows: array<OrganicDraw64>;

struct Surface {
    @invariant @builtin(position) pos: vec4f,
    @location(0) world: vec3f,
    @location(1) n: vec3f,
    @location(2) t: vec4f,
    @location(3) uv: vec2f,
    @location(4) surface: vec4f,
    @location(5) @interpolate(flat) index: u32,
    @location(6) root_uv: vec2f,
    @location(7) strand: vec4f,
}

fn unit3(a: vec3f) -> vec3f {
    return a * inverseSqrt(max(dot(a,a), 1e-10));
}

fn vertex_surface(v: Vertex, index: u32) -> Surface {
    let i = draw_rows[index].indices.x;
    let w = transform(poses[i], v.pos);
    let b = mesh_at(v, i, w);
    return Surface(b.pos, w, b.n, b.t, v.uv, v.surface, index, v.uv, vec4f(b.t.xyz,0.));
}

@vertex fn vs(v: Vertex, @builtin(instance_index) index: u32) -> Surface {
    return vertex_surface(v,index);
}

@vertex fn vs_shadow(v: Vertex, @builtin(instance_index) index: u32) -> Surface {
    var o = vertex_surface(v,index);
    o.pos = shadow_alpha_at(v, vec4f(o.world,1)).pos;
    return o;
}

@vertex fn vs_card(v: Vertex, @location(5) root_uv: vec2f, @location(6) comb_dir: vec2f,
                   @location(7) groom_data: vec4f, @builtin(instance_index) index: u32) -> Surface {
    var o = vertex_surface(v,index);
    o.root_uv = root_uv;
    let b = cross(o.n,o.t.xyz)*o.t.w;
    let comb = select(vec2f(0,1),comb_dir,dot(comb_dir,comb_dir)>0.0001);
    o.strand = vec4f(unit3(o.t.xyz*comb.x + b*comb.y + o.n*groom_data.x*0.1),groom_data.y);
    return o;
}

@vertex fn vs_shell(v: Vertex, @builtin(instance_index) index: u32) -> Surface {
    let row = draw_rows[index];
    let pose = poses[row.indices.x];
    let soak = row.state.y;
    let level = f32(row.indices.y) / max(1.,f32(row.indices.z));
    let h = level * mat.shells.z * v.surface.y * row.coat.y * (1.-0.3*soak);
    let flow = textureSampleLevel(aux_a,surf_sampler,v.uv,0.).xy*2.-1.;
    let b = cross(v.normal,v.tangent.xyz)*v.tangent.w;
    let comb = (v.tangent.xyz*flow.x + b*flow.y)*mat.groom.y*(1.+mat.groom.x*soak);
    let droop = mat.shells.w * row.coat.z * mix(1.,mat.wet.w,soak);
    let world_from_local = transpose(mat3x3f(pose.r0.xyz,pose.r1.xyz,pose.r2.xyz));
    let g_local = unit3(-pose.r1.xyz);
    var shell = v;
    shell.pos = v.pos + v.normal*h + (comb + droop*g_local)*h*h;
    var o = vertex_surface(shell,index);
    o.strand = vec4f(unit3(world_from_local*(v.normal + 2.*h*(comb + droop*g_local))),level);
    return o;
}

fn dither_should_discard(s: Surface) -> bool {
    let fade = draw_rows[s.index].coat.x;
    let u = ign(s.pos.xy);
    return select(u < -fade, u >= fade, fade > 0.);
}

@fragment fn depth_steady() {}

@fragment fn depth_dither(s: Surface) {
    if dither_should_discard(s) { discard; }
}

@fragment fn depth_alpha_fs(s: Surface) {
    if textureSample(albedo_alpha,surf_sampler,s.uv).a < mat.tint.a { discard; }
}

@fragment fn depth_alpha_dither(s: Surface) {
    let a = textureSample(albedo_alpha,surf_sampler,s.uv).a;
    if a < mat.tint.a || dither_should_discard(s) { discard; }
}

fn normal_xy(rg: vec2f) -> vec3f {
    let xy = rg*2.-1.;
    return unit3(vec3f(xy,sqrt(max(0.,1.-dot(xy,xy)))));
}

fn tbn(s: Surface) -> mat3x3f {
    let n = unit3(s.n);
    let t = unit3(s.t.xyz - n*dot(n,s.t.xyz));
    return mat3x3f(t,cross(n,t)*s.t.w,n);
}

fn variance(n: vec3f) -> f32 {
    let x = dpdx(n);
    let y = dpdy(n);
    return dot(x,x)+dot(y,y);
}

fn lut_sample(uv: vec2f, layer: i32) -> vec3f {
    return textureSampleLevel(shading_luts,clamp_sampler,uv,layer,0.).rgb;
}

fn fresnel(c: f32, f0: f32) -> f32 {
    let x = 1.-saturate(c);
    return f0 + (1.-f0)*x*x*x*x*x;
}

fn ggx(n: vec3f, v: vec3f, l: vec3f, rough: f32, f0: f32) -> f32 {
    let h = unit3(l+v);
    let nv = max(dot(n,v),0.001);
    let nl = saturate(dot(n,l));
    let nh = saturate(dot(n,h));
    let a2 = max(rough*rough*rough*rough,1e-6);
    let d = 1.-nh*nh+nh*nh*a2;
    let vis = 0.5/max(nl*sqrt(nv*nv*(1.-a2)+a2)+nv*sqrt(nl*nl*(1.-a2)+a2),1e-5);
    return nl*vis*fresnel(dot(v,h),f0)*a2/(3.14159265*d*d);
}

fn reflection_ibl(n: vec3f, v: vec3f, rough: f32, f0: f32) -> vec3f {
    let ab = lut_sample(vec2f(saturate(dot(n,v)),rough),0).rg;
    return textureSampleLevel(env,clamp_sampler,reflect(-v,n),rough*5.).rgb*(f0*ab.x+ab.y)*f.landscape.z;
}

fn wet_finish(base: vec3f, s: Surface, n: vec3f, v: vec3f, sun: vec3f, aa: f32, alpha: f32) -> Output {
    let state = draw_rows[s.index].state;
    var c = base * (1.-mat.wet.y*state.y);
    if state.x > 0. {
        let rough = sqrt(sqrt(0.0001+aa));
        let water = 0.0204;
        let coat = sun*ggx(n,v,f.sun_dir.xyz,rough,water) + reflection_ibl(n,v,rough,water);
        let retained = (1.-fresnel(dot(n,v),water))*(1.-fresnel(abs(dot(n,f.sun_dir.xyz)),water));
        c = mix(c, c*retained + coat,state.x);
    }
    return output(min(c,vec3f(65504.)),0.,0.,alpha);
}

fn skin(s: Surface) -> Output {
    let row = draw_rows[s.index];
    let pigment = textureSample(albedo_alpha,surf_sampler,s.uv).rgb * mat.tint.rgb;
    let orm = textureSample(orm_thick,surf_sampler,s.uv);
    let a = textureSample(aux_a,surf_sampler,s.uv);
    let wrinkle = normal_xy(textureSample(aux_b,surf_sampler,s.uv).rg);
    let base = normal_xy(textureSample(normal_map,surf_sampler,s.uv).rg);
    let weight = saturate(dot(a.rgb,row.wrinkles.xyz)*mat.detail.x);
    let folded = blend_rnm(base,normalize(mix(vec3f(0,0,1),wrinkle,weight)));
    let view = f.eye.xyz-s.world;
    let pores = sample_micro_detail(s.uv*48.,0.);
    let fade = 1.-smoothstep(mat.detail.z,mat.detail.w,length(view));
    let n = unit3(tbn(s)*blend_rnm(folded,normalize(vec3f(pores.xy*mat.detail.y*fade,1.))));
    let aa = min(mat.optics.w*variance(n),0.16);
    let fallback = sqrt(variance(unit3(s.n))/max(variance(s.world),1e-10))*0.001;
    let curvature = saturate(select(s.surface.z,fallback,s.surface.z==0.)*mat.scatter.w);
    let l = f.sun_dir.xyz;
    let v = unit3(view);
    let nl = dot(n,l);
    let penner = lut_sample(vec2f(nl*0.5+0.5,curvature),1);
    let transmission = s.surface.w*a.a*mat.scatter.rgb*max(-nl,0.);
    let ao = sample_ao_contact(s.pos.xy);
    let sun = f.sun.rgb * shadow_visibility_fast(s.world,distance_z(s.world))*ao.y;
    let ambient = ambient_irradiance(n,ground_at(s.world))*gtao_multibounce(orm.r*s.surface.x*ao.x,pigment);
    let r = clamp(orm.g*mat.optics.x*mix(1.,mat.wet.z,row.state.y),0.08,1.);
    let rough = sqrt(sqrt(r*r*r*r+aa));
    let sebum = sqrt(sqrt(0.0625*r*r*r*r+aa));
    let spec = mix(ggx(n,v,l,rough,mat.optics.z),ggx(n,v,l,sebum,mat.optics.z),orm.b);
    let c = pigment*(ambient + sun*(penner+transmission))*0.31830989 +
            sun*spec + reflection_ibl(n,v,mix(rough,sebum,orm.b),mat.optics.z)*ao.x;
    return wet_finish(c,s,n,v,sun,aa,1.);
}

fn fiber_bcsdf(t: vec3f, v: vec3f, l: vec3f, sigma_a: vec3f, aa: f32, state: vec4f) -> vec3f {
    let sl = clamp(dot(t,l),-1.,1.);
    let sv = clamp(dot(t,v),-1.,1.);
    let theta = vec2f(asin(sl),asin(sv));
    let half_angle = (theta.x+theta.y)*0.5;
    let cos_d = max(0.05,cos(0.5*(theta.x-theta.y)));
    let cos_phi = clamp(dot(unit3(l-sl*t),unit3(v-sv*t)),-1.,1.);
    let cos_half = sqrt(0.5+0.5*cos_phi);
    let shifts = vec3f(-2.,1.,4.)*mat.pigment.z;
    let delta = vec3f(half_angle)-shifts;
    let beta = mat.pigment.w*mix(1.,mat.wet.z,state.y);
    let b2 = max(vec3f(0.0001),vec3f(1.,0.25,4.)*beta*beta+aa);
    let m = exp(-0.5*delta*delta/b2)*inverseSqrt(6.2831853*b2);
    let eta = sqrt(1.55*1.55-1.+cos_d*cos_d)/cos_d;
    let h = cos_half/max(2.-2./eta,0.5);
    let path = 2.*sqrt(max(0.,1.-h*h/(eta*eta)))/max(0.5,cos_d);
    let trans = exp(-sigma_a*path);
    let fr = fresnel(cos_d*cos_half,mat.optics.z);
    let ft = fresnel(cos_d,mat.optics.z);
    let width = max(0.01,mat.fiber.x*mat.fiber.x+aa);
    let r = m.x*fr*0.25*cos_half;
    let tt = m.y*(1.-ft)*(1.-ft)*trans*exp(-(1.+cos_phi)/width)*inverseSqrt(6.2831853*width);
    let trt = m.z*(1.-ft)*(1.-ft)*ft*trans*trans*exp(-(1.-cos_phi)/(2.*width))*inverseSqrt(12.566371*width);
    let damp = mat.fiber.z*(1.-cos_d);
    return (vec3f(r)+tt+trt)*(1.-damp*(1.-state.x));
}

fn hair(s: Surface, shell: bool, card: bool) -> Output {
    let row = draw_rows[s.index];
    let strip = textureSample(albedo_alpha,surf_sampler,s.uv);
    let root = select(strip.rgb,textureSample(albedo_alpha,surf_sampler,s.root_uv).rgb,card);
    let orm = textureSample(orm_thick,surf_sampler,select(s.uv,s.root_uv,card));
    let a = textureSample(aux_a,surf_sampler,s.uv);
    let b = textureSample(aux_b,surf_sampler,s.uv);
    let n = unit3(tbn(s)*normal_xy(textureSample(normal_map,surf_sampler,s.uv).rg));
    let clump = mat.groom.x*row.state.y;
    let t = unit3(mix(s.strand.xyz,tbn(s)[0],clump*0.35));
    let beta_aa = min(0.25*variance(t),0.16);
    let aa = min(mat.optics.w*variance(n),0.16);
    let level = select(0.,s.strand.w,shell);
    let density = mix(b.r,a.b,clump)*mat.groom.z;
    let alpha = select(strip.a,saturate((density-level*0.65)*3.+0.5),shell);
    let sharpened = saturate((alpha-0.5)/max(fwidth(alpha),0.0001)+0.5);
    let pigment = mix(root,strip.rgb,s.strand.w)*mat.tint.rgb*(1.+0.15*level);
    let amount = -log(max(0.002,dot(root,vec3f(0.2126,0.7152,0.0722))));
    let c_eu = amount*(1.-orm.b)*mat.pigment.x;
    let c_pheo = amount*orm.b*mat.pigment.y;
    let sigma_a = c_eu*vec3f(0.419,0.697,1.370) + c_pheo*vec3f(0.187,0.400,1.050);
    let l = f.sun_dir.xyz;
    let v = unit3(f.eye.xyz-s.world);
    let spec = fiber_bcsdf(t,v,l,sigma_a,beta_aa,row.state);
    let scatter = lut_sample(vec2f(abs(dot(t,v)),0.25*amount),2);
    let ms = mat.fiber_ms.rgb*mat.fiber.y*scatter;
    let ao = sample_ao_contact(s.pos.xy);
    let sun = f.sun.rgb*shadow_visibility_fast(s.world,distance_z(s.world))*ao.y;
    let indirect = ambient_irradiance(n,ground_at(s.world))*orm.r*s.surface.x*ao.x;
    let ambient = mix(indirect,vec3f(dot(indirect,vec3f(0.2126,0.7152,0.0722))),mat.fiber.w);
    let c = sun*spec + (pigment+ms)*0.31830989*(ambient + sun*saturate(0.5+0.5*dot(n,l)));
    let coverage = select(alpha,sharpened,mat.coverage.x>0. && (shell || card));
    return wet_finish(c,s,n,v,sun,aa,coverage);
}

@fragment fn organic_skin(s: Surface) -> Output { return skin(s); }
@fragment fn organic_fur_base(s: Surface) -> Output {
    var o = hair(s,false,false);
    o.color.a = 1.;
    return o;
}
@fragment fn organic_shell(s: Surface) -> Output { return hair(s,true,false); }
@fragment fn organic_card(s: Surface) -> Output { return hair(s,false,true); }

fn cutout(s: Surface, fringe: bool) -> Output {
    let a = textureSample(albedo_alpha,surf_sampler,s.uv).a;
    var o = hair(s,false,true);
    if fringe {
        if a <= mat.groom.w || a >= mat.tint.a { discard; }
        o.color = vec4f(o.color.rgb*a,a);
    } else {
        if a < mat.tint.a { discard; }
        o.color.a = 1.;
    }
    return o;
}

@fragment fn organic_card_core(s: Surface) -> Output { return cutout(s,false); }
@fragment fn organic_card_fringe(s: Surface) -> Output { return cutout(s,true); }

@fragment fn organic_skin_dither(s: Surface) -> Output {
    let o = skin(s);
    if dither_should_discard(s) { discard; }
    return o;
}

@fragment fn organic_fur_base_dither(s: Surface) -> Output {
    var o = hair(s,false,false);
    if dither_should_discard(s) { discard; }
    o.color.a = 1.;
    return o;
}

@fragment fn organic_card_dither(s: Surface) -> Output {
    let o = hair(s,false,true);
    if dither_should_discard(s) { discard; }
    return o;
}

@fragment fn organic_card_core_dither(s: Surface) -> Output {
    let o = cutout(s,false);
    if dither_should_discard(s) { discard; }
    return o;
}

@fragment fn organic_card_fringe_dither(s: Surface) -> Output {
    let o = cutout(s,true);
    if dither_should_discard(s) { discard; }
    return o;
}
