//! Deterministic 3D rigid bodies, colliders and trigger volumes.
//!
//! Bodies live in one `Vec` kept sorted by [`BodyId`]. Every pass (broadphase,
//! narrowphase, solver and position correction) walks pairs in ascending
//! `(BodyId, BodyId)` order and uses only scalar core math, so two worlds fed
//! the same inputs produce bit-identical state on every target.
//!
//! Rotation is limited to yaw about +Y and is not simulated: bodies translate
//! only. Colliders are spheres, world-aligned boxes, yaw boxes and upright
//! capsules, which keeps every pair test exact and closed-form.

use alloc::vec::Vec;
use strata_core::math::{abs_f32, cos_f32, max_f32, min_f32, sin_f32, sqrt_f32};
use strata_core::{DetHasher, Vec3};

/// Penetration allowed before position correction pushes bodies apart.
pub const RIGID_PENETRATION_SLOP: f32 = 0.005;
/// Fraction of the remaining penetration removed per position iteration.
pub const RIGID_BAUMGARTE: f32 = 0.2;
/// Approach speed (m/s) below which contacts do not bounce.
pub const RIGID_RESTITUTION_THRESHOLD: f32 = 1.0;

/// Stable logical body identifier. Iteration order follows this value.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct BodyId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ColliderShape3D {
    Sphere {
        radius: f32,
    },
    /// World-aligned box centred on the body position.
    Aabb {
        half_extents: Vec3,
    },
    /// Box rotated by `yaw` radians about +Y, centred on the body position.
    Obb {
        half_extents: Vec3,
        yaw: f32,
    },
    /// Upright capsule: a vertical segment of `2 * half_segment` swept by `radius`.
    CapsuleY {
        half_segment: f32,
        radius: f32,
    },
}

impl ColliderShape3D {
    fn is_valid(&self) -> bool {
        let positive = |h: Vec3| h.is_finite() && h.x > 0.0 && h.y > 0.0 && h.z > 0.0;
        match *self {
            Self::Sphere { radius } => radius.is_finite() && radius > 0.0,
            Self::Aabb { half_extents } => positive(half_extents),
            Self::Obb { half_extents, yaw } => positive(half_extents) && yaw.is_finite(),
            Self::CapsuleY {
                half_segment,
                radius,
            } => {
                radius.is_finite()
                    && radius > 0.0
                    && half_segment.is_finite()
                    && half_segment >= 0.0
            }
        }
    }

