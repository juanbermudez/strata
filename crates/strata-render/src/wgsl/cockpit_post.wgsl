@fragment fn cabin(i: Vary) -> @location(0) vec4f {
    return vec4f(tonemap_filmic(shade_core(i, false, textureSample(albedo, surf_sampler, i.uv)).color.rgb), 1);
}

@fragment fn cabin_hdr(i: Vary) -> @location(0) vec4f {
    return shade_core(i, false, textureSample(albedo, surf_sampler, i.uv)).color;
}

fn droplet_gradient(uv: vec2f, scale: vec2f, speed: f32) -> vec2f {
    let grid = uv*scale+vec2f(0, -f.eye.w*speed);
    let cell = floor(grid);
    let seed = noise(vec3f(cell, 5.7));
    let center = vec2f(0.24+0.52*seed, 0.32+0.37*noise(vec3f(cell, 11.)));
    let local = (fract(grid)-center)*vec2f(1.4, 0.86);
    let radius = 0.07+0.18*seed;
    let lens = 1.-smoothstep(radius*0.48, radius, length(local));
    return local*lens/max(radius, 0.01);
}

@fragment fn canopy(i: Vary) -> @location(0) vec4f {
    return canopy_transport(i, false);
}

// Transmission diagnostic: the reflected/glint driver is held at a fixed reference of 1 so only
// the transmitted exterior term depends on the substituted field.
@fragment fn canopy_diagnostic(i: Vary) -> @location(0) vec4f {
    return canopy_transport(i, true);
}

fn canopy_transport(i: Vary, fixed_glint: bool) -> vec4f {
    let uv = i.pos.xy/f.viewport.xy;
    let edge = smoothstep(0.12, 0.55, length(uv-0.5));
    let pane = vec2f(uv.x*f.viewport.x/f.viewport.y, uv.y);
    let pivot = (uv-vec2f(0.50, 1.05))*vec2f(f.viewport.x/f.viewport.y,1.);
    let angle = atan2(pivot.x, -pivot.y);
    let radius = length(pivot);
    let arc = smoothstep(0.12,0.17,radius)*(1.-smoothstep(0.94,0.96,radius));
    let behind = f.misc.y-angle;
    let wiped = arc*smoothstep(-1.12,-1.1,angle)*smoothstep(-0.012,0.012,behind);
    let film = wiped*exp(-max(0.,behind)*3.6);
    let water = f.misc.w*(1.-0.96*wiped);
    let drops = droplet_gradient(pane, vec2f(24, 19), 0.83)+0.45*droplet_gradient(pane, vec2f(66, 49), 0.24);
    let lane = floor(pane.x*24.);
    let stream = fract(pane.x*24.)-0.5-0.13*sin(pane.y*15.+lane)-0.06*sin(pane.y*29.+lane);
    let flow = smoothstep(0.2,0.74,noise(vec3f(lane,pane.y*3.-f.eye.w*0.54,1.)));
    let rivulet = flow*stream*exp(-180.*stream*stream)*12.;
    let slope = (drops+vec2f(rivulet,0.))*water;
    let transmitted = textureSampleLevel(planar, clamp_sampler, uv+slope*0.018, 0.).rgb;
    let light = select(max(dot(transmitted, vec3f(0.21,0.72,0.07)),0.02), 1.0, fixed_glint);
    let hair = pane.y*260.+pane.x*75.+pane.x*pane.x*15.;
    let scratch = (1.-smoothstep(0.02,max(0.06,fwidth(hair)),abs(fract(hair)-0.5)))
        *smoothstep(0.76,0.92,noise(vec3f(pane.x*39.,floor(hair),0.)));
    let blade = arc*(1.-smoothstep(0.002,0.009,abs(behind)))*step(-1.3,f.misc.y);
    let rim_light = max(0.,slope.y+0.48*slope.x);
    let glint = (0.075+light)*rim_light*0.5 + light*(film*0.045+scratch*f.misc.z*0.25);
    return vec4f((transmitted*(1.-edge*0.04)+glint)*(1.-0.82*blade), 1);
}
