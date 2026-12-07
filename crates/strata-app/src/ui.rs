mod canvas;
mod schematic;

pub use canvas::*;
pub use schematic::*;
pub use tiny_skia::Rect;

use std::collections::BTreeMap;

pub trait SingleUiSurface {
    fn pixels(&self) -> &[u8];
    fn dimensions(&self) -> (u32, u32);
}

impl SingleUiSurface for tiny_skia::Pixmap {
    fn pixels(&self) -> &[u8] {
        self.data()
    }

    fn dimensions(&self) -> (u32, u32) {
        (self.width(), self.height())
    }
}

pub fn premultiplied_rgba_bytes(surface: &impl SingleUiSurface) -> &[u8] {
    surface.pixels()
}

/// Encode premultiplied linear RGB as sRGB for an `Rgba8UnormSrgb` texture.
/// Alpha stays linear. Sample the texture with premultiplied-alpha blending.
pub fn write_wgpu_rgba_bytes(surface: &impl SingleUiSurface, upload: &mut Vec<u8>) {
    use std::sync::OnceLock;
    static TABLE: OnceLock<Box<[u8; 65536]>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let mut table = Box::new([0; 65536]);
        for alpha in 1..=255 {
            for premul in 0..=alpha {
                let linear = srgb_to_linear(premul as f32 / alpha as f32) * alpha as f32 / 255.0;
                let encoded = if linear <= 0.003_130_8 {
                    12.92 * linear
                } else {
                    1.055 * linear.powf(1.0 / 2.4) - 0.055
                };
                table[alpha * 256 + premul] = (encoded * 255.0).round() as u8;
            }
        }
        table
    });
    let source = surface.pixels();
    upload.clear();
    upload.reserve(source.len());
    for sample in source.chunks_exact(4) {
        let alpha = sample[3];
        let row = usize::from(alpha) * 256;
        upload.extend(
            sample[..3]
                .iter()
                .map(|value| table[row + usize::from((*value).min(alpha))]),
        );
        upload.push(alpha);
    }
}

fn srgb_to_linear(srgb: f32) -> f32 {
    if srgb <= 0.04045 {
        srgb / 12.92
    } else {
        ((srgb + 0.055) / 1.055).powf(2.4)
    }
}

pub(crate) fn svg_options() -> usvg::Options<'static> {
    usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    }
}

pub fn rasterize_svg(bytes: &[u8], width: u32, height: u32) -> Result<tiny_skia::Pixmap, String> {
    let tree =
        usvg::Tree::from_data(bytes, &usvg::Options::default()).map_err(|e| e.to_string())?;
    rasterize_tree(&tree, width, height)
}

fn rasterize_tree(tree: &usvg::Tree, width: u32, height: u32) -> Result<tiny_skia::Pixmap, String> {
    let mut pixels = tiny_skia::Pixmap::new(width, height).ok_or("invalid raster dimensions")?;
    let scale = tiny_skia::Transform::from_scale(
        width as f32 / tree.size().width(),
        height as f32 / tree.size().height(),
    );
    resvg::render(tree, scale, &mut pixels.as_mut());
    Ok(pixels)
}

/// The fullscreen overlay and named offscreen UI surfaces use the same canvas.
#[derive(Default)]
pub struct VectorUiCompositor {
    pub schematics: SvgSchematicEngine,
    overlay: Option<VectorCanvas>,
    offscreen: BTreeMap<String, VectorCanvas>,
}

impl VectorUiCompositor {
    pub fn resize(&mut self, width_px: u32, height_px: u32) -> Result<(), String> {
        if self.overlay.as_ref().map(SingleUiSurface::dimensions) != Some((width_px, height_px)) {
            self.overlay = Some(VectorCanvas::new(width_px, height_px)?);
        }
        Ok(())
    }

    pub fn overlay(&self) -> Option<&VectorCanvas> {
        self.overlay.as_ref()
    }

    pub fn overlay_mut(&mut self) -> Option<&mut VectorCanvas> {
        self.overlay.as_mut()
    }

    pub fn offscreen(&self, key: &str) -> Option<&VectorCanvas> {
        self.offscreen.get(key)
    }

    pub fn offscreen_mut(
        &mut self,
        key: &str,
        width_px: u32,
        height_px: u32,
    ) -> Result<&mut VectorCanvas, String> {
        if self.offscreen.get(key).map(SingleUiSurface::dimensions) != Some((width_px, height_px)) {
            self.offscreen
                .insert(key.into(), VectorCanvas::new(width_px, height_px)?);
        }
        Ok(self.offscreen.get_mut(key).unwrap())
    }

    pub fn remove_offscreen(&mut self, key: &str) -> Option<VectorCanvas> {
        self.offscreen.remove(key)
    }

    pub(crate) fn cancel_pointer(&mut self) {
        for canvas in self.overlay.iter_mut().chain(self.offscreen.values_mut()) {
            canvas.cancel_pointer();
        }
    }
}
