//! Checked little-endian STR2 container reader.

use alloc::vec::Vec;
use core::mem::size_of;

use bytemuck::Zeroable;
use strata_core::math::sqrt_f32;

use crate::abi::*;
use crate::error::{AssetCode, MeshoptError, Str2Error};
use crate::meshopt::{
    apply_filter, decode_index_buffer, decode_index_sequence, decode_vertex_buffer, MeshoptFilter,
};
use crate::sections::{section_index, valid_filter, SECTIONS};
use crate::str2::{
    asset_error, read_record, record_range, records, LeRecord, ReadProfile, Str2Mesh,
};

const HEADER_SIZE: usize = size_of::<Str2Header32B>();
const ENTRY_SIZE: usize = size_of::<Str2DirEntry32B>();
const LOD_FLAGS: u32 = LOD_FLAG_MORPHS | LOD_FLAG_GROOM | LOD_FLAG_PORTRAIT | 0xff00;

pub fn read_str2(bytes: &[u8], profile: ReadProfile) -> Result<Str2Mesh, Str2Error> {
    let (header, directory) = validate_container(bytes, profile)?;
    let mesh = decode_sections(
        bytes,
        header.kind,
        &directory[..header.section_count as usize],
    )?;
    validate_mesh(&mesh)?;
    Ok(mesh)
}

pub(crate) fn validate_container(
    bytes: &[u8],
    profile: ReadProfile,
) -> Result<(Str2Header32B, [Str2DirEntry32B; STR2_MAX_SECTIONS as usize]), Str2Error> {
    let header = read_header(bytes)?;
    let directory_end = header
        .dir_offset
        .checked_add(u64::from(header.section_count) * ENTRY_SIZE as u64)
        .filter(|&end| end <= header.file_len);
    let Some(directory_end) = directory_end.filter(|_| {
        header.section_count <= STR2_MAX_SECTIONS
            && header.dir_offset >= HEADER_SIZE as u64
            && header.dir_offset % 16 == 0
    }) else {
        return Err(asset_error(AssetCode::DirBounds, "invalid directory range"));
    };

    let mut directory = [Str2DirEntry32B::zeroed(); STR2_MAX_SECTIONS as usize];
    let entries = &mut directory[..header.section_count as usize];
    let file_directory = &bytes[header.dir_offset as usize..directory_end as usize];
    for (entry, record) in entries.iter_mut().zip(records(file_directory)) {
        *entry = record;
        validate_entry(entry, header.file_len, profile)?;
    }
    validate_ranges(entries, header.dir_offset, directory_end)?;
    validate_sections(bytes, header.kind, entries)?;
    if profile == ReadProfile::Web
        && entries
            .iter()
            .map(|entry| u64::from(entry.decoded_len))
            .sum::<u64>()
            > STR2_WEB_MAX_OUTSTANDING
    {
        return Err(asset_error(
            AssetCode::DecodeCap,
            "web outstanding decoded bytes exceed 32 MiB",
        ));
    }
    Ok((header, directory))
}

fn read_header(bytes: &[u8]) -> Result<Str2Header32B, Str2Error> {
    let record = bytes
        .get(..HEADER_SIZE)
        .ok_or_else(|| asset_error(AssetCode::FileLen, "truncated STR2 header"))?;
    let header: Str2Header32B = read_record(record);
    if header.magic != STR2_MAGIC {
        return Err(asset_error(AssetCode::Magic, "expected STR2 magic"));
    }
    if header.version != STR2_VERSION || !(1..=3).contains(&header.kind) {
        return Err(asset_error(
            AssetCode::Version,
            "unsupported STR2 version or kind",
        ));
    }
    if header.flags != 0 {
        return Err(asset_error(AssetCode::Flags, "reserved header flags"));
    }
    if header.file_len != bytes.len() as u64 {
        return Err(asset_error(
            AssetCode::FileLen,
            "header file length differs from input",
        ));
    }
    Ok(header)
}

