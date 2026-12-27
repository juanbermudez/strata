//! What a recipe may contain, in one table. It drives validation messages, the published
//! schema and the docs, so an author never meets a field the table does not explain.
use serde_json::{json, Map, Value};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FieldKind {
    Number,
    Integer,
    Bool,
    /// Two numbers, `[min, max]`.
    Span,
    /// Two numbers, `[at birth, at death]`.
    Pair,
    /// Two numbers in metres, `[half length, half width]`.
    Extents,
    /// Three linear RGB numbers.
    Color,
    /// Three numbers in metres or m/s.
    Vector,
    /// `[[age, value], ...]` with age rising from 0 to 1.
    Curve,
    OneOf(&'static [&'static str]),
    ManyOf(&'static [&'static str]),
}

impl FieldKind {
    fn describe(self) -> String {
        match self {
            Self::Number => "number".into(),
            Self::Integer => "whole number".into(),
            Self::Bool => "true or false".into(),
            Self::Span => "[min, max]".into(),
            Self::Pair => "[at birth, at death]".into(),
            Self::Extents => "[half length, half width]".into(),
            Self::Color => "[r, g, b] linear".into(),
            Self::Vector => "[x, y, z]".into(),
            Self::Curve => "[[age 0-1, value], ...] with age rising".into(),
            Self::OneOf(names) => format!("one of {}", names.join(", ")),
            Self::ManyOf(names) => format!("list of {}", names.join(", ")),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct FieldSpec {
    pub name: &'static str,
    pub kind: FieldKind,
    pub unit: &'static str,
    /// Accepted range. Values outside are rejected.
    pub range: [f32; 2],
    /// Where good-looking values usually sit.
    pub typical: [f32; 2],
    /// JSON for the value used when the field is left out. `None` means it is required.
    pub default: Option<&'static str>,
    pub doc: &'static str,
}

#[derive(Clone, Copy, Debug)]
pub struct LayerSpec {
    pub name: &'static str,
    pub doc: &'static str,
    pub fields: &'static [FieldSpec],
    /// A complete layer that renders well as it stands.
    pub example: &'static str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VfxProblem {
    pub path: String,
    pub problem: String,
    pub fix: String,
}

impl std::fmt::Display for VfxProblem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {} {}", self.path, self.problem, self.fix)
    }
}

const ANY: [f32; 2] = [f32::MIN, f32::MAX];

const fn field(
    name: &'static str,
    kind: FieldKind,
    unit: &'static str,
    range: [f32; 2],
    typical: [f32; 2],
    default: Option<&'static str>,
    doc: &'static str,
) -> FieldSpec {
    FieldSpec {
        name,
        kind,
        unit,
        range,
        typical,
        default,
        doc,
    }
}

use FieldKind::*;

pub const MATERIALS: &[&str] = &[
    "soil", "mud", "sand", "rock", "concrete", "metal", "wood", "foliage", "snow", "water",
];

/// Fields every layer takes.
pub const COMMON_FIELDS: &[FieldSpec] = &[
    field("delay", Number, "s", [0., 60.], [0., 0.3], Some("0"), "Wait after the effect starts. Stagger layers so they do not all peak on frame one."),
    field("lifetime", Number, "s", [0.001, 600.], [0.05, 3.], None, "How long the layer runs. For particles it is how long they keep being born, not how long each lives."),
    field("intensity", Curve, "", [0., 100.], [0., 1.], Some("[[0, 1]]"), "Strength over the layer's lifetime. For particles it is the birth rate."),
    field("surfaces", ManyOf(MATERIALS), "", ANY, ANY, Some("[]"), "Play this layer only on these surfaces. Leave out for all. Use it to give metal sparks and soil clods in one recipe."),
];

const SPRITES: &[&str] = &[
    "dust", "smoke", "fire", "spark", "ember", "chunk", "flake", "mist", "droplet",
];

pub const LAYERS: &[LayerSpec] = &[
    LayerSpec {
        name: "particles",
        doc: "Bodies simulated on the GPU: dust, smoke, fire, sparks, embers, clods, leaves, spray. They fall, drift in the wind, swirl, bounce off what the camera sees and are lit by the sun, sky and nearby lights. Reach for this first.",
        fields: &[
            field("sprite", OneOf(SPRITES), "", ANY, ANY, None, "Look and lighting. dust tears into wisps, smoke is dense, fire cools into soot, spark is a hot streak, ember a slow glowing fleck, chunk a solid tumbling stone, flake a flat leaf or scrap, mist clean vapour, droplet a water streak."),
            field("count", Integer, "", [1., 4096.], [6., 200.], None, "Particles born over `lifetime` at strength 1. Soft sprites need few (6-40), sparks and chunks many (30-200)."),
            field("life", Span, "s", [0.01, 60.], [0.3, 4.], None, "How long each particle lives."),
            field("size", Span, "m", [0.001, 30.], [0.02, 1.5], None, "Radius at birth. Sparks 0.005-0.02 up close, 0.015-0.04 seen from 20 m, chunks 0.02-0.15, dust 0.2-1."),
            field("size_over_life", Curve, "x", [0., 100.], [0.3, 5.], Some("[[0, 1]]"), "Multiplies size. Smoke grows fast then slows, such as [[0, 0.4], [0.2, 1.6], [1, 3]]."),
            field("opacity", Number, "", [0., 1.], [0.2, 1.], Some("1"), "Peak cover. Keep dust under 0.6 so layers build depth."),
            field("opacity_over_life", Curve, "x", [0., 1.], [0., 1.], Some("[[0, 1]]"), "Multiplies opacity. End at 0 or the particle pops."),
            field("shape", OneOf(&["sphere", "disc", "ring"]), "", ANY, ANY, Some("\"sphere\""), "Where particles are born. disc and ring face the effect direction."),
            field("spawn_radius", Number, "m", [0., 100.], [0., 1.], Some("0"), "Size of that shape."),
            field("direction", OneOf(&["axis", "up", "outward"]), "", ANY, ANY, Some("\"axis\""), "Launch along the effect direction, straight up, or outward from its centre."),
            field("cone", Number, "degrees", [0., 180.], [10., 80.], Some("0"), "Half angle around the launch direction. 180 fires everywhere."),
            field("speed", Span, "m/s", [0., 1000.], [0.5, 25.], Some("[0, 0]"), "Launch speed."),
            field("inherit_velocity", Number, "", [0., 1.], [0., 0.5], Some("0"), "Share of the emitter's own speed the particle keeps."),
            field("gravity", Number, "m/s²", [-100., 100.], [0., 9.81], Some("0"), "Pull down. 9.81 for solids, 0-1 for dust, negative rises."),
            field("drag", Number, "1/s", [0., 60.], [0.3, 6.], Some("0"), "How fast it takes on the speed of the air. Smoke 1.5-4, sparks 0.3-1, chunks 0-0.2."),
            field("wind", Number, "", [0., 1.], [0.3, 1.], Some("0"), "Share of the scene wind it feels. Needs drag."),
            field("turbulence", Number, "m/s", [0., 50.], [0.2, 3.], Some("0"), "Speed of swirling air. Needs drag."),
            field("turbulence_scale", Number, "m", [0.05, 100.], [0.5, 4.], Some("1"), "Width of one swirl. About the size of the whole cloud reads best."),
            field("buoyancy", Number, "m/s²", [0., 100.], [0.5, 8.], Some("0"), "Lift from heat that fades by the end of life."),
            field("collide", Bool, "", ANY, ANY, Some("true"), "Bounce off and slide over the ground and visible surfaces."),
            field("bounce", Number, "", [0., 1.], [0.15, 0.6], Some("0"), "Speed kept off a surface. Sparks 0.4-0.65, stones 0.2-0.35."),
            field("friction", Number, "", [0., 1.], [0.1, 0.6], Some("0"), "Speed lost along a surface at each touch."),
            field("color", Color, "albedo", [0., 1.], [0.02, 0.8], Some("[1, 1, 1]"), "How much light it reflects, not how bright it glows. Soot 0.02-0.05, soil 0.05-0.2, pale dust 0.3-0.5."),
            field("color_end", Color, "albedo", [0., 1.], [0.02, 0.8], None, "Colour at death. Same as color when left out."),
            field("surface_tint", Number, "", [0., 1.], [0.7, 1.], Some("0"), "Blend from color to the colour of whatever was hit. Use 1 for thrown ground."),
            field("temperature", Pair, "K", [0., 12000.], [1100., 5500.], Some("[0, 0]"), "Glow. 0 is none, 1200 deep red, 2200 orange, 3600 yellow, 5500 white. Cools fast then slow. A fire that ends above 2300 stays flame, one that ends below 1400 burns down to soot."),
            field("emission", Number, "x", [0., 100.], [0.3, 12.], Some("1"), "Brightness of that glow. Small far sparks need 4-12 to read."),
            field("stretch", Number, "s", [0., 1.], [0.01, 0.05], Some("0"), "Streak length as seconds of travel, for spark and droplet."),
            field("spin", Number, "rad/s", [0., 100.], [0.2, 12.], Some("0"), "Fastest roll. Smoke 0.2-0.6, chunks 4-15."),
            field("looping", Bool, "", ANY, ANY, Some("false"), "Repeat births every lifetime until the effect stops being played. For fires, vents and jets."),
        ],
        example: r#"{"type": "particles", "sprite": "chunk", "lifetime": 0.03, "count": 60, "life": [0.8, 1.8], "size": [0.015, 0.09], "opacity_over_life": [[0, 1], [0.85, 1], [1, 0]], "spawn_radius": 0.15, "cone": 38, "speed": [2, 9], "gravity": 9.81, "drag": 0.1, "bounce": 0.25, "friction": 0.4, "surface_tint": 1, "spin": 12}"#,
    },
    LayerSpec {
        name: "fog_volume",
        doc: "One soft cloud with real depth. Objects stand inside it, light shafts and shadows cross it, lamps glow in it and it shades the ground. Use it for ground mist, steam, a dust cloud that lingers, or the body of smoke under a few smoke particles. It has no fine edges, so add particles for detail. At most 64 show in a frame.",
        fields: &[
            field("size", Vector, "m", [0.05, 200.], [0.5, 15.], None, "Half width, half height and half depth at birth. Flat and wide reads as mist."),
            field("size_over_life", Curve, "x", [0., 100.], [0.3, 4.], Some("[[0, 1]]"), "Multiplies size. Clouds grow fast then slow."),
            field("density", Number, "1/m", [0., 20.], [0.03, 2.], None, "Light stopped per metre at the core. Mist 0.03-0.1, dust 0.2-0.8, thick smoke 1-3. Scale it down for big clouds: size times density near 2 already hides what is behind."),
            field("color", Color, "albedo", [0., 1.], [0.03, 0.9], None, "How much light it scatters. Water mist 0.9, dust 0.3-0.5, oil smoke 0.04."),
            field("surface_tint", Number, "", [0., 1.], [0.5, 1.], Some("0"), "Blend from color to the colour of whatever was hit."),
            field("glow", Color, "HDR", [0., 100.], [0., 4.], Some("[0, 0, 0]"), "Light the core gives off per metre, such as fire inside smoke."),
            field("glow_over_life", Curve, "x", [0., 100.], [0., 1.], Some("[[0, 1]]"), "Multiplies glow."),
            field("lift", Number, "m", [-50., 100.], [0., 4.], Some("0"), "Height of the centre above the origin."),
            field("rise", Number, "m/s", [-20., 50.], [0., 3.], Some("0"), "Climb speed, fading over life. With hold, how fast the billows climb through it."),
            field("wind", Number, "", [0., 1.], [0.3, 1.], Some("0"), "Share of the scene wind that carries it away."),
            field("break_up", Number, "", [0., 1.], [0.3, 0.9], Some("0.5"), "How ragged it is. 0 smooth, 1 torn."),
            field("grain", Number, "m", [0.1, 50.], [0.5, 5.], Some("1"), "Width of the billows. About a third of the cloud."),
            field("shadow", Number, "", [0., 1.], [0., 1.], Some("1"), "How dark a shadow it lays on the ground."),
            field("hold", Bool, "", ANY, ANY, Some("false"), "Stay at the middle of every curve until the effect stops being played. For mist, vents and fires."),
        ],
        example: r#"{"type": "fog_volume", "lifetime": 5, "intensity": [[0, 0], [0.04, 1], [0.4, 0.5], [1, 0]], "size": [1.6, 1, 1.6], "size_over_life": [[0, 0.4], [0.15, 1.4], [1, 2.4]], "density": 0.7, "color": [0.42, 0.37, 0.3], "surface_tint": 0.7, "lift": 0.8, "rise": 0.6, "wind": 0.8, "break_up": 0.7, "grain": 0.9}"#,
    },
    LayerSpec {
        name: "flash_light",
        doc: "A point light that decays. It lights the scene and the particles. At most 32 lights show in a frame, so use one per effect.",
        fields: &[
            field("radius", Number, "m", [0.1, 200.], [4., 25.], None, "How far the light reaches."),
            field("color", Color, "linear", [0., 10.], [0., 1.], None, "Light colour."),
            field("peak_intensity", Number, "", [0., 5000.], [5., 300.], None, "Brightness at the start."),
            field("decay_rate", Number, "1/s", [0., 200.], [4., 40.], None, "How fast it dies. 20 halves it every 35 ms."),
        ],
        example: r#"{"type": "flash_light", "lifetime": 0.25, "radius": 12, "color": [1, 0.62, 0.3], "peak_intensity": 80, "decay_rate": 18}"#,
    },
    LayerSpec {
        name: "shock_ring",
        doc: "Glowing torus rings that travel along the effect direction.",
        fields: &[
            field("count", Integer, "", [1., 64.], [1., 4.], None, "Rings."),
            field("spacing", Number, "m", [0., 100.], [0.2, 2.], None, "Gap between rings."),
            field("start_radius", Number, "m", [0.001, 200.], [0.1, 1.], None, "Radius at the start."),
            field("end_radius", Number, "m", [0.001, 200.], [1., 8.], None, "Radius at the end."),
            field("thickness", Number, "m", [0.001, 20.], [0.02, 0.2], None, "Tube radius."),
            field("color", Color, "HDR", [0., 100.], [0., 4.], None, "Emitted light."),
            field("drift_speed", Number, "m/s", [-500., 500.], [0., 10.], None, "Speed along the direction."),
        ],
        example: r#"{"type": "shock_ring", "lifetime": 0.2, "count": 1, "spacing": 0, "start_radius": 0.2, "end_radius": 3.5, "thickness": 0.05, "color": [1.2, 1.1, 0.9], "drift_speed": 0}"#,
    },
    LayerSpec {
        name: "pressure_front",
        doc: "A curved sheet of air that lights up with plasma threads, then bursts outward along the effect direction and bends the view. Repeat it at falling radii for a train of pulses.",
        fields: &[
            field("start_radius", Number, "m", [0.01, 500.], [1., 20.], None, "Distance from the origin where the air breaks down."),
            field("end_radius", Number, "m", [0.01, 500.], [2., 30.], None, "Distance the front reaches."),
            field("half_angle", Number, "rad", [0.05, 3.1], [0.4, 1.2], None, "From the middle of the sheet to its rim."),
            field("thickness", Number, "m", [0.01, 20.], [0.2, 1.5], None, "Depth of the squeezed air."),
            field("refraction", Number, "x", [0., 20.], [0.3, 2.], None, "How strongly it bends the view."),
            field("cell", Number, "m", [0.01, 20.], [0.1, 0.6], None, "Gap between plasma threads. Real ones sit a quarter wavelength apart."),
            field("color", Color, "HDR", [0., 100.], [0., 8.], None, "Light of the threads."),
            field("glow", Curve, "", [0., 10.], [0., 1.], None, "Thread brightness over life. Keep it to the first tenth."),
            field("vapor", Curve, "", [0., 1.], [0., 0.5], None, "Mist behind the front over life."),
        ],
        example: r#"{"type": "pressure_front", "lifetime": 0.3, "start_radius": 6, "end_radius": 10, "half_angle": 1, "thickness": 0.6, "refraction": 1, "cell": 0.25, "color": [2.2, 1.6, 5], "glow": [[0, 1], [0.12, 0]], "vapor": [[0, 0], [0.3, 0.3], [1, 0]]}"#,
    },
    LayerSpec {
        name: "volumetric_plume",
        doc: "A cluster of camera-facing sprites placed by formula. Use kind shock_disc or heat_haze for heat distortion, thruster_plume for a jet and muzzle_flare for a gun. Prefer particles for smoke, fire and dust.",
        fields: &[
            field("kind", OneOf(&["blast", "flame", "smoke", "thruster_plume", "muzzle_flare", "shock_disc", "heat_haze"]), "", ANY, ANY, None, "What it draws."),
            field("count", Integer, "", [1., 256.], [1., 12.], None, "Sprites."),
            field("spread", Number, "m", [0., 100.], [0., 2.], None, "Distance sprites drift apart."),
            field("upward_loft", Number, "m/s", [-100., 100.], [0., 3.], None, "Rise speed."),
            field("min_deck_clearance", Number, "m", [0., 100.], [0., 0.5], None, "Gap kept above the ground."),
            field("radius", Curve, "m", [0., 200.], [0.1, 4.], None, "Sprite radius over life."),
            field("tint", Color, "HDR", [0., 100.], [0., 2.], None, "Colour."),
            field("opacity", Curve, "", [0., 1.], [0., 1.], None, "Cover over life."),
            field("emission_gain", Number, "x", [0., 100.], [0.5, 3.], Some("0"), "Glow multiplier. 0 means 1."),
            field("flipbook_speed", Number, "x", [0., 20.], [0.5, 1.5], Some("0"), "Sheet playback speed. 0 picks one for the kind."),
        ],
        example: r#"{"type": "volumetric_plume", "kind": "heat_haze", "lifetime": 0.35, "count": 1, "spread": 0, "upward_loft": 0, "min_deck_clearance": 0.05, "radius": [[0, 0.3], [1, 5]], "tint": [0.3, 0.27, 0.22], "opacity": [[0, 0.7], [1, 0]]}"#,
    },
    LayerSpec {
        name: "beam_ribbon",
        doc: "A straight glowing beam along the effect direction.",
        fields: &[
            field("core_width", Number, "m", [0.0001, 20.], [0.02, 0.2], None, "Width of the bright core."),
            field("core_color", Color, "HDR", [0., 100.], [0., 6.], None, "Core light."),
            field("sheath_width", Number, "m", [0.0001, 50.], [0.1, 0.8], None, "Width of the glow around it. At least core_width."),
            field("sheath_color", Color, "HDR", [0., 100.], [0., 3.], None, "Glow light."),
            field("noise_speed", Number, "1/s", [-500., 500.], [5., 40.], None, "How fast the filaments run."),
            field("length", Number, "m", [0.01, 5000.], [2., 80.], None, "Beam length."),
        ],
        example: r#"{"type": "beam_ribbon", "lifetime": 0.18, "core_width": 0.05, "core_color": [5, 5.5, 6], "sheath_width": 0.3, "sheath_color": [0.3, 0.9, 2], "noise_speed": 18, "length": 30, "intensity": [[0, 1], [1, 0]]}"#,
    },
    LayerSpec {
        name: "spark_arc",
        doc: "Sparks drawn as fixed arcs that do not bounce. Prefer particles with sprite spark.",
        fields: &[
            field("count", Integer, "", [1., 512.], [10., 80.], None, "Sparks."),
            field("speed_min", Number, "m/s", [0., 1000.], [2., 10.], None, "Slowest."),
            field("speed_max", Number, "m/s", [0., 1000.], [8., 40.], None, "Fastest. At least speed_min."),
            field("gravity", Number, "m/s²", [-100., 100.], [5., 12.], None, "Pull down."),
            field("streak_length", Number, "m", [0.001, 50.], [0.1, 0.6], None, "Streak length."),
            field("drag", Number, "1/s", [0., 60.], [0.5, 2.], None, "Slowdown."),
            field("color", Color, "HDR", [0., 100.], [0., 1.], None, "Spark light."),
        ],
        example: r#"{"type": "spark_arc", "lifetime": 0.6, "count": 40, "speed_min": 3, "speed_max": 14, "gravity": 9.8, "streak_length": 0.25, "drag": 1, "color": [1, 0.8, 0.55], "intensity": [[0, 1], [1, 0]]}"#,
    },
    LayerSpec {
        name: "shell_burst",
        doc: "Brass casings thrown sideways that bounce once.",
        fields: &[
            field("count", Integer, "", [1., 64.], [1., 4.], None, "Casings."),
            field("eject_velocity", Vector, "m/s", [-500., 500.], [-4., 4.], None, "Sideways, across and along the effect direction."),
            field("spin", Number, "rad/s", [-500., 500.], [10., 40.], None, "Tumble."),
            field("bounce_height", Number, "m", [0., 20.], [0.05, 0.3], None, "Height of the bounce."),
            field("color", Color, "albedo", [0., 1.], [0.2, 0.9], None, "Metal colour."),
            field("radius", Number, "m", [0.0001, 10.], [0.02, 0.1], None, "Casing size."),
        ],
        example: r#"{"type": "shell_burst", "lifetime": 1.2, "count": 2, "eject_velocity": [2.4, 0.4, 1.2], "spin": 24, "bounce_height": 0.14, "color": [0.8, 0.58, 0.24], "radius": 0.05}"#,
    },
    LayerSpec {
        name: "ground_mark",
        doc: "Presses a real hollow with a raised rim into the terrain: footprints, craters, ruts. Shapes near the camera cast shadows. The mark softens over its lifetime.",
        fields: &[
            field("shape", OneOf(&["bowl", "pad", "split_tread"]), "", ANY, ANY, None, "bowl for craters, pad for a flat foot or skid, split_tread for a two-toed foot."),
            field("half_extents", Extents, "m", [0.08, 6.], [0.3, 3.], None, "Half length along the effect direction, then half width."),
            field("depth", Number, "m", [0., 1.5], [0.05, 0.8], None, "Hollow in loam. Hard ground takes 0.12 of it, sand 1.25, mud 1.55."),
            field("rim", Number, "m", [0., 0.6], [0.02, 0.3], None, "Height of the pushed-up lip in loam."),
            field("soil", OneOf(&["hard", "loam", "sand", "mud"]), "", ANY, ANY, Some("\"loam\""), "How far the ground gives."),
            field("drag", Number, "m", [0., 5.], [0., 1.5], Some("0"), "Length of the scrape trailing behind."),
            field("water", Number, "", [0., 1.], [0., 0.6], Some("0"), "Water held in the hollow."),
            field("char", Number, "", [0., 1.], [0., 0.9], Some("0"), "Burnt share."),
        ],
        example: r#"{"type": "ground_mark", "lifetime": 60, "shape": "bowl", "half_extents": [1.6, 1.6], "depth": 0.5, "rim": 0.18, "char": 0.7}"#,
    },
    LayerSpec {
        name: "surface_mark",
        doc: "Projects a lit mark from the decal atlas onto whatever is hit: scorch, soot, cracks. Faces along the effect direction.",
        fields: &[
            field("half_extents", Vector, "m", [0.005, 64.], [0.1, 3.], Some("[0.5, 0.5, 0.1]"), "Half width, half height and projection depth. Keep depth thin so the mark does not reach the far side."),
            field("slot", Integer, "", [0., 7.], [0., 7.], Some("0"), "Picture in the 4 by 2 atlas, left to right, then down."),
            field("roll", Number, "rad", [-6.2831855, 6.2831855], [-3.1, 3.1], Some("0"), "Turn around the effect direction."),
            field("opacity", Number, "", [0., 1.], [0.4, 1.], Some("1"), "Cover, multiplied by intensity."),
            field("normal_strength", Number, "", [0., 1.], [0.3, 1.], Some("1"), "How strongly its relief bends the light."),
            field("emissive_gain", Number, "x", [0., 32.], [0., 6.], Some("0"), "Glow of the picture's hot parts."),
            field("roughness_override", Number, "", [-1., 1.], [-1., 1.], Some("-1"), "Roughness from 0 to 1, or exactly -1 to keep the picture's own."),
        ],
        example: r#"{"type": "surface_mark", "lifetime": 20, "half_extents": [0.8, 0.8, 0.15], "slot": 0}"#,
    },
    LayerSpec {
        name: "weather_sheet",
        doc: "A small box of falling rain or drifting ash around the origin.",
        fields: &[
            field("kind", OneOf(&["rain", "ash"]), "", ANY, ANY, None, "What falls."),
            field("density", Integer, "", [1., 2048.], [40., 300.], None, "Streaks."),
            field("slant_angle", Number, "rad", [-1.5, 1.5], [0., 0.4], None, "Lean from vertical."),
            field("shimmer_intensity", Number, "x", [0., 50.], [0.3, 1.5], None, "Brightness."),
        ],
        example: r#"{"type": "weather_sheet", "lifetime": 3, "kind": "rain", "density": 160, "slant_angle": 0.15, "shimmer_intensity": 0.8}"#,
    },
];

/// The closest known name, when it is close enough to be a typo.
fn nearest<'a>(name: &str, known: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let distance = |a: &str, b: &str| {
        let b: Vec<char> = b.chars().collect();
        let mut row: Vec<usize> = (0..=b.len()).collect();
        for (i, ca) in a.chars().enumerate() {
            let mut corner = i;
            row[0] = i + 1;
            for (j, cb) in b.iter().enumerate() {
                let next = (corner + usize::from(ca != *cb))
                    .min(row[j] + 1)
                    .min(row[j + 1] + 1);
                corner = row[j + 1];
                row[j + 1] = next;
            }
        }
        row[b.len()]
    };
    known
        .map(|k| (distance(name, k), k))
        .min()
        .filter(|(d, k)| *d <= 2.max(k.len() / 3))
        .map(|(_, k)| k)
}

