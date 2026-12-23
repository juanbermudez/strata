//! CPU ray inspection using authored collider bounds and the renderer's light grid.

use glam::{Mat4, Quat, Vec3, Vec4};
use serde_json::{json, Value};
use strata_render::{CameraDesc, PointSpotLight64B};
use strata_world::scene::{LightDoc, LightKindDoc, ShapeKind, TransformDoc};

use super::{
    base::{opt, req},
    extra::grid,
    session::fail,
    Session, ToolResult,
};

const NEAR: f32 = 0.1;
const FAR: f32 = 200.0;
const SHADOW_BIAS: f32 = 0.001;

#[derive(Clone, Copy)]
struct Ray {
    origin: Vec3,
    dir: Vec3,
}

impl Ray {
    fn at(self, t: f32) -> Vec3 {
        self.origin + self.dir * t
    }
}

#[derive(Clone, Copy)]
enum Shape {
    Box(Vec3),
    Sphere(f32),
    Capsule { radius: f32, segment_half: f32 },
}

struct Bounds<'a> {
    key: &'a str,
    shape: Shape,
    center: Vec3,
    rotation: Quat,
    scale: Vec3,
}

impl Bounds<'_> {
    fn intersect(&self, ray: Ray, near: f32, far: f32) -> Option<(f32, Vec3)> {
        let inv = self.rotation.conjugate();
        let ray = Ray {
            origin: (inv * (ray.origin - self.center)) / self.scale,
            dir: (inv * ray.dir) / self.scale,
        };
        let (t, normal) = match self.shape {
            Shape::Box(half) => box_hit(ray, half, near, far),
            Shape::Sphere(radius) => capsule_hit(ray, radius, 0.0, near, far),
            Shape::Capsule {
                radius,
                segment_half,
            } => capsule_hit(ray, radius, segment_half, near, far),
        }?;
        Some((
            t,
            (self.rotation * (normal / self.scale)).normalize_or_zero(),
        ))
    }
}

fn box_hit(ray: Ray, half: Vec3, near: f32, far: f32) -> Option<(f32, Vec3)> {
    let mut enter = (f32::NEG_INFINITY, Vec3::ZERO);
    let mut exit = (f32::INFINITY, Vec3::ZERO);
    for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
        let extent = half.dot(axis);
        let origin = ray.origin.dot(axis);
        let dir = ray.dir.dot(axis);
        if dir == 0.0 {
            if origin.abs() > extent {
                return None;
            }
            continue;
        }
        let face = dir.signum();
        let t0 = (-face * extent - origin) / dir;
        let t1 = (face * extent - origin) / dir;
        if t0 > enter.0 {
            enter = (t0, -face * axis);
        }
        if t1 < exit.0 {
            exit = (t1, face * axis);
        }
        if enter.0 > exit.0 {
            return None;
        }
    }
    [enter, exit]
        .into_iter()
        .find(|(t, _)| (near..=far).contains(t))
}

fn radial_roots(ray: Ray, radius: f32) -> impl Iterator<Item = f32> {
    let a = ray.dir.length_squared();
    let b = ray.dir.dot(ray.origin);
    let c = ray.origin.length_squared() - radius * radius;
    let discriminant = b * b - a * c;
    (a > 0.0 && discriminant >= 0.0)
        .then(|| {
            let delta = discriminant.sqrt();
            [(-b - delta) / a, (-b + delta) / a]
        })
        .into_iter()
        .flatten()
}

fn capsule_hit(
    ray: Ray,
    radius: f32,
    segment_half: f32,
    near: f32,
    far: f32,
) -> Option<(f32, Vec3)> {
    let mut hit = None;
    let mut consider = |t, normal: Vec3| {
        if (near..=far).contains(&t) && hit.is_none_or(|(best, _)| t < best) {
            hit = Some((t, normal));
        }
    };
    let flatten = |p: Vec3| Vec3::new(p.x, 0.0, p.z);
    if segment_half > 0.0 {
        let radial = Ray {
            origin: flatten(ray.origin),
            dir: flatten(ray.dir),
        };
        for t in radial_roots(radial, radius) {
            if ray.at(t).y.abs() <= segment_half {
                consider(t, radial.at(t));
            }
        }
    }
    for side in [-1.0, 1.0] {
        let cap = Ray {
            origin: ray.origin - Vec3::Y * side * segment_half,
            ..ray
        };
        for t in radial_roots(cap, radius) {
            if cap.at(t).y * side >= 0.0 {
                consider(t, cap.at(t));
            }
        }
    }
    hit
}

