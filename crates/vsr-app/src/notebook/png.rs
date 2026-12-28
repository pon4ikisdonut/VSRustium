//! Decode only embedded, static PNG rasters. Never hand a URI or HTML to egui.
use base64ct::{Base64, Encoding};
use egui::ColorImage;
use image::{codecs::png::PngDecoder, DynamicImage, ImageDecoder, Limits};
use serde_json::Value;
use std::io::Cursor;

const MAX_SIDE: usize = 2048;
const MAX_PIXELS: usize = 2 * 1024 * 1024;
const MAX_RASTER: u64 = 8 * 1024 * 1024;
const MAX_IMAGE_INPUT: usize = 1536 * 1024;
const MAX_IMAGE_BYTES: usize = 1024 * 1024;
const MAX_CELL_INPUT: usize = 2 * 1024 * 1024;
const MAX_TEXTURES: usize = 16 * 1024 * 1024;
const MAX_IMAGES: usize = 4;
const INVALID: &str = "Invalid embedded PNG.";
const TOO_LARGE: &str = "PNG exceeds the image size limit.";
const FULL: &str = "PNG omitted. Cell image limit reached.";

pub(super) struct Budget {
    side: u32,
    images: usize,
    input: usize,
    textures: usize,
}

impl Budget {
    pub(super) fn new(texture_side: usize) -> Self {
        Self {
            side: texture_side.min(MAX_SIDE) as u32,
            images: MAX_IMAGES,
            input: MAX_CELL_INPUT,
            textures: MAX_TEXTURES,
        }
    }

    fn encoded(&mut self, value: &Value) -> Result<String, &'static str> {
        self.images = self.images.checked_sub(1).ok_or(FULL)?;
        let parts = value.as_array().map_or_else(|| std::slice::from_ref(value), Vec::as_slice);
        if parts.len() > 32768 {
            return Err(TOO_LARGE);
        }
        let mut size = 0;
        for part in parts {
            let text = part.as_str().ok_or(INVALID)?;
            size += text.len();
            if size > MAX_IMAGE_INPUT {
                return Err(TOO_LARGE);
            }
        }
        self.input = self.input.checked_sub(size).ok_or(FULL)?;
        let mut encoded = String::with_capacity(size);
        for part in parts {
            encoded.push_str(part.as_str().ok_or(INVALID)?);
        }
        encoded.retain(|c| !c.is_ascii_whitespace());
        if encoded.len() > MAX_IMAGE_BYTES.div_ceil(3) * 4 {
            return Err(TOO_LARGE);
        }
        Ok(encoded)
    }

    pub(super) fn decode(&mut self, value: &Value) -> Result<ColorImage, &'static str> {
        let encoded = self.encoded(value)?;
        let mut bytes = vec![0; (encoded.len() / 4 * 3).min(MAX_IMAGE_BYTES)];
        let raw = Base64::decode(encoded.as_bytes(), &mut bytes).map_err(|_| INVALID)?;
        let raster = raster_chunks(raw)?;
        let mut limits = Limits::default();
        limits.max_image_width = Some(self.side);
        limits.max_image_height = Some(self.side);
        limits.max_alloc = Some(MAX_RASTER);
        let decoder = PngDecoder::with_limits(Cursor::new(raster), limits).map_err(|err| {
            if matches!(err, image::ImageError::Limits(_)) {
                TOO_LARGE
            } else {
                INVALID
            }
        })?;
        let (width, height) = decoder.dimensions();
        let pixels = width as usize * height as usize;
        // Decoder allocation limits alone do not account for caller-owned
        // buffers, 16-bit samples, or expansion from indexed/gray to RGBA.
        if pixels == 0 || pixels > MAX_PIXELS || decoder.total_bytes() > MAX_RASTER {
            return Err(TOO_LARGE);
        }
        let remaining = self.textures.checked_sub(pixels * 4).ok_or(FULL)?;
        let rgba = DynamicImage::from_decoder(decoder).map_err(|_| INVALID)?.into_rgba8();
        self.textures = remaining;
        Ok(ColorImage::from_rgba_unmultiplied([width as usize, height as usize], &rgba))
    }
}