fn plain(v: f32) -> String {
    format!("{v}")
}

impl FieldSpec {
    fn hint(&self) -> String {
        let unit = if self.unit.is_empty() {
            String::new()
        } else {
            format!(" {}", self.unit)
        };
        if self.typical == ANY {
            format!("Use {}.", self.kind.describe())
        } else {
            format!(
                "Use {}, usually {} to {}{unit}.",
                self.kind.describe(),
                plain(self.typical[0]),
                plain(self.typical[1])
            )
        }
    }

    fn check(&self, v: &Value) -> Result<(), String> {
        let shown = || {
            let s = v.to_string();
            if s.chars().count() > 60 {
                format!("{}...", s.chars().take(57).collect::<String>())
            } else {
                s
            }
        };
        let number = |v: &Value, what: &str| -> Result<f32, String> {
            let x = v
                .as_f64()
                .ok_or_else(|| format!("{what}{v} is not a number."))? as f32;
            if x < self.range[0] || x > self.range[1] {
                return Err(format!(
                    "{what}{} is outside {} to {}.",
                    plain(x),
                    plain(self.range[0]),
                    plain(self.range[1])
                ));
            }
            Ok(x)
        };
        let numbers = |n: usize| -> Result<Vec<f32>, String> {
            match v.as_array() {
                Some(a) if a.len() == n => a.iter().map(|x| number(x, "")).collect(),
                _ => Err(format!("{} is not a list of {n} numbers.", shown())),
            }
        };
        let known = |v: &Value, names: &[&str]| match v.as_str() {
            Some(s) if names.contains(&s) => Ok(()),
            Some(s) => Err(match nearest(s, names.iter().copied()) {
                Some(n) => format!("\"{s}\" is not known. Did you mean \"{n}\"?"),
                None => format!("\"{s}\" is not known."),
            }),
            None => Err(format!("{v} is not a name.")),
        };
        match self.kind {
            Number => number(v, "").map(drop),
            Integer if v.as_u64().is_none() => Err(format!("{} is not a whole number.", shown())),
            Integer => number(v, "").map(drop),
            Bool => v
                .as_bool()
                .map(drop)
                .ok_or_else(|| format!("{} is not true or false.", shown())),
            Span => {
                let a = numbers(2)?;
                if a[1] < a[0] {
                    return Err(format!("{} runs from high to low.", shown()));
                }
                Ok(())
            }
            Pair | Extents => numbers(2).map(drop),
            Color | Vector => numbers(3).map(drop),
            OneOf(names) => known(v, names),
            ManyOf(names) => v
                .as_array()
                .ok_or_else(|| format!("{} is not a list.", shown()))?
                .iter()
                .try_for_each(|v| known(v, names)),
            Curve => {
                let keys = v
                    .as_array()
                    .filter(|a| !a.is_empty())
                    .ok_or_else(|| format!("{} is not a list of [age, value] keys.", shown()))?;
                let mut last = -1.;
                for (i, key) in keys.iter().enumerate() {
                    let pair = key
                        .as_array()
                        .filter(|k| k.len() == 2)
                        .ok_or_else(|| format!("key {i} is {key}, not [age, value]."))?;
                    let age = pair[0]
                        .as_f64()
                        .filter(|a| (0. ..=1.).contains(a))
                        .ok_or_else(|| format!("key {i} has age {}, not 0 to 1.", pair[0]))?;
                    if age <= last {
                        return Err(format!("key {i} has age {age}, not after key {}.", i - 1));
                    }
                    last = age;
                    number(&pair[1], &format!("key {i} value "))?;
                }
                Ok(())
            }
        }
    }

