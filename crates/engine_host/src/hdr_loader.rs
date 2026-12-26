//! Zero-dependency Radiance `.hdr` (RGBE) loader & procedural studio `.hdr` generator.
//! Decodes `.hdr` equirectangular environment maps directly into filterable `Rgba16Float`
//! (`wgpu::TextureFormat::Rgba16Float`) bytes without extra external crates.

use std::path::Path;

/// Decoded equirectangular HDR image ready for `wgpu::TextureFormat::Rgba16Float` upload.
#[derive(Debug, Clone)]
pub struct DecodedHdrImage {
    pub width: u32,
    pub height: u32,
    /// Tightly packed RGBA16F (`4 * u16` little-endian = 8 bytes per pixel).
    pub rgba16f_bytes: Vec<u8>,
}

/// Converts an IEEE-754 `f32` to IEEE-754 `f16` (`u16` bit pattern), clamping infinities/NaNs
/// to finite non-negative half-float range (`0.0..=65504.0`) for safe HDR lighting.
#[inline]
pub fn f32_to_f16(value: f32) -> u16 {
    if !value.is_finite() {
        return if value.is_sign_negative() || value.is_nan() {
            0x0000
        } else {
            0x7BFF // max finite f16 (65504.0)
        };
    }
    let clamped = value.clamp(-65504.0, 65504.0);
    let bits = clamped.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exp = ((bits >> 23) & 0xFF) as i32;
    let mant = bits & 0x007F_FFFF;

    if exp == 0 {
        return sign;
    }
    let new_exp = exp - 127 + 15;
    if new_exp >= 31 {
        return sign | 0x7BFF;
    }
    if new_exp <= 0 {
        if new_exp < -10 {
            return sign;
        }
        let m = (mant | 0x0080_0000) >> (1 - new_exp + 13);
        return sign | (m as u16);
    }
    let half_mant = (mant + 0x0000_1000) >> 13;
    if half_mant >= 0x0400 {
        // Rounding overflowed mantissa into exponent.
        let bumped_exp = new_exp + 1;
        if bumped_exp >= 31 {
            return sign | 0x7BFF;
        }
        return sign | ((bumped_exp as u16) << 10);
    }
    sign | ((new_exp as u16) << 10) | (half_mant as u16)
}

/// Encodes linear HDR RGB floats into 4-byte Radiance RGBE.
#[inline]
pub fn rgb_f32_to_rgbe(r: f32, g: f32, b: f32) -> [u8; 4] {
    let r = r.max(0.0);
    let g = g.max(0.0);
    let b = b.max(0.0);
    let max_c = r.max(g).max(b);
    if max_c < 1e-32 {
        return [0, 0, 0, 0];
    }
    // frexp equivalent: max_c = m * 2^exp with m in [0.5, 1.0)
    let bits = max_c.to_bits();
    let exp = ((bits >> 23) & 0xFF) as i32 - 126;
    let scale = 256.0_f32 * 2.0_f32.powi(-exp);
    let er = (r * scale).clamp(0.0, 255.0) as u8;
    let eg = (g * scale).clamp(0.0, 255.0) as u8;
    let eb = (b * scale).clamp(0.0, 255.0) as u8;
    let ee = (exp + 128).clamp(0, 255) as u8;
    [er, eg, eb, ee]
}

/// Decodes 4-byte Radiance RGBE into linear HDR RGB floats.
#[inline]
pub fn rgbe_to_rgb_f32(rgbe: [u8; 4]) -> [f32; 3] {
    if rgbe[3] == 0 {
        return [0.0, 0.0, 0.0];
    }
    let scale = 2.0_f32.powi(rgbe[3] as i32 - 128 - 8);
    [
        (rgbe[0] as f32 + 0.5) * scale,
        (rgbe[1] as f32 + 0.5) * scale,
        (rgbe[2] as f32 + 0.5) * scale,
    ]
}

/// Loads and decodes a Radiance `.hdr` file from disk into `Rgba16Float` bytes.
pub fn load_hdr_file(path: &Path) -> Result<DecodedHdrImage, String> {
    let bytes = std::fs::read(path)
        .map_err(|e| format!("failed to read HDR file '{}': {e}", path.display()))?;
    decode_hdr_bytes(&bytes)
}