fn validate_entry(
    entry: &Str2DirEntry32B,
    file_len: u64,
    profile: ReadProfile,
) -> Result<(), Str2Error> {
    if entry.offset < HEADER_SIZE as u64 || entry.offset % 16 != 0 {
        return Err(asset_error(
            AssetCode::Align,
            "section offset must be aligned after the header",
        ));
    }
    if entry
        .offset
        .checked_add(entry.stored_len)
        .is_none_or(|end| end > file_len)
    {
        return Err(asset_error(
            AssetCode::DirBounds,
            "section extends beyond file",
        ));
    }
    let index = section_index(entry.semantic)
        .ok_or_else(|| asset_error(AssetCode::Semantic, "unknown section FourCC"))?;
    let spec = SECTIONS[index].spec;
    if entry.stride != spec.stride
        || entry.count.checked_mul(u32::from(entry.stride)) != Some(entry.decoded_len)
    {
        return Err(asset_error(
            AssetCode::StrideCount,
            "invalid section stride or record count",
        ));
    }
    let codec = entry.codec_id();
    if !spec.allowed_codecs.contains(&codec)
        || (profile == ReadProfile::Web && codec == CODEC_ZSTD_NATIVE)
        || !valid_filter(entry.semantic, codec, entry.filter_id())
    {
        return Err(asset_error(
            AssetCode::Codec,
            "unsupported section codec or filter",
        ));
    }
    if codec == CODEC_RAW && entry.stored_len != u64::from(entry.decoded_len) {
        return Err(asset_error(
            AssetCode::StrideCount,
            "raw section lengths differ",
        ));
    }
    if entry.decoded_len > STR2_MAX_CHUNK_DECODED {
        return Err(asset_error(
            AssetCode::DecodeCap,
            "section chunk exceeds 16 MiB",
        ));
    }
    Ok(())
}

fn validate_ranges(
    entries: &[Str2DirEntry32B],
    directory_start: u64,
    directory_end: u64,
) -> Result<(), Str2Error> {
    let mut sorted = [Str2DirEntry32B::zeroed(); STR2_MAX_SECTIONS as usize];
    let sorted = &mut sorted[..entries.len()];
    sorted.copy_from_slice(entries);
    sorted.sort_unstable_by_key(|entry| entry.offset);

    let mut previous_end = HEADER_SIZE as u64;
    for entry in sorted.iter().filter(|entry| entry.stored_len != 0) {
        let end = entry.offset + entry.stored_len;
        let overlaps_directory = directory_start != directory_end
            && entry.offset < directory_end
            && directory_start < end;
        if entry.offset < previous_end || overlaps_directory {
            return Err(asset_error(
                AssetCode::Overlap,
                "section byte ranges overlap",
            ));
        }
        previous_end = end;
    }
    Ok(())
}

fn validate_sections(
    bytes: &[u8],
    kind: u16,
    entries: &[Str2DirEntry32B],
) -> Result<(), Str2Error> {
    let kind_bit = 1_u8 << (kind - 1);
    let mut seen = [false; SECTIONS.len()];
    let mut previous = None;
    for entry in entries {
        let index = section_index(entry.semantic).expect("directory semantics validated");
        if SECTIONS[index].kinds & kind_bit == 0 {
            return Err(asset_error(
                AssetCode::SectionSet,
                "section disallowed for container kind",
            ));
        }
        if seen[index] && previous != Some(index) {
            return Err(asset_error(
                AssetCode::SectionSet,
                "section chunks must be consecutive",
            ));
        }
        seen[index] = true;
        previous = Some(index);
    }

    for (rule, present) in SECTIONS.iter().zip(seen) {
        if rule.required & kind_bit != 0 && !present {
            return Err(asset_error(
                AssetCode::SectionSet,
                "missing required section",
            ));
        }
    }

    let has = |semantic| entries.iter().any(|entry| entry.semantic == semantic);
    if kind != STR2_KIND_ANIM_BANK && has(FOURCC_VTX4) == has(FOURCC_QVTX) {
        return Err(asset_error(
            AssetCode::SectionSet,
            "expected exactly one vertex stream",
        ));
    }
    if has(FOURCC_QVTX) != has(FOURCC_QSCL) {
        return Err(asset_error(
            AssetCode::SectionSet,
            "QVTX and QSCL must appear together",
        ));
    }
    if kind == STR2_KIND_DEFORMABLE_MESH && has(FOURCC_SKN8) == has(FOURCC_SK12) {
        return Err(asset_error(
            AssetCode::SectionSet,
            "expected exactly one influence stream",
        ));
    }
    if has(FOURCC_MSPN) != has(FOURCC_MDLT) || has(FOURCC_MSPN) != has(FOURCC_MSCL) {
        return Err(asset_error(
            AssetCode::SectionSet,
            "incomplete morph section set",
        ));
    }
    if has(FOURCC_CORR) != has(FOURCC_CRJT) {
        return Err(asset_error(
            AssetCode::SectionSet,
            "CORR and CRJT must appear together",
        ));
    }
    if (has(FOURCC_CLKR) || has(FOURCC_CLKT)) && !has(FOURCC_CLIP) {
        return Err(asset_error(AssetCode::SectionSet, "clip keys require CLIP"));
    }

    for semantic in [FOURCC_QSCL, FOURCC_RGCT] {
        if has(semantic)
            && entries
                .iter()
                .filter(|entry| entry.semantic == semantic)
                .map(|entry| u64::from(entry.count))
                .sum::<u64>()
                != 1
        {
            return Err(asset_error(
                AssetCode::SectionSet,
                "expected one QSCL or RGCT record",
            ));
        }
    }

    if !has(FOURCC_MPRM)
        && entries
            .iter()
            .filter(|entry| entry.semantic == FOURCC_MATR)
            .flat_map(|entry| records::<MaterialRef48B>(stored_bytes(bytes, entry)))
            .any(|material| material.model != 0)
    {
        return Err(asset_error(
            AssetCode::SectionSet,
            "non-rigid materials require MPRM",
        ));
    }
    Ok(())
}