    fn to_json(self) -> Value {
        let mut o = Map::new();
        o.insert("type".into(), json!(self.kind.describe()));
        if !self.unit.is_empty() {
            o.insert("unit".into(), json!(self.unit));
        }
        if self.range != ANY {
            // Print the authored decimals, not their f64 expansion.
            let short = |v: [f32; 2]| -> Vec<f64> {
                v.iter().map(|x| plain(*x).parse().unwrap()).collect()
            };
            o.insert("range".into(), json!(short(self.range)));
            o.insert("typical".into(), json!(short(self.typical)));
        }
        match self.default {
            Some(d) => o.insert("default".into(), serde_json::from_str(d).unwrap()),
            None if self.name == "color_end" => o.insert("default".into(), json!("same as color")),
            None => o.insert("required".into(), json!(true)),
        };
        o.insert("about".into(), json!(self.doc));
        Value::Object(o)
    }

    fn required(&self) -> bool {
        self.default.is_none() && self.name != "color_end"
    }
}

/// Every reason a recipe would be refused, each with the way to fix it.
pub fn check_recipe(json: &str) -> Vec<VfxProblem> {
    let problem = |path: String, problem: String, fix: String| VfxProblem { path, problem, fix };
    let root: Value = match serde_json::from_str(json) {
        Ok(v) => v,
        Err(e) => {
            return vec![problem(
                "recipe".into(),
                format!("not valid JSON: {e}."),
                "Check for a missing comma, bracket or quote there.".into(),
            )]
        }
    };
    let shape = "A recipe is {\"layers\": [ {\"type\": \"particles\", ...}, ... ]}.";
    let Some(object) = root.as_object() else {
        return vec![problem(
            "recipe".into(),
            "not an object.".into(),
            shape.into(),
        )];
    };
    let mut out = Vec::new();
    for key in object.keys().filter(|k| *k != "layers") {
        out.push(problem(
            key.clone(),
            "is not a recipe field.".into(),
            shape.into(),
        ));
    }
    let Some(layers) = object
        .get("layers")
        .and_then(Value::as_array)
        .filter(|l| !l.is_empty())
    else {
        out.push(problem(
            "layers".into(),
            "is missing or empty.".into(),
            shape.into(),
        ));
        return out;
    };
    for (i, layer) in layers.iter().enumerate() {
        check_layer(&format!("layers[{i}]"), layer, &mut out);
    }
    out
}

