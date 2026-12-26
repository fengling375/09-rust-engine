//! Zero-extra-dependency glTF 2.0 `.glb` loader & procedural icosphere fixture builder.
//! Drafted via `agent-cast` (`Kimi-K3.2-Flash`), audited & integrated by Orchestrator.

use std::collections::HashMap;
use std::path::Path;

use engine_render_sdk::CubeVertex;
use engine_sdk::glam::{Mat4, Quat, Vec3};
use serde_json::{Value, json};

use crate::animation::{AnimationChannel, AnimationClip, ChannelValues, JointNode, SkeletonData};

#[derive(Debug, Clone)]
pub struct LoadedGlbMesh {
    pub name: String,
    pub vertices: Vec<CubeVertex>,
    pub indices: Vec<u32>,
    pub base_color: [f32; 3],
    pub metallic: f32,
    pub roughness: f32,
    pub is_skinned: bool,
}

#[derive(Debug, Clone)]
pub struct LoadedRiggedGlb {
    pub mesh: LoadedGlbMesh,
    pub skeleton: Option<SkeletonData>,
    pub clips: Vec<AnimationClip>,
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
        self.read_u32_comp(index, 0)
    }

    fn read_u32_comp(&self, index: usize, component: usize) -> u32 {
        let o = self.component_offset(index, component);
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
        "MAT4" => 16,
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
    parse_rigged_glb_bytes(bytes).map(|r| r.mesh)
}

