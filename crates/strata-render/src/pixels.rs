/// Tightly packed, row-major RGBA8 pixels with no color space conversion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pixels {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl Pixels {
    /// Allocate a zero-filled image.
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            data: vec![0; byte_len(width, height).expect("RGBA8 dimensions overflow")],
        }
    }

    pub fn from_pixel(width: u32, height: u32, rgba: [u8; 4]) -> Self {
        Self::from_fn(width, height, |_, _| rgba)
    }

    pub fn from_fn(width: u32, height: u32, mut pixel: impl FnMut(u32, u32) -> [u8; 4]) -> Self {
        let mut image = Self::new(width, height);
        for (index, rgba) in image.data.chunks_exact_mut(4).enumerate() {
            rgba.copy_from_slice(&pixel(
                (index % width as usize) as u32,
                (index / width as usize) as u32,
            ));
        }
        image
    }

    /// Take ownership of a buffer with exactly four bytes per pixel.
    pub fn from_rgba_vec(width: u32, height: u32, data: Vec<u8>) -> Option<Self> {
        (byte_len(width, height)? == data.len()).then_some(Self {
            width,
            height,
            data,
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }

    pub(crate) fn as_bytes_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }

    pub(crate) fn get_pixel(&self, x: u32, y: u32) -> [u8; 4] {
        let offset = self.pixel_offset(x, y);
        self.data[offset..offset + 4].try_into().unwrap()
    }

    pub(crate) fn put_pixel(&mut self, x: u32, y: u32, rgba: [u8; 4]) {
        let offset = self.pixel_offset(x, y);
        self.data[offset..offset + 4].copy_from_slice(&rgba);
    }

    fn pixel_offset(&self, x: u32, y: u32) -> usize {
        assert!(x < self.width && y < self.height, "pixel out of bounds");
        (y as usize * self.width as usize + x as usize) * 4
    }

    /// Resize with a separable triangle filter. Each channel is filtered independently.
    pub fn resize_triangle(&self, width: u32, height: u32) -> Self {
        if self.dimensions() == (width, height) {
            return self.clone();
        }
        let mut output = Self::new(width, height);
        if self.data.is_empty() || output.data.is_empty() {
            return output;
        }

        let horizontal: Vec<_> = (0..width)
            .map(|x| {
                let mut weights = Vec::new();
                let start = triangle_weights(self.width, width, x, &mut weights);
                (start as usize, weights)
            })
            .collect();
        let mut row = vec![[0.0; 4]; self.width as usize];
        let mut vertical = Vec::new();
        for y in 0..height {
            let start = triangle_weights(self.height, height, y, &mut vertical);
            for (x, rgba) in row.iter_mut().enumerate() {
                *rgba = [0.0; 4];
                for (tap, &weight) in vertical.iter().enumerate() {
                    let pixel = self.get_pixel(x as u32, start + tap as u32);
                    for channel in 0..4 {
                        rgba[channel] += f32::from(pixel[channel]) * weight;
                    }
                }
            }
            for (x, (start, weights)) in horizontal.iter().enumerate() {
                let mut sum = [0.0; 4];
                for (tap, &weight) in weights.iter().enumerate() {
                    let rgba = row[start + tap];
                    for channel in 0..4 {
                        sum[channel] += rgba[channel] * weight;
                    }
                }
                output.put_pixel(
                    x as u32,
                    y,
                    sum.map(|value| value.clamp(0.0, 255.0).round() as u8),
                );
            }
        }
        output
    }

    #[cfg(feature = "image-codecs")]
    pub fn to_rgba_image(&self) -> image::RgbaImage {
        self.clone().into_rgba_image()
    }

    #[cfg(feature = "image-codecs")]
    pub(crate) fn into_rgba_image(self) -> image::RgbaImage {
        image::RgbaImage::from_raw(self.width, self.height, self.data)
            .expect("Pixels stores exactly four bytes per pixel")
    }
}

fn byte_len(width: u32, height: u32) -> Option<usize> {
    (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)
}

fn triangle_weights(source: u32, target: u32, index: u32, weights: &mut Vec<f32>) -> u32 {
    let ratio = source as f32 / target as f32;
    let support = ratio.max(1.0);
    let center = (index as f32 + 0.5) * ratio;
    let start = ((center - support).floor() as u32).min(source - 1);
    let end = ((center + support).ceil() as u32).clamp(start + 1, source);
    let center = center - 0.5;

    weights.clear();
    let mut sum = 0.0;
    for source_index in start..end {
        let weight = (1.0 - ((source_index as f32 - center) / support).abs()).max(0.0);
        weights.push(weight);
        sum += weight;
    }
    for weight in weights {
        *weight /= sum;
    }
    start
}

#[cfg(feature = "image-codecs")]
impl From<image::RgbaImage> for Pixels {
    fn from(image: image::RgbaImage) -> Self {
        let (width, height) = image.dimensions();
        let mut data = image.into_raw();
        data.truncate(byte_len(width, height).expect("valid RGBA8 image dimensions"));
        Self {
            width,
            height,
            data,
        }
    }
}
