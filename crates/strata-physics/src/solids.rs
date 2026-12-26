//! Loose solids that tumble, bend, snap, bounce, roll and come to rest.
//!
//! A solid's weight, inertia, grip and bounce all come from its [`Material`] and its size. Poles
//! are chains of solids held by [`Link`]s that bend like a beam and break at the material's
//! bending strength. Everything sleeps until something touches it.
//!
//! The solver is extended position-based dynamics with many short substeps and one pass each.
//! It walks its lists in order and uses scalar core math only, so equal inputs give
//! bit-identical state on every target. Units are kilograms, metres, seconds and newtons.

use alloc::vec::Vec;
use core::f32::consts::PI;
use strata_core::math::{abs_f32, clamp_f32, max_f32, min_f32, sqrt_f32};
use strata_core::{DetHasher, Quat, Vec3};

const GRAVITY: f32 = 9.81;
pub const SOLID_SUBSTEPS: u32 = 10;
const MAX_SPEED: f32 = 45.0;
const MAX_SPIN: f32 = 25.0;
/// A group whose solids all stay within this of one place for [`SLEEP_AFTER`] seconds sleeps.
/// Drift, unlike speed, is not fooled by rounding far from the origin.
const STILL_M: f32 = 0.02;
const STILL_RAD: f32 = 0.03;
const SLEEP_AFTER: f32 = 0.8;
/// Rolling resistance of soil, as a share of weight.
const SOIL_DRAG: f32 = 0.05;

/// What a thing is made of. Everything about how it moves follows from this and its size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    /// kg per cubic metre.
    pub density: f32,
    /// Bending stress at which it breaks (Pa).
    pub strength: f32,
    /// Young's modulus (Pa).
    pub stiffness: f32,
    pub friction: f32,
    pub restitution: f32,
}

impl Material {
    /// Living timber. A blow has to be half as strong again as a steady load to break it.
    pub const GREEN_WOOD: Self = Self { density: 900.0, strength: 60.0e6, stiffness: 9.0e9, friction: 0.6, restitution: 0.22 };
    pub const ROCK: Self = Self { density: 2700.0, strength: 15.0e6, stiffness: 50.0e9, friction: 0.7, restitution: 0.18 };
    pub const CONCRETE: Self = Self { density: 2400.0, strength: 5.0e6, stiffness: 30.0e9, friction: 0.7, restitution: 0.1 };
    pub const STEEL: Self = Self { density: 7850.0, strength: 350.0e6, stiffness: 200.0e9, friction: 0.45, restitution: 0.3 };
}

/// A point on a solid that can rest on the ground.
#[derive(Clone, Copy, Debug)]
pub struct Probe {
    pub local: Vec3,
    pub radius: f32,
    /// Metres it gives per newton. Zero is hard.
    pub compliance: f32,
    /// A soft probe is crushed towards this radius while it is loaded.
    pub crushed: f32,
    /// How far it was sunk in the ground when it woke, so it is not thrown out.
    sunk: f32,
    // The ground under it this tick.
    ground: Vec3,
    normal: Vec3,
}

