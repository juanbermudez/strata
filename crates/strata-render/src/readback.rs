//! Async RGBA buffer readback helpers (`[SPEC-ORG-36]` §1).

use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use wgpu as gpu;

#[derive(Default)]
struct Watermark {
    live: u64,
    peak: u64,
}

/// Shared by successive devices and any captures still owned by their callers.
#[derive(Default, Clone)]
pub(crate) struct TrackedAllocations(Arc<Mutex<Watermark>>);

pub(crate) struct Allocation {
    tracker: TrackedAllocations,
    bytes: u64,
}

impl TrackedAllocations {
    pub fn track(&self, bytes: u64) -> Allocation {
        let mut counts = self.0.lock().unwrap();
        counts.live += bytes;
        counts.peak = counts.peak.max(counts.live);
        Allocation {
            tracker: self.clone(),
            bytes,
        }
    }

    pub fn peak(&self) -> u64 {
        self.0.lock().unwrap().peak
    }
}

impl Drop for Allocation {
    fn drop(&mut self) {
        self.tracker.0.lock().unwrap().live -= self.bytes;
    }
}

#[derive(Default)]
struct Completion {
    result: Option<Result<(), gpu::BufferAsyncError>>,
    waker: Option<Waker>,
}

struct Mapping {
    buffer: gpu::Buffer,
    pitch: usize,
    row_bytes: usize,
    bgra: bool,
    completion: Arc<Mutex<Completion>>,
    _staging: Allocation,
}

pub struct ReadbackFuture {
    mapping: Option<Result<Mapping, String>>,
}

impl Future for ReadbackFuture {
    type Output = Result<Vec<u8>, String>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        if let Some(Ok(mapping)) = &self.mapping {
            let mut completion = mapping.completion.lock().unwrap();
            match completion.result.take() {
                None => {
                    completion.waker = Some(cx.waker().clone());
                    return Poll::Pending;
                }
                Some(Err(error)) => return Poll::Ready(Err(error.to_string())),
                Some(Ok(())) => {}
            }
        }
        let mapping = self.mapping.take().expect("readback already completed")?;
        let data = mapping.buffer.slice(..).get_mapped_range();
        let mut pixels = Vec::with_capacity(data.len() / mapping.pitch * mapping.row_bytes);
        for row in data.chunks_exact(mapping.pitch) {
            pixels.extend_from_slice(&row[..mapping.row_bytes]);
        }
        drop(data);
        mapping.buffer.unmap();
        if mapping.bgra {
            for pixel in pixels.chunks_exact_mut(4) {
                pixel.swap(0, 2);
            }
        }
        Poll::Ready(Ok(pixels))
    }
}

/// Submits immediately. Native callers drive device polling, while WebGPU dispatches
/// the mapping callback from the browser event loop.
pub fn readback_rgba_async(
    device: &gpu::Device,
    queue: &gpu::Queue,
    texture: &gpu::Texture,
    width: u32,
    height: u32,
) -> ReadbackFuture {
    let encoder = device.create_command_encoder(&Default::default());
    submit_rgba(
        device,
        queue,
        encoder,
        texture,
        [width, height],
        &TrackedAllocations::default(),
    )
    .unwrap_or_else(|error| ReadbackFuture {
        mapping: Some(Err(error)),
    })
}

pub(crate) fn submit_rgba(
    device: &gpu::Device,
    queue: &gpu::Queue,
    mut encoder: gpu::CommandEncoder,
    texture: &gpu::Texture,
    [width, height]: [u32; 2],
    tracker: &TrackedAllocations,
) -> Result<ReadbackFuture, String> {
    use gpu::TextureFormat::*;
    let bgra = match texture.format() {
        Rgba8Unorm | Rgba8UnormSrgb => false,
        Bgra8Unorm | Bgra8UnormSrgb => true,
        _ => return Err("readback requires RGBA8 or BGRA8".into()),
    };
    if width == 0
        || height == 0
        || width > texture.width()
        || height > texture.height()
        || texture.sample_count() != 1
        || !texture.usage().contains(gpu::TextureUsages::COPY_SRC)
    {
        return Err("invalid readback extent, samples or copy usage".into());
    }
    let row_bytes = width * 4;
    let pitch = row_bytes.next_multiple_of(gpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let size = u64::from(pitch) * u64::from(height);
    if size > device.limits().max_buffer_size || usize::try_from(size).is_err() {
        return Err("frame exceeds device readback limit".into());
    }
    let buffer = device.create_buffer(&gpu::BufferDescriptor {
        label: Some("readback"),
        size,
        usage: gpu::BufferUsages::MAP_READ | gpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        gpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: gpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(pitch),
                rows_per_image: Some(height),
            },
        },
        gpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit(Some(encoder.finish()));
    let completion = Arc::new(Mutex::new(Completion::default()));
    let callback = Arc::clone(&completion);
    buffer
        .slice(..)
        .map_async(gpu::MapMode::Read, move |result| {
            let waker = {
                let mut state = callback.lock().unwrap();
                state.result = Some(result);
                state.waker.take()
            };
            if let Some(waker) = waker {
                waker.wake();
            }
        });
    let mapping = Mapping {
        buffer,
        pitch: pitch as usize,
        row_bytes: row_bytes as usize,
        bgra,
        completion,
        _staging: tracker.track(size),
    };
    Ok(ReadbackFuture {
        mapping: Some(Ok(mapping)),
    })
}