fn stored_bytes<'a>(bytes: &'a [u8], entry: &Str2DirEntry32B) -> &'a [u8] {
    &bytes[entry.offset as usize..(entry.offset + entry.stored_len) as usize]
}

fn decode_sections(
    bytes: &[u8],
    kind: u16,
    entries: &[Str2DirEntry32B],
) -> Result<Str2Mesh, Str2Error> {
    let mut mesh = Str2Mesh {
        kind,
        ..Str2Mesh::default()
    };
    let quant_scale = entries
        .iter()
        .find(|entry| entry.semantic == FOURCC_QSCL && entry.count == 1)
        .map(|entry| read_record(stored_bytes(bytes, entry)));

    for entry in entries {
        let stored = stored_bytes(bytes, entry);
        let decoded;
        let payload = match entry.codec_id() {
            CODEC_RAW => stored,
            CODEC_MESHOPT_VERTEX => {
                decoded = decode_vertex_chunk(entry, stored)?;
                &decoded
            }
            CODEC_MESHOPT_INDEX | CODEC_MESHOPT_SEQ => {
                decode_index_chunk(&mut mesh.indices, entry, stored)?;
                continue;
            }
            _ => {
                return Err(asset_error(
                    AssetCode::Codec,
                    "native Zstd decoder unavailable",
                ))
            }
        };
        match entry.semantic {
            FOURCC_VTX4 => append_records(&mut mesh.vertices, payload)?,
            FOURCC_QVTX => {
                let scale = quant_scale.expect("QVTX requires QSCL");
                reserve(&mut mesh.vertices, entry.count as usize)?;
                mesh.vertices
                    .extend(records(payload).map(|vertex| expand_vertex(vertex, scale)));
            }
            FOURCC_IDX4 => append_records(&mut mesh.indices, payload)?,
            FOURCC_SKN8 | FOURCC_SK12 => {
                mesh.influence_words = u32::from(entry.stride) / 4;
                append_records(&mut mesh.influences, payload)?;
            }
            FOURCC_MSPN => append_records(&mut mesh.spans, payload)?,
            FOURCC_MDLT => append_records(&mut mesh.deltas, payload)?,
            FOURCC_MSCL => append_records(&mut mesh.scales, payload)?,
            FOURCC_GRM1 => append_records(&mut mesh.groom, payload)?,
            FOURCC_LODS => append_records(&mut mesh.lods, payload)?,
            FOURCC_SUBM => append_records(&mut mesh.submeshes, payload)?,
            FOURCC_MATR => append_records(&mut mesh.materials, payload)?,
            FOURCC_MPRM => append_records(&mut mesh.material_params, payload)?,
            FOURCC_SKEL => append_records(&mut mesh.joints, payload)?,
            FOURCC_IBND => append_records(&mut mesh.inverse_binds, payload)?,
            FOURCC_NAMS => append_records(&mut mesh.names, payload)?,
            FOURCC_SOCK => append_records(&mut mesh.sockets, payload)?,
            FOURCC_TWST => append_records(&mut mesh.twist_links, payload)?,
            FOURCC_CORR => append_records(&mut mesh.corrective_drivers, payload)?,
            FOURCC_CRJT => append_records(&mut mesh.corrective_joints, payload)?,
            FOURCC_BSPH => append_records(&mut mesh.joint_bounds, payload)?,
            FOURCC_RGCT if entry.count == 1 => mesh.rig_contract_ref = Some(read_record(payload)),
            FOURCC_CLIP => append_records(&mut mesh.clip_bank, payload)?,
            FOURCC_CLKR => append_records(&mut mesh.clip_rot_keys, payload)?,
            FOURCC_CLKT => append_records(&mut mesh.clip_trs_keys, payload)?,
            FOURCC_QSCL | FOURCC_RGCT => {}
            _ => unreachable!("directory semantics validated"),
        }
    }
    Ok(mesh)
}

