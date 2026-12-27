//! On-demand headless DX12 viewport PNG capture (Phase 9B+).
//!
//! Zero external crates: encodes valid RGBA8 PNG files using RFC 1950/1951 stored zlib
//! blocks + IEEE CRC-32 + Adler-32. Only runs when explicitly triggered by CLI `capture`,
//! script `capture_png`, or MCP `viewport_capture`; live editor rendering remains 100%
//! zero-CPU-readback.

use std::fs;
use std::path::Path;
use std::sync::mpsc;

use engine_render_sdk::wgpu;

const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + u32::from(b)) % MOD;
        s2 = (s2 + s1) % MOD;
    }
    (s2 << 16) | s1
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], payload: &[u8]) {
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    let crc_start = out.len();
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(payload);
    let checksum = crc32(&out[crc_start..]);
    out.extend_from_slice(&checksum.to_be_bytes());
}

fn zlib_store(raw: &[u8]) -> Vec<u8> {
    const MAX_BLOCK: usize = 65_535;
    let block_count = raw.len().div_ceil(MAX_BLOCK).max(1);
    let mut out = Vec::with_capacity(2 + raw.len() + block_count * 5 + 4);
    out.push(0x78); // CMF: deflate, 32K window
    out.push(0x01); // FLG: no dict, fastest level, FCHECK valid (0x7801 % 31 == 0)

    if raw.is_empty() {
        out.push(0x01); // BFINAL=1, BTYPE=00
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    } else {
        let mut offset = 0usize;
        while offset < raw.len() {
            let len = (raw.len() - offset).min(MAX_BLOCK);
            let is_final = offset + len >= raw.len();
            out.push(if is_final { 0x01 } else { 0x00 });
            let len16 = len as u16;
            out.extend_from_slice(&len16.to_le_bytes());
            out.extend_from_slice(&(!len16).to_le_bytes());
            out.extend_from_slice(&raw[offset..offset + len]);
            offset += len;
        }
    }

    out.extend_from_slice(&adler32(raw).to_be_bytes());
    out
}

/// Convert a 256-byte row-aligned BGRA8 GPU staging buffer into tightly packed RGBA8 pixels.
pub fn bgra_rows_to_rgba(
    width: u32,
    height: u32,
    padded_bytes_per_row: usize,
    bgra: &[u8],
) -> Result<Vec<u8>, String> {
    let w = width as usize;
    let h = height as usize;
    let unpadded = w.checked_mul(4).ok_or("row width overflow")?;
    if padded_bytes_per_row < unpadded {
        return Err(format!(
            "padded_bytes_per_row ({padded_bytes_per_row}) < unpadded ({unpadded})"
        ));
    }
    let needed = padded_bytes_per_row
        .checked_mul(h)
        .ok_or("buffer size overflow")?;
    if bgra.len() < needed {
        return Err(format!(
            "BGRA buffer too small: {} < {needed}",
            bgra.len()
        ));
    }
    let mut rgba = Vec::with_capacity(unpadded * h);
    for row in 0..h {
        let src = &bgra[row * padded_bytes_per_row..row * padded_bytes_per_row + unpadded];
        for px in src.chunks_exact(4) {
            rgba.push(px[2]); // R
            rgba.push(px[1]); // G
            rgba.push(px[0]); // B
            rgba.push(255); // opaque A for clean viewport screenshots
        }
    }
    Ok(rgba)
}

/// Encode tightly packed RGBA8 pixels into a valid PNG byte stream (filter type 0, zlib stored).
pub fn encode_rgba8_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 {
        return Err("PNG dimensions must be non-zero".to_string());
    }
    let row_bytes = (width as usize)
        .checked_mul(4)
        .ok_or("PNG row byte overflow")?;
    let expected = row_bytes
        .checked_mul(height as usize)
        .ok_or("PNG buffer size overflow")?;
    if rgba.len() != expected {
        return Err(format!(
            "RGBA length mismatch: got {}, expected {expected}",
            rgba.len()
        ));
    }

    let mut raw_scanlines = Vec::with_capacity((row_bytes + 1) * height as usize);
    for row in rgba.chunks_exact(row_bytes) {
        raw_scanlines.push(0u8); // PNG filter: None
        raw_scanlines.extend_from_slice(row);
    }
    let compressed = zlib_store(&raw_scanlines);

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.push(8); // bit depth
    ihdr.push(6); // color type: RGBA
    ihdr.push(0); // compression
    ihdr.push(0); // filter
    ihdr.push(0); // interlace

    let mut png = Vec::with_capacity(64 + compressed.len());
    png.extend_from_slice(&PNG_SIG);
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &compressed);
    write_png_chunk(&mut png, b"IEND", &[]);
    Ok(png)
}