pub fn parse_rigged_glb_bytes(bytes: &[u8]) -> Result<LoadedRiggedGlb, String> {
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

    let joint_indices_list: Vec<[u32; 4]> = match primitive
        .get("attributes")
        .and_then(|a| a.get("JOINTS_0"))
        .and_then(Value::as_u64)
    {
        Some(idx) => {
            let idx =
                usize::try_from(idx).map_err(|_| "JOINTS_0 index out of range".to_string())?;
            let slice = resolve_accessor(&root, bin, idx, &["VEC4"], &[5121, 5123], "JOINTS_0")?;
            if slice.count != positions.len() {
                return Err("JOINTS_0 count does not match POSITION count".to_string());
            }
            (0..slice.count)
                .map(|i| {
                    [
                        slice.read_u32_comp(i, 0),
                        slice.read_u32_comp(i, 1),
                        slice.read_u32_comp(i, 2),
                        slice.read_u32_comp(i, 3),
                    ]
                })
                .collect()
        }
        None => vec![[0, 0, 0, 0]; positions.len()],
    };

    let has_skin_weights = primitive
        .get("attributes")
        .and_then(|a| a.get("WEIGHTS_0"))
        .is_some();
    let joint_weights_list: Vec<[f32; 4]> = match primitive
        .get("attributes")
        .and_then(|a| a.get("WEIGHTS_0"))
        .and_then(Value::as_u64)
    {
        Some(idx) => {
            let idx =
                usize::try_from(idx).map_err(|_| "WEIGHTS_0 index out of range".to_string())?;
            let slice = resolve_accessor(&root, bin, idx, &["VEC4"], &[5126], "WEIGHTS_0")?;
            if slice.count != positions.len() {
                return Err("WEIGHTS_0 count does not match POSITION count".to_string());
            }
            let mut out = Vec::with_capacity(slice.count);
            for i in 0..slice.count {
                let mut w = [
                    slice.read_f32(i, 0).max(0.0),
                    slice.read_f32(i, 1).max(0.0),
                    slice.read_f32(i, 2).max(0.0),
                    slice.read_f32(i, 3).max(0.0),
                ];
                let sum = w[0] + w[1] + w[2] + w[3];
                if sum > 1e-6 && sum.is_finite() {
                    for c in &mut w {
                        *c /= sum;
                    }
                } else {
                    w = [1.0, 0.0, 0.0, 0.0];
                }
                out.push(w);
            }
            out
        }
        None => vec![[1.0, 0.0, 0.0, 0.0]; positions.len()],
    };

    let vertices: Vec<CubeVertex> = positions
        .iter()
        .enumerate()
        .map(|(i, &pos)| CubeVertex {
            pos,
            normal: normals[i],
            color: colors[i],
            uv: uvs[i],
            joint_indices: joint_indices_list[i],
            joint_weights: joint_weights_list[i],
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

    let (skeleton, node_to_joint) = parse_skeleton(&root, bin)?;
    let clips = if skeleton.is_some() {
        parse_animations(&root, bin, &node_to_joint)?
    } else {
        Vec::new()
    };
    let is_skinned = has_skin_weights && skeleton.is_some();

    Ok(LoadedRiggedGlb {
        mesh: LoadedGlbMesh {
            name,
            vertices,
            indices,
            base_color,
            metallic,
            roughness,
            is_skinned,
        },
        skeleton,
        clips,
    })
}

fn parse_skeleton(
    root: &Value,
    bin: &[u8],
) -> Result<(Option<SkeletonData>, HashMap<usize, usize>), String> {
    let Some(skin) = root
        .get("skins")
        .and_then(Value::as_array)
        .and_then(|s| s.first())
    else {
        return Ok((None, HashMap::new()));
    };
    let joint_nodes: Vec<usize> = skin
        .get("joints")
        .and_then(Value::as_array)
        .ok_or_else(|| "skins[0].joints missing".to_string())?
        .iter()
        .map(|v| required_usize(Some(v), "skins[0].joints[]"))
        .collect::<Result<Vec<_>, _>>()?;
    if joint_nodes.is_empty() {
        return Ok((None, HashMap::new()));
    }

    let mut node_to_joint = HashMap::new();
    for (ji, &node_idx) in joint_nodes.iter().enumerate() {
        node_to_joint.insert(node_idx, ji);
    }

    let nodes_arr = root
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| "nodes[] missing for skinned GLB".to_string())?;

    let mut parent_node: HashMap<usize, usize> = HashMap::new();
    for (ni, node) in nodes_arr.iter().enumerate() {
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            for c in children {
                if let Some(ci) = c.as_u64().and_then(|v| usize::try_from(v).ok()) {
                    parent_node.insert(ci, ni);
                }
            }
        }
    }

    let ibms: Vec<Mat4> = match skin.get("inverseBindMatrices").and_then(Value::as_u64) {
        Some(acc_idx) => {
            let acc_idx = usize::try_from(acc_idx)
                .map_err(|_| "inverseBindMatrices index out of range".to_string())?;
            let slice = resolve_accessor(
                root,
                bin,
                acc_idx,
                &["MAT4"],
                &[5126],
                "inverseBindMatrices",
            )?;
            if slice.count != joint_nodes.len() {
                return Err("inverseBindMatrices count does not match joints count".to_string());
            }
            (0..slice.count)
                .map(|i| {
                    let mut cols = [0.0f32; 16];
                    for (c, slot) in cols.iter_mut().enumerate() {
                        *slot = slice.read_f32(i, c);
                    }
                    Mat4::from_cols_array(&cols)
                })
                .collect()
        }
        None => vec![Mat4::IDENTITY; joint_nodes.len()],
    };

    let mut joints = Vec::with_capacity(joint_nodes.len());
    for (ji, &node_idx) in joint_nodes.iter().enumerate() {
        let node = nodes_arr
            .get(node_idx)
            .ok_or_else(|| format!("joint node {node_idx} out of bounds"))?;
        let name = node
            .get("name")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("Joint_{ji}"));
        let parent = parent_node
            .get(&node_idx)
            .and_then(|p_node| node_to_joint.get(p_node).copied());
        let rest_translation = node
            .get("translation")
            .and_then(Value::as_array)
            .filter(|a| a.len() == 3)
            .map(|a| {
                Vec3::new(
                    a[0].as_f64().unwrap_or(0.0) as f32,
                    a[1].as_f64().unwrap_or(0.0) as f32,
                    a[2].as_f64().unwrap_or(0.0) as f32,
                )
            })
            .unwrap_or(Vec3::ZERO);
        let rest_rotation = node
            .get("rotation")
            .and_then(Value::as_array)
            .filter(|a| a.len() == 4)
            .map(|a| {
                Quat::from_xyzw(
                    a[0].as_f64().unwrap_or(0.0) as f32,
                    a[1].as_f64().unwrap_or(0.0) as f32,
                    a[2].as_f64().unwrap_or(0.0) as f32,
                    a[3].as_f64().unwrap_or(1.0) as f32,
                )
                .normalize()
            })
            .unwrap_or(Quat::IDENTITY);
        let rest_scale = node
            .get("scale")
            .and_then(Value::as_array)
            .filter(|a| a.len() == 3)
            .map(|a| {
                Vec3::new(
                    a[0].as_f64().unwrap_or(1.0) as f32,
                    a[1].as_f64().unwrap_or(1.0) as f32,
                    a[2].as_f64().unwrap_or(1.0) as f32,
                )
            })
            .unwrap_or(Vec3::ONE);
        joints.push(JointNode {
            name,
            parent,
            rest_translation,
            rest_rotation,
            rest_scale,
            inverse_bind_matrix: ibms[ji],
        });
    }
    Ok((Some(SkeletonData { joints }), node_to_joint))
}