fn reserve<T>(destination: &mut Vec<T>, count: usize) -> Result<(), Str2Error> {
    destination.try_reserve(count).map_err(|_| {
        asset_error(
            AssetCode::DecodeCap,
            "unable to reserve decoded section storage",
        )
    })
}

fn append_records<T: LeRecord>(destination: &mut Vec<T>, bytes: &[u8]) -> Result<(), Str2Error> {
    reserve(destination, bytes.len() / size_of::<T>())?;
    destination.extend(records::<T>(bytes));
    Ok(())
}

fn decode_vertex_chunk(entry: &Str2DirEntry32B, stored: &[u8]) -> Result<Vec<u8>, Str2Error> {
    let filter = match entry.filter_id() {
        FILTER_NONE => MeshoptFilter::None,
        FILTER_OCTAHEDRAL => MeshoptFilter::Octahedral,
        FILTER_QUATERNION => MeshoptFilter::Quaternion,
        FILTER_EXPONENTIAL => MeshoptFilter::Exponential,
        _ => unreachable!("directory filters validated"),
    };
    let stride = u32::from(entry.stride);
    let mut decoded = Vec::new();
    reserve(&mut decoded, entry.decoded_len as usize)?;
    decoded.resize(entry.decoded_len as usize, 0);
    decode_vertex_buffer(&mut decoded, entry.count, stride, stored).map_err(meshopt_error)?;
    if filter != MeshoptFilter::None {
        apply_filter(filter, &mut decoded, entry.count, stride).map_err(meshopt_error)?;
    }
    Ok(decoded)
}

fn decode_index_chunk(
    indices: &mut Vec<u32>,
    entry: &Str2DirEntry32B,
    stored: &[u8],
) -> Result<(), Str2Error> {
    let old_len = indices.len();
    let additional = entry.count as usize;
    reserve(indices, additional)?;
    indices.resize(old_len + additional, 0);
    let chunk = &mut indices[old_len..];
    if entry.codec_id() == CODEC_MESHOPT_INDEX {
        decode_index_buffer(chunk, stored)
    } else {
        decode_index_sequence(chunk, stored)
    }
    .map_err(meshopt_error)
}

fn meshopt_error(error: MeshoptError) -> Str2Error {
    match error {
        MeshoptError::Unimplemented(_) => {
            asset_error(AssetCode::Codec, "meshopt decoder unavailable")
        }
        other => Str2Error::Code {
            code: other.code(),
            message: alloc::format!("meshopt decode failed: {other:?}"),
        },
    }
}

fn expand_vertex(vertex: QVtx24B, scale: QScale48B) -> Vertex44B {
    let unorm = |value: u16| f32::from(value) / 65535.0;
    let position = core::array::from_fn(|axis| {
        scale.pos_min[axis] + unorm(vertex.pos[axis]) * scale.pos_extent[axis]
    });
    let uv = core::array::from_fn(|axis| {
        scale.uv_min_extent[axis] + unorm(vertex.uv[axis]) * scale.uv_min_extent[axis + 2]
    });
    let [tx, ty, tz] = decode_oct(vertex.tangent_oct);
    Vertex44B {
        position,
        normal: decode_oct(vertex.normal_oct),
        tangent: [tx, ty, tz, f32::from(vertex.tangent_sign)].map(pack_snorm),
        uv,
        surface: vertex.surface,
    }
}

fn pack_snorm(value: f32) -> i16 {
    let scaled = value.clamp(-1.0, 1.0) * 32767.0;
    let integer = scaled as i16;
    let fraction = scaled - f32::from(integer);
    if fraction.abs() > 0.5 || (fraction.abs() == 0.5 && integer & 1 != 0) {
        integer + fraction.signum() as i16
    } else {
        integer
    }
}

fn decode_oct(oct: [i16; 2]) -> [f32; 3] {
    let [mut x, mut y] = oct.map(|value| (f32::from(value) / 32767.0).max(-1.0));
    let z = 1.0 - x.abs() - y.abs();
    if z < 0.0 {
        [x, y] = [(1.0 - y.abs()).copysign(x), (1.0 - x.abs()).copysign(y)];
    }
    let length = sqrt_f32(x * x + y * y + z * z);
    [x / length, y / length, z / length]
}

