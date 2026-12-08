struct FxVary {
    @builtin(position) pos: vec4f,
    @location(0) w: vec3f,
    @location(1) local: vec3f,
    @location(2) uv: vec2f,
    @location(3) @interpolate(flat) index: u32
}

@vertex fn fx_vertex(v: Vertex, @builtin(instance_index) i: u32) -> FxVary {
    let e = effects[i];
    let kind = i32(e.param.x);
    let origin = e.origin.xyz;
    let right = vec3f(f.view[0].x, f.view[1].x, f.view[2].x);
    let up = vec3f(f.view[0].y, f.view[1].y, f.view[2].y);
    var w = origin;
    var local = v.pos;
    if kind==0 {
        let dist = distance(normalize(v.pos), e.axis.xyz);
        let wave = exp(-pow((dist-e.param.z)*7., 2.))*exp(-e.param.z*1.5);
        w+=v.pos*e.origin.w*(1.-wave*0.045);
    } else if kind==1 {
        let axis = normalize(e.axis.xyz);
        let side = normalize(cross(axis, select(vec3f(0, 1, 0), vec3f(1, 0, 0), abs(axis.y)>0.95)));
        w+=axis*(0.5-v.pos.y)*e.axis.w+(side*v.pos.x+cross(axis, side)*v.pos.z)*e.origin.w;
    } else if kind==13 {
        let bound = distance(e.axis.xyz, origin)+3.*e.origin.w;
        w+=(right*v.pos.x+up*v.pos.y)*bound;
    } else if kind==16 {
        w+=vec3f(v.pos.x, 0., v.pos.y)*e.origin.w;
    } else if kind>=9 && kind<=12 {
        let dir = e.axis.xyz-origin;
        let across = normalize(cross(normalize(dir), normalize(f.eye.xyz-origin))+right*0.00001);
        if kind==11 {
            local.z = dot(across,e.core.xyz)/max(e.origin.w,0.0001);
            local.x *= 1.+abs(local.z);
        }
        w+=dir*v.uv.y+across*local.x*e.origin.w;
    } else {
        var a = right;
        var b = up;
        var stretch = 1.;
        if kind==6||kind==8||kind==14 {
            let dir = e.axis.xyz;
            let rel = vec2f(dot(dir, right), dot(dir, up));
            let t = normalize(rel+vec2f(0.00001, 0));
            b = right*t.x+up*t.y;
            a = right*t.y-up*t.x;
            stretch = select(1.+length(rel)*0.2, 2.8, kind==14);
        }
        if kind==7 {
            let angle = e.param.y*9.;
            a = right*cos(angle)+up*sin(angle);
            b = up*cos(angle)-right*sin(angle);
            stretch = 0.35;
        }
        w+=(a*v.pos.x+b*v.pos.y*stretch)*e.origin.w;
    }
    return FxVary(f.vp*vec4f(w, 1), w, local, v.uv, i);
}

fn shield_surface(i: FxVary, e: Effect) -> vec4f {
    if i.w.y<e.param.y {
        discard;
    }
    let n = normalize(i.local);
    let v = normalize(f.eye.xyz-i.w);
    let rim = pow(1.-abs(dot(n, v)), 2.75);
    // Voronoi boundaries of the vertices of each geodesic triangle.
    let b = vec3f(i.uv, 1.-i.uv.x-i.uv.y);
    let mx = max(max(b.x, b.y), b.z);
    let second = b.x+b.y+b.z-mx-min(min(b.x, b.y), b.z);
    let grid = 1.-smoothstep(0.012, 0.09, mx-second);
    let seam = exp(-abs(i.w.y-e.param.y)*35./e.origin.w);
    let wave = exp(-pow((distance(n, e.axis.xyz)-e.param.z)*8., 2.))*exp(-e.param.z*1.5);
    return vec4f(e.color.rgb*(1.+grid+3.*seam+wave), clamp(rim*(0.12+grid*0.8)+seam+wave*0.25, 0., 0.92));
}
