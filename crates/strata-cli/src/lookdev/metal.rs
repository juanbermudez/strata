//! Dispatch the production WGSL translation directly on Metal. The renderer
//! exposes neither an arena readback nor a device handle to CLI clients.
use super::{kernel, strict::Result};
use bytemuck::{bytes_of, cast_slice};
use sha2::{Digest, Sha256};
use std::ffi::{c_char, c_void, CStr, CString};
use strata_asset::*;

type Id = *mut c_void;
#[link(name = "Metal", kind = "framework")]
unsafe extern "C" {
    fn MTLCreateSystemDefaultDevice() -> Id;
}
#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Id;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> Id;
    fn objc_autoreleasePoolPop(pool: Id);
}

#[repr(C)]
struct Size(usize, usize, usize);

/// Each call declares the Objective-C method's concrete ABI (including
/// by-value MTLSize arguments). Only used inside the unsafe dispatch block.
macro_rules! send {
    ($id:expr,$sel:literal $(,$ty:ty => $arg:expr)*; $out:ty) => {{
        let invoke = std::mem::transmute::<unsafe extern "C" fn(), unsafe extern "C" fn(Id,Id,$($ty),*) -> $out>(objc_msgSend);
        invoke($id,sel_registerName(concat!($sel,"\0").as_ptr().cast()),$($arg),*)
    }}
}
struct Pool(Id);
impl Drop for Pool {
    fn drop(&mut self) {
        unsafe { objc_autoreleasePoolPop(self.0) }
    }
}
struct Owned(Id);
impl Owned {
    fn new(id: Id) -> Result<Self> {
        if id.is_null() {
            return Err("Metal resource allocation failed".into());
        }
        Ok(Self(id))
    }
}
impl Drop for Owned {
    fn drop(&mut self) {
        unsafe { send!(self.0,"release";()) }
    }
}

pub struct Compute {
    device: Owned,
    queue: Owned,
    pipeline: Owned,
}
impl Compute {
    pub fn open() -> Result<Self> {
        let source = include_bytes!("../../../strata-render/src/wgsl/deform.wgsl");
        if format!("{:x}", Sha256::digest(source)) != kernel::WGSL_SHA256 {
            return Err("deform.wgsl changed; regenerate the Naga Metal translation".into());
        }
        let text = CString::new(kernel::METAL)?;
        unsafe {
            let _pool = Pool(objc_autoreleasePoolPush());
            let device = Owned::new(MTLCreateSystemDefaultDevice())?;
            let queue = Owned::new(send!(device.0,"newCommandQueue";Id))?;
            let string = objc_getClass(c"NSString".as_ptr());
            let src = send!(string,"stringWithUTF8String:",*const c_char=>text.as_ptr();Id);
            let mut error: Id = std::ptr::null_mut();
            let lib = send!(device.0,"newLibraryWithSource:options:error:", Id=>src,Id=>std::ptr::null_mut(),*mut Id=>&mut error;Id);
            if lib.is_null() && !error.is_null() {
                let msg = send!(error,"localizedDescription";Id);
                let ptr = send!(msg,"UTF8String";*const c_char);
                if !ptr.is_null() {
                    return Err(CStr::from_ptr(ptr).to_string_lossy().into_owned().into());
                }
            }
            let library = Owned::new(lib)?;
            let name =
                send!(string,"stringWithUTF8String:",*const c_char=>c"cs_deform".as_ptr();Id);
            let function = Owned::new(send!(library.0,"newFunctionWithName:",Id=>name;Id))?;
            let pipeline = Owned::new(
                send!(device.0,"newComputePipelineStateWithFunction:error:",Id=>function.0,*mut Id=>&mut error;Id),
            )?;
            Ok(Self {
                device,
                queue,
                pipeline,
            })
        }
    }

    pub fn deform(&self, input: &DeformInput<'_>) -> Result<Vec<Vertex44B>> {
        let m = input.mesh;
        let lod = m.lods[input.lod as usize];
        let mut blob = vec![0u32; 4];
        let span_base = blob.len() as u32 + lod.span_start;
        blob.extend_from_slice(m.spans);
        let delta_base = blob.len() as u32 + 4 * lod.delta_start;
        blob.extend_from_slice(cast_slice(m.deltas));
        let scale_base = blob.len() as u32;
        blob.extend_from_slice(cast_slice(m.scales));
        let mut rows = vec![[0f32; 4]; 3];
        let palette_row_base = rows.len() as u32;
        rows.extend_from_slice(cast_slice(input.palette));
        let weight_vec4_base = rows.len() as u32;
        rows.extend_from_slice(cast_slice(input.morph_weights));
        let job = SkinJob16B {
            dst_vertex_base: 0,
            palette_row_base,
            weight_vec4_base,
            flags: (u32::from(lod.flags & LOD_FLAG_MORPHS != 0) * SKIN_JOB_FLAG_MORPHS)
                | (u32::from(m.influence_words == 3) * SKIN_JOB_FLAG_INFLUENCE_12B),
        };
        let batch = SkinBatch48 {
            u0: [
                0,
                lod.vertex_count,
                lod.morph_vertex_count,
                lod.vertex_start,
            ],
            u1: [
                lod.vertex_start * m.influence_words,
                span_base,
                delta_base,
                scale_base,
            ],
            u2: [
                m.scales.len() as u32,
                input.palette.len() as u32,
                lod.delta_count,
                0,
            ],
        };
        let mut output = vec![Vertex44B::zeroed(); lod.vertex_count as usize];
        let inputs = [
            bytes_of(&batch),
            bytes_of(&job),
            cast_slice(m.vertices),
            cast_slice(m.influences),
            cast_slice(&blob),
            cast_slice(&rows),
            cast_slice(&output),
        ];
        let sizes = std::array::from_fn::<_, 6, _>(|i| inputs[i + 1].len() as u32);
        unsafe {
            let _pool = Pool(objc_autoreleasePoolPush());
            let command = send!(self.queue.0,"commandBuffer";Id);
            let encoder = send!(command,"computeCommandEncoder";Id);
            if encoder.is_null() {
                return Err("Metal encoder unavailable".into());
            }
            send!(encoder,"setComputePipelineState:",Id=>self.pipeline.0;());
            let mut buffers = Vec::new();
            for (slot, data) in inputs.into_iter().chain([bytes_of(&sizes)]).enumerate() {
                let buffer = Owned::new(
                    send!(self.device.0,"newBufferWithBytes:length:options:",*const u8=>data.as_ptr(),usize=>data.len(),usize=>0;Id),
                )?;
                send!(encoder,"setBuffer:offset:atIndex:",Id=>buffer.0,usize=>0,usize=>slot;());
                buffers.push(buffer);
            }
            send!(encoder,"dispatchThreadgroups:threadsPerThreadgroup:",Size=>Size(output.len().div_ceil(64),1,1),Size=>Size(64,1,1);());
            send!(encoder,"endEncoding";());
            send!(command,"commit";());
            send!(command,"waitUntilCompleted";());
            if send!(command,"status";usize) != 4 {
                return Err("Metal deform command failed".into());
            }
            let ptr = send!(buffers[6].0,"contents";*const Vertex44B);
            if ptr.is_null() {
                return Err("Metal readback failed".into());
            }
            std::ptr::copy_nonoverlapping(ptr, output.as_mut_ptr(), output.len());
        }
        Ok(output)
    }
}
use bytemuck::Zeroable;
