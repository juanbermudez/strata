//! Async RGBA buffer readback helpers (`[SPEC-ORG-36]` §1).

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use wgpu as gpu;

pub struct ReadbackFuture {
    result: Option<Result<Vec<u8>, String>>,
}

impl Future for ReadbackFuture {
    type Output = Result<Vec<u8>, String>;

    fn poll(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Self::Output> {
        Poll::Ready(
            self.result
                .take()
                .unwrap_or_else(|| Err("readback future already polled".into())),
        )
    }
}

pub fn readback_rgba_async(
    _device: &gpu::Device,
    _queue: &gpu::Queue,
    _texture: &gpu::Texture,
    _width: u32,
    _height: u32,
) -> ReadbackFuture {
    ReadbackFuture {
        result: Some(Err("readback_rgba_async unimplemented".into())),
    }
}