fn check_layer(at: &str, layer: &Value, out: &mut Vec<VfxProblem>) {
    let mut push =
        |path: String, problem: String, fix: String| out.push(VfxProblem { path, problem, fix });
    let names = || LAYERS.iter().map(|l| l.name);
    let choices = || format!("Use one of {}.", names().collect::<Vec<_>>().join(", "));
    let Some(object) = layer.as_object() else {
        return push(at.into(), "is not an object.".into(), choices());
    };
    let Some(kind) = object.get("type").and_then(Value::as_str) else {
        return push(format!("{at}.type"), "is missing.".into(), choices());
    };
    let Some(spec) = LAYERS.iter().find(|l| l.name == kind) else {
        // A layer the engine reads but this table does not describe yet.
        if serde_json::from_value::<super::VfxLayer>(layer.clone()).is_ok() {
            return;
        }
        let fix = match nearest(kind, names()) {
            Some(n) => format!("Did you mean \"{n}\"?"),
            None => choices(),
        };
        return push(
            format!("{at}.type"),
            format!("\"{kind}\" is not a layer type."),
            fix,
        );
    };
    let fields = || COMMON_FIELDS.iter().chain(spec.fields);
    for (key, value) in object.iter().filter(|(k, _)| *k != "type") {
        let path = format!("{at}.{key}");
        match fields().find(|f| f.name == key) {
            Some(f) => {
                if let Err(e) = f.check(value) {
                    push(path, e, f.hint());
                }
            }
            None => {
                let fix = match nearest(key, fields().map(|f| f.name)) {
                    Some(n) => format!("Did you mean \"{n}\"?"),
                    None => format!(
                        "Remove it. {kind} takes {}.",
                        fields().map(|f| f.name).collect::<Vec<_>>().join(", ")
                    ),
                };
                push(path, format!("is not a {kind} field."), fix);
            }
        }
    }
    for f in fields().filter(|f| f.required() && !object.contains_key(f.name)) {
        push(format!("{at}.{}", f.name), "is required.".into(), f.hint());
    }
    let number = |name: &str| object.get(name).and_then(Value::as_f64);
    for (low, high) in [("speed_min", "speed_max"), ("core_width", "sheath_width")] {
        if let (Some(a), Some(b)) = (number(low), number(high)) {
            if b < a {
                push(
                    format!("{at}.{high}"),
                    format!("{b} is below {low} {a}."),
                    format!("Raise it to at least {a}."),
                );
            }
        }
    }
}