fn rotation(transform: &TransformDoc) -> Quat {
    let q = Quat::from_array(transform.rot);
    if q.length_squared().is_finite() && q.length_squared() > 0.0 {
        q.normalize()
    } else {
        Quat::IDENTITY
    }
}

struct Light<'a> {
    doc: &'a LightDoc,
    position: Vec3,
    direction: Vec3,
}

impl Light<'_> {
    fn clustered(&self) -> Option<PointSpotLight64B> {
        let color = Vec3::from(self.doc.color);
        match self.doc.kind {
            LightKindDoc::Directional => None,
            LightKindDoc::Point => Some(PointSpotLight64B::point(
                self.position,
                self.doc.range,
                color,
                self.doc.intensity,
            )),
            LightKindDoc::Spot => {
                let half = self.doc.cone_deg.clamp(0.0, 360.0).to_radians() * 0.5;
                Some(PointSpotLight64B::spot(
                    self.position,
                    self.doc.range,
                    color,
                    self.doc.intensity,
                    self.direction,
                    (half * 0.8).cos(),
                    half.cos(),
                ))
            }
        }
    }

    fn reaches(&self, pos: Vec3) -> Option<(Vec3, f32)> {
        if self.doc.intensity <= 0.0 || !self.doc.color.iter().any(|&c| c > 0.0) {
            return None;
        }
        let Some(light) = self.clustered() else {
            return Some((-self.direction, f32::INFINITY));
        };
        let offset = self.position - pos;
        let distance = offset.length();
        if !light.is_valid() || distance <= SHADOW_BIAS || distance > light.range {
            return None;
        }
        let dir = offset / distance;
        (self.doc.kind != LightKindDoc::Spot || -dir.dot(self.direction) >= light.cos_outer)
            .then_some((dir, distance))
    }
}

fn shadow_lit(bounds: &[Bounds<'_>], lights: &[Light<'_>], pos: Vec3, normal: Vec3) -> bool {
    let origin = pos + normal * SHADOW_BIAS;
    lights.iter().any(|light| {
        let Some((dir, distance)) = light.reaches(origin) else {
            return false;
        };
        normal.dot(dir) > 0.0
            && !bounds.iter().any(|b| {
                b.intersect(Ray { origin, dir }, SHADOW_BIAS, distance - SHADOW_BIAS)
                    .is_some()
            })
    })
}

struct Hit<'a> {
    key: Option<&'a str>,
    kind: &'static str,
    depth: f32,
    normal: Vec3,
}

