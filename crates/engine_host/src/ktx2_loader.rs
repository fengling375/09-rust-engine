use std::fs;
use std::path::Path;

pub const KTX2_MAGIC: [u8; 12] = [
    0xAB, 0x4B, 0x54, 0x58, 0x20, 0x32, 0x30, 0xBB, 0x0D, 0x0A, 0x1A, 0x0A,
];
pub const VK_FORMAT_R8G8B8A8_UNORM: u32 = 37;
pub const VK_FORMAT_R8G8B8A8_SRGB: u32 = 43;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ktx2ColorSpace {
    Srgb,
    Linear,
}

#[derive(Debug, Clone)]
pub struct LoadedKtx2Texture {
    pub width: u32,
    pub height: u32,
    pub color_space: Ktx2ColorSpace,
    pub rgba8: Vec<u8>,
}

fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn read_u64_le(bytes: &[u8], offset: usize) -> u64 {
    let mut buf = [0u8; 8];
    buf.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(buf)
}

pub fn parse_ktx2(bytes: &[u8]) -> Result<LoadedKtx2Texture, String> {
    if bytes.len() < 80 + 24 {
        return Err(format!(
            "KTX2 file too small: {} bytes (minimum {})",
            bytes.len(),
            80 + 24
        ));
    }
    if bytes[0..12] != KTX2_MAGIC {
        return Err("invalid KTX2 magic".to_string());
    }

    let vk_format = read_u32_le(bytes, 12);
    let color_space = match vk_format {
        VK_FORMAT_R8G8B8A8_UNORM => Ktx2ColorSpace::Linear,
        VK_FORMAT_R8G8B8A8_SRGB => Ktx2ColorSpace::Srgb,
        other => return Err(format!("unsupported vk_format: {other}")),
    };

    let type_size = read_u32_le(bytes, 16);
    if type_size != 1 {
        return Err(format!("unsupported type_size: {type_size} (expected 1)"));
    }

    let pixel_width = read_u32_le(bytes, 20);
    let pixel_height = read_u32_le(bytes, 24);
    if pixel_width == 0 || pixel_height == 0 {
        return Err(format!(
            "invalid dimensions: {pixel_width}x{pixel_height}"
        ));
    }

    let supercompression_scheme = read_u32_le(bytes, 44);
    if supercompression_scheme != 0 {
        return Err(format!(
            "unsupported supercompression_scheme: {supercompression_scheme}"
        ));
    }

    let byte_offset = read_u64_le(bytes, 80);
    let byte_length = read_u64_le(bytes, 88);
    let _uncompressed_byte_length = read_u64_le(bytes, 96);

    let expected_len = (pixel_width as usize)
        .checked_mul(pixel_height as usize)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(|| "pixel dimensions overflow usize".to_string())?;

    if byte_length as usize != expected_len {
        return Err(format!(
            "level 0 byte_length {byte_length} does not match expected {expected_len}"
        ));
    }
    if byte_offset
        .checked_add(byte_length)
        .map_or(true, |end| end > bytes.len() as u64)
    {
        return Err("level 0 data range out of bounds".to_string());
    }

    let start = byte_offset as usize;
    let end = start + expected_len;
    Ok(LoadedKtx2Texture {
        width: pixel_width,
        height: pixel_height,
        color_space,
        rgba8: bytes[start..end].to_vec(),
    })
}

pub fn load_ktx2_file(path: &Path) -> Result<LoadedKtx2Texture, String> {
    let bytes = fs::read(path)
        .map_err(|e| format!("failed to read KTX2 file {}: {e}", path.display()))?;
    parse_ktx2(&bytes)
}

pub fn encode_ktx2_rgba8(
    width: u32,
    height: u32,
    color_space: Ktx2ColorSpace,
    rgba8: &[u8],
) -> Result<Vec<u8>, String> {
    let expected_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(|| "pixel dimensions overflow usize".to_string())?;
    if rgba8.len() != expected_len {
        return Err(format!(
            "rgba8 length {} does not match {width}x{height}x4 ({expected_len})",
            rgba8.len()
        ));
    }

    let vk_format = match color_space {
        Ktx2ColorSpace::Srgb => VK_FORMAT_R8G8B8A8_SRGB,
        Ktx2ColorSpace::Linear => VK_FORMAT_R8G8B8A8_UNORM,
    };

    let mut out = Vec::with_capacity(104 + rgba8.len());
    out.extend_from_slice(&KTX2_MAGIC);
    out.extend_from_slice(&vk_format.to_le_bytes()); // 12: vkFormat
    out.extend_from_slice(&1u32.to_le_bytes()); // 16: typeSize
    out.extend_from_slice(&width.to_le_bytes()); // 20: pixelWidth
    out.extend_from_slice(&height.to_le_bytes()); // 24: pixelHeight
    out.extend_from_slice(&0u32.to_le_bytes()); // 28: pixelDepth
    out.extend_from_slice(&0u32.to_le_bytes()); // 32: layerCount
    out.extend_from_slice(&1u32.to_le_bytes()); // 36: faceCount
    out.extend_from_slice(&1u32.to_le_bytes()); // 40: levelCount
    out.extend_from_slice(&0u32.to_le_bytes()); // 44: supercompressionScheme
    out.extend_from_slice(&0u32.to_le_bytes()); // 48: dfdByteOffset
    out.extend_from_slice(&0u32.to_le_bytes()); // 52: dfdByteLength
    out.extend_from_slice(&0u32.to_le_bytes()); // 56: kvdByteOffset
    out.extend_from_slice(&0u32.to_le_bytes()); // 60: kvdByteLength
    out.extend_from_slice(&0u64.to_le_bytes()); // 64: sgdByteOffset
    out.extend_from_slice(&0u64.to_le_bytes()); // 72: sgdByteLength
    debug_assert_eq!(out.len(), 80);

    out.extend_from_slice(&104u64.to_le_bytes()); // level 0 byteOffset
    out.extend_from_slice(&(rgba8.len() as u64).to_le_bytes()); // byteLength
    out.extend_from_slice(&(rgba8.len() as u64).to_le_bytes()); // uncompressedByteLength
    out.extend_from_slice(rgba8);
    Ok(out)
}

