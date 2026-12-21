//! Materialize each view once, then deinterleave and patch each accessor once.

use super::{json, Error, Result};
use std::{borrow::Cow, io::Read, path::Path};
use strata_asset::meshopt::{
    apply_filter, decode_index_buffer, decode_index_sequence, decode_vertex_buffer,
};
use strata_render::geometry::bounded_gltf::{
    component, element_size, Compression, Mode, Validated,
};
use Error::{Bounds, Codec, SparseOrder};

fn data_uri(uri: &str, len: usize) -> Result<Vec<u8>> {
    let (meta, payload) = uri.split_once(',').ok_or(Bounds)?;
    if !meta.ends_with(";base64") || payload.len() != len.div_ceil(3) * 4 {
        return Err(Bounds);
    }
    let mut out = Vec::with_capacity(len);
    let mut bits = 0u16;
    let mut available = 0;
    let mut padded = false;
    for b in payload.bytes() {
        if b == b'=' {
            padded = true;
            continue;
        }
        if padded {
            return Err(Bounds);
        }
        let n = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(Bounds),
        };
        bits = (bits << 6) | u16::from(n);
        available += 6;
        if available >= 8 {
            available -= 8;
            if out.len() == len {
                return Err(Bounds);
            }
            out.push((bits >> available) as u8);
        }
    }
    if out.len() != len || available >= 6 || bits & ((1 << available) - 1) != 0 {
        return Err(Bounds);
    }
    Ok(out)
}

fn external(base: Option<&Path>, uri: &str, len: usize) -> Result<Vec<u8>> {
    if uri.starts_with("data:") {
        return data_uri(uri, len);
    }
    let root = base.ok_or(Bounds)?;
    let path = root.join(uri).canonicalize().map_err(|_| Bounds)?;
    if !path.starts_with(root) || !path.is_file() {
        return Err(Bounds);
    }
    let mut file = std::fs::File::open(path).map_err(|_| Bounds)?;
    if file.metadata().map_err(|_| Bounds)?.len() != len as u64 {
        return Err(Bounds);
    }
    let mut bytes = vec![0; len];
    file.read_exact(&mut bytes).map_err(|_| Bounds)?;
    Ok(bytes)
}

fn decompress(ext: &Compression, source: &[u8], len: usize) -> Result<Vec<u8>> {
    let src = &source[ext.byte_offset..ext.byte_offset + ext.byte_length];
    let mut bytes = vec![0; len];
    match ext.mode {
        Mode::Attributes => {
            decode_vertex_buffer(&mut bytes, ext.count, ext.byte_stride, src).map_err(|_| Codec)?;
            apply_filter(ext.filter(), &mut bytes, ext.count, ext.byte_stride)
                .map_err(|_| Codec)?;
        }
        Mode::Triangles | Mode::Indices => {
            let mut indices = vec![0; ext.count as usize];
            match ext.mode {
                Mode::Triangles => decode_index_buffer(&mut indices, src),
                _ => decode_index_sequence(&mut indices, src),
            }
            .map_err(|_| Codec)?;
            for (dst, index) in bytes
                .chunks_exact_mut(ext.byte_stride as usize)
                .zip(indices)
            {
                if dst.len() == 2 && index > u16::MAX as u32 {
                    return Err(Bounds);
                }
                dst.copy_from_slice(&index.to_le_bytes()[..dst.len()]);
            }
        }
    }
    Ok(bytes)
}

fn unsigned(bytes: &[u8]) -> u32 {
    let mut word = [0; 4];
    word[..bytes.len()].copy_from_slice(bytes);
    u32::from_le_bytes(word)
}