/// Advice about recipes that are valid but will look wrong or cost too much.
pub fn advise_recipe(recipe: &super::VfxRecipe) -> Vec<VfxProblem> {
    let mut out = Vec::new();
    let mut total = 0;
    for (i, layer) in recipe.layers.iter().enumerate() {
        let super::Emitter::Particles(l) = &layer.emitter else {
            continue;
        };
        total += l.peak_alive(layer.lifetime);
        let mut say = |name: &str, problem: &str, fix: &str| {
            out.push(VfxProblem {
                path: format!("layers[{i}].{name}"),
                problem: problem.into(),
                fix: fix.into(),
            })
        };
        let ends_visible = l.opacity_over_life.at(1.) > 0.02;
        if ends_visible {
            say(
                "opacity_over_life",
                "stays visible until it vanishes, so it will pop.",
                "End the curve at 0, such as [[0, 1], [0.7, 1], [1, 0]].",
            );
        }
        if l.drag == 0. && (l.wind > 0. || l.turbulence > 0.) {
            say(
                "drag",
                "is 0, so wind and turbulence do nothing.",
                "Set drag to 1 or more.",
            );
        }
        let hot = l.temperature[0] > 0.;
        let glows = matches!(
            l.sprite,
            super::ParticleSprite::Fire
                | super::ParticleSprite::Spark
                | super::ParticleSprite::Ember
        );
        if glows && !hot {
            say(
                "temperature",
                "is 0, so this sprite gives no light.",
                "Set it, such as [3200, 1300].",
            );
        }
        if l.sprite == super::ParticleSprite::Spark && l.stretch == 0. {
            say(
                "stretch",
                "is 0, so sparks draw as dots.",
                "Set it to about 0.02.",
            );
        }
        let area = l.count as f32 * l.opacity * (l.size[1] * l.size_over_life.peak()).powi(2);
        if area > 400. {
            say(
                "count",
                "with this size covers the screen many times over, which is slow.",
                "Halve count or size.",
            );
        }
    }
    if total > 6_000 {
        out.push(VfxProblem {
            path: "layers".into(),
            problem: format!("keep {total} particles alive at once. The whole scene shares 32768."),
            fix: "Lower count or life.".into(),
        });
    }
    out
}

