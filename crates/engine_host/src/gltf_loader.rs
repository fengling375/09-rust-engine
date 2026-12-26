//! Zero-extra-dependency glTF 2.0 `.glb` loader & procedural icosphere fixture builder.
//! Drafted via `agent-cast` (`Kimi-K3.2-Flash`), audited & integrated by Orchestrator.

use std::collections::HashMap;
use std::path::Path;

use engine_render_sdk::CubeVertex;
use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct LoadedGlbMesh {
    pub name: String,
    pub vertices: Vec<CubeVertex>,
    pub indices: Vec<u32>,
    pub base_color: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
}

struct AccessorSlice<'a> {
    bin: &'a [u8],
    start: usize,
    stride: usize,
    count: usize,
    component_type: u32,
}

impl<'a> AccessorSlice<'a> {
    fn component_offset(&self, index: usize, component: usize) -> usize {
        self.start + index * self.stride + component * self.component_type_size()
    }

    fn component_type_size(&self) -> usize {
        match self.component_type {
            5121 => 1,
            5123 => 2,
            _ => 4,
        }
    }

    fn read_f32(&self, index: usize, component: usize) -> f32 {
        let o = self.component_offset(index, component);
        f32::from_le_bytes([
            self.bin[o],
            self.bin[o + 1],
            self.bin[o + 2],
            self.bin[o + 3],
        ])
    }

    fn read_u32(&self, index: usize) -> u32 {
        let o = self.component_offset(index, 0);
        match self.component_type {
            5121 => self.bin[o] as u32,
            5123 => u16::from_le_bytes([self.bin[o], self.bin[o + 1]]) as u32,
            5125 => u32::from_le_bytes([
                self.bin[o],
                self.bin[o + 1],
                self.bin[o + 2],
                self.bin[o + 3],
            ]),
            _ => unreachable!(),
        }
    }
}

fn required_usize(value: Option<&Value>, field: &str) -> Result<usize, String> {
    let v = value
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("missing or invalid {field}"))?;
    usize::try_from(v).map_err(|_| format!("{field} out of range"))
}

fn resolve_accessor<'a>(
    root: &Value,
    bin: &'a [u8],
    accessor_index: usize,
    expected_types: &[&str],
    allowed_components: &[u32],
    label: &str,
) -> Result<AccessorSlice<'a>, String> {
    let accessor = root
        .get("accessors")
        .and_then(Value::as_array)
        .and_then(|a| a.get(accessor_index))
        .ok_or_else(|| format!("{label}: accessor {accessor_index} not found"))?;

    let acc_type = accessor
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| format!("{label}: accessor.type missing"))?;
    if !expected_types.contains(&acc_type) {
        return Err(format!(
            "{label}: expected accessor.type {expected_types:?}, got {acc_type}"
        ));
    }

    let component_type = accessor
        .get("componentType")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .ok_or_else(|| format!("{label}: accessor.componentType missing or invalid"))?;
    if !allowed_components.contains(&component_type) {
        return Err(format!(
            "{label}: unsupported componentType {component_type}"
        ));
    }

    let count = required_usize(accessor.get("count"), &format!("{label}.count"))?;
    let acc_offset = match accessor.get("byteOffset") {
        None | Some(Value::Null) => 0,
        Some(v) => required_usize(Some(v), &format!("{label}.byteOffset"))?,
    };

    let view_index = accessor
        .get("bufferView")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| format!("{label}: accessor.bufferView missing or invalid"))?;
    let view = root
        .get("bufferViews")
        .and_then(Value::as_array)
        .and_then(|a| a.get(view_index))
        .ok_or_else(|| format!("{label}: bufferView {view_index} not found"))?;

    let view_offset = match view.get("byteOffset") {
        None | Some(Value::Null) => 0,
        Some(v) => required_usize(Some(v), &format!("{label}.bufferView.byteOffset"))?,
    };
    let view_len = required_usize(
        view.get("byteLength"),
        &format!("{label}.bufferView.byteLength"),
    )?;
    let view_end = view_offset
        .checked_add(view_len)
        .ok_or_else(|| format!("{label}: bufferView range overflow"))?;
    if view_end > bin.len() {
        return Err(format!(
            "{label}: bufferView range {view_offset}..{view_end} exceeds BIN length {}",
            bin.len()
        ));
    }

    let components: usize = match acc_type {
        "SCALAR" => 1,
        "VEC2" => 2,
        "VEC3" => 3,
        "VEC4" => 4,
        _ => return Err(format!("{label}: unsupported accessor.type {acc_type}")),
    };
    let comp_size = match component_type {
        5121 => 1usize,
        5123 => 2,
        5125 | 5126 => 4,
        _ => unreachable!(),
    };
    let elem_size = comp_size * components;
    let byte_stride = match view.get("byteStride") {
        None | Some(Value::Null) => 0,
        Some(v) => required_usize(Some(v), &format!("{label}.byteStride"))?,
    };
    let stride = if byte_stride == 0 {
        elem_size
    } else {
        byte_stride
    };
    if stride < elem_size {
        return Err(format!(
            "{label}: byteStride {stride} smaller than element size {elem_size}"
        ));
    }
    if stride % comp_size != 0 {
        return Err(format!(
            "{label}: byteStride {stride} not aligned to component size"
        ));
    }

    let start = view_offset
        .checked_add(acc_offset)
        .ok_or_else(|| format!("{label}: byteOffset overflow"))?;
    if start % comp_size != 0 {
        return Err(format!("{label}: accessor byteOffset is not component-aligned"));
    }
    let span = if count == 0 {
        0
    } else {
        (count - 1)
            .checked_mul(stride)
            .and_then(|v| v.checked_add(elem_size))
            .ok_or_else(|| format!("{label}: accessor span overflow"))?
    };
    let end = start
        .checked_add(span)
        .ok_or_else(|| format!("{label}: accessor end overflow"))?;
    if start > view_end || end > view_end || end > bin.len() {
        return Err(format!(
            "{label}: accessor range {start}..{end} exceeds bounds (view_end {view_end}, bin len {})",
            bin.len()
        ));
    }

    Ok(AccessorSlice {
        bin,
        start,
        stride,
        count,
        component_type,
    })
}