/// Decodes Radiance `.hdr` (RGBE, uncompressed or new-style RLE) bytes into `Rgba16Float`.
pub fn decode_hdr_bytes(data: &[u8]) -> Result<DecodedHdrImage, String> {
    let mut pos = 0usize;

    // 1. Parse header lines until an empty line.
    let mut format_ok = false;
    let mut saw_magic = false;
    while pos < data.len() {
        let line_start = pos;
        while pos < data.len() && data[pos] != b'\n' {
            pos += 1;
        }
        let mut line_end = pos;
        if line_end > line_start && data[line_end - 1] == b'\r' {
            line_end -= 1;
        }
        if pos < data.len() && data[pos] == b'\n' {
            pos += 1;
        }
        let line = std::str::from_utf8(&data[line_start..line_end])
            .map_err(|_| "invalid UTF-8 in HDR header".to_string())?;
        if line.is_empty() {
            break;
        }
        if !saw_magic {
            if line.starts_with("#?RADIANCE") || line.starts_with("#?RGBE") {
                saw_magic = true;
            } else {
                return Err(format!("unsupported HDR magic header: '{line}'"));
            }
        } else if let Some(fmt) = line.strip_prefix("FORMAT=") {
            if fmt.trim() == "32-bit_rle_rgbe" {
                format_ok = true;
            } else {
                return Err(format!("unsupported HDR FORMAT='{fmt}'"));
            }
        }
    }
    if !saw_magic {
        return Err("missing #?RADIANCE/#?RGBE magic header".to_string());
    }
    if !format_ok {
        // Some minimal encoders omit FORMAT; allow default RGBE.
    }

    // 2. Parse resolution line: e.g. "-Y 256 +X 512"
    let res_start = pos;
    while pos < data.len() && data[pos] != b'\n' {
        pos += 1;
    }
    let mut res_end = pos;
    if res_end > res_start && data[res_end - 1] == b'\r' {
        res_end -= 1;
    }
    if pos < data.len() && data[pos] == b'\n' {
        pos += 1;
    }
    let res_line = std::str::from_utf8(&data[res_start..res_end])
        .map_err(|_| "invalid UTF-8 in HDR resolution line".to_string())?;
    let parts: Vec<&str> = res_line.split_whitespace().collect();
    if parts.len() != 4 {
        return Err(format!("invalid HDR resolution line: '{res_line}'"));
    }
    let flip_y = match parts[0] {
        "-Y" => false,
        "+Y" => true,
        other => return Err(format!("unsupported HDR Y orientation '{other}'")),
    };
    let height: u32 = parts[1]
        .parse()
        .map_err(|_| format!("invalid HDR height '{}'", parts[1]))?;
    if parts[2] != "+X" {
        return Err(format!("unsupported HDR X orientation '{}'", parts[2]));
    }
    let width: u32 = parts[3]
        .parse()
        .map_err(|_| format!("invalid HDR width '{}'", parts[3]))?;
    if width == 0 || height == 0 || width > 16384 || height > 16384 {
        return Err(format!("invalid HDR dimensions {width}x{height}"));
    }

    let w = width as usize;
    let h = height as usize;
    let mut rgbe_pixels = vec![[0u8; 4]; w * h];
    let mut scanline_channels = vec![0u8; w * 4];

    for y in 0..h {
        let dst_y = if flip_y { h - 1 - y } else { y };
        let row_slice = &mut rgbe_pixels[dst_y * w..(dst_y + 1) * w];

        if pos + 4 > data.len() {
            return Err(format!("unexpected EOF at HDR scanline {y}"));
        }

        // Check for new-style RLE scanline header: [2, 2, hi, lo] matching width.
        let is_new_rle = w >= 8
            && w <= 0x7FFF
            && data[pos] == 2
            && data[pos + 1] == 2
            && (((data[pos + 2] as usize) << 8) | (data[pos + 3] as usize)) == w;

        if is_new_rle {
            pos += 4;
            for ch in 0..4 {
                let ch_base = ch * w;
                let mut x = 0usize;
                while x < w {
                    if pos >= data.len() {
                        return Err(format!("unexpected EOF in RLE scanline {y} ch {ch}"));
                    }
                    let code = data[pos];
                    pos += 1;
                    if code > 128 {
                        let count = (code - 128) as usize;
                        if pos >= data.len() || x + count > w {
                            return Err(format!("invalid RLE run at scanline {y} ch {ch}"));
                        }
                        let val = data[pos];
                        pos += 1;
                        scanline_channels[ch_base + x..ch_base + x + count].fill(val);
                        x += count;
                    } else {
                        let count = code as usize;
                        if count == 0 || pos + count > data.len() || x + count > w {
                            return Err(format!("invalid RLE literal at scanline {y} ch {ch}"));
                        }
                        scanline_channels[ch_base + x..ch_base + x + count]
                            .copy_from_slice(&data[pos..pos + count]);
                        pos += count;
                        x += count;
                    }
                }
            }
            for x in 0..w {
                row_slice[x] = [
                    scanline_channels[x],
                    scanline_channels[w + x],
                    scanline_channels[2 * w + x],
                    scanline_channels[3 * w + x],
                ];
            }
        } else {
            // Uncompressed scanline: w * 4 raw RGBE bytes.
            let needed = w * 4;
            if pos + needed > data.len() {
                return Err(format!("unexpected EOF in uncompressed HDR scanline {y}"));
            }
            for x in 0..w {
                let p = pos + x * 4;
                row_slice[x] = [data[p], data[p + 1], data[p + 2], data[p + 3]];
            }
            pos += needed;
        }
    }

    // Convert RGBE to tightly packed RGBA16F (8 bytes/pixel).
    let mut rgba16f_bytes = Vec::with_capacity(w * h * 8);
    let alpha_one = f32_to_f16(1.0).to_le_bytes();
    for px in rgbe_pixels {
        let [r, g, b] = rgbe_to_rgb_f32(px);
        rgba16f_bytes.extend_from_slice(&f32_to_f16(r).to_le_bytes());
        rgba16f_bytes.extend_from_slice(&f32_to_f16(g).to_le_bytes());
        rgba16f_bytes.extend_from_slice(&f32_to_f16(b).to_le_bytes());
        rgba16f_bytes.extend_from_slice(&alpha_one);
    }

    Ok(DecodedHdrImage {
        width,
        height,
        rgba16f_bytes,
    })
}