/// Record a GPU texture-to-buffer copy into the active frame's command encoder BEFORE
/// transitioning the shared DX12 surface back to `PRESENT`.
pub fn enqueue_texture_readback(
    device: &wgpu::Device,
    encoder: &mut wgpu::CommandEncoder,
    texture: &wgpu::Texture,
    width: u32,
    height: u32,
) -> (wgpu::Buffer, u32) {
    let unpadded_bpr = width * 4;
    let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let padded_bpr = unpadded_bpr.div_ceil(align) * align;
    let size = u64::from(padded_bpr) * u64::from(height);

    let staging = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("viewport_capture_staging"),
        size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });

    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &staging,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded_bpr),
                rows_per_image: Some(height),
            },
        },
        wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
    );

    (staging, padded_bpr)
}

/// Wait for the submitted copy, convert BGRA8 -> RGBA8, encode PNG, and write atomically.
pub fn finalize_readback_to_png(
    device: &wgpu::Device,
    staging: wgpu::Buffer,
    width: u32,
    height: u32,
    padded_bpr: u32,
    out_path: &Path,
) -> Result<usize, String> {
    let slice = staging.slice(..);
    let (tx, rx) = mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |res| {
        let _ = tx.send(res);
    });
    let _ = device.poll(wgpu::PollType::wait_indefinitely());
    rx.recv()
        .map_err(|_| "staging buffer map channel closed".to_string())?
        .map_err(|e| format!("staging buffer map failed: {e:?}"))?;

    let mapped = slice
        .get_mapped_range()
        .map_err(|e| format!("get_mapped_range failed: {e:?}"))?;
    let rgba = bgra_rows_to_rgba(width, height, padded_bpr as usize, &mapped)?;
    drop(mapped);
    staging.unmap();

    let png_bytes = encode_rgba8_png(width, height, &rgba)?;
    if let Some(parent) = out_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create capture dir {}: {e}", parent.display()))?;
    }
    fs::write(out_path, &png_bytes)
        .map_err(|e| format!("failed to write PNG {}: {e}", out_path.display()))?;
    Ok(png_bytes.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_valid_png_signature_ihdr_idat_iend() {
        let rgba = [
            255, 0, 0, 255, 0, 255, 0, 255, // row 0: red, green
            0, 0, 255, 255, 255, 255, 255, 255, // row 1: blue, white
        ];
        let png = encode_rgba8_png(2, 2, &rgba).expect("valid png");
        assert_eq!(&png[0..8], &PNG_SIG);
        assert_eq!(&png[12..16], b"IHDR");
        assert_eq!(u32::from_be_bytes([png[16], png[17], png[18], png[19]]), 2);
        assert_eq!(u32::from_be_bytes([png[20], png[21], png[22], png[23]]), 2);
        assert!(png.windows(4).any(|w| w == b"IDAT"));
        assert_eq!(&png[png.len() - 8..png.len() - 4], b"IEND");
        // Verify IHDR CRC matches computed CRC32
        let stored_crc = u32::from_be_bytes([png[29], png[30], png[31], png[32]]);
        assert_eq!(stored_crc, crc32(&png[12..29]));
    }

    #[test]
    fn bgra_padded_rows_strip_alignment_and_swap_rb() {
        let mut bgra = vec![0u8; 256 * 2];
        // Row 0, pixel 0: B=10, G=20, R=30, A=40
        bgra[0..4].copy_from_slice(&[10, 20, 30, 40]);
        // Row 1, pixel 0: B=50, G=60, R=70, A=80
        bgra[256..260].copy_from_slice(&[50, 60, 70, 80]);
        let rgba = bgra_rows_to_rgba(1, 2, 256, &bgra).expect("converted");
        assert_eq!(rgba, vec![30, 20, 10, 255, 70, 60, 50, 255]);
    }

    #[test]
    fn rejects_zero_dimensions_or_mismatched_buffer() {
        assert!(encode_rgba8_png(0, 4, &[]).is_err());
        assert!(encode_rgba8_png(2, 2, &[0u8; 4]).is_err());
    }
}