fn parse_animations(
    root: &Value,
    bin: &[u8],
    node_to_joint: &HashMap<usize, usize>,
) -> Result<Vec<AnimationClip>, String> {
    let Some(anims) = root.get("animations").and_then(Value::as_array) else {
        return Ok(Vec::new());
    };
    let mut clips = Vec::new();
    for (ai, anim) in anims.iter().enumerate() {
        let name = anim
            .get("name")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("Clip_{ai}"));
        let samplers = anim
            .get("samplers")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("animation {name}: samplers missing"))?;
        let channels_json = anim
            .get("channels")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("animation {name}: channels missing"))?;

        let mut channels = Vec::new();
        let mut duration = 0.0f32;
        for ch in channels_json {
            let Some(target) = ch.get("target") else {
                continue;
            };
            let Some(target_node) = target
                .get("node")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
            else {
                continue;
            };
            let Some(&joint_index) = node_to_joint.get(&target_node) else {
                continue;
            };
            let Some(path) = target.get("path").and_then(Value::as_str) else {
                continue;
            };
            let sampler_idx = required_usize(ch.get("sampler"), "channel.sampler")?;
            let sampler = samplers
                .get(sampler_idx)
                .ok_or_else(|| format!("animation {name}: sampler {sampler_idx} not found"))?;
            let input_idx = required_usize(sampler.get("input"), "sampler.input")?;
            let output_idx = required_usize(sampler.get("output"), "sampler.output")?;

            let in_slice = resolve_accessor(root, bin, input_idx, &["SCALAR"], &[5126], "anim.input")?;
            let mut timestamps = Vec::with_capacity(in_slice.count);
            for i in 0..in_slice.count {
                let t = in_slice.read_f32(i, 0);
                if t.is_finite() {
                    duration = duration.max(t);
                    timestamps.push(t);
                }
            }

            let values = match path {
                "translation" => {
                    let out_slice =
                        resolve_accessor(root, bin, output_idx, &["VEC3"], &[5126], "anim.translation")?;
                    let mut v = Vec::with_capacity(out_slice.count);
                    for i in 0..out_slice.count {
                        v.push(Vec3::new(
                            out_slice.read_f32(i, 0),
                            out_slice.read_f32(i, 1),
                            out_slice.read_f32(i, 2),
                        ));
                    }
                    ChannelValues::Translation(v)
                }
                "rotation" => {
                    let out_slice =
                        resolve_accessor(root, bin, output_idx, &["VEC4"], &[5126], "anim.rotation")?;
                    let mut v = Vec::with_capacity(out_slice.count);
                    for i in 0..out_slice.count {
                        v.push(
                            Quat::from_xyzw(
                                out_slice.read_f32(i, 0),
                                out_slice.read_f32(i, 1),
                                out_slice.read_f32(i, 2),
                                out_slice.read_f32(i, 3),
                            )
                            .normalize(),
                        );
                    }
                    ChannelValues::Rotation(v)
                }
                "scale" => {
                    let out_slice =
                        resolve_accessor(root, bin, output_idx, &["VEC3"], &[5126], "anim.scale")?;
                    let mut v = Vec::with_capacity(out_slice.count);
                    for i in 0..out_slice.count {
                        v.push(Vec3::new(
                            out_slice.read_f32(i, 0),
                            out_slice.read_f32(i, 1),
                            out_slice.read_f32(i, 2),
                        ));
                    }
                    ChannelValues::Scale(v)
                }
                _ => continue,
            };
            channels.push(AnimationChannel {
                joint_index,
                timestamps,
                values,
            });
        }
        clips.push(AnimationClip {
            name,
            duration: duration.max(0.01),
            channels,
        });
    }
    Ok(clips)
}

