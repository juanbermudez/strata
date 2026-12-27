// Emission cools quickly through a yellow core, an orange edge and red scale.
// Thermal cameras retain the slower heat tail after the metal goes dark.
struct DamagedSurface {
    material: DecalSurface,
    heat: f32,
}

fn scar_material(i: Vary, p: Pose, paint: DecalSurface) -> DamagedSurface {
    var m = paint;
    var heat = 0.;
    let face_n = cross(dpdy(i.world), dpdx(i.world));
    let owner = u32(p.m1.z);
    let part = u32(p.m0.x);
    var weathered = false;
    for (var j = 0u; j < arrayLength(&scars); j++) {
        let s = scars[j];
        if s.owner > owner || (s.owner == owner && s.part > part) { break; }
        if s.pr.w <= 0. || s.owner != owner || s.part != part { continue; }
        let wear = select(0., sat(max(p.m0.y, p.m1.x)), s.n.w != 0.);
        if !weathered && wear > 0.15 {
            // Worn coatings chip beyond the new scar, across this panel only.
            let breaks = lattice_noise(i.local * 10.) * 0.65 + lattice_noise(i.local * 74.) * 0.35;
            let exposed = smoothstep(0.86, 0.98, breaks + 0.21*wear) * wear * 0.78;
            m.albedo = mix(m.albedo*(1.-wear*0.19), vec3f(0.22,0.20,0.17), exposed);
            m.roughness = mix(m.roughness,0.49,exposed);
            m.metal = mix(m.metal,0.82,exposed);
            weathered = true;
        }
        let q = (i.local - s.pr.xyz) / s.pr.w;
        if dot(q, q) > 6.25 || dot(s.n.xyz, s.n.xyz) < 1e-8 { continue; }
        let axis = normalize(s.n.xyz);
        let face = smoothstep(0.02, 0.62, dot(normalize(i.local_n), axis));
        let h = dot(q, axis);
        let mask = face * (1. - smoothstep(0.56, 0.82, abs(h)));
        if mask <= 0. { continue; }
        let u = normalize(cross(axis, select(vec3f(0,1,0), vec3f(1,0,0), abs(axis.y) >= 0.9)));
        let v = cross(axis, u);
        let a = -s.n.w - 1.;
        let dir = u * cos(a) + v * sin(a);
        let side = v * cos(a) - u * sin(a);
        let xy = vec2f(dot(q,dir), dot(q,side));
        let rake = s.n.w < 0.;
        let bore = s.n.w > 1.5;
        let ellipse = select(vec2f(1.), vec2f(0.68,3.6), rake);
        let radius = length(xy * ellipse);
        let grain = lattice_noise(q * 12. + s.pr.xyz * 19.);
        let chips = lattice_noise(q * 35. + s.pr.xyz * 31.);
        let jag = sin(xy.x*17.+xy.y*9.) * cos(xy.y*16.-xy.x*7.);
        let r = max(0., radius * (1. + 0.085*jag) + (grain-0.5)*0.17 + (chips-0.5)*0.09);
        let width = select(0.74, 0.51, bore);
        let burn = select(0.38, 0.89, bore);
        let soot = mask * (1.-smoothstep(0.45, 1.55 + 0.67*wear, r + (grain-0.5)*0.36));
        let pit = mask * (1. - smoothstep(0.21, 0.39, r)) * select(0.18,1.,bore);
        let torn = mask * (1.-smoothstep(0.08, 0.27 + 0.19*wear, abs(r-width)));
        let scrape = select(0., mask * (1.-smoothstep(0.31,0.93,r)) * (0.55+0.45*chips), rake);
        let flake = smoothstep(0.66, 0.84, chips*0.52 + grain*0.48 + 0.12*wear);
        let exposed_edge = torn * (0.1 + 0.71*grain) * select(0.66,1.,bore || rake);
        let metal = sat(max(scrape, exposed_edge) + flake*soot);
        m.albedo *= 1.-soot*min(0.96, burn+0.21*wear);
        m.albedo = mix(m.albedo, vec3f(0.53,0.51,0.48) * (0.42+0.65*chips), metal);
        m.albedo = mix(m.albedo, vec3f(0.004,0.003,0.002), pit);
        m.roughness = mix(mix(m.roughness, 0.18+0.17*chips, metal), 0.94, pit);
        m.metal = mix(mix(m.metal,0.93,metal),0.03,pit);
        m.ao *= 1. - 0.88*pit;
        // Use the tilted facets of the bent plate close up. The same profile
        // supplies fine bevels between vertices and relief on distant parts.
        let local_slope = dir*xy.x*ellipse.x*ellipse.x + side*xy.y*ellipse.y*ellipse.y;
        let radial = vec3f(dot(p.r0.xyz,local_slope), dot(p.r1.xyz,local_slope), dot(p.r2.xyz,local_slope));
        let tangent = radial - m.normal * dot(m.normal,radial);
        let wall = mask * smoothstep(0.07,0.30,r) * (1.-smoothstep(0.36,width,r));
        let bevel = torn * smoothstep(width-0.04,width+0.15,r);
        let tilt = (bevel*0.61-wall*0.80) * (0.8 + chips*0.45);
        let facet = face_n * sign(dot(face_n,m.normal)) / max(length(face_n),1e-12);
        m.normal = normalize(mix(m.normal,facet,soot*0.64) + tangent * tilt/max(0.0001,length(tangent)));
        let age = max(0.,s.age);
        let thermal = mask * (1.-smoothstep(0.33,1.05,r)) * max(0.,s.heat);
        heat = max(heat, sat(thermal*1.15*exp(-age*0.06)));
        let band = select(1.-smoothstep(0.18,0.74,r), 1.-smoothstep(0.025,0.16,abs(r-0.395)), bore);
        let temp = sat(max(s.heat,0.) * exp(-age * mix(0.81,0.42,sat(s.heat))) * (0.63+0.48*grain+0.13*chips));
        let light = vec3f(7.7*temp*temp, 2.6*pow(temp,4.5), 0.93*pow(temp,8.));
        m.emissive += light * (band * mask * (0.24+0.73*chips));
    }
    return DamagedSurface(m, heat);
}
