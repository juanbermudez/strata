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
pub fn rasterize_svg(bytes: &[u8], width: u32, height: u32) -> Result<tiny_skia::Pixmap, String> {
    let tree =
        usvg::Tree::from_data(bytes, &usvg::Options::default()).map_err(|e| e.to_string())?;
    let mut pixels = tiny_skia::Pixmap::new(width, height).ok_or("invalid raster dimensions")?;
    let scale = tiny_skia::Transform::from_scale(
        width as f32 / tree.size().width(),
        height as f32 / tree.size().height(),
    );
    resvg::render(&tree, scale, &mut pixels.as_mut());
    Ok(pixels)
}