impl Probe {
    pub fn hard(local: Vec3, radius: f32) -> Self {
        Self::soft(local, radius, 0.0, radius)
    }
    pub fn soft(local: Vec3, radius: f32, compliance: f32, crushed: f32) -> Self {
        Self { local, radius, compliance, crushed, sunk: f32::MAX, ground: Vec3::ZERO, normal: Vec3::new(0.0, 1.0, 0.0) }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Solid {
    /// Solids that sleep, wake and are removed together.
    pub group: u32,
    pub pos: Vec3,
    pub rot: Quat,
    pub vel: Vec3,
    pub spin: Vec3,
    pub mass: f32,
    /// One over the inertia about its own axes.
    pub inv_inertia: Vec3,
    /// The core other solids and movers meet: a capsule along its own y axis.
    pub core_half: f32,
    pub core_radius: f32,
    /// Something soft around the core (boughs), and metres it gives per newton.
    pub fringe: f32,
    pub fringe_compliance: f32,
    pub friction: f32,
    pub restitution: f32,
    /// Half of air density times drag coefficient times area.
    pub drag: f32,
    pub asleep: bool,
    quiet_s: f32,
    still_pos: Vec3,
    still_rot: Quat,
    /// Seconds until another knock is reported.
    hush_s: f32,
    first_probe: u32,
    probes: u32,
    prev_pos: Vec3,
    prev_rot: Quat,
    /// This substep's travel. Kept apart from `pos`, which is too coarse far from the origin.
    travel: Vec3,
}

impl Solid {
    pub fn world(&self, local: Vec3) -> Vec3 {
        self.pos + self.rot.rotate_vec3(local)
    }
    pub fn velocity_at(&self, r: Vec3) -> Vec3 {
        self.vel + self.spin.cross(r)
    }
    fn core(&self) -> (Vec3, Vec3) {
        let half = self.rot.rotate_vec3(Vec3::new(0.0, self.core_half, 0.0));
        (self.pos - half, self.pos + half)
    }
    fn inv_mass(&self) -> f32 {
        if self.asleep { 0.0 } else { 1.0 / self.mass }
    }
    fn turn_by(&self, torque: Vec3) -> Vec3 {
        if self.asleep {
            return Vec3::ZERO;
        }
        let l = self.rot.conjugate().rotate_vec3(torque);
        let i = self.inv_inertia;
        self.rot.rotate_vec3(Vec3::new(l.x * i.x, l.y * i.y, l.z * i.z))
    }
    /// How easily a push along `n` at `r` moves it.
    fn give(&self, r: Vec3, n: Vec3) -> f32 {
        let c = r.cross(n);
        self.inv_mass() + c.dot(self.turn_by(c))
    }
    fn shift(&mut self, r: Vec3, p: Vec3) {
        let turn = self.turn_by(r.cross(p));
        self.travel = self.travel + p.scale(self.inv_mass());
        self.pos = self.prev_pos + self.travel;
        self.rot = self.rot.integrate_ang_vel(turn, 1.0);
    }
    fn turn(&mut self, p: Vec3) {
        self.rot = self.rot.integrate_ang_vel(self.turn_by(p), 1.0);
    }
    fn kick(&mut self, r: Vec3, p: Vec3) {
        self.spin = self.spin + self.turn_by(r.cross(p));
        self.vel = self.vel + p.scale(self.inv_mass());
    }
    /// How far the point `r` has moved this substep.
    fn moved(&self, r: Vec3) -> Vec3 {
        let local = self.rot.conjugate().rotate_vec3(r);
        if self.asleep {
            return Vec3::ZERO;
        }
        self.travel + r - self.prev_rot.rotate_vec3(local)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkState {
    Whole,
    /// Past its strength: a hinge of torn fibres that only resists.
    Torn,
    Apart,
}

/// Holds solid `b` to solid `a`, or to the ground.
#[derive(Clone, Copy, Debug)]
pub struct Link {
    pub a: Option<u32>,
    pub b: u32,
    /// Where it holds, in `a`'s frame (the world's for the ground) and in `b`'s.
    pub at_a: Vec3,
    pub at_b: Vec3,
    /// Newton metres per radian.
    pub stiffness: f32,
    /// Newton metres at which it breaks, and the share a torn one still resists with.
    pub strength: f32,
    pub torn_share: f32,
    /// Bend over which that share fades to nothing, and at which the fibres part.
    pub fade_rad: f32,
    pub part_rad: f32,
    pub state: LinkState,
    /// Bending moment it carries, smoothed over a few substeps.
    pub load: f32,
    rest: Quat,
}

/// Something that moves itself and shoves solids about: a capsule with weight behind it.
#[derive(Clone, Copy, Debug)]
pub struct Mover {
    /// The ends of its core now, after this tick's move.
    pub a: Vec3,
    pub b: Vec3,
    pub radius: f32,
    pub vel: Vec3,
    pub mass: f32,
    /// Metres the contact gives per newton, and the most it can push with.
    pub compliance: f32,
    pub max_force: f32,
    /// How far its front is raked, like a plough: 0 pushes things straight ahead, 1 throws
    /// them off at 45 degrees to whichever side they already lean.
    pub rake: f32,
}

#[derive(Clone, Copy, Debug)]
pub enum SolidEvent {
    /// This link went past its strength.
    Snapped { link: u32, at: Vec3 },
    /// This solid hit the ground or another solid, closing at this speed.
    Knocked { solid: u32, at: Vec3, speed: f32 },
}

/// A tapered upright pole: a tree, a mast, a lamp post.
#[derive(Clone, Copy, Debug)]
pub struct Pole<'a> {
    pub material: Material,
    /// The middle of its foot.
    pub foot: Vec3,
    pub height: f32,
    pub foot_radius: f32,
    pub top_radius: f32,
    /// Where it is cut into pieces, as shares of its height, from 0 to 1.
    pub cuts: &'a [f32],
    /// How its foot is held: newton metres per radian, and newton metres to break.
    pub foot_stiffness: f32,
    pub foot_strength: f32,
    pub boughs: Option<Boughs>,
}

/// Branches spread over the upper part of a pole.
#[derive(Clone, Copy, Debug)]
pub struct Boughs {
    pub mass: f32,
    /// Share of the height below which there are none.
    pub from: f32,
    /// Reach at the lowest boughs; they narrow to nothing at the top.
    pub reach: f32,
    /// Newtons per metre each piece's boughs push back with.
    pub spring: f32,
    /// Drag area per square metre of outline.
    pub drag: f32,
}

#[derive(Clone, Debug, Default)]
pub struct Solids {
    pub solids: Vec<Solid>,
    pub links: Vec<Link>,
    probes: Vec<Probe>,
}

struct Touch {
    solid: usize,
    other: Option<usize>,
    /// Contact point from each centre.
    r: Vec3,
    r_other: Vec3,
    normal: Vec3,
    bounce: f32,
    soft: bool,
    /// Normal speed before the substep.
    before: f32,
}

impl Solids {
    pub fn is_empty(&self) -> bool {
        self.solids.is_empty()
    }

    pub fn has_group(&self, group: u32) -> bool {
        self.solids.iter().any(|s| s.group == group)
    }

    fn push(&mut self, mut solid: Solid, probes: &[Probe]) -> u32 {
        solid.first_probe = self.probes.len() as u32;
        solid.probes = probes.len() as u32;
        self.probes.extend_from_slice(probes);
        self.solids.push(solid);
        self.solids.len() as u32 - 1
    }

    fn solid(group: u32, material: Material, pos: Vec3, rot: Quat, mass: f32, inertia: Vec3) -> Solid {
        let inv = |i: f32| 1.0 / max_f32(i, 1e-3);
        Solid {
            group,
            pos,
            rot,
            vel: Vec3::ZERO,
            spin: Vec3::ZERO,
            mass,
            inv_inertia: Vec3::new(inv(inertia.x), inv(inertia.y), inv(inertia.z)),
            core_half: 0.0,
            core_radius: 0.0,
            fringe: 0.0,
            fringe_compliance: 0.0,
            friction: material.friction,
            restitution: material.restitution,
            drag: 0.0,
            asleep: false,
            quiet_s: 0.0,
            still_pos: pos,
            still_rot: rot,
            hush_s: 0.0,
            first_probe: 0,
            probes: 0,
            prev_pos: pos,
            prev_rot: rot,
            travel: Vec3::ZERO,
        }
    }

    /// Add a lump (a rock, a crate, a block) from the outermost points of its shape.
    pub fn add_lump(&mut self, group: u32, material: Material, pos: Vec3, rot: Quat, points: &[Vec3], fill: f32) -> u32 {
        let (mut lo, mut hi) = (Vec3::new(1e9, 1e9, 1e9), Vec3::new(-1e9, -1e9, -1e9));
        for p in points {
            lo = Vec3::new(min_f32(lo.x, p.x), min_f32(lo.y, p.y), min_f32(lo.z, p.z));
            hi = Vec3::new(max_f32(hi.x, p.x), max_f32(hi.y, p.y), max_f32(hi.z, p.z));
        }
        let (size, mid) = (hi - lo, (hi + lo).scale(0.5));
        // `fill` is how much of its box the shape fills: 1 for a crate, about a half for a boulder.
        let mass = max_f32(material.density * size.x * size.y * size.z * fill, 1.0);
        let k = mass / 12.0 * (0.4 + 0.6 * fill);
        let (x2, y2, z2) = (size.x * size.x, size.y * size.y, size.z * size.z);
        let mut solid = Self::solid(group, material, pos + rot.rotate_vec3(mid), rot, mass, Vec3::new(k * (y2 + z2), k * (x2 + z2), k * (x2 + y2)));
        let narrow = min_f32(size.x, min_f32(size.y, size.z));
        solid.core_radius = 0.25 * (narrow + (size.x + size.y + size.z) / 3.0);
        solid.drag = 0.6 * solid.core_radius * solid.core_radius * PI;
        let probes: Vec<Probe> = points.iter().map(|p| Probe::hard(*p - mid, 0.0)).collect();
        self.push(solid, &probes)
    }

    /// Add a pole as a chain of pieces. Returns the index of its lowest piece.
    pub fn add_pole(&mut self, group: u32, pole: &Pole) -> u32 {
        let first = self.solids.len() as u32;
        let radius = |t: f32| pole.foot_radius + (pole.top_radius - pole.foot_radius) * t;
        let m = pole.material;
        // Boughs thin out towards the top, so their mass follows their reach squared.
        let bough = |t: f32| match pole.boughs {
            Some(b) if t > b.from => b.reach * (1.0 - t) / (1.0 - b.from),
            _ => 0.0,
        };
        let share = |a: f32, b: f32| bough((a + b) * 0.5) * bough((a + b) * 0.5) * (b - a);
        let shares = max_f32(pole.cuts.windows(2).map(|c| share(c[0], c[1])).sum::<f32>(), 1e-6);
        for (i, cut) in pole.cuts.windows(2).enumerate() {
            let (t0, t1) = (cut[0], cut[1]);
            let (r0, r1, len) = (radius(t0), radius(t1), (t1 - t0) * pole.height);
            let r = (r0 + r1) * 0.5;
            let wood = m.density * PI * len * (r0 * r0 + r0 * r1 + r1 * r1) / 3.0;
            let reach = bough((t0 + t1) * 0.5);
            let leaves = pole.boughs.map_or(0.0, |b| b.mass * share(t0, t1) / shares);
            let mass = wood + leaves;
            let across = wood * (len * len / 12.0 + r * r / 4.0) + leaves * (len * len / 12.0 + reach * reach / 8.0);
            let along = wood * r * r / 2.0 + leaves * reach * reach / 4.0;
            let mid = pole.foot + Vec3::new(0.0, (t0 + t1) * 0.5 * pole.height, 0.0);
            let mut solid = Self::solid(group, m, mid, Quat::IDENTITY, mass, Vec3::new(across, along, across));
            solid.core_half = max_f32(len * 0.5 - r, 0.05);
            solid.core_radius = r;
            solid.drag = 0.6 * 2.0 * r * len;
            let end = |y: f32, r: f32| Probe::hard(Vec3::new(0.0, y, 0.0), r);
            let mut probes = [end(0.0, 0.0); 4];
            let (low, high) = (max_f32(r0 * 0.9 - len * 0.5, -len * 0.5 + 0.02), len * 0.5 - r1);
            (probes[0], probes[1]) = (end(low, r0), end(high, r1));
            let mut n = 2;
            if let Some(b) = pole.boughs.filter(|_| reach > 0.05) {
                solid.fringe = reach;
                solid.fringe_compliance = 1.0 / b.spring;
                solid.drag += b.drag * reach * len;
                for (y, r) in [(-len * 0.35, bough(t0 + (t1 - t0) * 0.15)), (len * 0.35, bough(t0 + (t1 - t0) * 0.85))] {
                    if r > 0.05 {
                        probes[n] = Probe::soft(Vec3::new(0.0, y, 0.0), r, 2.0 / b.spring, r * 0.35);
                        n += 1;
                    }
                }
            }
            let b = self.push(solid, &probes[..n]);
            let at_b = Vec3::new(0.0, -len * 0.5, 0.0);
            let link = if i == 0 {
                // It pivots about the middle of its rounded foot, so tipping never fights the ground.
                Link {
                    a: None,
                    b,
                    at_a: pole.foot + Vec3::new(0.0, low + len * 0.5, 0.0),
                    at_b: Vec3::new(0.0, low, 0.0),
                    stiffness: pole.foot_stiffness,
                    strength: pole.foot_strength,
                    torn_share: 0.7,
                    fade_rad: 0.35,
                    part_rad: 1.15,
                    state: LinkState::Whole,
                    load: 0.0,
                    rest: Quat::IDENTITY,
                }
            } else {
                let below = &self.solids[b as usize - 1];
                Link {
                    a: Some(b - 1),
                    b,
                    at_a: Vec3::new(0.0, pole.foot.y + t0 * pole.height - below.pos.y, 0.0),
                    at_b,
                    // A round beam: E I over the length between the two middles, and M = S pi r^3 / 4.
                    stiffness: m.stiffness * PI * r0 * r0 * r0 * r0 / 4.0 / len,
                    strength: m.strength * PI * r0 * r0 * r0 / 4.0,
                    torn_share: 0.12,
                    fade_rad: 0.9,
                    part_rad: 0.9,
                    state: LinkState::Whole,
                    load: 0.0,
                    rest: Quat::IDENTITY,
                }
            };
            self.links.push(link);
        }
        first
    }

    /// Take a whole group out.
    pub fn remove_group(&mut self, group: u32) {
        let mut to = Vec::with_capacity(self.solids.len());
        let (mut kept, mut probes) = (Vec::new(), Vec::new());
        for s in &self.solids {
            if s.group == group {
                to.push(u32::MAX);
                continue;
            }
            to.push(kept.len() as u32);
            let mut s = *s;
            let from = s.first_probe as usize;
            s.first_probe = probes.len() as u32;
            probes.extend_from_slice(&self.probes[from..from + s.probes as usize]);
            kept.push(s);
        }
        self.links.retain(|l| to[l.b as usize] != u32::MAX);
        for l in &mut self.links {
            l.b = to[l.b as usize];
            l.a = l.a.map(|a| to[a as usize]);
        }
        (self.solids, self.probes) = (kept, probes);
    }

    pub fn wake(&mut self, group: u32) {
        for s in self.solids.iter_mut().filter(|s| s.group == group) {
            s.asleep = false;
            s.quiet_s = 0.0;
        }
    }

    pub fn hash_into(&self, h: &mut DetHasher) {
        for s in &self.solids {
            h.write_u32(s.group | u32::from(s.asleep) << 31);
            for v in [s.pos.x, s.pos.y, s.pos.z, s.rot.x, s.rot.y, s.rot.z, s.rot.w, s.vel.x, s.vel.y, s.vel.z] {
                h.write_u32(v.to_bits());
            }
        }
        for l in &self.links {
            h.write_u32(l.state as u32);
        }
    }

    /// Move everything on by `dt`. Movers come back slowed by what they hit.
    pub fn step(&mut self, dt: f32, ground: impl Fn(f32, f32) -> f32, movers: &mut [Mover], mut event: impl FnMut(SolidEvent)) {
        self.wake_touched(movers, dt);
        if self.solids.iter().all(|s| s.asleep) {
            return;
        }
        for s in self.solids.iter_mut().filter(|s| !s.asleep) {
            s.hush_s = max_f32(0.0, s.hush_s - dt);
            let probes = &mut self.probes[s.first_probe as usize..(s.first_probe + s.probes) as usize];
            for p in probes {
                let at = s.pos + s.rot.rotate_vec3(p.local);
                let y = ground(at.x, at.z);
                p.ground = Vec3::new(at.x, y, at.z);
                // Only what is near the ground needs its slope.
                if at.y - p.radius < y + 1.5 {
                    const E: f32 = 0.35;
                    p.normal = Vec3::new(y - ground(at.x + E, at.z), E, y - ground(at.x, at.z + E)).normalize_or_zero();
                }
                let depth = p.radius - (at - p.ground).dot(p.normal);
                p.sunk = clamp_f32(depth, 0.0, p.sunk);
                if p.compliance > 0.0 && depth > 0.0 {
                    p.radius = max_f32(p.crushed, p.radius - depth * 1.5 * dt);
                }
            }
        }
        let pairs = self.near_pairs(dt);
        let h = dt / SOLID_SUBSTEPS as f32;
        let mut touches: Vec<Touch> = Vec::new();
        for sub in 0..SOLID_SUBSTEPS {
            touches.clear();
            for s in self.solids.iter_mut().filter(|s| !s.asleep) {
                s.vel.y -= GRAVITY * h;
                let slow = 1.0 / (1.0 + s.drag * s.vel.len() / s.mass * h);
                s.vel = s.vel.scale(slow);
                s.spin = s.spin.scale(slow);
                (s.prev_pos, s.prev_rot) = (s.pos, s.rot);
                s.travel = s.vel.scale(h);
                s.pos = s.prev_pos + s.travel;
                s.rot = s.rot.integrate_ang_vel(s.spin, h);
            }
            self.hold_links(h, &mut event);
            self.meet_ground(h, &mut touches, &mut event);
            self.meet_each_other(h, &pairs, &mut touches, &mut event);
            // Where the movers are in this substep: they have already made this tick's move.
            let behind = (SOLID_SUBSTEPS - 1 - sub) as f32 * h;
            self.meet_movers(h, behind, movers);
            for s in self.solids.iter_mut().filter(|s| !s.asleep) {
                s.vel = s.travel.scale(1.0 / h);
                let d = s.rot * s.prev_rot.conjugate();
                let k = if d.w < 0.0 { -2.0 } else { 2.0 } / h;
                s.spin = Vec3::new(d.x * k, d.y * k, d.z * k);
            }
            self.settle_speeds(h, &touches);
        }
        self.rest_the_quiet(dt);
    }

    fn wake_touched(&mut self, movers: &[Mover], dt: f32) {
        if self.solids.iter().all(|s| !s.asleep) {
            return;
        }
        let mut stirred: Vec<u32> = Vec::new();
        for s in self.solids.iter().filter(|s| s.asleep) {
            if stirred.contains(&s.group) {
                continue;
            }
            let hit = |a: Vec3, b: Vec3, reach: f32, vel: Vec3| {
                let (c, d) = s.core();
                let (p, q) = closest(a, b, c, d);
                vel.len_sq() > 0.04 && p.dist(q) < reach + s.core_radius + vel.len() * dt
            };
            if movers.iter().any(|m| hit(m.a, m.b, m.radius, m.vel))
                || self.solids.iter().any(|o| {
                    let (a, b) = o.core();
                    !o.asleep && o.vel.len_sq() > 0.36 && o.group != s.group && hit(a, b, o.core_radius, o.vel)
                })
            {
                stirred.push(s.group);
            }
        }
        for g in stirred {
            self.wake(g);
        }
    }

    fn near_pairs(&self, dt: f32) -> Vec<(u32, u32)> {
        let mut pairs = Vec::new();
        let size = |s: &Solid| s.core_half + max_f32(s.core_radius, s.fringe) + s.vel.len() * dt;
        for (i, a) in self.solids.iter().enumerate() {
            for (j, b) in self.solids.iter().enumerate().skip(i + 1) {
                if a.asleep && b.asleep {
                    continue;
                }
                let reach = size(a) + size(b);
                if (a.pos - b.pos).len_sq() > reach * reach {
                    continue;
                }
                let held = |l: &Link| l.state != LinkState::Apart && l.b == j as u32 && l.a == Some(i as u32);
                if !(a.group == b.group && self.links.iter().any(held)) {
                    pairs.push((i as u32, j as u32));
                }
            }
        }
        pairs
    }

    fn hold_links(&mut self, h: f32, event: &mut impl FnMut(SolidEvent)) {
        for (id, l) in self.links.iter_mut().enumerate() {
            let bi = l.b as usize;
            if l.state == LinkState::Apart || self.solids[bi].asleep {
                continue;
            }
            // The bend between the two, against how they were built.
            let qa = l.a.map_or(Quat::IDENTITY, |a| self.solids[a as usize].rot);
            let bend = rotation_vector(qa * l.rest * self.solids[bi].rot.conjugate());
            let angle = bend.len();
            if angle > 1e-7 {
                let axis = bend.scale(1.0 / angle);
                let w = axis.dot(self.solids[bi].turn_by(axis)) + l.a.map_or(0.0, |a| axis.dot(self.solids[a as usize].turn_by(axis)));
                let most = if l.state == LinkState::Torn { l.strength * l.torn_share * clamp_f32(1.0 - angle_of(qa, self.solids[bi].rot) / l.fade_rad, 0.0, 1.0) } else { f32::MAX };
                let soft = 1.0 / (l.stiffness * h * h);
                let push = angle / (w + soft);
                let moment = push / (h * h);
                if moment > most {
                    // Torn fibres slip: they stop pulling back towards where they were.
                    let keep = most / l.stiffness;
                    let slip = Quat::from_axis_angle(axis, -max_f32(angle - keep, 0.0));
                    l.rest = (qa.conjugate() * slip * qa * l.rest).normalize();
                }
                let p = axis.scale(min_f32(moment, most) * h * h);
                self.solids[bi].turn(p);
                if let Some(a) = l.a {
                    self.solids[a as usize].turn(-p);
                }
                l.load += (min_f32(moment, most) - l.load) * 0.35;
            }
            let rb = self.solids[bi].rot.rotate_vec3(l.at_b);
            let pb = self.solids[bi].pos + rb;
            let (ra, pa) = match l.a {
                Some(a) => {
                    let s = &self.solids[a as usize];
                    let r = s.rot.rotate_vec3(l.at_a);
                    (r, s.pos + r)
                }
                None => (Vec3::ZERO, l.at_a),
            };
            let gap = pa - pb;
            let far = gap.len();
            if far > 1e-7 {
                let n = gap.scale(1.0 / far);
                let w = self.solids[bi].give(rb, n) + l.a.map_or(0.0, |a| self.solids[a as usize].give(ra, n));
                let p = n.scale(far / w);
                self.solids[bi].shift(rb, p);
                if let Some(a) = l.a {
                    self.solids[a as usize].shift(ra, -p);
                }
            }
            if l.state == LinkState::Whole && l.load > l.strength {
                l.state = LinkState::Torn;
                event(SolidEvent::Snapped { link: id as u32, at: pb });
            }
            if l.state == LinkState::Torn && angle_of(qa, self.solids[bi].rot) > l.part_rad {
                l.state = LinkState::Apart;
            }
        }
    }

    fn meet_ground(&mut self, h: f32, touches: &mut Vec<Touch>, event: &mut impl FnMut(SolidEvent)) {
        for (i, s) in self.solids.iter_mut().enumerate() {
            if s.asleep {
                continue;
            }
            for p in &self.probes[s.first_probe as usize..(s.first_probe + s.probes) as usize] {
                let n = p.normal;
                let r = s.rot.rotate_vec3(p.local) - n.scale(p.radius);
                let depth = (p.ground - s.pos - r).dot(n) - p.sunk;
                if depth <= 0.0 {
                    continue;
                }
                let before = s.velocity_at(r).dot(n);
                let push = depth / (s.give(r, n) + p.compliance / (h * h));
                s.shift(r, n.scale(push));
                let slide = s.moved(r);
                rub(s, None, r, Vec3::ZERO, slide - n.scale(slide.dot(n)), s.friction * push);
                if before < -1.6 && s.hush_s <= 0.0 && p.compliance == 0.0 {
                    s.hush_s = 0.4;
                    event(SolidEvent::Knocked { solid: i as u32, at: s.pos + r, speed: -before });
                }
                touches.push(Touch { solid: i, other: None, r, r_other: Vec3::ZERO, normal: n, bounce: s.restitution, soft: p.compliance > 0.0, before });
            }
        }
    }

    fn meet_each_other(&mut self, h: f32, pairs: &[(u32, u32)], touches: &mut Vec<Touch>, event: &mut impl FnMut(SolidEvent)) {
        for &(i, j) in pairs {
            let (i, j) = (i as usize, j as usize);
            let (mut a, mut b) = (self.solids[i], self.solids[j]);
            let ((a0, a1), (b0, b1)) = (a.core(), b.core());
            let (pa, pb) = closest(a0, a1, b0, b1);
            let apart = pa - pb;
            let far = apart.len();
            let hard = a.core_radius + b.core_radius;
            // Boughs give way long before a trunk does.
            let soft = 0.6 * max_f32(a.fringe + b.core_radius, b.fringe + a.core_radius);
            if far >= max_f32(hard, soft) || far < 1e-5 {
                continue;
            }
            let n = apart.scale(1.0 / far);
            let (ra, rb) = (pa - n.scale(a.core_radius) - a.pos, pb + n.scale(b.core_radius) - b.pos);
            let w = a.give(ra, n) + b.give(rb, n);
            if w <= 0.0 {
                continue;
            }
            let before = (a.velocity_at(ra) - b.velocity_at(rb)).dot(n);
            let is_hard = far < hard;
            // Two that start out overlapping ease apart instead of bursting.
            let push = if is_hard {
                min_f32(hard - far, 3.0 * h + max_f32(-before, 0.0) * h) / w
            } else {
                (soft - far) / (w + (a.fringe_compliance + b.fringe_compliance) / (h * h))
            };
            a.shift(ra, n.scale(push));
            b.shift(rb, n.scale(-push));
            let slide = a.moved(ra) - b.moved(rb);
            let grip = min_f32(a.friction, b.friction) * push;
            rub(&mut a, Some(&mut b), ra, rb, slide - n.scale(slide.dot(n)), grip);
            if is_hard && before < -1.6 && a.hush_s <= 0.0 {
                a.hush_s = 0.4;
                event(SolidEvent::Knocked { solid: i as u32, at: pb, speed: -before });
            }
            (self.solids[i], self.solids[j]) = (a, b);
            let bounce = min_f32(a.restitution, b.restitution);
            touches.push(Touch { solid: i, other: Some(j), r: ra, r_other: rb, normal: n, bounce, soft: !is_hard, before });
        }
    }

    fn meet_movers(&mut self, h: f32, behind: f32, movers: &mut [Mover]) {
        for m in movers {
            let back = m.vel.scale(behind);
            let (a, b) = (m.a - back, m.b - back);
            for s in self.solids.iter_mut().filter(|s| !s.asleep) {
                let reach = m.radius + s.core_radius;
                let far = reach + s.core_half + (b - a).len();
                if (s.pos - a).len_sq() > far * far {
                    continue;
                }
                let (c, d) = s.core();
                let (pm, ps) = closest(a, b, c, d);
                let apart = ps - pm;
                let gap = apart.len();
                if gap >= reach || gap < 1e-5 {
                    continue;
                }
                let straight = apart.scale(1.0 / gap);
                let side = Vec3::new(-m.vel.z, 0.0, m.vel.x).normalize_or_zero();
                let lean = if (s.pos - pm).dot(side) < 0.0 { -m.rake } else { m.rake };
                let n = (straight + side.scale(lean * max_f32(straight.dot(m.vel.normalize_or_zero()), 0.0))).normalize_or_zero();
                let r = ps - straight.scale(s.core_radius) - s.pos;
                let w = s.give(r, n) + 1.0 / m.mass;
                let push = min_f32((reach - gap) / (w + m.compliance / (h * h)), m.max_force * h * h);
                // Shoved, it leaves no faster than the mover comes at it: the blow crushes, it does not spring.
                let along = s.moved(r).dot(n);
                let limit = max_f32((max_f32(m.vel.dot(n), 0.0) + 0.8) * h - along, 0.0) / w;
                let push = min_f32(push, limit);
                s.shift(r, n.scale(push));
                let slide = s.moved(r) - m.vel.scale(h);
                rub(s, None, r, Vec3::ZERO, slide - n.scale(slide.dot(n)), 0.2 * push);
                m.vel = m.vel - n.scale(push / h / m.mass);
            }
        }
    }

    /// Give each touch its bounce, bleed off bending, and keep speeds sane.
    fn settle_speeds(&mut self, h: f32, touches: &[Touch]) {
        for t in touches {
            let s = &self.solids[t.solid];
            let other = t.other.map(|o| &self.solids[o]);
            let now = (s.velocity_at(t.r) - other.map_or(Vec3::ZERO, |o| o.velocity_at(t.r_other))).dot(t.normal);
            let want = if t.before < -0.6 { -t.bounce * t.before } else { 0.0 };
            let w = s.give(t.r, t.normal) + other.map_or(0.0, |o| o.give(t.r_other, t.normal));
            if w <= 0.0 {
                continue;
            }
            // Boughs cushion: they give and sway back, losing speed all the while.
            let change = if t.soft { -now * min_f32(5.0 * h, 1.0) } else { want - now };
            let p = t.normal.scale(change / w);
            self.solids[t.solid].kick(t.r, p);
            if let Some(o) = t.other {
                self.solids[o].kick(t.r_other, -p);
            } else if !t.soft {
                // Soft ground gives under a rolling thing and takes its spin.
                let s = &mut self.solids[t.solid];
                let slower = SOIL_DRAG * GRAVITY / max_f32(s.core_radius, 0.1) * h;
                s.spin = s.spin.scale(max_f32(1.0 - slower / max_f32(s.spin.len(), 1e-6), 0.0));
            }
        }
        for l in self.links.iter().filter(|l| l.state != LinkState::Apart) {
            let b = &self.solids[l.b as usize];
            if b.asleep {
                continue;
            }
            // Wood soaks up a little of every bend; a held foot soaks up more.
            let (soak, a_spin) = match l.a {
                Some(a) => (0.004, self.solids[a as usize].spin),
                None => (0.05, Vec3::ZERO),
            };
            let rel = b.spin - a_spin;
            let speed = rel.len();
            if speed < 1e-6 {
                continue;
            }
            let axis = rel.scale(1.0 / speed);
            let w = axis.dot(b.turn_by(axis)) + l.a.map_or(0.0, |a| axis.dot(self.solids[a as usize].turn_by(axis)));
            let k = l.stiffness * soak * h * if l.state == LinkState::Torn { l.torn_share * 0.1 } else { 1.0 };
            let p = axis.scale(-speed * k / (1.0 + k * w));
            let db = self.solids[l.b as usize].turn_by(p);
            self.solids[l.b as usize].spin = self.solids[l.b as usize].spin + db;
            if let Some(a) = l.a {
                let da = self.solids[a as usize].turn_by(p);
                self.solids[a as usize].spin = self.solids[a as usize].spin - da;
            }
        }
        for s in self.solids.iter_mut().filter(|s| !s.asleep) {
            let (v, w) = (s.vel.len(), s.spin.len());
            if v > MAX_SPEED {
                s.vel = s.vel.scale(MAX_SPEED / v);
            }
            if w > MAX_SPIN {
                s.spin = s.spin.scale(MAX_SPIN / w);
            }
        }
    }

    fn rest_the_quiet(&mut self, dt: f32) {
        for i in 0..self.solids.len() {
            let s = &mut self.solids[i];
            if s.asleep {
                continue;
            }
            if s.pos.dist(s.still_pos) < STILL_M && angle_of(s.rot, s.still_rot) < STILL_RAD {
                s.quiet_s += dt;
            } else {
                (s.still_pos, s.still_rot, s.quiet_s) = (s.pos, s.rot, 0.0);
            }
        }
        for i in 0..self.solids.len() {
            let s = self.solids[i];
            if s.asleep || s.quiet_s < SLEEP_AFTER || (i > 0 && self.solids[i - 1].group == s.group) {
                continue;
            }
            if self.solids.iter().all(|o| o.group != s.group || o.quiet_s >= SLEEP_AFTER) {
                for o in self.solids.iter_mut().filter(|o| o.group == s.group) {
                    (o.asleep, o.vel, o.spin) = (true, Vec3::ZERO, Vec3::ZERO);
                }
            }
        }
    }
}

/// Undo sliding, as far as the grip allows.
fn rub(a: &mut Solid, b: Option<&mut Solid>, ra: Vec3, rb: Vec3, slide: Vec3, grip: f32) {
    let far = slide.len();
    if far < 1e-7 {
        return;
    }
    let n = slide.scale(1.0 / far);
    let w = a.give(ra, n) + b.as_ref().map_or(0.0, |b| b.give(rb, n));
    if w <= 0.0 {
        return;
    }
    let p = n.scale(min_f32(far / w, grip));
    a.shift(ra, -p);
    if let Some(b) = b {
        b.shift(rb, p);
    }
}

/// Axis times angle, for a turn of less than half a circle.
fn rotation_vector(q: Quat) -> Vec3 {
    let k = if q.w < 0.0 { -1.0 } else { 1.0 };
    let v = Vec3::new(q.x * k, q.y * k, q.z * k);
    let s = v.len();
    if s < 1e-6 {
        return v.scale(2.0);
    }
    v.scale(2.0 * strata_core::math::atan2_f32(s, abs_f32(q.w)) / s)
}

/// How far two parts have turned from being in line.
fn angle_of(a: Quat, b: Quat) -> f32 {
    rotation_vector(a * b.conjugate()).len()
}

/// The nearest points of two line segments.
fn closest(a0: Vec3, a1: Vec3, b0: Vec3, b1: Vec3) -> (Vec3, Vec3) {
    let (u, v, w) = (a1 - a0, b1 - b0, a0 - b0);
    let (a, b, c, d, e) = (u.dot(u), u.dot(v), v.dot(v), u.dot(w), v.dot(w));
    let det = a * c - b * b;
    let mut s = if det > 1e-6 * a * c { clamp_f32((b * e - c * d) / det, 0.0, 1.0) } else { 0.5 };
    let t = if c > 1e-9 { clamp_f32((b * s + e) / c, 0.0, 1.0) } else { 0.0 };
    s = if a > 1e-9 { clamp_f32((b * t - d) / a, 0.0, 1.0) } else { 0.0 };
    (a0 + u.scale(s), b0 + v.scale(t))
}

/// Points spread over an ellipsoid, for a rounded lump with no mesh of its own.
pub fn ellipsoid_points(half: Vec3, count: u32) -> Vec<Vec3> {
    (0..count)
        .map(|i| {
            let y = 1.0 - 2.0 * (i as f32 + 0.5) / count as f32;
            let (r, a) = (sqrt_f32(1.0 - y * y), i as f32 * 2.399_963);
            Vec3::new(half.x * r * strata_core::math::cos_f32(a), half.y * y, half.z * r * strata_core::math::sin_f32(a))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 1.0 / 60.0;
    const CUTS: [f32; 7] = [0.0, 0.11, 0.22, 0.34, 0.48, 0.68, 1.0];

    fn tree(foot_strength: f32) -> Pole<'static> {
        Pole {
            material: Material::GREEN_WOOD,
            foot: Vec3::new(400.0, 0.0, 0.0),
            height: 23.5,
            foot_radius: 0.28,
            top_radius: 0.06,
            cuts: &CUTS,
            foot_stiffness: foot_strength / 0.05,
            foot_strength,
            boughs: Some(Boughs { mass: 600.0, from: 0.35, reach: 2.6, spring: 3000.0, drag: 0.5 }),
        }
    }

    fn run(world: &mut Solids, seconds: f32, movers: &mut [Mover]) -> Vec<SolidEvent> {
        let mut news = Vec::new();
        for _ in 0..(seconds / DT) as u32 {
            for m in movers.iter_mut() {
                (m.a, m.b) = (m.a + m.vel.scale(DT), m.b + m.vel.scale(DT));
            }
            world.step(DT, |_, _| 0.0, movers, |e| news.push(e));
        }
        news
    }

    fn hull(speed: f32) -> Mover {
        let at = Vec3::new(392.0, 5.0, 0.0);
        Mover { a: at, b: at + Vec3::new(1.2, 0.0, 0.0), radius: 1.6, vel: Vec3::new(speed, 0.0, 0.0), mass: 45_000.0, compliance: 2.0e-7, max_force: 4.0e6, rake: 0.5 }
    }

    #[test]
    fn a_dropped_rock_bounces_tumbles_and_sleeps() {
        let mut w = Solids::default();
        let points = ellipsoid_points(Vec3::new(0.9, 0.6, 0.7), 20);
        w.add_lump(0, Material::ROCK, Vec3::new(300.0, 4.0, 0.0), Quat::from_axis_angle(Vec3::new(1.0, 0.3, 0.2), 0.7), &points, 0.52);
        w.solids[0].vel = Vec3::new(5.0, 0.0, 0.0);
        let news = run(&mut w, 8.0, &mut []);
        let s = w.solids[0];
        assert!(news.iter().any(|e| matches!(e, SolidEvent::Knocked { .. })));
        assert!(s.asleep && (0.3..0.95).contains(&s.pos.y), "{s:?}");
        assert!((301.0..312.0).contains(&s.pos.x) && angle_of(s.rot, Quat::IDENTITY) > 0.2, "{s:?}");
    }

    #[test]
    fn an_untouched_pole_stands_and_sleeps() {
        let mut w = Solids::default();
        w.add_pole(0, &tree(280_000.0));
        run(&mut w, 6.0, &mut []);
        let top = w.solids[5];
        assert!(w.solids.iter().all(|s| s.asleep), "{:?}", w.solids);
        assert!(abs_f32(top.pos.x - 400.0) < 0.05 && w.links.iter().all(|l| l.state == LinkState::Whole), "{top:?}");
    }

    #[test]
    fn a_pole_bends_like_a_beam_and_breaks_at_its_strength() {
        // A steel post clamped at its foot with a steady push at the top.
        let post = Pole { height: 4.0, foot_radius: 0.05, top_radius: 0.05, cuts: &[0.0, 0.25, 0.5, 0.75, 1.0], material: Material::STEEL, foot_stiffness: 1e8, foot_strength: 1e9, boughs: None, ..tree(1.0) };
        let push = |force: f32| {
            let mut w = Solids::default();
            w.add_pole(0, &post);
            for _ in 0..240 {
                let s = &mut w.solids[3];
                s.vel.x += force / s.mass * DT;
                w.wake(0);
                w.step(DT, |_, _| 0.0, &mut [], |_| {});
            }
            w
        };
        // F L^3 / 3 E I with the push half a metre from the top gives 2.9 cm for 2 kN.
        let bent = push(2_000.0);
        let x = bent.solids[3].pos.x - 400.0;
        assert!((0.020..0.035).contains(&x), "{x}");
        let snapped = push(16_000.0).links.iter().any(|l| l.state != LinkState::Whole);
        assert!(snapped && bent.links.iter().all(|l| l.state == LinkState::Whole));
    }

    #[test]
    fn a_heavy_mover_fells_a_tree_and_loses_speed() {
        for speed in [2.0, 8.0] {
            let mut w = Solids::default();
            w.add_pole(0, &tree(280_000.0));
            let (mut m, mut slowest) = ([hull(speed)], speed);
            let mut news = Vec::new();
            for _ in 0..900 {
                // Its legs keep driving.
                m[0].vel.x += (speed - m[0].vel.x) * 4.4 * DT;
                slowest = min_f32(slowest, m[0].vel.x);
                news.extend(run(&mut w, DT * 1.01, &mut m));
            }
            assert!(news.iter().any(|e| matches!(e, SolidEvent::Snapped { .. })), "at {speed}");
            assert!(slowest < speed * 0.97, "at {speed}: {slowest}");
            assert!(w.solids.iter().all(|s| s.pos.y < 3.5 && s.pos.y > 0.0), "at {speed}: {:?}", w.solids);
            assert!(w.solids.iter().all(|s| s.asleep), "at {speed}: {:?}", w.solids);
        }
    }

    #[test]
    fn a_log_rolls_down_a_slope_and_stops_on_the_flat() {
        let mut w = Solids::default();
        let log = Pole { height: 5.0, cuts: &[0.0, 1.0], foot_radius: 0.3, top_radius: 0.3, boughs: None, ..tree(1.0) };
        w.add_pole(0, &log);
        w.links.clear();
        w.solids[0].rot = Quat::from_axis_angle(Vec3::new(1.0, 0.0, 0.0), PI * 0.5);
        w.solids[0].pos = Vec3::new(0.0, 4.4, 0.0);
        for _ in 0..1800 {
            w.step(DT, |x, _| max_f32(0.0, 4.0 - x * 0.4), &mut [], |_| {});
        }
        let s = w.solids[0];
        assert!(s.pos.x > 9.0 && abs_f32(s.pos.y - 0.3) < 0.1, "{s:?}");
    }
}
