//! Compute pipeline and batched Pass 0 encoding.

use wgpu::{self as g, util::DeviceExt};

use crate::graph::ledger::{layout_desc, LayoutId};
use crate::SkinBatch48;

use super::DeformArena;

const BATCH_BYTES: u32 = size_of::<SkinBatch48>() as u32;

#[derive(Clone, Copy)]
pub struct DeformBatch {
    pub uniform: SkinBatch48,
    pub jobs_in_batch: u32,
}

pub struct DeformBuffers<'a> {
    pub jobs: &'a g::Buffer,
    pub src: &'a g::Buffer,
    pub influences: &'a g::Buffer,
    pub morph_blob: &'a g::Buffer,
    pub pal_weights: &'a g::Buffer,
}

pub struct PreparedDeform {
    group: g::BindGroup,
    dispatches: Vec<DeformDispatch>,
}

struct DeformDispatch {
    batch_offset: u32,
    vertex_groups: u32,
    jobs: u32,
}

pub struct DeformPipeline {
    pipeline: g::ComputePipeline,
    empty_group: g::BindGroup,
    deform_g3: g::BindGroupLayout,
    batch_stride: u32,
}

impl DeformPipeline {
    pub fn new(device: &g::Device) -> Self {
        let empty = layout_desc(LayoutId::Empty).build(device);
        let deform_g3 = layout_desc(LayoutId::DeformG3).build(device);
        let layout = device.create_pipeline_layout(&g::PipelineLayoutDescriptor {
            label: Some("deform pipeline layout"),
            bind_group_layouts: &[&empty, &empty, &empty, &deform_g3],
            push_constant_ranges: &[],
        });
        let empty_group = device.create_bind_group(&g::BindGroupDescriptor {
            label: Some("deform empty group"),
            layout: &empty,
            entries: &[],
        });
        let shader = device.create_shader_module(g::ShaderModuleDescriptor {
            label: Some("deform.wgsl"),
            source: g::ShaderSource::Wgsl(include_str!("../wgsl/deform.wgsl").into()),
        });
        let pipeline = device.create_compute_pipeline(&g::ComputePipelineDescriptor {
            label: Some("deform pipeline"),
            layout: Some(&layout),
            module: &shader,
            entry_point: Some("cs_deform"),
            compilation_options: Default::default(),
            cache: None,
        });
        Self {
            pipeline,
            empty_group,
            deform_g3,
            batch_stride: BATCH_BYTES
                .next_multiple_of(device.limits().min_uniform_buffer_offset_alignment),
        }
    }

    pub fn batch_stride(&self) -> u32 {
        self.batch_stride
    }

    /// Prepares mesh-LOD batches of dirty jobs. The caller supplies valid stream ranges
    /// and disjoint destination slots for the jobs in the pass.
    pub fn prepare(
        &self,
        device: &g::Device,
        buffers: DeformBuffers<'_>,
        arena: &DeformArena,
        batches: &[DeformBatch],
    ) -> Option<PreparedDeform> {
        let count = batches
            .iter()
            .filter(|batch| batch.jobs_in_batch > 0)
            .count();
        if count == 0 {
            return None;
        }
        let stride = self.batch_stride as usize;
        let size = count
            .checked_mul(stride)
            .expect("deform batch size overflow");
        assert!(
            u32::try_from(size).is_ok(),
            "deform batch offsets exceed u32"
        );
        assert!(size as u64 <= device.limits().max_buffer_size);
        let mut data = vec![0; size];
        let mut dispatches = Vec::with_capacity(count);
        let max_groups = device
            .limits()
            .max_compute_workgroups_per_dimension
            .min(65_535);
        for batch in batches.iter().filter(|batch| batch.jobs_in_batch > 0) {
            let vertex_groups = batch.uniform.u0[1].div_ceil(64);
            assert!((1..=max_groups).contains(&vertex_groups));
            assert!(batch.jobs_in_batch <= max_groups);
            let job_end = u64::from(batch.uniform.u0[0]) + u64::from(batch.jobs_in_batch);
            assert!(job_end <= buffers.jobs.size() / size_of::<crate::SkinJob16B>() as u64);

            let offset = dispatches.len() * stride;
            data[offset..offset + BATCH_BYTES as usize]
                .copy_from_slice(bytemuck::bytes_of(&batch.uniform));
            dispatches.push(DeformDispatch {
                batch_offset: offset as u32,
                vertex_groups,
                jobs: batch.jobs_in_batch,
            });
        }
        let uniforms = device.create_buffer_init(&g::util::BufferInitDescriptor {
            label: Some("deform batches"),
            contents: &data,
            usage: g::BufferUsages::UNIFORM,
        });
        let resources = [
            g::BindingResource::Buffer(g::BufferBinding {
                buffer: &uniforms,
                offset: 0,
                size: g::BufferSize::new(u64::from(BATCH_BYTES)),
            }),
            buffers.jobs.as_entire_binding(),
            buffers.src.as_entire_binding(),
            buffers.influences.as_entire_binding(),
            buffers.morph_blob.as_entire_binding(),
            buffers.pal_weights.as_entire_binding(),
            arena.buffer().as_entire_binding(),
        ];
        let mut resources = resources.into_iter();
        let entries: [_; 7] = std::array::from_fn(|binding| g::BindGroupEntry {
            binding: binding as u32,
            resource: resources.next().unwrap(),
        });
        let group = device.create_bind_group(&g::BindGroupDescriptor {
            label: Some("deform group 3"),
            layout: &self.deform_g3,
            entries: &entries,
        });
        Some(PreparedDeform { group, dispatches })
    }

    /// Encodes deformation before the arena's vertex consumers in the same encoder.
    pub fn encode_pass0(
        &self,
        encoder: &mut g::CommandEncoder,
        prepared: Option<&PreparedDeform>,
        timestamp_writes: Option<g::ComputePassTimestampWrites<'_>>,
    ) -> u32 {
        let Some(prepared) = prepared else {
            return 0;
        };
        let mut pass = encoder.begin_compute_pass(&g::ComputePassDescriptor {
            label: Some("pass 0 deform"),
            timestamp_writes,
        });
        pass.set_pipeline(&self.pipeline);
        for group in 0..3 {
            pass.set_bind_group(group, &self.empty_group, &[]);
        }
        for dispatch in &prepared.dispatches {
            pass.set_bind_group(3, &prepared.group, &[dispatch.batch_offset]);
            pass.dispatch_workgroups(dispatch.vertex_groups, dispatch.jobs, 1);
        }
        prepared.dispatches.len() as u32
    }
}

pub(crate) fn encode_pass0(_encoder: &mut g::CommandEncoder, jobs_len: usize) -> u32 {
    if jobs_len == 0 {
        return 0;
    }
    unreachable!("deform jobs require a prepared Pass 0")
}