fn dense(a: &json::Accessor, root: &json::Root, views: &[Cow<'_, [u8]>]) -> Result<Vec<u8>> {
    let size = element_size(a);
    let mut data = vec![0; size * a.count.0 as usize];
    if let Some(id) = a.buffer_view {
        let stride = root.buffer_views[id.value()]
            .byte_stride
            .map_or(size, |s| s.0);
        let src = &views[id.value()][a.byte_offset.unwrap_or_default().0 as usize..];
        for (dst, row) in data.chunks_exact_mut(size).zip(src.chunks(stride)) {
            dst.copy_from_slice(&row[..size]);
        }
    }
    if let Some(s) = &a.sparse {
        let width = s.indices.component_type.unwrap().0.size();
        let indices = &views[s.indices.buffer_view.value()][s.indices.byte_offset.0 as usize..];
        let values = &views[s.values.buffer_view.value()][s.values.byte_offset.0 as usize..];
        let mut previous = None;
        for (index, value) in indices
            .chunks_exact(width)
            .zip(values.chunks_exact(size))
            .take(s.count.0 as usize)
        {
            let i = unsigned(index) as usize;
            if previous.is_some_and(|p| i <= p) {
                return Err(SparseOrder);
            }
            if i >= a.count.0 as usize {
                return Err(Bounds);
            }
            data[i * size..(i + 1) * size].copy_from_slice(value);
            previous = Some(i);
        }
    }
    Ok(data)
}

pub struct Data<'a> {
    pub root: &'a json::Root,
    rows: Vec<Vec<u8>>,
}

pub type Id = json::Index<json::Accessor>;

impl<'a> Data<'a> {
    pub fn decode(plan: &'a mut Validated<'_>, base: Option<&Path>) -> Result<Self> {
        let root = plan.document.as_json();
        let budget = &mut plan.budget;
        budget.charge(root.accessors.len(), size_of::<Vec<u8>>())?;
        budget.charge(
            root.buffers.len() + root.buffer_views.len(),
            size_of::<Cow<'_, [u8]>>(),
        )?;
        for a in &root.accessors {
            budget.charge(a.count.0 as usize, element_size(a))?;
        }
        let mut needed = vec![false; root.buffers.len()];
        for (v, ext) in root.buffer_views.iter().zip(&plan.compression) {
            let id = ext.as_ref().map_or(v.buffer.value(), |c| c.buffer);
            needed[id] = true;
            if let Some(c) = ext {
                if c.mode != Mode::Attributes {
                    budget.charge(c.count as usize, 4)?;
                }
            }
        }
        for (i, b) in root.buffers.iter().enumerate() {
            if !needed[i] {
                continue;
            }
            if b.uri.is_some() {
                budget.charge(usize::try_from(b.byte_length.0).map_err(|_| Bounds)?, 1)?;
            } else if i != 0
                || plan
                    .bin
                    .is_none_or(|bin| b.byte_length.0 > bin.len() as u64)
            {
                return Err(Bounds);
            }
        }
        let mut buffers = Vec::with_capacity(root.buffers.len());
        for (i, b) in root.buffers.iter().enumerate() {
            buffers.push(match &b.uri {
                Some(uri) if needed[i] => {
                    Cow::Owned(external(base, uri, b.byte_length.0 as usize)?)
                }
                _ => Cow::Borrowed(plan.bin.unwrap_or_default()),
            });
        }
        let mut views = Vec::with_capacity(root.buffer_views.len());
        for (v, ext) in root.buffer_views.iter().zip(&plan.compression) {
            let len = v.byte_length.0 as usize;
            views.push(if let Some(c) = ext {
                Cow::Owned(decompress(c, &buffers[c.buffer], len)?)
            } else {
                let start = v.byte_offset.unwrap_or_default().0 as usize;
                Cow::Borrowed(&buffers[v.buffer.value()][start..start + len])
            });
        }
        let rows = root
            .accessors
            .iter()
            .map(|a| dense(a, root, &views))
            .collect::<Result<_>>()?;
        Ok(Self { root, rows })
    }

    pub fn floats<const N: usize>(&self, id: Id, index: usize) -> Result<[f32; N]> {
        let a = &self.root.accessors[id.value()];
        let c = a.component_type.unwrap().0;
        let size = element_size(a);
        let start = index * size;
        let row = self.rows[id.value()]
            .get(start..start + size)
            .ok_or(Bounds)?;
        if N * c.size() != size {
            return Err(Bounds);
        }
        let values = std::array::from_fn(|i| component(c, a.normalized, &row[i * c.size()..]));
        if values.iter().any(|v| !v.is_finite()) {
            return Err(Bounds);
        }
        Ok(values)
    }

    pub fn indices(&self, id: Id) -> Vec<u32> {
        self.rows[id.value()]
            .chunks_exact(element_size(&self.root.accessors[id.value()]))
            .map(unsigned)
            .collect()
    }
}
