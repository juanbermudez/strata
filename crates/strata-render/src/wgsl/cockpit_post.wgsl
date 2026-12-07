@fragment fn cabin(i: Vary) -> @location(0) vec4f {
    return vec4f(aces(shade(i, false).color.rgb), 1);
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
    let uv = i.pos.xy/f.viewport.xy;
    let edge = smoothstep(0.12, 0.55, length(uv-0.5));
    let slope = droplet_gradient(i.uv, vec2f(43, 32), 0.33)+0.5*droplet_gradient(i.uv, vec2f(76, 58), 0.17);
    let thickness = edge*f.misc.w;
    let offset = slope*thickness*0.016;
    let transmitted = textureSampleLevel(planar, clamp_sampler, uv+offset, 0.0).rgb;
    return vec4f(transmitted*(1.-edge*0.04)+f.sun.rgb*max(slope.y, 0.)*thickness*0.025, 1);
}