pub fn load_glb_file(path: &Path) -> Result<LoadedGlbMesh, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    parse_glb_bytes(&bytes)
}

pub fn load_rigged_glb_file(path: &Path) -> Result<LoadedRiggedGlb, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    parse_rigged_glb_bytes(&bytes)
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

/// Generates a procedural 3-bone rigged articulated beacon pillar (`.glb` 2.0):
/// - Hierarchy: `Root` (y=0.0) -> `MidJoint` (y=0.9) -> `TipJoint` (y=1.8)
/// - 2 keyframe animation clips: `"IdleSway"` (gentle swaying) & `"WaveAction"` (energetic wave)
pub fn build_rigged_beacon_glb_bytes() -> Vec<u8> {
    let rings = 9usize; // y from 0.0 to 2.0 in 8 vertical segments
    let segs = 12usize;
    let mut positions: Vec<[f32; 3]> = Vec::new();
    let mut normals: Vec<[f32; 3]> = Vec::new();
    let mut colors: Vec<[f32; 3]> = Vec::new();
    let mut uvs: Vec<[f32; 2]> = Vec::new();
    let mut joints: Vec<[u8; 4]> = Vec::new();
    let mut weights: Vec<[f32; 4]> = Vec::new();

    for r in 0..rings {
        let t = r as f32 / (rings - 1) as f32; // 0.0 .. 1.0
        let y = t * 2.0;
        let radius = 0.28 * (1.0 - 0.35 * t);
        let (j_idx, j_w) = if t < 0.45 {
            let b = (t / 0.45).clamp(0.0, 1.0);
            ([0u8, 1, 0, 0], [1.0 - b * 0.5, b * 0.5, 0.0, 0.0])
        } else if t < 0.8 {
            let b = ((t - 0.45) / 0.35).clamp(0.0, 1.0);
            ([0u8, 1, 2, 0], [0.5 * (1.0 - b), 0.5, 0.5 * b, 0.0])
        } else {
            let b = ((t - 0.8) / 0.2).clamp(0.0, 1.0);
            ([1u8, 2, 0, 0], [0.5 * (1.0 - b), 0.5 + 0.5 * b, 0.0, 0.0])
        };
        let col = [0.22 + 0.65 * t, 0.72 - 0.15 * t, 0.95 - 0.45 * t];
        for s in 0..segs {
            let angle = (s as f32 / segs as f32) * std::f32::consts::TAU;
            let nx = angle.cos();
            let nz = angle.sin();
            positions.push([nx * radius, y, nz * radius]);
            normals.push([nx, 0.0, nz]);
            colors.push(col);
            uvs.push([s as f32 / segs as f32, t]);
            joints.push(j_idx);
            weights.push(j_w);
        }
    }

    let mut indices: Vec<u16> = Vec::new();
    for r in 0..(rings - 1) {
        let row0 = (r * segs) as u16;
        let row1 = ((r + 1) * segs) as u16;
        for s in 0..segs {
            let s_next = ((s + 1) % segs) as u16;
            let a = row0 + s as u16;
            let b = row0 + s_next;
            let c = row1 + s as u16;
            let d = row1 + s_next;
            indices.extend_from_slice(&[a, b, d, a, d, c]);
        }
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
    let pad4 = |b: &mut Vec<u8>| {
        while b.len() % 4 != 0 {
            b.push(0);
        }
    };

    // 0: POSITION
    let pos_off = bin.len();
    for p in &positions {
        push_f32_le(&mut bin, p);
    }
    let pos_len = bin.len() - pos_off;
    pad4(&mut bin);

    // 1: NORMAL
    let norm_off = bin.len();
    for n in &normals {
        push_f32_le(&mut bin, n);
    }
    let norm_len = bin.len() - norm_off;
    pad4(&mut bin);

    // 2: COLOR_0
    let col_off = bin.len();
    for c in &colors {
        push_f32_le(&mut bin, c);
    }
    let col_len = bin.len() - col_off;
    pad4(&mut bin);

    // 3: TEXCOORD_0
    let uv_off = bin.len();
    for u in &uvs {
        push_f32_le(&mut bin, u);
    }
    let uv_len = bin.len() - uv_off;
    pad4(&mut bin);

    // 4: JOINTS_0 (VEC4 u8)
    let joints_off = bin.len();
    for j in &joints {
        bin.extend_from_slice(j);
    }
    let joints_len = bin.len() - joints_off;
    pad4(&mut bin);

    // 5: WEIGHTS_0 (VEC4 f32)
    let weights_off = bin.len();
    for w in &weights {
        push_f32_le(&mut bin, w);
    }
    let weights_len = bin.len() - weights_off;
    pad4(&mut bin);

    // 6: INDICES (SCALAR u16)
    let idx_off = bin.len();
    for &i in &indices {
        bin.extend_from_slice(&i.to_le_bytes());
    }
    let idx_len = bin.len() - idx_off;
    pad4(&mut bin);

    // 7: Inverse Bind Matrices (3 x MAT4 f32)
    let ibm_off = bin.len();
    let ibms = [
        Mat4::IDENTITY,
        Mat4::from_translation(Vec3::new(0.0, -0.9, 0.0)),
        Mat4::from_translation(Vec3::new(0.0, -1.8, 0.0)),
    ];
    for m in &ibms {
        push_f32_le(&mut bin, &m.to_cols_array());
    }
    let ibm_len = bin.len() - ibm_off;
    pad4(&mut bin);

    // 8: IdleSway timestamps (5 keyframes, 2.0s)
    let idle_t_off = bin.len();
    let idle_t = [0.0f32, 0.5, 1.0, 1.5, 2.0];
    push_f32_le(&mut bin, &idle_t);
    let idle_t_len = bin.len() - idle_t_off;
    pad4(&mut bin);

    // 9: IdleSway MidJoint rotations (VEC4 quat)
    let idle_mid_off = bin.len();
    for &ang in &[0.0f32, 0.22, 0.0, -0.22, 0.0] {
        let q = Quat::from_rotation_z(ang);
        push_f32_le(&mut bin, &[q.x, q.y, q.z, q.w]);
    }
    let idle_mid_len = bin.len() - idle_mid_off;
    pad4(&mut bin);

    // 10: IdleSway TipJoint rotations (VEC4 quat)
    let idle_tip_off = bin.len();
    for &ang in &[0.0f32, 0.30, 0.0, -0.30, 0.0] {
        let q = Quat::from_rotation_x(ang);
        push_f32_le(&mut bin, &[q.x, q.y, q.z, q.w]);
    }
    let idle_tip_len = bin.len() - idle_tip_off;
    pad4(&mut bin);

    // 11: WaveAction timestamps (5 keyframes, 1.0s)
    let wave_t_off = bin.len();
    let wave_t = [0.0f32, 0.25, 0.5, 0.75, 1.0];
    push_f32_le(&mut bin, &wave_t);
    let wave_t_len = bin.len() - wave_t_off;
    pad4(&mut bin);

    // 12: WaveAction MidJoint rotations
    let wave_mid_off = bin.len();
    for &ang in &[0.0f32, 0.55, 0.0, -0.55, 0.0] {
        let q = Quat::from_rotation_z(ang);
        push_f32_le(&mut bin, &[q.x, q.y, q.z, q.w]);
    }
    let wave_mid_len = bin.len() - wave_mid_off;
    pad4(&mut bin);

    // 13: WaveAction TipJoint rotations
    let wave_tip_off = bin.len();
    for &ang in &[0.0f32, 0.85, 0.0, -0.85, 0.0] {
        let q = Quat::from_rotation_z(ang);
        push_f32_le(&mut bin, &[q.x, q.y, q.z, q.w]);
    }
    let wave_tip_len = bin.len() - wave_tip_off;
    pad4(&mut bin);

    let vcount = positions.len();
    let icount = indices.len();
    let doc = json!({
        "asset": { "version": "2.0" },
        "buffers": [{ "byteLength": bin.len() }],
        "bufferViews": [
            { "buffer": 0, "byteOffset": pos_off, "byteLength": pos_len, "target": 34962 },
            { "buffer": 0, "byteOffset": norm_off, "byteLength": norm_len, "target": 34962 },
            { "buffer": 0, "byteOffset": col_off, "byteLength": col_len, "target": 34962 },
            { "buffer": 0, "byteOffset": uv_off, "byteLength": uv_len, "target": 34962 },
            { "buffer": 0, "byteOffset": joints_off, "byteLength": joints_len, "target": 34962 },
            { "buffer": 0, "byteOffset": weights_off, "byteLength": weights_len, "target": 34962 },
            { "buffer": 0, "byteOffset": idx_off, "byteLength": idx_len, "target": 34963 },
            { "buffer": 0, "byteOffset": ibm_off, "byteLength": ibm_len },
            { "buffer": 0, "byteOffset": idle_t_off, "byteLength": idle_t_len },
            { "buffer": 0, "byteOffset": idle_mid_off, "byteLength": idle_mid_len },
            { "buffer": 0, "byteOffset": idle_tip_off, "byteLength": idle_tip_len },
            { "buffer": 0, "byteOffset": wave_t_off, "byteLength": wave_t_len },
            { "buffer": 0, "byteOffset": wave_mid_off, "byteLength": wave_mid_len },
            { "buffer": 0, "byteOffset": wave_tip_off, "byteLength": wave_tip_len }
        ],
        "accessors": [
            { "bufferView": 0, "byteOffset": 0, "componentType": 5126, "count": vcount, "type": "VEC3", "min": min_pos, "max": max_pos },
            { "bufferView": 1, "byteOffset": 0, "componentType": 5126, "count": vcount, "type": "VEC3" },
            { "bufferView": 2, "byteOffset": 0, "componentType": 5126, "count": vcount, "type": "VEC3" },
            { "bufferView": 3, "byteOffset": 0, "componentType": 5126, "count": vcount, "type": "VEC2" },
            { "bufferView": 4, "byteOffset": 0, "componentType": 5121, "count": vcount, "type": "VEC4" },
            { "bufferView": 5, "byteOffset": 0, "componentType": 5126, "count": vcount, "type": "VEC4" },
            { "bufferView": 6, "byteOffset": 0, "componentType": 5123, "count": icount, "type": "SCALAR" },
            { "bufferView": 7, "byteOffset": 0, "componentType": 5126, "count": 3, "type": "MAT4" },
            { "bufferView": 8, "byteOffset": 0, "componentType": 5126, "count": 5, "type": "SCALAR" },
            { "bufferView": 9, "byteOffset": 0, "componentType": 5126, "count": 5, "type": "VEC4" },
            { "bufferView": 10, "byteOffset": 0, "componentType": 5126, "count": 5, "type": "VEC4" },
            { "bufferView": 11, "byteOffset": 0, "componentType": 5126, "count": 5, "type": "SCALAR" },
            { "bufferView": 12, "byteOffset": 0, "componentType": 5126, "count": 5, "type": "VEC4" },
            { "bufferView": 13, "byteOffset": 0, "componentType": 5126, "count": 5, "type": "VEC4" }
        ],
        "nodes": [
            { "name": "Root", "translation": [0.0, 0.0, 0.0], "children": [1] },
            { "name": "MidJoint", "translation": [0.0, 0.9, 0.0], "children": [2] },
            { "name": "TipJoint", "translation": [0.0, 0.9, 0.0] },
            { "name": "RiggedBeaconMesh", "mesh": 0, "skin": 0 }
        ],
        "skins": [{
            "name": "BeaconRig",
            "joints": [0, 1, 2],
            "inverseBindMatrices": 7
        }],
        "animations": [
            {
                "name": "IdleSway",
                "samplers": [
                    { "input": 8, "interpolation": "LINEAR", "output": 9 },
                    { "input": 8, "interpolation": "LINEAR", "output": 10 }
                ],
                "channels": [
                    { "sampler": 0, "target": { "node": 1, "path": "rotation" } },
                    { "sampler": 1, "target": { "node": 2, "path": "rotation" } }
                ]
            },
            {
                "name": "WaveAction",
                "samplers": [
                    { "input": 11, "interpolation": "LINEAR", "output": 12 },
                    { "input": 11, "interpolation": "LINEAR", "output": 13 }
                ],
                "channels": [
                    { "sampler": 0, "target": { "node": 1, "path": "rotation" } },
                    { "sampler": 1, "target": { "node": 2, "path": "rotation" } }
                ]
            }
        ],
        "materials": [{
            "pbrMetallicRoughness": {
                "baseColorFactor": [0.85, 0.92, 1.0, 1.0],
                "metallicFactor": 0.45,
                "roughnessFactor": 0.28
            }
        }],
        "meshes": [{
            "name": "RiggedBeacon",
            "primitives": [{
                "attributes": {
                    "POSITION": 0,
                    "NORMAL": 1,
                    "COLOR_0": 2,
                    "TEXCOORD_0": 3,
                    "JOINTS_0": 4,
                    "WEIGHTS_0": 5
                },
                "indices": 6,
                "material": 0
            }]
        }]
    });

    let mut json_bytes = serde_json::to_vec(&doc).expect("serialize rigged glTF JSON");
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

pub fn write_procedural_rigged_glb(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let bytes = build_rigged_beacon_glb_bytes();
    std::fs::write(path, bytes).map_err(|e| format!("failed to write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_rigged_beacon_glb() {
        let bytes = build_rigged_beacon_glb_bytes();
        let rigged = parse_rigged_glb_bytes(&bytes).expect("rigged beacon GLB should parse");
        assert_eq!(rigged.mesh.name, "RiggedBeacon");
        assert!(rigged.mesh.is_skinned);
        let skel = rigged.skeleton.expect("skeleton should be present");
        assert_eq!(skel.joints.len(), 3);
        assert_eq!(skel.joints[0].name, "Root");
        assert_eq!(skel.joints[0].parent, None);
        assert_eq!(skel.joints[1].parent, Some(0));
        assert_eq!(skel.joints[2].parent, Some(1));
        assert_eq!(rigged.clips.len(), 2);
        assert_eq!(rigged.clips[0].name, "IdleSway");
        assert_eq!(rigged.clips[1].name, "WaveAction");
        for v in &rigged.mesh.vertices {
            let wsum: f32 = v.joint_weights.iter().sum();
            assert!((wsum - 1.0).abs() < 1e-4, "weights must sum to 1, got {wsum}");
        }
    }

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