/// Generates a high-dynamic-range procedural studio/sunset equirectangular `.hdr` file on disk.
/// Features a bright warm sun lobe (peak luminance ~12.0), cool zenith dome, horizon glow,
/// and subtle studio rim softboxes so metallic/roughness PBR surfaces show clear IBL reflections.
pub fn write_procedural_studio_hdr(path: &Path, width: u32, height: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create dir '{}': {e}", parent.display()))?;
    }
    let bytes = generate_procedural_studio_hdr_bytes(width, height);
    std::fs::write(path, &bytes)
        .map_err(|e| format!("failed to write HDR '{}': {e}", path.display()))
}

/// Builds an uncompressed Radiance `.hdr` buffer containing a procedural HDR studio sky.
pub fn generate_procedural_studio_hdr_bytes(width: u32, height: u32) -> Vec<u8> {
    let header = format!(
        "#?RADIANCE\nFORMAT=32-bit_rle_rgbe\nEXPOSURE=1.0\n\n-Y {height} +X {width}\n"
    );
    let mut out = Vec::with_capacity(header.len() + (width as usize) * (height as usize) * 4);
    out.extend_from_slice(header.as_bytes());

    // Sun direction aligned with default directional light (~(0.45, 0.78, 0.42) normalized).
    let sun_dir = normalize3([0.45, 0.78, 0.42]);
    let rim_dir = normalize3([-0.75, 0.42, -0.50]);

    for y in 0..height {
        let v = (y as f32 + 0.5) / (height as f32);
        let theta = v * std::f32::consts::PI; // 0 = zenith (+Y), PI = nadir (-Y)
        let sin_t = theta.sin();
        let cos_t = theta.cos();
        for x in 0..width {
            let u = (x as f32 + 0.5) / (width as f32);
            let phi = (u - 0.5) * std::f32::consts::TAU; // -PI..PI
            let dir = [sin_t * phi.cos(), cos_t, sin_t * phi.sin()];

            let up = dir[1];
            let (mut r, mut g, mut b) = if up >= 0.0 {
                // Cool sky dome blending into warm golden horizon.
                let t = up.powf(0.55);
                let horizon = [0.68, 0.54, 0.42];
                let zenith = [0.09, 0.22, 0.58];
                (
                    horizon[0] * (1.0 - t) + zenith[0] * t,
                    horizon[1] * (1.0 - t) + zenith[1] * t,
                    horizon[2] * (1.0 - t) + zenith[2] * t,
                )
            } else {
                // Dark studio ground bounce.
                let t = (-up).min(1.0);
                (
                    0.18 * (1.0 - t) + 0.04 * t,
                    0.16 * (1.0 - t) + 0.045 * t,
                    0.15 * (1.0 - t) + 0.055 * t,
                )
            };

            // Warm HDR sun disk + aureole.
            let sun_dot = (dir[0] * sun_dir[0] + dir[1] * sun_dir[1] + dir[2] * sun_dir[2]).max(0.0);
            let sun_halo = sun_dot.powf(18.0) * 1.6;
            let sun_core = sun_dot.powf(256.0) * 12.0;
            r += sun_halo * 1.15 + sun_core * 1.25;
            g += sun_halo * 0.92 + sun_core * 1.05;
            b += sun_halo * 0.65 + sun_core * 0.80;

            // Cool studio rim softbox on opposite side for metallic contrast.
            let rim_dot = (dir[0] * rim_dir[0] + dir[1] * rim_dir[1] + dir[2] * rim_dir[2]).max(0.0);
            let rim_glow = rim_dot.powf(24.0) * 2.4;
            r += rim_glow * 0.45;
            g += rim_glow * 0.78;
            b += rim_glow * 1.25;

            let rgbe = rgb_f32_to_rgbe(r, g, b);
            out.extend_from_slice(&rgbe);
        }
    }
    out
}

