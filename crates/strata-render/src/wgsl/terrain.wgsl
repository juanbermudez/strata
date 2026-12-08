@fragment fn terrain(i: Vary) -> Output {
    let tex = textureSample(albedo, surf_sampler, i.uv);
    return shade_core(i, true, tex);
}
