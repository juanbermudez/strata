//! Deterministic STR2 container writer.

use alloc::vec::Vec;
use core::mem::size_of;

use bytemuck::bytes_of;

use crate::abi::*;
use crate::error::{AssetCode, Str2Error};
use crate::reader::{validate_container, validate_mesh};
use crate::sections::{section_index, section_spec};
use crate::str2::{asset_error, LeRecord, ReadProfile, Str2Mesh};

#[derive(Clone, Debug, Default)]
pub struct Str2Writer {
    sections: Vec<(Str2DirEntry32B, Vec<u8>)>,
}

impl Str2Writer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push_raw(&mut self, semantic: u32, stride: u16, count: u32, payload: Vec<u8>) {
        self.sections.push((
            Str2DirEntry32B {
                semantic,
                codec: u16::from(CODEC_RAW),
                stride,
                count,
                decoded_len: payload.len() as u32,
                offset: 0,
                stored_len: payload.len() as u64,
            },
            payload,
        ));
    }

    pub fn finish(&self, kind: u16) -> Result<Vec<u8>, Str2Error> {
        if !(1..=3).contains(&kind) {
            return Err(asset_error(AssetCode::Version, "unsupported STR2 kind"));
        }
        if self.sections.len() > STR2_MAX_SECTIONS as usize {
            return Err(asset_error(AssetCode::DirBounds, "too many STR2 sections"));
        }

        let mut order = Vec::with_capacity(self.sections.len());
        for (index, (entry, payload)) in self.sections.iter().enumerate() {
            let rank = section_index(entry.semantic)
                .ok_or_else(|| asset_error(AssetCode::Semantic, "unknown section FourCC"))?;
            if payload.len() > STR2_MAX_CHUNK_DECODED as usize {
                return Err(asset_error(
                    AssetCode::DecodeCap,
                    "section chunk exceeds 16 MiB",
                ));
            }
            order.push((rank, index));
        }
        order.sort_unstable();

        let mut directory = Vec::with_capacity(order.len());
        let mut end = size_of::<Str2Header32B>();
        for &(_, index) in &order {
            let (entry, payload) = &self.sections[index];
            let offset = align16(end).ok_or_else(file_too_large)?;
            directory.push(Str2DirEntry32B {
                offset: offset as u64,
                ..*entry
            });
            end = offset
                .checked_add(payload.len())
                .ok_or_else(file_too_large)?;
        }
        let dir_offset = align16(end).ok_or_else(file_too_large)?;
        let file_len = dir_offset
            .checked_add(directory.len() * size_of::<Str2DirEntry32B>())
            .ok_or_else(file_too_large)?;
        let header = Str2Header32B {
            magic: STR2_MAGIC,
            version: STR2_VERSION,
            kind,
            flags: 0,
            section_count: directory.len() as u32,
            file_len: file_len as u64,
            dir_offset: dir_offset as u64,
        };

        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(file_len)
            .map_err(|_| file_too_large())?;
        bytes.extend_from_slice(bytes_of(&header.le_order()));
        for ((_, index), entry) in order.into_iter().zip(&directory) {
            bytes.resize(entry.offset as usize, 0);
            bytes.extend_from_slice(&self.sections[index].1);
        }
        bytes.resize(dir_offset, 0);
        for entry in directory {
            bytes.extend_from_slice(bytes_of(&entry.le_order()));
        }
        validate_container(&bytes, ReadProfile::Native)?;
        Ok(bytes)
    }

    pub fn encode_mesh(mesh: &Str2Mesh) -> Result<Vec<u8>, Str2Error> {
        let deformable = mesh.kind == STR2_KIND_DEFORMABLE_MESH;
        let geometry = deformable || mesh.kind == STR2_KIND_RIGID_MESH;
        let skeleton = deformable || mesh.kind == STR2_KIND_ANIM_BANK;
        let mut writer = Self::new();
        writer.push_records(FOURCC_VTX4, &mesh.vertices, geometry)?;
        writer.push_records(FOURCC_IDX4, &mesh.indices, geometry)?;

        match mesh.influence_words {
            2 => writer.push_records(FOURCC_SKN8, &mesh.influences, true)?,
            3 => writer.push_records(FOURCC_SK12, &mesh.influences, true)?,
            0 if mesh.influences.is_empty() && !deformable => {}
            _ => {
                return Err(asset_error(
                    AssetCode::StrideCount,
                    "invalid influence word count",
                ))
            }
        }
        let morphs = !mesh.spans.is_empty() || !mesh.deltas.is_empty() || !mesh.scales.is_empty();
        writer.push_records(FOURCC_MSPN, &mesh.spans, morphs)?;
        writer.push_records(FOURCC_MDLT, &mesh.deltas, morphs)?;
        writer.push_records(FOURCC_MSCL, &mesh.scales, morphs)?;
        writer.push_records(FOURCC_GRM1, &mesh.groom, false)?;
        writer.push_records(FOURCC_LODS, &mesh.lods, geometry)?;
        writer.push_records(FOURCC_SUBM, &mesh.submeshes, geometry)?;
        writer.push_records(FOURCC_MATR, &mesh.materials, geometry)?;
        writer.push_records(FOURCC_MPRM, &mesh.material_params, false)?;
        writer.push_records(FOURCC_SKEL, &mesh.joints, skeleton)?;
        writer.push_records(FOURCC_IBND, &mesh.inverse_binds, deformable)?;
        writer.push_records(FOURCC_NAMS, &mesh.names, skeleton)?;
        writer.push_records(FOURCC_SOCK, &mesh.sockets, false)?;
        writer.push_records(FOURCC_TWST, &mesh.twist_links, false)?;
        let correctives = !mesh.corrective_drivers.is_empty() || !mesh.corrective_joints.is_empty();
        writer.push_records(FOURCC_CORR, &mesh.corrective_drivers, correctives)?;
        writer.push_records(FOURCC_CRJT, &mesh.corrective_joints, correctives)?;
        writer.push_records(FOURCC_BSPH, &mesh.joint_bounds, deformable)?;
        writer.push_records(FOURCC_RGCT, mesh.rig_contract_ref.as_slice(), false)?;
        writer.push_records(
            FOURCC_CLIP,
            &mesh.clip_bank,
            mesh.kind == STR2_KIND_ANIM_BANK,
        )?;
        writer.push_records(FOURCC_CLKR, &mesh.clip_rot_keys, false)?;
        writer.push_records(FOURCC_CLKT, &mesh.clip_trs_keys, false)?;

        let bytes = writer.finish(mesh.kind)?;
        validate_mesh(mesh)?;
        Ok(bytes)
    }

    fn push_records<T: LeRecord>(
        &mut self,
        semantic: u32,
        records: &[T],
        required: bool,
    ) -> Result<(), Str2Error> {
        let stride = section_spec(semantic).expect("known writer section").stride;
        let values_per_record = usize::from(stride) / size_of::<T>();
        if records.len() % values_per_record != 0 {
            return Err(asset_error(
                AssetCode::StrideCount,
                "incomplete section record",
            ));
        }
        if records.is_empty() && required {
            self.push_raw(semantic, stride, 0, Vec::new());
        }
        let records_per_chunk = STR2_MAX_CHUNK_DECODED as usize / usize::from(stride);
        for chunk in records.chunks(records_per_chunk * values_per_record) {
            if self.sections.len() >= STR2_MAX_SECTIONS as usize {
                return Err(asset_error(AssetCode::DirBounds, "too many STR2 sections"));
            }
            let mut payload = Vec::new();
            payload
                .try_reserve_exact(core::mem::size_of_val(chunk))
                .map_err(|_| file_too_large())?;
            for &value in chunk {
                payload.extend_from_slice(bytes_of(&value.le_order()));
            }
            self.push_raw(
                semantic,
                stride,
                (chunk.len() / values_per_record) as u32,
                payload,
            );
        }
        Ok(())
    }
}

fn align16(offset: usize) -> Option<usize> {
    offset.checked_add(15).map(|offset| offset & !15)
}

fn file_too_large() -> Str2Error {
    asset_error(AssetCode::FileLen, "STR2 output does not fit in memory")
}