fn read_vec3_list(slice: &AccessorSlice<'_>, label: &str) -> Result<Vec<[f32; 3]>, String> {
    let mut out = Vec::with_capacity(slice.count);
    for i in 0..slice.count {
        let mut v = [0.0f32; 3];
        for (c, slot) in v.iter_mut().enumerate() {
            let x = slice.read_f32(i, c);
            if !x.is_finite() {
                return Err(format!("{label}: non-finite value at index {i}"));
            }
            *slot = x;
        }
        out.push(v);
    }
    Ok(out)
}

fn normalize_safe(v: [f32; 3]) -> [f32; 3] {
    let len_sq = v[0] * v[0] + v[1] * v[1] + v[2] * v[2];
    if len_sq.is_finite() && len_sq > 1e-20 {
        let inv = len_sq.sqrt().recip();
        [v[0] * inv, v[1] * inv, v[2] * inv]
    } else {
        [0.0, 1.0, 0.0]
    }
}

fn sub3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross3(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

pub fn parse_glb_bytes(bytes: &[u8]) -> Result<LoadedGlbMesh, String> {
    if bytes.len() < 12 {
        return Err("GLB header truncated (need 12 bytes)".to_string());
    }
    let magic = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let version = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let total_len = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    if magic != 0x4654_6C67 {
        return Err(format!("invalid GLB magic: 0x{magic:08x}"));
    }
    if version != 2 {
        return Err(format!("unsupported GLB version: {version}"));
    }
    if total_len < 20 || total_len > bytes.len() {
        return Err(format!(
            "invalid GLB total_len {total_len} for buffer length {}",
            bytes.len()
        ));
    }

    let mut json_value: Option<Value> = None;
    let mut bin_chunk: Option<&[u8]> = None;
    let mut offset = 12usize;
    while offset < total_len {
        if offset % 4 != 0 || offset + 8 > total_len {
            return Err(format!(
                "invalid chunk header alignment/bounds at offset {offset}"
            ));
        }
        let chunk_len = u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ]) as usize;
        let chunk_type = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]);
        if chunk_len % 4 != 0 {
            return Err(format!(
                "chunk at {offset} has unaligned length {chunk_len}"
            ));
        }
        let data_start = offset + 8;
        let next = data_start
            .checked_add(chunk_len)
            .ok_or_else(|| "chunk length overflow".to_string())?;
        if next > total_len {
            return Err(format!("chunk at {offset} exceeds GLB total_len"));
        }
        match chunk_type {
            0x4E4F_534A => {
                if json_value.is_some() {
                    return Err("duplicate JSON chunk".to_string());
                }
                let text = std::str::from_utf8(&bytes[data_start..next])
                    .map_err(|e| format!("JSON chunk is not valid UTF-8: {e}"))?;
                let value: Value =
                    serde_json::from_str(text).map_err(|e| format!("invalid JSON chunk: {e}"))?;
                if !value.is_object() {
                    return Err("GLB JSON chunk must be an object".to_string());
                }
                json_value = Some(value);
            }
            0x004E_4942 => {
                if bin_chunk.is_none() {
                    bin_chunk = Some(&bytes[data_start..next]);
                }
            }
            _ => {}
        }
        offset = next;
    }

    let root = json_value.ok_or_else(|| "missing JSON chunk".to_string())?;
    let bin = bin_chunk.ok_or_else(|| "missing BIN chunk".to_string())?;

    let primitive = root
        .get("meshes")
        .and_then(Value::as_array)
        .and_then(|m| m.first())
        .ok_or_else(|| "meshes[0] missing".to_string())?
        .get("primitives")
        .and_then(Value::as_array)
        .and_then(|p| p.first())
        .ok_or_else(|| "meshes[0].primitives[0] missing".to_string())?;

    let name = root
        .get("meshes")
        .and_then(Value::as_array)
        .and_then(|m| m.first())
        .and_then(|m| m.get("name"))
        .and_then(Value::as_str)
        .unwrap_or("glb_mesh")
        .to_string();

    let pos_idx = primitive
        .get("attributes")
        .and_then(|a| a.get("POSITION"))
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .ok_or_else(|| "attributes.POSITION missing or invalid".to_string())?;
    let pos_slice = resolve_accessor(&root, bin, pos_idx, &["VEC3"], &[5126], "POSITION")?;
    if pos_slice.count == 0 {
        return Err("POSITION accessor is empty".to_string());
    }
    let positions = read_vec3_list(&pos_slice, "POSITION")?;

    let normals: Vec<[f32; 3]> = match primitive
        .get("attributes")
        .and_then(|a| a.get("NORMAL"))
        .and_then(Value::as_u64)
    {
        Some(idx) => {
            let idx = usize::try_from(idx).map_err(|_| "NORMAL index out of range".to_string())?;
            let slice = resolve_accessor(&root, bin, idx, &["VEC3"], &[5126], "NORMAL")?;
            if slice.count != positions.len() {
                return Err("NORMAL count does not match POSITION count".to_string());
            }
            read_vec3_list(&slice, "NORMAL")?
        }
        None => {
            let mut acc = vec![[0.0f32; 3]; positions.len()];
            let tri_indices: Vec<usize> = match primitive.get("indices").and_then(Value::as_u64) {
                Some(idx) => {
                    let idx =
                        usize::try_from(idx).map_err(|_| "indices index out of range".to_string())?;
                    let s = resolve_accessor(
                        &root,
                        bin,
                        idx,
                        &["SCALAR"],
                        &[5121, 5123, 5125],
                        "indices",
                    )?;
                    (0..s.count).map(|i| s.read_u32(i) as usize).collect()
                }
                None => (0..positions.len()).collect(),
            };
            for tri in tri_indices.chunks_exact(3) {
                if tri[0] >= positions.len()
                    || tri[1] >= positions.len()
                    || tri[2] >= positions.len()
                {
                    return Err("index out of bounds while computing normals".to_string());
                }
                let a = positions[tri[0]];
                let b = positions[tri[1]];
                let c = positions[tri[2]];
                let n = cross3(sub3(b, a), sub3(c, a));
                for &vi in tri {
                    acc[vi][0] += n[0];
                    acc[vi][1] += n[1];
                    acc[vi][2] += n[2];
                }
            }
            acc.into_iter().map(normalize_safe).collect()
        }
    };

    let colors: Vec<[f32; 3]> = match primitive
        .get("attributes")
        .and_then(|a| a.get("COLOR_0"))
        .and_then(Value::as_u64)
    {
        Some(idx) => {
            let idx = usize::try_from(idx).map_err(|_| "COLOR_0 index out of range".to_string())?;
            let slice = resolve_accessor(
                &root,
                bin,
                idx,
                &["VEC3", "VEC4"],
                &[5126],
                "COLOR_0",
            )?;
            if slice.count != positions.len() {
                return Err("COLOR_0 count does not match POSITION count".to_string());
            }
            let mut out = Vec::with_capacity(slice.count);
            for i in 0..slice.count {
                let mut c = [1.0f32; 3];
                for (k, slot) in c.iter_mut().enumerate() {
                    let v = slice.read_f32(i, k);
                    if !v.is_finite() {
                        return Err(format!("COLOR_0: non-finite value at index {i}"));
                    }
                    *slot = v;
                }
                out.push(c);
            }
            out
        }
        None => vec![[1.0, 1.0, 1.0]; positions.len()],
    };

    let indices: Vec<u32> = match primitive.get("indices").and_then(Value::as_u64) {
        Some(idx) => {
            let idx = usize::try_from(idx).map_err(|_| "indices index out of range".to_string())?;
            let slice = resolve_accessor(
                &root,
                bin,
                idx,
                &["SCALAR"],
                &[5121, 5123, 5125],
                "indices",
            )?;
            (0..slice.count).map(|i| slice.read_u32(i)).collect()
        }
        None => (0..positions.len())
            .map(|i| u32::try_from(i).map_err(|_| "too many vertices".to_string()))
            .collect::<Result<Vec<_>, _>>()?,
    };
    if indices.is_empty() || indices.len() % 3 != 0 {
        return Err(format!(
            "indices must be non-empty and a multiple of 3, got {}",
            indices.len()
        ));
    }
    for &i in &indices {
        if (i as usize) >= positions.len() {
            return Err(format!(
                "index {i} out of bounds for {} vertices",
                positions.len()
            ));
        }
    }

    let uvs: Vec<[f32; 2]> = match primitive
        .get("attributes")
        .and_then(|a| a.get("TEXCOORD_0"))
        .and_then(Value::as_u64)
    {
        Some(idx) => {
            let idx =
                usize::try_from(idx).map_err(|_| "TEXCOORD_0 index out of range".to_string())?;
            let slice = resolve_accessor(&root, bin, idx, &["VEC2"], &[5126], "TEXCOORD_0")?;
            if slice.count != positions.len() {
                return Err("TEXCOORD_0 count does not match POSITION count".to_string());
            }
            let mut out = Vec::with_capacity(slice.count);
            for i in 0..slice.count {
                let u = slice.read_f32(i, 0);
                let v = slice.read_f32(i, 1);
                if !u.is_finite() || !v.is_finite() {
                    return Err(format!("TEXCOORD_0: non-finite value at index {i}"));
                }
                out.push([u, v]);
            }
            out
        }
        None => positions
            .iter()
            .map(|p| {
                let u = p[2].atan2(p[0]) / std::f32::consts::TAU + 0.5;
                let v = p[1].clamp(-1.0, 1.0).asin() / std::f32::consts::PI + 0.5;
                [u, v]
            })
            .collect(),
    };

    let vertices: Vec<CubeVertex> = positions
        .iter()
        .enumerate()
        .map(|(i, &pos)| CubeVertex {
            pos,
            normal: normals[i],
            color: colors[i],
            uv: uvs[i],
        })
        .collect();

    let material = primitive
        .get("material")
        .and_then(Value::as_u64)
        .and_then(|idx| usize::try_from(idx).ok())
        .and_then(|idx| root.get("materials")?.as_array()?.get(idx));
    let pbr = material.and_then(|m| m.get("pbrMetallicRoughness"));
    let mut base_color = [1.0f32; 3];
    if let Some(arr) = pbr
        .and_then(|p| p.get("baseColorFactor"))
        .and_then(Value::as_array)
    {
        for (i, slot) in base_color.iter_mut().enumerate() {
            if let Some(v) = arr.get(i).and_then(Value::as_f64).filter(|v| v.is_finite()) {
                *slot = v as f32;
            }
        }
    }
    let metallic_f = pbr
        .and_then(|p| p.get("metallicFactor"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(1.0);
    let roughness_f = pbr
        .and_then(|p| p.get("roughnessFactor"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(1.0);
    let metallic = metallic_f.clamp(0.0, 1.0) as f32;
    let roughness = roughness_f.clamp(0.045, 1.0) as f32;

    Ok(LoadedGlbMesh {
        name,
        vertices,
        indices,
        base_color,
        metallic,
        roughness,
    })
}

pub fn load_glb_file(path: &Path) -> Result<LoadedGlbMesh, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    parse_glb_bytes(&bytes)
}

fn push_f32_le(out: &mut Vec<u8>, values: &[f32]) {
    for &v in values {
        out.extend_from_slice(&v.to_le_bytes());
    }
}

fn normalize3(v: [f64; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [(v[0] / len) as f32, (v[1] / len) as f32, (v[2] / len) as f32]
}

pub fn build_icosphere_glb_bytes(subdivisions: u32) -> Vec<u8> {
    let t = (1.0 + 5.0f64.sqrt()) / 2.0;
    let raw = [
        [-1.0, t, 0.0],
        [1.0, t, 0.0],
        [-1.0, -t, 0.0],
        [1.0, -t, 0.0],
        [0.0, -1.0, t],
        [0.0, 1.0, t],
        [0.0, -1.0, -t],
        [0.0, 1.0, -t],
        [t, 0.0, -1.0],
        [t, 0.0, 1.0],
        [-t, 0.0, -1.0],
        [-t, 0.0, 1.0],
    ];
    let mut positions: Vec<[f32; 3]> = raw.into_iter().map(normalize3).collect();
    let mut triangles: Vec<[u32; 3]> = vec![
        [0, 11, 5],
        [0, 5, 1],
        [0, 1, 7],
        [0, 7, 10],
        [0, 10, 11],
        [1, 5, 9],
        [5, 11, 4],
        [11, 10, 2],
        [10, 7, 6],
        [7, 1, 8],
        [3, 9, 4],
        [3, 4, 2],
        [3, 2, 6],
        [3, 6, 8],
        [3, 8, 9],
        [4, 9, 5],
        [2, 4, 11],
        [6, 2, 10],
        [8, 6, 7],
        [9, 8, 1],
    ];

    for _ in 0..subdivisions.min(4) {
        let mut midpoint_cache: HashMap<(u32, u32), u32> = HashMap::new();
        let mut midpoint = |a: u32, b: u32, positions: &mut Vec<[f32; 3]>| -> u32 {
            let key = if a < b { (a, b) } else { (b, a) };
            if let Some(&idx) = midpoint_cache.get(&key) {
                return idx;
            }
            let pa = positions[a as usize];
            let pb = positions[b as usize];
            let mid = normalize3([
                (pa[0] as f64 + pb[0] as f64) * 0.5,
                (pa[1] as f64 + pb[1] as f64) * 0.5,
                (pa[2] as f64 + pb[2] as f64) * 0.5,
            ]);
            let idx = positions.len() as u32;
            positions.push(mid);
            midpoint_cache.insert(key, idx);
            idx
        };
        let mut next_tris = Vec::with_capacity(triangles.len() * 4);
        for [a, b, c] in &triangles {
            let ab = midpoint(*a, *b, &mut positions);
            let bc = midpoint(*b, *c, &mut positions);
            let ca = midpoint(*c, *a, &mut positions);
            next_tris.extend_from_slice(&[[*a, ab, ca], [*b, bc, ab], [*c, ca, bc], [ab, bc, ca]]);
        }
        triangles = next_tris;
    }

    let mut min_pos = [f32::INFINITY; 3];
    let mut max_pos = [f32::NEG_INFINITY; 3];
    for p in &positions {
        for k in 0..3 {
            min_pos[k] = min_pos[k].min(p[k]);
            max_pos[k] = max_pos[k].max(p[k]);
        }
    }

    let mut bin: Vec<u8> = Vec::new();
    let pos_offset = bin.len();
    for p in &positions {
        push_f32_le(&mut bin, p);
    }
    let pos_len = bin.len() - pos_offset;
    while bin.len() % 4 != 0 {
        bin.push(0);
    }

    let norm_offset = bin.len();
    for p in &positions {
        push_f32_le(&mut bin, p);
    }
    let norm_len = bin.len() - norm_offset;
    while bin.len() % 4 != 0 {
        bin.push(0);
    }

    let color_offset = bin.len();
    for _ in &positions {
        push_f32_le(&mut bin, &[1.0, 1.0, 1.0]);
    }
    let color_len = bin.len() - color_offset;
    while bin.len() % 4 != 0 {
        bin.push(0);
    }

    let uv_offset = bin.len();
    for p in &positions {
        let u = p[2].atan2(p[0]) / std::f32::consts::TAU + 0.5;
        let v = p[1].clamp(-1.0, 1.0).asin() / std::f32::consts::PI + 0.5;
        push_f32_le(&mut bin, &[u, v]);
    }
    let uv_len = bin.len() - uv_offset;
    while bin.len() % 4 != 0 {
        bin.push(0);
    }

    let index_offset = bin.len();
    for tri in &triangles {
        for &i in tri {
            let v = u16::try_from(i).expect("icosphere subdivision indices fit in u16");
            bin.extend_from_slice(&v.to_le_bytes());
        }
    }
    let index_len = bin.len() - index_offset;
    while bin.len() % 4 != 0 {
        bin.push(0);
    }

    let vertex_count = positions.len();
    let index_count = triangles.len() * 3;
    let doc = json!({
        "asset": { "version": "2.0" },
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": pos_offset, "byteLength": pos_len, "target": 34962 },
            { "buffer": 0, "byteOffset": norm_offset, "byteLength": norm_len, "target": 34962 },
            { "buffer": 0, "byteOffset": color_offset, "byteLength": color_len, "target": 34962 },
            { "buffer": 0, "byteOffset": uv_offset, "byteLength": uv_len, "target": 34962 },
            { "buffer": 0, "byteOffset": index_offset, "byteLength": index_len, "target": 34963 }
        ],
        "accessors": [
            { "bufferView": 0, "byteOffset": 0, "componentType": 5126, "count": vertex_count, "type": "VEC3", "min": min_pos, "max": max_pos },
            { "bufferView": 1, "byteOffset": 0, "componentType": 5126, "count": vertex_count, "type": "VEC3" },
            { "bufferView": 2, "byteOffset": 0, "componentType": 5126, "count": vertex_count, "type": "VEC3" },
            { "bufferView": 3, "byteOffset": 0, "componentType": 5126, "count": vertex_count, "type": "VEC2" },
            { "bufferView": 4, "byteOffset": 0, "componentType": 5123, "count": index_count, "type": "SCALAR" }
        ],
        "materials": [{
            "pbrMetallicRoughness": {
                "baseColorFactor": [0.92, 0.78, 0.45, 1.0],
                "metallicFactor": 0.78,
                "roughnessFactor": 0.24
            }
        }],
        "meshes": [{
            "name": "PbrIcosphere",
            "primitives": [{
                "attributes": { "POSITION": 0, "NORMAL": 1, "COLOR_0": 2, "TEXCOORD_0": 3 },
                "indices": 4,
                "material": 0
            }]
        }]
    });

    let mut json_bytes = serde_json::to_vec(&doc).expect("serialize generated glTF JSON");
    while json_bytes.len() % 4 != 0 {
        json_bytes.push(b' ');
    }
    let total_len = 12 + 8 + json_bytes.len() + 8 + bin.len();
    let mut out = Vec::with_capacity(total_len);
    out.extend_from_slice(&0x4654_6C67u32.to_le_bytes());
    out.extend_from_slice(&2u32.to_le_bytes());
    out.extend_from_slice(&(total_len as u32).to_le_bytes());
    out.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
    out.extend_from_slice(&json_bytes);
    out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
    out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
    out.extend_from_slice(&bin);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_subdivided_icosphere() {
        let bytes = build_icosphere_glb_bytes(2);
        let mesh = parse_glb_bytes(&bytes).expect("icosphere GLB should parse");
        assert_eq!(mesh.name, "PbrIcosphere");
        assert_eq!(mesh.vertices.len(), 162);
        assert_eq!(mesh.indices.len(), 960);
        for v in &mesh.vertices {
            for k in 0..3 {
                assert!(v.pos[k].is_finite());
                assert!(v.normal[k].is_finite());
            }
            for k in 0..2 {
                assert!(v.uv[k].is_finite() && (0.0..=1.0).contains(&v.uv[k]));
            }
            let plen = (v.pos[0].powi(2) + v.pos[1].powi(2) + v.pos[2].powi(2)).sqrt();
            let nlen = (v.normal[0].powi(2) + v.normal[1].powi(2) + v.normal[2].powi(2)).sqrt();
            assert!((plen - 1.0).abs() < 1e-4, "position length {plen}");
            assert!((nlen - 1.0).abs() < 1e-4, "normal length {nlen}");
        }
        for &i in &mesh.indices {
            assert!((i as usize) < mesh.vertices.len());
        }
        assert_eq!(mesh.base_color, [0.92, 0.78, 0.45]);
        assert!((mesh.metallic - 0.78).abs() < 1e-6);
        assert!((mesh.roughness - 0.24).abs() < 1e-6);
    }

    #[test]
    fn rejects_bad_magic_and_truncation() {
        let mut bytes = build_icosphere_glb_bytes(0);
        bytes[0] ^= 0xFF;
        assert!(parse_glb_bytes(&bytes).is_err());
        let mut truncated = build_icosphere_glb_bytes(1);
        truncated.truncate(10);
        assert!(parse_glb_bytes(&truncated).is_err());
        let full = build_icosphere_glb_bytes(1);
        assert!(parse_glb_bytes(&full[..full.len() - 4]).is_err());
    }

    fn rebuild_with_json(source: &[u8], edit: impl FnOnce(&mut Value)) -> Vec<u8> {
        let json_len = u32::from_le_bytes([source[12], source[13], source[14], source[15]]) as usize;
        let mut doc: Value = serde_json::from_slice(&source[20..20 + json_len]).unwrap();
        edit(&mut doc);
        let bin_header = 20 + json_len;
        let bin_len = u32::from_le_bytes([
            source[bin_header],
            source[bin_header + 1],
            source[bin_header + 2],
            source[bin_header + 3],
        ]) as usize;
        let bin_start = bin_header + 8;
        let bin = &source[bin_start..bin_start + bin_len];

        let mut j = serde_json::to_vec(&doc).unwrap();
        while j.len() % 4 != 0 {
            j.push(b' ');
        }
        let total = 12 + 8 + j.len() + 8 + bin.len();
        let mut out = Vec::new();
        out.extend_from_slice(&0x4654_6C67u32.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&(total as u32).to_le_bytes());
        out.extend_from_slice(&(j.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x4E4F_534Au32.to_le_bytes());
        out.extend_from_slice(&j);
        out.extend_from_slice(&(bin.len() as u32).to_le_bytes());
        out.extend_from_slice(&0x004E_4942u32.to_le_bytes());
        out.extend_from_slice(bin);
        out
    }

    #[test]
    fn missing_color_and_normals_fallback() {
        let base = build_icosphere_glb_bytes(0);
        let indexed = rebuild_with_json(&base, |doc| {
            let prim = &mut doc["meshes"][0]["primitives"][0];
            prim["attributes"].as_object_mut().unwrap().remove("NORMAL");
            prim["attributes"].as_object_mut().unwrap().remove("COLOR_0");
        });
        let mesh = parse_glb_bytes(&indexed).expect("fallback without NORMAL/COLOR_0");
        assert_eq!(mesh.vertices.len(), 12);
        assert_eq!(mesh.indices.len(), 60);
        for v in &mesh.vertices {
            assert_eq!(v.color, [1.0, 1.0, 1.0]);
            let nlen = (v.normal[0].powi(2) + v.normal[1].powi(2) + v.normal[2].powi(2)).sqrt();
            assert!((nlen - 1.0).abs() < 1e-4);
        }

        let non_indexed = rebuild_with_json(&base, |doc| {
            let prim = &mut doc["meshes"][0]["primitives"][0];
            prim["attributes"].as_object_mut().unwrap().remove("NORMAL");
            prim["attributes"].as_object_mut().unwrap().remove("COLOR_0");
            prim.as_object_mut().unwrap().remove("indices");
        });
        let mesh2 = parse_glb_bytes(&non_indexed).expect("non-indexed normal generation");
        assert_eq!(mesh2.indices.len(), mesh2.vertices.len());
        for v in &mesh2.vertices {
            let nlen = (v.normal[0].powi(2) + v.normal[1].powi(2) + v.normal[2].powi(2)).sqrt();
            assert!(v.normal[0].is_finite() && (nlen - 1.0).abs() < 1e-4);
        }
    }
}
