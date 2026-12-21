//! Stateful compiler from resolved logical geometry to native-resolution draws.

use super::gpu::Bindings;
use crate::text::{mtsdf::BAKE_EM, shape_and_wrap_ltr, GlyphCache, MtsdfPage};
use ab_glyph::{Font, FontArc};
use glam::Mat4;
use std::{collections::BTreeMap, ops::Range};
use strata_ui::{
    scene::{UiImageSource, UiNodeKind, UiSceneNode},
    text::TextMeasure,
    UiNodeId, UiRect, UiScene,
};

#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct UiSdfInstance {
    pub geom: [f32; 4],
    pub param: [f32; 4],
    pub color: [f32; 4],
    pub clip: [f32; 4],
    pub tags: [u32; 4],
}
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct CanvasRow {
    pub mvp: [f32; 16],
    pub size_pad: [f32; 4],
}
const _: [(); 80] = [(); size_of::<UiSdfInstance>()];
const _: [(); 80] = [(); size_of::<CanvasRow>()];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum UiView {
    None,
    PortraitAtlas,
    ImageAtlas,
    HeatmapR16F,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrawRun {
    pub view: UiView,
    pub instances: Range<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct UiScenePlan {
    pub instance_count: u32,
    pub surface_px: [u32; 2],
    pub dpi_scale: f32,
    pub instances: Vec<UiSdfInstance>,
    pub canvases: Vec<CanvasRow>,
    pub runs: Vec<DrawRun>,
    pub(super) bindings: Option<Bindings>,
}

impl UiScenePlan {
    pub fn is_empty(&self) -> bool {
        self.instance_count == 0
    }

    fn push(&mut self, s: UiSdfInstance, view: UiView) {
        if s.clip[0] >= s.clip[2]
            || s.clip[1] >= s.clip[3]
            || !s
                .geom
                .iter()
                .chain(&s.param)
                .chain(&s.color)
                .chain(&s.clip)
                .all(|x| x.is_finite())
        {
            return;
        }
        let start = self.instance_count;
        self.instances.push(s);
        self.instance_count += 1;
        if let Some(last) = self.runs.last_mut().filter(|r| r.view == view) {
            last.instances.end += 1;
        } else {
            self.runs.push(DrawRun {
                view,
                instances: start..start + 1,
            });
        }
    }
}

/// Optional per-node paint data absent from the headless scene. Dimensions are logical.
/// Lines span the rectangle's diagonal. Circles fit its minor axis.
#[derive(Clone, Copy, Debug)]
pub enum UiPrimitive {
    Quad {
        corners: u8,
    },
    Line {
        width: f32,
        round: bool,
    },
    Ring {
        width: f32,
    },
    Arc {
        width: f32,
        start: f32,
        sweep: f32,
        round: bool,
    },
    Bar {
        fraction: f32,
    },
    Text {
        size: f32,
    },
    Marker,
    Heatmap {
        min: f32,
        max: f32,
        row: u8,
    },
    CompareBar {
        signed_fraction: f32,
    },
}

#[derive(Clone, Default)]
pub struct UiCompiler<'a> {
    last_surface_px: [u32; 2],
    pub primitives: BTreeMap<UiNodeId, UiPrimitive>,
    pub glyphs: GlyphCache,
    pub mtsdf: MtsdfPage,
    pub metrics: Option<&'a TextMeasure<'a>>,
}

fn rect(r: UiRect, d: f32) -> [f32; 4] {
    [r.x * d, r.y * d, r.w * d, r.h * d]
}
fn clip(r: Option<UiRect>, plan: &UiScenePlan) -> [f32; 4] {
    let [w, h] = plan.surface_px.map(|x| x as f32);
    let d = plan.dpi_scale;
    r.map_or([0., 0., w, h], |r| {
        [
            (r.x * d).max(0.),
            (r.y * d).max(0.),
            (r.right() * d).min(w),
            (r.bottom() * d).min(h),
        ]
    })
}
fn tile_uv(tile: u16) -> [f32; 4] {
    let x = (tile % 4) as f32 * 0.25;
    let y = (tile / 4) as f32 * 0.5;
    [x, y, x + 0.25, y + 0.5]
}
fn pack(c: [f32; 4]) -> u32 {
    u32::from_le_bytes(c.map(|x| (x.clamp(0., 1.) * 255.).round() as u8))
}

impl UiCompiler<'_> {
    pub fn new() -> Self {
        Self::default()
    }
    /// Supply the face at boot to enable labels and prewarm the physical pixel size.
    pub fn with_font(font: FontArc, boot_px: f32) -> Self {
        Self {
            glyphs: GlyphCache::with_font(font, boot_px),
            ..Default::default()
        }
    }
    pub fn last_surface_px(&self) -> [u32; 2] {
        self.last_surface_px
    }
    pub fn prepare(
        &mut self,
        scene: &UiScene,
        surface_px: [u32; 2],
        dpi_scale: f32,
    ) -> UiScenePlan {
        self.last_surface_px = surface_px;
        self.glyphs.begin_frame();
        let d = if dpi_scale.is_finite() && dpi_scale > 0. {
            dpi_scale
        } else {
            1.
        };
        let mut plan = UiScenePlan {
            surface_px,
            dpi_scale: d,
            ..Default::default()
        };
        if surface_px.contains(&0) {
            return plan;
        }
        plan.canvases.push(CanvasRow {
            mvp: Mat4::IDENTITY.to_cols_array(),
            size_pad: [surface_px[0] as f32, surface_px[1] as f32, 1., 1.],
        });
        enum Item<'b> {
            Node(&'b UiSceneNode),
            Chart(&'b strata_ui::scene::UiChartSlot),
            Portrait(&'b strata_ui::scene::UiPortraitSlot),
        }
        let mut items: Vec<_> = scene
            .nodes
            .iter()
            .map(|n| (n.layer, Item::Node(n)))
            .chain(scene.charts.iter().map(|c| (c.layer, Item::Chart(c))))
            .chain(scene.portraits.iter().map(|p| (p.layer, Item::Portrait(p))))
            .collect();
        items.sort_by_key(|(layer, _)| *layer);
        for (_, item) in items {
            match item {
                Item::Node(n) => self.node(n, &mut plan),
                Item::Chart(c) => {
                    let bounds = clip(Some(c.rect_px), &plan);
                    for (i, segment) in c.segments.iter().enumerate() {
                        plan.push(
                            UiSdfInstance {
                                geom: segment.map(|x| x * d),
                                param: [1.5 * d, 0., 0., 0.],
                                color: c
                                    .colors
                                    .get(i)
                                    .or(c.colors.first())
                                    .copied()
                                    .unwrap_or([1.; 4]),
                                clip: bounds,
                                tags: [6, 1, 0, 0],
                            },
                            UiView::None,
                        );
                    }
                }
                Item::Portrait(p) => {
                    if p.tile < 8 && p.rect_px.w > 0. && p.rect_px.h > 0. {
                        plan.push(
                            UiSdfInstance {
                                geom: rect(p.rect_px, d),
                                param: tile_uv(p.tile.into()),
                                color: [1.; 4],
                                clip: clip(None, &plan),
                                tags: [10, 0, 0, (p.corner_radius_px.max(0.) * d).to_bits()],
                            },
                            UiView::PortraitAtlas,
                        );
                    }
                }
            }
        }
        plan
    }

    fn node(&mut self, n: &UiSceneNode, plan: &mut UiScenePlan) {
        use UiPrimitive::*;
        let d = plan.dpi_scale;
        let geom = rect(n.rect_px, d);
        let [x, y, w, h] = geom;
        if (w <= 0. || h <= 0.) && !matches!(self.primitives.get(&n.id), Some(Line { .. })) {
            return;
        }
        let radius = n.radius_px.max(0.) * d;
        let mut s = UiSdfInstance {
            geom,
            color: n.fill_rgba,
            clip: clip(n.clip, plan),
            ..Default::default()
        };
        if let Some(image) = n.image {
            let view = match image.source {
                UiImageSource::PortraitAtlas => UiView::PortraitAtlas,
                UiImageSource::ImageAtlas => UiView::ImageAtlas,
            };
            s.param = if image.uv_rect == [0.; 4] {
                tile_uv(image.tile)
            } else {
                image.uv_rect
            };
            s.tags = [10, 0, 0, (image.corner_radius_px.max(0.) * d).to_bits()];
            s.color = [1.; 4];
            plan.push(s, view);
            return;
        }
        let primitive = self.primitives.get(&n.id).copied().unwrap_or(match n.kind {
            UiNodeKind::Label => Text { size: 16. },
            UiNodeKind::Heatmap => Heatmap {
                min: 0.,
                max: 1.,
                row: 0,
            },
            UiNodeKind::CompareBar => CompareBar {
                signed_fraction: 1.,
            },
            _ => Quad { corners: 15 },
        });
        let mut view = UiView::None;
        let circle = [x + w * 0.5, y + h * 0.5, w.min(h) * 0.5, 0.];
        match primitive {
            Quad { corners } => {
                s.tags = [0, corners as u32, 0, pack(n.border_rgba)];
                s.param = [radius, 0., n.border_px.max(0.) * d, 0.];
            }
            Line { width, round } => {
                s.tags = [1, round as u32, 0, 0];
                s.geom = [x, y, x + w, y + h];
                s.param[0] = width * d;
            }
            Ring { width } => {
                s.tags[0] = 2;
                s.geom = circle;
                s.param[0] = width * d;
            }
            Arc { sweep: 0., .. } => return,
            Arc {
                width,
                start,
                sweep,
                round,
            } => {
                s.tags = [3, round as u32, 0, 0];
                s.geom = circle;
                s.param = [
                    width * d,
                    start + sweep.min(0.),
                    sweep.abs().min(std::f32::consts::TAU),
                    0.,
                ];
            }
            Bar { fraction } => {
                s.tags[0] = 4;
                s.param = [radius, fraction.clamp(0., 1.), 0., 0.];
            }
            Text { size } => {
                self.label(n, s, size * d, plan);
                return;
            }
            Marker => {
                s.tags[0] = 7;
                s.geom = circle;
            }
            Heatmap { min, max, row } => {
                s.tags = [8, row.min(7) as u32, 0, 0];
                s.param = [min, max, 0., 0.];
                s.color = [1.; 4];
                view = UiView::HeatmapR16F;
            }
            CompareBar {
                signed_fraction: 0.,
            } => return,
            CompareBar { signed_fraction } => {
                s.tags[0] = 9;
                s.param = [radius, signed_fraction.clamp(-1., 1.), 0., 0.];
            }
        }
        plan.push(s, view);
        if matches!(n.kind, UiNodeKind::Button | UiNodeKind::TextInput) && !n.label.is_empty() {
            s.color = [1.; 4];
            self.label(n, s, 16. * d, plan);
        }
    }

    fn label(&mut self, n: &UiSceneNode, mut s: UiSdfInstance, size: f32, plan: &mut UiScenePlan) {
        let Some(font) = self.glyphs.font().cloned() else {
            return;
        };
        let [x, y, w, h] = s.geom;
        let Ok(shaped) =
            shape_and_wrap_ltr(&font, self.metrics, &n.label, size, w, &["kern", "tnum"])
        else {
            return;
        };
        s.clip = [
            x.max(s.clip[0]),
            y.max(s.clip[1]),
            (x + w).min(s.clip[2]),
            (y + h).min(s.clip[3]),
        ];
        let scale = size / font.units_per_em().unwrap_or(1.);
        let mut baseline = y + font.ascent_unscaled() * scale;
        for line in shaped.lines {
            for g in line {
                let pos = ((x + g.x_px) * 4.).round() * 0.25;
                let (mask, k, tier) = if size > 96. {
                    if let Some(mask) = self.mtsdf.lookup(g.id) {
                        (mask, size / BAKE_EM, 1)
                    } else {
                        (self.glyphs.lookup(g.id, 96., 0), size / 96., 0)
                    }
                } else {
                    (
                        self.glyphs
                            .lookup(g.id, size, (pos.rem_euclid(1.) * 4.) as u8),
                        1.,
                        0,
                    )
                };
                if mask.size.contains(&0) {
                    continue;
                }
                s.geom = [
                    pos.floor() + mask.bearing[0] * k,
                    baseline.round() + mask.bearing[1] * k,
                    mask.size[0] as f32 * k,
                    mask.size[1] as f32 * k,
                ];
                s.param = mask.texels();
                s.tags = [5, 0, 0, tier];
                plan.push(s, UiView::None);
            }
            baseline += font.height_unscaled() * scale;
        }
    }
}