    fn hash_into(&self, h: &mut DetHasher) {
        match *self {
            Self::Sphere { radius } => {
                h.write_u32(0);
                h.write_f32(radius);
            }
            Self::Aabb { half_extents } => {
                h.write_u32(1);
                hash_vec3(h, half_extents);
            }
            Self::Obb { half_extents, yaw } => {
                h.write_u32(2);
                hash_vec3(h, half_extents);
                h.write_f32(yaw);
            }
            Self::CapsuleY {
                half_segment,
                radius,
            } => {
                h.write_u32(3);
                h.write_f32(half_segment);
                h.write_f32(radius);
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BodyKind3D {
    /// Never moves.
    Static,
    /// Moves by its own velocity and ignores contact impulses.
    Kinematic,
    /// Integrates gravity and responds to contacts.
    Dynamic {
        inv_mass: f32,
        restitution: f32,
        friction: f32,
    },
}

impl BodyKind3D {
    pub fn inv_mass(&self) -> f32 {
        match *self {
            Self::Dynamic { inv_mass, .. } => inv_mass,
            _ => 0.0,
        }
    }

    pub fn is_dynamic(&self) -> bool {
        matches!(self, Self::Dynamic { .. })
    }

    fn is_valid(&self) -> bool {
        match *self {
            Self::Dynamic {
                inv_mass,
                restitution,
                friction,
            } => {
                inv_mass.is_finite()
                    && inv_mass > 0.0
                    && (0.0..=1.0).contains(&restitution)
                    && friction.is_finite()
                    && friction >= 0.0
            }
            _ => true,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RigidBody3D {
    pub id: BodyId,
    pub kind: BodyKind3D,
    pub position: Vec3,
    pub velocity: Vec3,
    pub shape: ColliderShape3D,
    /// Triggers report overlaps and never exchange impulses.
    pub is_trigger: bool,
    /// Inactive bodies are neither integrated nor tested.
    pub active: bool,
}

impl RigidBody3D {
    /// An active, solid body at rest.
    pub fn new(id: BodyId, kind: BodyKind3D, position: Vec3, shape: ColliderShape3D) -> Self {
        Self {
            id,
            kind,
            position,
            velocity: Vec3::ZERO,
            shape,
            is_trigger: false,
            active: true,
        }
    }

    /// World-space bounds as `(min, max)`.
    pub fn aabb(&self) -> (Vec3, Vec3) {
        let half = match self.shape {
            ColliderShape3D::Sphere { radius } => Vec3::new(radius, radius, radius),
            ColliderShape3D::Aabb { half_extents } => half_extents,
            ColliderShape3D::Obb { half_extents, yaw } => {
                let (c, s) = (abs_f32(cos_f32(yaw)), abs_f32(sin_f32(yaw)));
                Vec3::new(
                    c * half_extents.x + s * half_extents.z,
                    half_extents.y,
                    s * half_extents.x + c * half_extents.z,
                )
            }
            ColliderShape3D::CapsuleY {
                half_segment,
                radius,
            } => Vec3::new(radius, half_segment + radius, radius),
        };
        (self.position - half, self.position + half)
    }
}

/// One contact between two solid bodies. `normal` points from A to B.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContactManifold3D {
    pub body_a: BodyId,
    pub body_b: BodyId,
    pub normal: Vec3,
    pub penetration: f32,
    pub point: Vec3,
}

/// An overlap involving at least one trigger. When both bodies are triggers,
/// `trigger_id` is the lower ID.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct TriggerOverlap3D {
    pub trigger_id: BodyId,
    pub other_id: BodyId,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PhysicsStepReport {
    /// Solid contacts found before the solve, in ascending pair order.
    pub contacts: Vec<ContactManifold3D>,
    /// Trigger overlaps in ascending pair order.
    pub triggers: Vec<TriggerOverlap3D>,
    /// Candidate pairs that survived the broadphase and pair filter.
    pub broadphase_pairs: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RigidBodyError {
    NonFinite,
    InvalidShape,
    InvalidMaterial,
}

#[derive(Clone, Debug, Default)]
pub struct PhysicsWorld3D {
    bodies: Vec<RigidBody3D>,
}

impl PhysicsWorld3D {
    pub fn new() -> Self {
        Self::default()
    }

    /// Insert a body or replace the body with the same ID.
    pub fn upsert_body(&mut self, body: RigidBody3D) -> Result<(), RigidBodyError> {
        if !body.position.is_finite() || !body.velocity.is_finite() {
            return Err(RigidBodyError::NonFinite);
        }
        if !body.shape.is_valid() {
            return Err(RigidBodyError::InvalidShape);
        }
        if !body.kind.is_valid() {
            return Err(RigidBodyError::InvalidMaterial);
        }
        match self.bodies.binary_search_by_key(&body.id, |b| b.id) {
            Ok(i) => self.bodies[i] = body,
            Err(i) => self.bodies.insert(i, body),
        }
        Ok(())
    }

    pub fn remove_body(&mut self, id: BodyId) -> Option<RigidBody3D> {
        let i = self.bodies.binary_search_by_key(&id, |b| b.id).ok()?;
        Some(self.bodies.remove(i))
    }

    pub fn body(&self, id: BodyId) -> Option<&RigidBody3D> {
        let i = self.bodies.binary_search_by_key(&id, |b| b.id).ok()?;
        Some(&self.bodies[i])
    }

    /// All bodies in ascending ID order.
    pub fn bodies(&self) -> &[RigidBody3D] {
        &self.bodies
    }

    /// Advance the world by `dt` seconds. Invalid `dt` leaves state untouched.
    pub fn step(&mut self, dt: f32, gravity: Vec3, solver_iterations: u8) -> PhysicsStepReport {
        let mut report = PhysicsStepReport::default();
        if !dt.is_finite() || dt <= 0.0 || !gravity.is_finite() {
            return report;
        }
        let iterations = solver_iterations.max(1);

        // 1. Symplectic Euler, velocity half: v += g * dt.
        for b in &mut self.bodies {
            if b.active && b.kind.is_dynamic() {
                b.velocity = b.velocity + gravity.scale(dt);
            }
        }

        // 2. Broadphase + narrowphase in ascending (BodyId, BodyId) order.
        let pairs = self.candidate_pairs();
        report.broadphase_pairs = pairs.len() as u32;
        let mut rows: Vec<ContactRow> = Vec::new();
        for &(ia, ib) in &pairs {
            let (a, b) = (&self.bodies[ia], &self.bodies[ib]);
            let Some(c) = contact(prim(a), prim(b)) else {
                continue;
            };
            if a.is_trigger || b.is_trigger {
                let (trigger_id, other_id) = if a.is_trigger {
                    (a.id, b.id)
                } else {
                    (b.id, a.id)
                };
                report.triggers.push(TriggerOverlap3D {
                    trigger_id,
                    other_id,
                });
                continue;
            }
            report.contacts.push(ContactManifold3D {
                body_a: a.id,
                body_b: b.id,
                normal: c.normal,
                penetration: c.penetration,
                point: c.point,
            });
            let approach = (b.velocity - a.velocity).dot(c.normal);
            let restitution = max_f32(restitution_of(&a.kind), restitution_of(&b.kind));
            rows.push(ContactRow {
                ia,
                ib,
                normal: c.normal,
                inv_a: a.kind.inv_mass(),
                inv_b: b.kind.inv_mass(),
                friction: combined_friction(&a.kind, &b.kind),
                bounce: if approach < -RIGID_RESTITUTION_THRESHOLD {
                    -restitution * approach
                } else {
                    0.0
                },
                normal_impulse: 0.0,
                tangent_impulse: Vec3::ZERO,
            });
        }

        // 3. Sequential impulses with accumulated clamping and Coulomb friction.
        for _ in 0..iterations {
            for row in &mut rows {
                row.solve(&mut self.bodies);
            }
        }

        // 4. Symplectic Euler, position half: x += v * dt.
        for b in &mut self.bodies {
            if b.active && !matches!(b.kind, BodyKind3D::Static) {
                b.position = b.position + b.velocity.scale(dt);
            }
        }

        // 5. Positional Baumgarte correction on the solid pairs, re-measured each pass.
        for _ in 0..iterations {
            for row in &rows {
                let (a, b) = (&self.bodies[row.ia], &self.bodies[row.ib]);
                let Some(c) = contact(prim(a), prim(b)) else {
                    continue;
                };
                let k = row.inv_a + row.inv_b;
                if c.penetration <= RIGID_PENETRATION_SLOP || k <= 1e-8 {
                    continue;
                }
                let push = RIGID_BAUMGARTE * (c.penetration - RIGID_PENETRATION_SLOP) / k;
                let n = c.normal;
                let pa = self.bodies[row.ia].position;
                self.bodies[row.ia].position = pa - n.scale(push * row.inv_a);
                let pb = self.bodies[row.ib].position;
                self.bodies[row.ib].position = pb + n.scale(push * row.inv_b);
            }
        }
        report
    }

    /// Canonical hash of every body in ascending ID order.
    pub fn hash_into(&self, hasher: &mut DetHasher) {
        hasher.write_u64(self.bodies.len() as u64);
        for b in &self.bodies {
            hasher.write_u32(b.id.0);
            match b.kind {
                BodyKind3D::Static => hasher.write_u32(0),
                BodyKind3D::Kinematic => hasher.write_u32(1),
                BodyKind3D::Dynamic {
                    inv_mass,
                    restitution,
                    friction,
                } => {
                    hasher.write_u32(2);
                    hasher.write_f32(inv_mass);
                    hasher.write_f32(restitution);
                    hasher.write_f32(friction);
                }
            }
            hash_vec3(hasher, b.position);
            hash_vec3(hasher, b.velocity);
            b.shape.hash_into(hasher);
            hasher.write_u32(u32::from(b.is_trigger) | (u32::from(b.active) << 1));
        }
    }

    /// Convenience wrapper returning the finished canonical hash.
    pub fn state_hash(&self) -> u64 {
        let mut h = DetHasher::new();
        self.hash_into(&mut h);
        h.finish()
    }

    /// Sort-and-sweep on X, then a sort into ascending index (= ID) order.
    fn candidate_pairs(&self) -> Vec<(usize, usize)> {
        let bounds: Vec<(Vec3, Vec3)> = self.bodies.iter().map(RigidBody3D::aabb).collect();
        let mut order: Vec<usize> = (0..self.bodies.len())
            .filter(|&i| self.bodies[i].active)
            .collect();
        order.sort_by(|&a, &b| bounds[a].0.x.total_cmp(&bounds[b].0.x).then(a.cmp(&b)));
        let mut pairs = Vec::new();
        for (k, &i) in order.iter().enumerate() {
            for &j in &order[k + 1..] {
                if bounds[j].0.x > bounds[i].1.x {
                    break;
                }
                let (lo, hi) = (i.min(j), i.max(j));
                let (a, b) = (&self.bodies[lo], &self.bodies[hi]);
                let interacts =
                    a.is_trigger || b.is_trigger || a.kind.is_dynamic() || b.kind.is_dynamic();
                let (amin, amax) = bounds[lo];
                let (bmin, bmax) = bounds[hi];
                if interacts
                    && amin.y <= bmax.y
                    && bmin.y <= amax.y
                    && amin.z <= bmax.z
                    && bmin.z <= amax.z
                {
                    pairs.push((lo, hi));
                }
            }
        }
        pairs.sort_unstable();
        pairs
    }
}

fn restitution_of(kind: &BodyKind3D) -> f32 {
    match *kind {
        BodyKind3D::Dynamic { restitution, .. } => restitution,
        _ => 0.0,
    }
}

/// Geometric mean of two dynamic frictions; a non-dynamic partner adopts the
/// dynamic body's coefficient.
fn combined_friction(a: &BodyKind3D, b: &BodyKind3D) -> f32 {
    match (*a, *b) {
        (BodyKind3D::Dynamic { friction: fa, .. }, BodyKind3D::Dynamic { friction: fb, .. }) => {
            sqrt_f32(fa * fb)
        }
        (BodyKind3D::Dynamic { friction, .. }, _) | (_, BodyKind3D::Dynamic { friction, .. }) => {
            friction
        }
        _ => 0.0,
    }
}

fn hash_vec3(h: &mut DetHasher, v: Vec3) {
    h.write_f32(v.x);
    h.write_f32(v.y);
    h.write_f32(v.z);
}

struct ContactRow {
    ia: usize,
    ib: usize,
    normal: Vec3,
    inv_a: f32,
    inv_b: f32,
    friction: f32,
    bounce: f32,
    normal_impulse: f32,
    tangent_impulse: Vec3,
}

impl ContactRow {
    fn solve(&mut self, bodies: &mut [RigidBody3D]) {
        let k = self.inv_a + self.inv_b;
        if k <= 1e-8 {
            return;
        }
        let n = self.normal;
        let rel = bodies[self.ib].velocity - bodies[self.ia].velocity;
        let next = max_f32(0.0, self.normal_impulse - (rel.dot(n) - self.bounce) / k);
        self.apply(bodies, n.scale(next - self.normal_impulse));
        self.normal_impulse = next;

        let rel = bodies[self.ib].velocity - bodies[self.ia].velocity;
        let slip = rel - n.scale(rel.dot(n));
        let mut target = self.tangent_impulse - slip.scale(1.0 / k);
        let limit = self.friction * self.normal_impulse;
        let len = target.len();
        if len > limit {
            target = if len > 0.0 {
                target.scale(limit / len)
            } else {
                Vec3::ZERO
            };
        }
        self.apply(bodies, target - self.tangent_impulse);
        self.tangent_impulse = target;
    }

    fn apply(&self, bodies: &mut [RigidBody3D], impulse: Vec3) {
        let va = bodies[self.ia].velocity;
        bodies[self.ia].velocity = va - impulse.scale(self.inv_a);
        let vb = bodies[self.ib].velocity;
        bodies[self.ib].velocity = vb + impulse.scale(self.inv_b);
    }
}

// ---------------------------------------------------------------------------
// Narrowphase
// ---------------------------------------------------------------------------

/// Canonical collider: spheres and capsules are rounded vertical segments,
/// AABBs and OBBs are yaw boxes.
#[derive(Clone, Copy)]
enum Prim {
    Round {
        center: Vec3,
        half_segment: f32,
        radius: f32,
    },
    Box {
        center: Vec3,
        half: Vec3,
        cos: f32,
        sin: f32,
    },
}

fn prim(b: &RigidBody3D) -> Prim {
    let center = b.position;
    match b.shape {
        ColliderShape3D::Sphere { radius } => Prim::Round {
            center,
            half_segment: 0.0,
            radius,
        },
        ColliderShape3D::CapsuleY {
            half_segment,
            radius,
        } => Prim::Round {
            center,
            half_segment,
            radius,
        },
        ColliderShape3D::Aabb { half_extents } => Prim::Box {
            center,
            half: half_extents,
            cos: 1.0,
            sin: 0.0,
        },
        ColliderShape3D::Obb { half_extents, yaw } => Prim::Box {
            center,
            half: half_extents,
            cos: cos_f32(yaw),
            sin: sin_f32(yaw),
        },
    }
}

struct Contact {
    normal: Vec3,
    penetration: f32,
    point: Vec3,
}

fn contact(a: Prim, b: Prim) -> Option<Contact> {
    match (a, b) {
        (
            Prim::Round {
                center: ca,
                half_segment: ha,
                radius: ra,
            },
            Prim::Round {
                center: cb,
                half_segment: hb,
                radius: rb,
            },
        ) => round_round(ca, ha, ra, cb, hb, rb),
        (Prim::Round { .. }, Prim::Box { .. }) => {
            let c = round_box(a, b)?;
            Some(Contact {
                normal: -c.normal,
                ..c
            })
        }
        (Prim::Box { .. }, Prim::Round { .. }) => round_box(b, a),
        (Prim::Box { .. }, Prim::Box { .. }) => box_box(a, b),
    }
}

/// Closest y on `[lo, hi]` to the interval `[olo, ohi]`: the overlap midpoint
/// when they intersect, otherwise the nearer end.
fn closest_y(lo: f32, hi: f32, olo: f32, ohi: f32) -> f32 {
    let (a, b) = (max_f32(lo, olo), min_f32(hi, ohi));
    if a <= b {
        (a + b) * 0.5
    } else if hi < olo {
        hi
    } else {
        lo
    }
}

fn round_round(ca: Vec3, ha: f32, ra: f32, cb: Vec3, hb: f32, rb: f32) -> Option<Contact> {
    let ya = closest_y(ca.y - ha, ca.y + ha, cb.y - hb, cb.y + hb);
    let yb = closest_y(cb.y - hb, cb.y + hb, ca.y - ha, ca.y + ha);
    let pa = Vec3::new(ca.x, ya, ca.z);
    let pb = Vec3::new(cb.x, yb, cb.z);
    let delta = pb - pa;
    let dist_sq = delta.len_sq();
    let sum = ra + rb;
    if dist_sq >= sum * sum {
        return None;
    }
    let dist = sqrt_f32(dist_sq);
    // Coincident centres resolve along the stable +Y feature axis.
    let normal = if dist > 1e-6 {
        delta.scale(1.0 / dist)
    } else {
        Vec3::new(0.0, 1.0, 0.0)
    };
    let penetration = sum - dist;
    Some(Contact {
        normal,
        penetration,
        point: pa + normal.scale(ra - penetration * 0.5),
    })
}

fn to_local(v: Vec3, cos: f32, sin: f32) -> Vec3 {
    Vec3::new(v.x * cos + v.z * sin, v.y, -v.x * sin + v.z * cos)
}

fn to_world(v: Vec3, cos: f32, sin: f32) -> Vec3 {
    Vec3::new(v.x * cos - v.z * sin, v.y, v.x * sin + v.z * cos)
}

/// Contact with the normal pointing from the box to the rounded shape.
fn round_box(round: Prim, boxed: Prim) -> Option<Contact> {
    let (
        Prim::Round {
            center: rc,
            half_segment,
            radius,
        },
        Prim::Box {
            center: bc,
            half,
            cos,
            sin,
        },
    ) = (round, boxed)
    else {
        return None;
    };
    // Yaw keeps the capsule axis vertical, so the problem separates into the
    // planar distance and the vertical interval gap.
    let local = to_local(rc - bc, cos, sin);
    let y = closest_y(
        local.y - half_segment,
        local.y + half_segment,
        -half.y,
        half.y,
    );
    let s = Vec3::new(local.x, y, local.z);
    let q = Vec3::new(
        s.x.clamp(-half.x, half.x),
        s.y.clamp(-half.y, half.y),
        s.z.clamp(-half.z, half.z),
    );
    let d = s - q;
    let dist_sq = d.len_sq();
    let (normal_local, penetration) = if dist_sq > 1e-12 {
        if dist_sq >= radius * radius {
            return None;
        }
        let dist = sqrt_f32(dist_sq);
        (d.scale(1.0 / dist), radius - dist)
    } else {
        // Segment point inside the box: exit through the nearest face, X/Y/Z on ties.
        let depth = [
            half.x - abs_f32(s.x),
            half.y - abs_f32(s.y),
            half.z - abs_f32(s.z),
        ];
        let mut axis = 0;
        for i in 1..3 {
            if depth[i] < depth[axis] {
                axis = i;
            }
        }
        let comp = [s.x, s.y, s.z][axis];
        let sign = if comp >= 0.0 { 1.0 } else { -1.0 };
        let n = match axis {
            0 => Vec3::new(sign, 0.0, 0.0),
            1 => Vec3::new(0.0, sign, 0.0),
            _ => Vec3::new(0.0, 0.0, sign),
        };
        (n, radius + depth[axis])
    };
    Some(Contact {
        normal: to_world(normal_local, cos, sin),
        penetration,
        point: bc + to_world(q, cos, sin),
    })
}

/// Separating-axis test for two yaw boxes. Because both rotate only about +Y,
/// the Y axis and the four planar face normals are the complete axis set:
/// every edge cross product is either vertical or one of those face normals.
fn box_box(a: Prim, b: Prim) -> Option<Contact> {
    let (
        Prim::Box {
            center: ca,
            half: ha,
            cos: c_a,
            sin: s_a,
        },
        Prim::Box {
            center: cb,
            half: hb,
            cos: c_b,
            sin: s_b,
        },
    ) = (a, b)
    else {
        return None;
    };
    let delta = cb - ca;
    let ax = [Vec3::new(c_a, 0.0, s_a), Vec3::new(-s_a, 0.0, c_a)];
    let bx = [Vec3::new(c_b, 0.0, s_b), Vec3::new(-s_b, 0.0, c_b)];
    let planar = |h: Vec3, axes: &[Vec3; 2], n: Vec3| {
        h.x * abs_f32(axes[0].dot(n)) + h.z * abs_f32(axes[1].dot(n))
    };
    let candidates = [Vec3::new(0.0, 1.0, 0.0), ax[0], ax[1], bx[0], bx[1]];
    let mut best: Option<(f32, Vec3)> = None;
    for (i, &n) in candidates.iter().enumerate() {
        let (ra, rb) = if i == 0 {
            (ha.y, hb.y)
        } else {
            (planar(ha, &ax, n), planar(hb, &bx, n))
        };
        let dist = delta.dot(n);
        let overlap = ra + rb - abs_f32(dist);
        if overlap <= 0.0 {
            return None;
        }
        if best.is_none_or(|(o, _)| overlap < o) {
            best = Some((overlap, if dist >= 0.0 { n } else { -n }));
        }
    }
    let (penetration, normal) = best?;
    let clamp_into = |p: Vec3, c: Vec3, h: Vec3, cos: f32, sin: f32| {
        let l = to_local(p - c, cos, sin);
        c + to_world(
            Vec3::new(
                l.x.clamp(-h.x, h.x),
                l.y.clamp(-h.y, h.y),
                l.z.clamp(-h.z, h.z),
            ),
            cos,
            sin,
        )
    };
    let pa = clamp_into(cb, ca, ha, c_a, s_a);
    let pb = clamp_into(ca, cb, hb, c_b, s_b);
    Some(Contact {
        normal,
        penetration,
        point: (pa + pb).scale(0.5),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dynamic() -> BodyKind3D {
        BodyKind3D::Dynamic {
            inv_mass: 1.0,
            restitution: 0.0,
            friction: 0.5,
        }
    }

    #[test]
    fn pair_normals_point_from_a_to_b() {
        let sphere = |x: f32| {
            prim(&RigidBody3D::new(
                BodyId(0),
                dynamic(),
                Vec3::new(x, 0.0, 0.0),
                ColliderShape3D::Sphere { radius: 0.5 },
            ))
        };
        let boxed = |x: f32, yaw: f32| {
            prim(&RigidBody3D::new(
                BodyId(1),
                BodyKind3D::Static,
                Vec3::new(x, 0.0, 0.0),
                ColliderShape3D::Obb {
                    half_extents: Vec3::new(0.5, 0.5, 0.5),
                    yaw,
                },
            ))
        };
        let c = contact(sphere(0.0), sphere(0.8)).unwrap();
        assert!((c.normal.x - 1.0).abs() < 1e-6 && c.normal.y == 0.0);
        assert!((c.penetration - 0.2).abs() < 1e-6);
        let c = contact(sphere(0.0), boxed(0.9, 0.0)).unwrap();
        assert!(
            (c.normal.x - 1.0).abs() < 1e-5 && (c.penetration - 0.1).abs() < 1e-5,
            "{:?} {}",
            c.normal,
            c.penetration
        );
        let c = contact(boxed(0.9, 0.0), sphere(0.0)).unwrap();
        assert!((c.normal.x + 1.0).abs() < 1e-5, "{:?}", c.normal);
        let c = contact(boxed(0.0, 0.0), boxed(0.9, 0.3)).unwrap();
        assert!(c.normal.x > 0.9);
        assert!(contact(boxed(0.0, 0.0), boxed(1.6, 0.0)).is_none());
        let capsule = prim(&RigidBody3D::new(
            BodyId(2),
            dynamic(),
            Vec3::new(0.0, 1.2, 0.0),
            ColliderShape3D::CapsuleY {
                half_segment: 0.5,
                radius: 0.25,
            },
        ));
        let c = contact(boxed(0.0, 0.0), capsule).unwrap();
        assert_eq!(c.normal, Vec3::new(0.0, 1.0, 0.0));
        assert!((c.penetration - 0.05).abs() < 1e-5);
    }
}