pub fn write_procedural_pbr_ktx2_pair(
    albedo_path: &Path,
    mr_path: &Path,
    size: u32,
) -> Result<(), String> {
    if size == 0 {
        return Err("procedural texture size must be > 0".to_string());
    }
    let count = (size as usize)
        .checked_mul(size as usize)
        .and_then(|v| v.checked_mul(4))
        .ok_or_else(|| "procedural size overflow".to_string())?;

    let mut albedo = Vec::with_capacity(count);
    let mut mr = Vec::with_capacity(count);
    for y in 0..size {
        for x in 0..size {
            // Matte studio tile: neutral warm gray with subtle tile grout lines.
            let gx = x % (size / 4).max(1);
            let gy = y % (size / 4).max(1);
            let grout = gx == 0 || gy == 0;
            let base: u8 = if grout { 150 } else { 186 };
            albedo.extend_from_slice(&[base, base.saturating_sub(4), base.saturating_sub(10), 255]);

            // Linear MR: R unused (0), G = roughness (~0.85), B = metallic (0), A = 255.
            let roughness: u8 = if grout { 235 } else { 216 };
            mr.extend_from_slice(&[0, roughness, 0, 255]);
        }
    }

    for (path, color_space, bytes) in [
        (albedo_path, Ktx2ColorSpace::Srgb, &albedo),
        (mr_path, Ktx2ColorSpace::Linear, &mr),
    ] {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|e| {
                    format!("failed to create dir {}: {e}", parent.display())
                })?;
            }
        }
        let encoded = encode_ktx2_rgba8(size, size, color_space, bytes)?;
        fs::write(path, encoded)
            .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn roundtrip_ktx2_albedo_and_mr() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("ktx2_loader_test_{}_{}", std::process::id(), nonce));
        let albedo_path = dir.join("nested").join("albedo.ktx2");
        let mr_path = dir.join("nested").join("mr.ktx2");

        write_procedural_pbr_ktx2_pair(&albedo_path, &mr_path, 16).unwrap();
        let albedo = load_ktx2_file(&albedo_path).unwrap();
        let mr = load_ktx2_file(&mr_path).unwrap();

        assert_eq!((albedo.width, albedo.height), (16, 16));
        assert_eq!(albedo.color_space, Ktx2ColorSpace::Srgb);
        assert_eq!(albedo.rgba8.len(), 16 * 16 * 4);
        assert_eq!(mr.color_space, Ktx2ColorSpace::Linear);
        assert_eq!(mr.rgba8.len(), 16 * 16 * 4);

        // Direct encode/parse roundtrip too.
        let encoded = encode_ktx2_rgba8(2, 1, Ktx2ColorSpace::Srgb, &[1, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        let parsed = parse_ktx2(&encoded).unwrap();
        assert_eq!(parsed.rgba8, vec![1, 2, 3, 4, 5, 6, 7, 8]);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_bad_magic_and_truncation() {
        assert!(parse_ktx2(&[]).is_err());
        assert!(parse_ktx2(&[0u8; 103]).is_err());

        let mut encoded = encode_ktx2_rgba8(1, 1, Ktx2ColorSpace::Linear, &[1, 2, 3, 4]).unwrap();
        encoded[0] ^= 0xFF;
        assert!(parse_ktx2(&encoded).is_err());

        let valid = encode_ktx2_rgba8(1, 1, Ktx2ColorSpace::Linear, &[1, 2, 3, 4]).unwrap();
        assert!(parse_ktx2(&valid[..valid.len() - 1]).is_err());
    }

    #[test]
    fn rejects_unsupported_format_and_supercompression() {
        let mut encoded = encode_ktx2_rgba8(1, 1, Ktx2ColorSpace::Linear, &[1, 2, 3, 4]).unwrap();
        encoded[12..16].copy_from_slice(&97u32.to_le_bytes());
        assert!(parse_ktx2(&encoded).is_err());

        encoded[12..16].copy_from_slice(&VK_FORMAT_R8G8B8A8_UNORM.to_le_bytes());
        encoded[44..48].copy_from_slice(&1u32.to_le_bytes());
        assert!(parse_ktx2(&encoded).is_err());
    }
}