pub(crate) fn validate_mesh(mesh: &Str2Mesh) -> Result<(), Str2Error> {
    for lod in &mesh.lods {
        let indices =
            record_range(&mesh.indices, lod.index_start, lod.index_count).ok_or_else(|| {
                asset_error(AssetCode::StrideCount, "LOD index range is out of bounds")
            })?;
        if record_range(&mesh.vertices, lod.vertex_start, lod.vertex_count).is_none()
            || indices.iter().any(|&index| index >= lod.vertex_count)
        {
            return Err(asset_error(
                AssetCode::StrideCount,
                "LOD vertex range or local index is out of bounds",
            ));
        }
    }

    if mesh.joints.len() > STR2_MAX_JOINTS as usize {
        return Err(asset_error(
            AssetCode::RigJointLimit,
            "rig exceeds 256 joints",
        ));
    }
    for (index, joint) in mesh.joints.iter().enumerate() {
        if joint.parent != NO_PARENT && joint.parent as usize >= index {
            return Err(asset_error(
                AssetCode::RigContractMismatch,
                "joint parent must precede child",
            ));
        }
    }
    if mesh.kind == STR2_KIND_DEFORMABLE_MESH {
        if mesh.inverse_binds.len() != mesh.joints.len()
            || mesh.joint_bounds.len() != mesh.joints.len()
        {
            return Err(asset_error(
                AssetCode::StrideCount,
                "IBND and BSPH must have one record per joint",
            ));
        }
        validate_influences(mesh)?;
    }

    validate_csr(mesh)?;
    if mesh.lods.iter().any(|lod| lod.flags & !LOD_FLAGS != 0) {
        return Err(asset_error(AssetCode::Flags, "reserved LOD flags"));
    }
    Ok(())
}

fn validate_influences(mesh: &Str2Mesh) -> Result<(), Str2Error> {
    let words = mesh.influence_words as usize;
    if !matches!(words, 2 | 3)
        || mesh.vertices.len().checked_mul(words) != Some(mesh.influences.len())
    {
        return Err(asset_error(
            AssetCode::StrideCount,
            "expected one influence record per vertex",
        ));
    }

    for record in mesh.influences.chunks_exact(words) {
        let (weights, required_sum) = match record {
            [_, packed] => (packed.to_le_bytes().map(u32::from), 255),
            [_, first, second] => (
                [first & 0xffff, first >> 16, second & 0xffff, second >> 16],
                65535,
            ),
            _ => unreachable!("influence stride validated"),
        };
        if weights.windows(2).any(|pair| pair[0] < pair[1]) {
            return Err(asset_error(
                AssetCode::RigWeightOrder,
                "skin weights must descend with zeros last",
            ));
        }
        if weights.iter().sum::<u32>() != required_sum {
            return Err(asset_error(
                AssetCode::RigWeightSum,
                "skin weights must sum to full scale",
            ));
        }
        if record[0]
            .to_le_bytes()
            .iter()
            .any(|&joint| usize::from(joint) >= mesh.joints.len())
        {
            return Err(asset_error(
                AssetCode::RigJointLimit,
                "skin influence joint is out of bounds",
            ));
        }
    }
    Ok(())
}

fn validate_csr(mesh: &Str2Mesh) -> Result<(), Str2Error> {
    for lod in &mesh.lods {
        if lod.flags & LOD_FLAG_MORPHS == 0 && lod.morph_vertex_count == 0 && lod.delta_count == 0 {
            continue;
        }
        let spans = lod
            .morph_vertex_count
            .checked_add(1)
            .and_then(|count| record_range(&mesh.spans, lod.span_start, count))
            .ok_or_else(|| asset_error(AssetCode::Csr, "LOD morph span range is out of bounds"))?;
        if lod.morph_vertex_count > lod.vertex_count
            || record_range(&mesh.deltas, lod.delta_start, lod.delta_count).is_none()
            || spans.first() != Some(&0)
            || spans.last() != Some(&lod.delta_count)
            || spans.windows(2).any(|pair| pair[0] > pair[1])
        {
            return Err(asset_error(AssetCode::Csr, "invalid LOD morph CSR offsets"));
        }
    }
    if mesh
        .deltas
        .iter()
        .any(|delta| (delta.id_dpx & 0xffff) as usize >= mesh.scales.len())
    {
        return Err(asset_error(AssetCode::Csr, "morph target is out of bounds"));
    }
    Ok(())
}