// Drop ancillary metadata (including compressed text and ICC profiles) before
// decoding. Preserve palette transparency and original CRCs for the PNG reader.
// The notebook retains the original unmodified bytes, including skipped chunks.
fn raster_chunks(raw: &[u8]) -> Result<Vec<u8>, &'static str> {
    const SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
    let mut input = raw.strip_prefix(SIGNATURE).ok_or(INVALID)?;
    let mut raster = Vec::with_capacity(raw.len());
    raster.extend_from_slice(SIGNATURE);
    while !input.is_empty() {
        let header = input.get(..8).ok_or(INVALID)?;
        let len = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        let chunk = input.get(..len.checked_add(12).ok_or(INVALID)?).ok_or(INVALID)?;
        input = &input[chunk.len()..];
        match &header[4..] {
            b"IHDR" if len == 13 && raster.len() == SIGNATURE.len() => {}
            b"PLTE" if len <= 768 => {}
            b"tRNS" if len <= 256 => {}
            b"IDAT" => {}
            b"IEND" if len == 0 && input.is_empty() => {
                raster.extend_from_slice(chunk);
                return Ok(raster);
            }
            b"acTL" | b"fcTL" | b"fdAT" => return Err("Animated PNG is unsupported."),
            name if name[0].is_ascii_lowercase() => continue,
            _ => return Err(INVALID),
        }
        raster.extend_from_slice(chunk);
    }
    Err(INVALID)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ExtendedColorType, ImageEncoder};
    use serde_json::json;

    fn sample(w: u32, h: u32, format: ExtendedColorType) -> Vec<u8> {
        let mut bytes = Vec::new();
        let pixels = vec![0; w as usize * h as usize * usize::from(format.bits_per_pixel()) / 8];
        image::codecs::png::PngEncoder::new(&mut bytes).write_image(&pixels, w, h, format).unwrap();
        bytes
    }

    #[test]
    fn rejects_external_sources_bad_base64_and_animation() {
        let mut bytes = sample(1, 1, ExtendedColorType::Rgba8);
        for invalid in [
            json!("https://example.invalid/icon.png"),
            json!("data:image/png;base64,AAAA"),
            json!(["AA==", 1]),
            json!("AAAA@@=="),
            json!(Base64::encode_string(b"<svg></svg>")),
            json!(Base64::encode_string(&bytes[..bytes.len() - 1])),
        ] {
            assert!(Budget::new(MAX_SIDE).decode(&invalid).is_err());
        }
        bytes.splice(33..33, b"\0\0\0\0acTL\0\0\0\0".iter().copied());
        assert_eq!(raster_chunks(&bytes).unwrap_err(), "Animated PNG is unsupported.");
    }

    #[test]
    fn static_rgba_pixels_survive_without_processing_embedded_text() {
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&[13, 71, 41, 255, 255, 255, 255, 0], 2, 1, ExtendedColorType::Rgba8)
            .unwrap();
        // A compressed metadata chunk is never passed to the image decoder.
        bytes.splice(33..33, b"\0\0\0\x03zTXtbad\0\0\0\0".iter().copied());
        let encoded = Base64::encode_string(&bytes);
        let value = json!([&encoded[..12], "\n", &encoded[12..]]);
        let pixels = Budget::new(2048).decode(&value).unwrap();
        assert_eq!(pixels[(0, 0)], egui::Color32::from_rgb(13, 71, 41));
        assert_eq!(pixels[(1, 0)], egui::Color32::TRANSPARENT);
    }

    #[test]
    fn enforces_both_base64_and_binary_limits_before_decoding() {
        let mut budget = Budget::new(MAX_SIDE);
        assert_eq!(budget.encoded(&json!(" ".repeat(MAX_IMAGE_INPUT + 1))), Err(TOO_LARGE));
        let input = " ".repeat(MAX_IMAGE_INPUT);
        assert_eq!(budget.encoded(&json!([input])), Ok(String::new()));
        assert_eq!(
            budget.encoded(&json!(" ".repeat(MAX_CELL_INPUT - MAX_IMAGE_INPUT + 1))),
            Err(FULL)
        );
        let raw = vec![0; MAX_IMAGE_BYTES + 1];
        assert!(Budget::new(MAX_SIDE).decode(&json!(Base64::encode_string(&raw))).is_err());
    }

    #[test]
    fn rejects_oversized_sides_pixel_counts_and_sixteen_bit_rasters() {
        for (w, h, format) in [
            (2049, 1, ExtendedColorType::L8),
            (1, 2049, ExtendedColorType::L8),
            (2048, 1025, ExtendedColorType::L8),
            (1024, 1025, ExtendedColorType::Rgba16),
        ] {
            let image = json!(Base64::encode_string(&sample(w, h, format)));
            assert_eq!(Budget::new(8192).decode(&image).err(), Some(TOO_LARGE));
        }
    }

    #[test]
    fn charges_the_actual_texture_bytes_and_honours_the_display_limit() {
        let image = json!(Base64::encode_string(&sample(8, 4, ExtendedColorType::L8)));
        let mut budget = Budget::new(8);
        assert_eq!(budget.decode(&image).unwrap().size, [8, 4]);
        assert_eq!(budget.textures, MAX_TEXTURES - 128);
        budget.textures = 127;
        assert_eq!(budget.decode(&image).err(), Some(FULL));
        assert_eq!(Budget::new(7).decode(&image).err(), Some(TOO_LARGE));
        let mut batch = Budget::new(8);
        for _ in 0..MAX_IMAGES {
            batch.decode(&image).unwrap();
        }
        assert_eq!(batch.decode(&image).err(), Some(FULL));
    }
}
