//! Stable pixel addresses across atlas growth. Each quadrant adds independent shelves.

use etagere::{size2, AtlasAllocator};

pub const GLYPH_ATLAS_INITIAL_EDGE: u32 = 512;
pub const GLYPH_ATLAS_MAX_EDGE: u32 = 2048;
pub const GLYPH_ATLAS_MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Clone)]
pub struct GlyphAtlasShelf {
    pub width: u32,
    pub height: u32,
    shelves: Vec<([u32; 2], AtlasAllocator)>,
    pixels: Vec<u8>,
}

impl std::fmt::Debug for GlyphAtlasShelf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GlyphAtlasShelf")
            .field("width", &self.width)
            .field("height", &self.height)
            .finish_non_exhaustive()
    }
}

impl Default for GlyphAtlasShelf {
    fn default() -> Self {
        let n = GLYPH_ATLAS_INITIAL_EDGE;
        Self {
            width: n,
            height: n,
            shelves: vec![([0, 0], AtlasAllocator::new(size2(n as i32, n as i32)))],
            pixels: vec![0; (n * n) as usize],
        }
    }
}

impl GlyphAtlasShelf {
    pub fn pixels(&self) -> &[u8] {
        &self.pixels
    }

    /// Leave a transparent texel on every edge for linear filtering.
    pub fn insert(&mut self, width: u32, height: u32, mask: &[u8]) -> Option<[u32; 2]> {
        if width == 0
            || height == 0
            || width > GLYPH_ATLAS_INITIAL_EDGE - 2
            || height > GLYPH_ATLAS_INITIAL_EDGE - 2
            || mask.len() != (width * height) as usize
        {
            return None;
        }
        let size = size2(width as i32 + 2, height as i32 + 2);
        loop {
            for (offset, shelf) in &mut self.shelves {
                if let Some(cell) = shelf.allocate(size) {
                    let origin = cell.rectangle.min;
                    let x = offset[0] + origin.x as u32 + 1;
                    let y = offset[1] + origin.y as u32 + 1;
                    for (i, row) in mask.chunks_exact(width as usize).enumerate() {
                        let start = ((y + i as u32) * self.width + x) as usize;
                        self.pixels[start..start + row.len()].copy_from_slice(row);
                    }
                    return Some([x, y]);
                }
            }
            let n = self.width;
            if n >= GLYPH_ATLAS_MAX_EDGE {
                return None;
            }
            self.width *= 2;
            self.height *= 2;
            self.pixels.resize((self.width * self.height) as usize, 0);
            let stride = n as usize;
            for i in (1..stride).rev() {
                self.pixels
                    .copy_within(i * stride..(i + 1) * stride, 2 * i * stride);
                self.pixels[i * stride..(i + 1) * stride].fill(0);
            }
            for offset in [[n, 0], [0, n], [n, n]] {
                self.shelves
                    .push((offset, AtlasAllocator::new(size2(n as i32, n as i32))));
            }
        }
    }
}
