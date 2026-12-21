#[cfg(feature = "vector-ui-cpu")]
mod canvas;
#[cfg(feature = "vector-ui-cpu")]
mod schematic;
#[cfg(feature = "vector-ui-cpu")]
pub mod strata_ui_bridge;

#[cfg(feature = "vector-ui-cpu")]
pub use canvas::*;
#[cfg(feature = "vector-ui-cpu")]
pub use schematic::*;
#[cfg(feature = "vector-ui-cpu")]
pub use tiny_skia::Rect;

use std::collections::BTreeMap;

pub trait SingleUiSurface {
    fn pixels(&self) -> &[u8];
    fn dimensions(&self) -> (u32, u32);
}

#[cfg(feature = "vector-ui-cpu")]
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
    let source = surface.pixels();
    upload.resize(source.len(), 0);
    if !source.is_empty() {
        strata_render::encode_ui_rgba(source, upload);
    }
}

#[cfg(feature = "vector-ui-cpu")]
pub(crate) fn svg_options() -> usvg::Options<'static> {
    usvg::Options {
        font_family: "Chakra Petch".to_owned(),
        fontdb: schematic::embedded_svg_fontdb(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    }
}

#[cfg(feature = "vector-ui-cpu")]
pub fn rasterize_svg(bytes: &[u8], width: u32, height: u32) -> Result<tiny_skia::Pixmap, String> {
    let tree = usvg::Tree::from_data(bytes, &svg_options()).map_err(|e| e.to_string())?;
    rasterize_tree(&tree, width, height)
}

#[cfg(feature = "vector-ui-cpu")]
fn rasterize_tree(tree: &usvg::Tree, width: u32, height: u32) -> Result<tiny_skia::Pixmap, String> {
    let mut pixels = tiny_skia::Pixmap::new(width, height).ok_or("invalid raster dimensions")?;
    let scale = tiny_skia::Transform::from_scale(
        width as f32 / tree.size().width(),
        height as f32 / tree.size().height(),
    );
    resvg::render(tree, scale, &mut pixels.as_mut());
    Ok(pixels)
}

#[cfg(not(feature = "vector-ui-cpu"))]
mod empty {
    use super::SingleUiSurface;

    pub type Rgba = [u8; 4];

    /// Retains the requested extent for layout without allocating any pixels.
    pub struct VectorCanvas {
        dimensions: (u32, u32),
    }

    impl VectorCanvas {
        pub fn new(width_px: u32, height_px: u32) -> Result<Self, String> {
            Ok(Self {
                dimensions: (width_px, height_px),
            })
        }

        pub fn clear(&mut self, _color: Rgba) {}

        pub fn cancel_pointer(&mut self) {}
    }

    impl SingleUiSurface for VectorCanvas {
        fn pixels(&self) -> &[u8] {
            &[]
        }

        fn dimensions(&self) -> (u32, u32) {
            self.dimensions
        }
    }

    pub fn rasterize_svg(_bytes: &[u8], width: u32, height: u32) -> Result<VectorCanvas, String> {
        VectorCanvas::new(width, height)
    }
}

#[cfg(not(feature = "vector-ui-cpu"))]
pub use empty::*;

/// The fullscreen overlay and named offscreen UI surfaces use the same canvas.
#[derive(Default)]
pub struct VectorUiCompositor {
    #[cfg(feature = "vector-ui-cpu")]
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

    #[cfg(feature = "native")]
    pub(crate) fn cancel_pointer(&mut self) {
        for canvas in self.overlay.iter_mut().chain(self.offscreen.values_mut()) {
            canvas.cancel_pointer();
        }
    }
}