pub fn render_inspect_pixel(s: &mut Session, a: &Value) -> ToolResult {
    let scene: Option<String> = opt(a, "scene")?;
    let u: f64 = req(a, "u")?;
    let v: f64 = req(a, "v")?;
    let fov: f64 = opt(a, "fov_deg")?.unwrap_or(60.0);
    let eye = Vec3::from(opt::<[f32; 3]>(a, "eye")?.unwrap_or([0.0, 3.0, 10.0]));
    let target = Vec3::from(opt::<[f32; 3]>(a, "target")?.unwrap_or([0.0, 1.0, 0.0]));
    let valid_uv = (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v);
    let valid_fov = fov > 1.0 && fov < 179.0;
    if !(valid_uv && valid_fov) {
        return Err(fail(
            "invalid_arguments",
            None,
            "u and v must be in [0, 1] and fov_deg in (1, 179).",
        ));
    }
    let forward = (target - eye).normalize_or_zero();
    if !eye.is_finite() || !target.is_finite() || forward == Vec3::ZERO {
        return Err(fail(
            "invalid_arguments",
            None,
            "eye and target must define a finite camera direction.",
        ));
    }
    let mut camera = CameraDesc::perspective(
        eye,
        target,
        (fov as f32).to_radians(),
        16.0 / 9.0,
        NEAR,
        FAR,
    );
    if forward.cross(Vec3::Y).length_squared() < 1e-8 {
        camera.view = Mat4::look_at_rh(eye, target, Vec3::Z);
    }
    let view_point =
        camera.inv_proj * Vec4::new((2.0 * u - 1.0) as f32, (1.0 - 2.0 * v) as f32, 0.0, 1.0);
    let ray = Ray {
        origin: eye,
        dir: camera
            .view
            .transpose()
            .transform_vector3(view_point.truncate())
            .normalize_or_zero(),
    };
    if !camera.view.is_finite() || ray.dir == Vec3::ZERO {
        return Err(fail(
            "invalid_arguments",
            None,
            "camera cannot produce a finite ray.",
        ));
    }

    let (name, st) = s.project()?.scene(scene.as_deref())?;
    let mut bounds = Vec::new();
    let mut lights = Vec::new();
    for (key, entity) in &st.history.head_doc().entities {
        let c = &entity.components;
        let Some(transform) = &c.transform else {
            continue;
        };
        let center = Vec3::from(transform.pos);
        let rotation = rotation(transform);
        if let Some(doc) = &c.light {
            lights.push(Light {
                doc,
                position: center,
                direction: rotation * Vec3::NEG_Y,
            });
        }
        let shape = match &c.collider {
            Some(col) => match col.shape {
                ShapeKind::Box => Shape::Box(Vec3::from(col.half_extents)),
                ShapeKind::Sphere => Shape::Sphere(col.radius),
                ShapeKind::Capsule => Shape::Capsule {
                    radius: col.radius,
                    segment_half: col.half_height - col.radius,
                },
            },
            None if c.mesh.as_ref().is_some_and(|mesh| mesh.visible) => Shape::Sphere(1.0),
            None => continue,
        };
        let scale = Vec3::from(transform.scale);
        if scale.abs().min_element() > 0.0 {
            bounds.push(Bounds {
                key,
                shape,
                center,
                rotation,
                scale,
            });
        }
    }
    let mut hit = None;
    for b in &bounds {
        if let Some((depth, normal)) = b.intersect(ray, NEAR, FAR) {
            if hit.as_ref().is_none_or(|best: &Hit<'_>| depth < best.depth) {
                hit = Some(Hit {
                    key: Some(b.key),
                    kind: "entity",
                    depth,
                    normal,
                });
            }
        }
    }
    if eye.y > 0.0 && ray.dir.y < 0.0 {
        let depth = -eye.y / ray.dir.y;
        if (NEAR..=FAR).contains(&depth) && hit.as_ref().is_none_or(|best| depth < best.depth) {
            hit = Some(Hit {
                key: None,
                kind: "ground",
                depth,
                normal: Vec3::Y,
            });
        }
    }

    let directional = lights
        .iter()
        .filter(|l| l.doc.kind == LightKindDoc::Directional)
        .count();
    let mut grid = grid(256)?;
    grid.assign_lights(
        &camera,
        &lights
            .iter()
            .filter_map(Light::clustered)
            .collect::<Vec<_>>(),
    );
    let (cluster, light_count, lit) = if let Some(h) = &hit {
        let [dx, dy, _] = grid.config().dims;
        let pos = ray.at(h.depth);
        let view_depth = -camera.view.transform_point3(pos).z;
        let x = ((u * f64::from(dx)) as u32).min(dx - 1);
        let y = ((v * f64::from(dy)) as u32).min(dy - 1);
        let z = grid.slice_for_depth(view_depth);
        let count = grid.cluster_records()[grid.cluster_index(x, y, z)].count;
        (
            Some([x, y, z]),
            count,
            shadow_lit(&bounds, &lights, pos, h.normal),
        )
    } else {
        (None, 0, false)
    };
    Ok(json!({
        "scene": name,
        "rev": st.history.head().0,
        "u": u,
        "v": v,
        "ray_origin": ray.origin.to_array(),
        "ray_dir": ray.dir.to_array(),
        "hit": hit.is_some(),
        "hit_key": hit.as_ref().and_then(|h| h.key),
        "hit_kind": hit.as_ref().map(|h| h.kind),
        "world_pos": hit.as_ref().map(|h| ray.at(h.depth).to_array()),
        "normal": hit.as_ref().map(|h| h.normal.to_array()),
        "depth": hit.as_ref().map(|h| h.depth),
        "cluster": cluster,
        "cluster_slice": cluster.map(|c| c[2]),
        "light_count": light_count,
        "directional_lights": directional,
        "shadow_lit": lit,
    }))
}