#[inline]
fn normalize3(v: [f32; 3]) -> [f32; 3] {
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-6);
    [v[0] / len, v[1] / len, v[2] / len]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f16_to_f32_test(bits: u16) -> f32 {
        let sign = ((bits & 0x8000) as u32) << 16;
        let exp = ((bits >> 10) & 0x1F) as i32;
        let mant = (bits & 0x03FF) as u32;
        if exp == 0 {
            if mant == 0 {
                return f32::from_bits(sign);
            }
            let val = (mant as f32) * 2.0_f32.powi(-24);
            return if sign != 0 { -val } else { val };
        }
        if exp == 31 {
            return f32::INFINITY;
        }
        let f_exp = ((exp - 15 + 127) as u32) << 23;
        let f_mant = mant << 13;
        f32::from_bits(sign | f_exp | f_mant)
    }

    #[test]
    fn f32_to_f16_roundtrip_and_clamp() {
        assert_eq!(f32_to_f16(0.0), 0x0000);
        assert_eq!(f32_to_f16(1.0), 0x3C00);
        assert_eq!(f32_to_f16(0.5), 0x3800);
        assert_eq!(f32_to_f16(2.0), 0x4000);
        let h12 = f16_to_f32_test(f32_to_f16(12.5));
        assert!((h12 - 12.5).abs() < 0.05, "got {h12}");
        // Infinity clamps to max finite f16 (65504.0 = 0x7BFF)
        assert_eq!(f32_to_f16(f32::INFINITY), 0x7BFF);
        assert_eq!(f32_to_f16(f32::NAN), 0x0000);
    }

    #[test]
    fn encode_and_decode_procedural_hdr_uncompressed() {
        let bytes = generate_procedural_studio_hdr_bytes(32, 16);
        let decoded = decode_hdr_bytes(&bytes).expect("decode procedural HDR");
        assert_eq!(decoded.width, 32);
        assert_eq!(decoded.height, 16);
        assert_eq!(decoded.rgba16f_bytes.len(), 32 * 16 * 8);

        // Verify HDR dynamic range (peak luminance > 1.5 in sun/rim lobes).
        let mut max_r = 0.0_f32;
        for chunk in decoded.rgba16f_bytes.chunks_exact(8) {
            let r = f16_to_f32_test(u16::from_le_bytes([chunk[0], chunk[1]]));
            let a = f16_to_f32_test(u16::from_le_bytes([chunk[6], chunk[7]]));
            assert!((a - 1.0).abs() < 1e-3);
            if r > max_r {
                max_r = r;
            }
        }
        assert!(max_r > 1.5, "expected HDR peak > 1.5, got {max_r}");
    }

    #[test]
    fn decode_new_style_rle_hdr() {
        // Build an 8x2 new-style RLE Radiance .hdr where every pixel has linear RGB ~(4.0, 2.0, 0.5).
        let rgbe = rgb_f32_to_rgbe(4.0, 2.0, 0.5);
        let mut buf = Vec::new();
        buf.extend_from_slice(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y 2 +X 8\n");
        for _y in 0..2 {
            // Scanline header [2, 2, hi=0, lo=8]
            buf.extend_from_slice(&[2, 2, 0, 8]);
            // Each channel: run of 8 identical bytes -> code = 128 + 8 = 136
            for &ch_val in &rgbe {
                buf.push(128 + 8);
                buf.push(ch_val);
            }
        }
        let decoded = decode_hdr_bytes(&buf).expect("decode RLE HDR");
        assert_eq!(decoded.width, 8);
        assert_eq!(decoded.height, 2);
        assert_eq!(decoded.rgba16f_bytes.len(), 8 * 2 * 8);
        let r = f16_to_f32_test(u16::from_le_bytes([
            decoded.rgba16f_bytes[0],
            decoded.rgba16f_bytes[1],
        ]));
        let g = f16_to_f32_test(u16::from_le_bytes([
            decoded.rgba16f_bytes[2],
            decoded.rgba16f_bytes[3],
        ]));
        let b = f16_to_f32_test(u16::from_le_bytes([
            decoded.rgba16f_bytes[4],
            decoded.rgba16f_bytes[5],
        ]));
        assert!((r - 4.0).abs() < 0.15, "r={r}");
        assert!((g - 2.0).abs() < 0.15, "g={g}");
        assert!((b - 0.5).abs() < 0.1, "b={b}");
    }
}
