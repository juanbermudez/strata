fn ribbon(i: FxVary, e: Effect) -> vec4f {
    let k = i32(e.param.x);
    let x = abs(i.local.x);
    if k==7 {
        let body = (1.-smoothstep(0.72, 1., x))*(1.-smoothstep(0.8, 1., abs(i.local.y)));
        return vec4f(e.color.rgb*vec3f(0.9, 0.51, 0.14)*(0.2+pow(max(0., 1.-abs(i.local.y-0.2)), 8.)*2.), body);
    }
    let rings = select(0., pow(max(0., cos(i.uv.y*110.)), 12.), k==10);
    let a = exp(-x*x*mix(8., 1., rings));
    return vec4f(e.color.rgb*(0.7+3.*a+rings), e.color.a*a*(1.-smoothstep(0.94, 1., abs(i.local.y))));
}

fn effect_color(i: FxVary) -> Output {
    let e = effects[i.index];
    let k = i32(e.param.x);
    if f.misc.x==1. && i.w.y<f.horizon.w {
        discard;
    }
    let z = distance_z(i.w);
    let uv = i.pos.xy/f.viewport.xy;
    let scene_z = textureSampleLevel(depths, clamp_sampler, uv, 0.0).g;
    var c: vec4f;
    var heat = 0.12;
    if k==0 {
        c = shield_surface(i, e);
    } else if k==1 {
        c = cone(i, e, scene_z);
    } else if k<6 {
        c = cloud(i, e);
        heat = select(select(0.18, 0.015, k==5), 0.96, k<4);
    } else {
        c = ribbon(i, e);
        heat = select(0.94, 0.11, k==7||k==8||k==12);
    }
    if k!=1 && f.misc.x!=1. {
        c.a*=clamp((scene_z-z)/max(0.06, e.origin.w*0.15), 0., 1.);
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