/// The schema an author needs: one layer type, or all of them in brief.
pub fn describe(layer: Option<&str>) -> Result<Value, String> {
    let fields = |list: &[FieldSpec]| -> Value {
        list.iter()
            .map(|f| (f.name.to_string(), f.to_json()))
            .collect::<Map<_, _>>()
            .into()
    };
    if let Some(name) = layer {
        let spec = LAYERS.iter().find(|l| l.name == name).ok_or_else(|| {
            let names: Vec<_> = LAYERS.iter().map(|l| l.name).collect();
            match nearest(name, names.iter().copied()) {
                Some(n) => format!("no layer type \"{name}\". Did you mean \"{n}\"?"),
                None => format!("no layer type \"{name}\". Use one of {}.", names.join(", ")),
            }
        })?;
        return Ok(json!({
            "type": spec.name,
            "about": spec.doc,
            "fields": fields(spec.fields),
            "every_layer_also_takes": fields(COMMON_FIELDS),
            "example": serde_json::from_str::<Value>(spec.example).unwrap(),
        }));
    }
    Ok(json!({
        "recipe": {"layers": ["one object per layer, played together from time 0"]},
        "layer_types": LAYERS.iter().map(|l| json!({"type": l.name, "about": l.doc})).collect::<Vec<_>>(),
        "every_layer_takes": fields(COMMON_FIELDS),
        "units": "Metres, seconds, degrees for cones, linear colour. +Y is up.",
        "how_to_make_it_look_real": [
            "Start with what throws the energy: one short flash_light plus a few hot sparks in the first 50 ms.",
            "Then mass: chunks on arcs with gravity 9.81, bounce and friction.",
            "Then air: 10-40 dust or smoke puffs that burst out fast, meet strong drag, grow, then drift with wind for seconds.",
            "Give layers different delays and lives. An effect that peaks all at once looks fake.",
            "Set surface_tint 1 on thrown ground, and use surfaces to swap layers by what was hit.",
            "Render, look at the sheet, name the worst flaw, fix that, render again."
        ],
        "limits": {"particles_alive": 32768, "born_per_frame": 4096, "lights_per_frame": 32},
    }))
}
