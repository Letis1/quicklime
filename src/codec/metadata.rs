use std::collections::{BTreeMap, HashSet};
use std::io::Cursor;
use std::sync::Arc;

use exif::{Field, In, Tag, Value};
use png::ColorType as PngColorType;

use super::color::{CicpColorInfo, SourceColorProfile};

/// Key/value pair describing an embedded metadata field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MetadataEntry {
    pub key: String,
    pub value: String,
}

/// Extracted embedded metadata across image containers, EXIF tags, ICC profiles, and XMP/text blocks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImageMetadata {
    pub color_info: Option<String>,
    pub icc_profile: Option<String>,
    pub exif: Vec<MetadataEntry>,
    pub text_and_xmp: Vec<MetadataEntry>,
}

impl ImageMetadata {
    /// Returns true if no metadata fields were found.
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.color_info.is_none()
            && self.icc_profile.is_none()
            && self.exif.is_empty()
            && self.text_and_xmp.is_empty()
    }
}

/// Extracts all available EXIF, color/ICC, comment, text-chunk, and XMP metadata from encoded bytes.
#[cfg_attr(not(test), allow(dead_code))]
pub fn extract_image_metadata(bytes: &[u8], ext_hint: Option<&str>) -> ImageMetadata {
    extract_image_metadata_and_color(bytes, ext_hint).0
}

pub(crate) fn extract_image_metadata_and_color(
    bytes: &[u8],
    ext_hint: Option<&str>,
) -> (ImageMetadata, Option<SourceColorProfile>) {
    let mut meta = ImageMetadata::default();
    if bytes.is_empty() {
        return (meta, None);
    }

    let mut raw_icc_chunks: Vec<u8> = Vec::new();
    let mut cicp_info: Option<CicpColorInfo> = None;
    let mut png_raw_exif: Option<Vec<u8>> = None;
    let mut jxl_raw_exif: Option<Vec<u8>> = None;

    let ext = ext_hint.map(str::to_ascii_lowercase);
    if is_png_signature(bytes) {
        parse_png_metadata(
            bytes,
            &mut meta,
            &mut raw_icc_chunks,
            &mut cicp_info,
            &mut png_raw_exif,
        );
    } else if is_jpeg_signature(bytes) {
        parse_jpeg_metadata(bytes, &mut meta, &mut raw_icc_chunks);
    } else if is_gif_signature(bytes) {
        parse_gif_metadata(bytes, &mut meta);
    } else if is_webp_signature(bytes) {
        parse_webp_metadata(bytes, &mut meta, &mut raw_icc_chunks);
    } else if is_jxl_signature(bytes) || ext.as_deref() == Some("jxl") {
        parse_jxl_metadata(bytes, &mut meta, &mut raw_icc_chunks, &mut jxl_raw_exif);
    } else if super::is_avif_magic(bytes) || ext.as_deref() == Some("avif") {
        parse_avif_metadata(bytes, &mut raw_icc_chunks, &mut cicp_info);
    } else if super::is_tiff_magic(bytes) || matches!(ext.as_deref(), Some("tif" | "tiff")) {
        parse_tiff_metadata(bytes, &mut meta, &mut raw_icc_chunks);
    }

    if meta.icc_profile.is_none() {
        if !raw_icc_chunks.is_empty() {
            meta.icc_profile = Some(
                parse_icc_description(&raw_icc_chunks)
                    .unwrap_or_else(|| format!("Embedded ({} bytes)", raw_icc_chunks.len())),
            );
        } else if let Some(cicp) = cicp_info
            && let Some(label) = cicp.display_label()
        {
            meta.icc_profile = Some(label.to_owned());
        }
    }

    let parsed_exif =
        read_exif_container_or_fallback(bytes, png_raw_exif.as_deref().or(jxl_raw_exif.as_deref()));
    if let Some(exif_data) = parsed_exif {
        meta.exif = format_exif_entries(&exif_data);
    }

    let source_color = if !raw_icc_chunks.is_empty() {
        Some(SourceColorProfile::Icc(Arc::from(raw_icc_chunks)))
    } else {
        cicp_info.map(SourceColorProfile::Cicp)
    };

    (meta, source_color)
}

fn is_png_signature(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A])
}

fn is_jpeg_signature(bytes: &[u8]) -> bool {
    bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xD8
}

fn is_gif_signature(bytes: &[u8]) -> bool {
    bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")
}

fn is_webp_signature(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

fn is_jxl_signature(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0xFF, 0x0A])
        || (bytes.len() >= 12 && &bytes[0..12] == b"\x00\x00\x00\x0cJXL \x0d\x0a\x87\x0a")
}

fn read_exif_container_or_fallback(
    bytes: &[u8],
    raw_fallback: Option<&[u8]>,
) -> Option<exif::Exif> {
    let mut reader = exif::Reader::new();
    reader.continue_on_error(true);
    let container_res = reader
        .read_from_container(&mut Cursor::new(bytes))
        .or_else(|err| err.distill_partial_result(|_| {}));
    if let Ok(parsed) = container_res {
        return Some(parsed);
    }

    if let Some(raw) = raw_fallback {
        let stripped = raw.strip_prefix(b"Exif\0\0").unwrap_or(raw);
        let mut raw_reader = exif::Reader::new();
        raw_reader.continue_on_error(true);
        let raw_res = raw_reader
            .read_raw(stripped.to_vec())
            .or_else(|err| err.distill_partial_result(|_| {}));
        if let Ok(parsed) = raw_res {
            return Some(parsed);
        }
    }

    None
}

fn parse_png_metadata(
    bytes: &[u8],
    meta: &mut ImageMetadata,
    icc_out: &mut Vec<u8>,
    cicp_out: &mut Option<CicpColorInfo>,
    exif_out: &mut Option<Vec<u8>>,
) {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_ignore_text_chunk(false);
    let Ok(reader) = decoder.read_info() else {
        return;
    };
    let info = reader.info();
    let bits = info.bit_depth as u8;
    let color_label = match info.color_type {
        PngColorType::Grayscale => "Grayscale",
        PngColorType::Rgb => "RGB",
        PngColorType::Indexed => "Indexed",
        PngColorType::GrayscaleAlpha => "Grayscale + Alpha",
        PngColorType::Rgba => "RGBA",
    };
    meta.color_info = Some(format!("{bits}-bit {color_label}"));

    if let Some(icc) = &info.icc_profile {
        icc_out.extend_from_slice(icc.as_ref());
    }
    if let Some(cicp) = info.coding_independent_code_points {
        *cicp_out = Some(CicpColorInfo {
            color_primaries: cicp.color_primaries,
            transfer_characteristics: cicp.transfer_function,
            matrix_coefficients: cicp.matrix_coefficients,
            full_range: cicp.is_video_full_range_image,
        });
    }
    if let Some(exif_bytes) = &info.exif_metadata {
        *exif_out = Some(exif_bytes.to_vec());
    }

    for chunk in &info.uncompressed_latin1_text {
        push_png_text_entry(&chunk.keyword, chunk.text.clone(), meta);
    }
    for chunk in &info.compressed_latin1_text {
        if let Ok(text) = chunk.get_text() {
            push_png_text_entry(&chunk.keyword, text, meta);
        }
    }
    for chunk in &info.utf8_text {
        if let Ok(text) = chunk.get_text() {
            push_png_text_entry(&chunk.keyword, text, meta);
        }
    }
}

fn push_png_text_entry(keyword: &str, text: String, meta: &mut ImageMetadata) {
    let trimmed = clean_text_value(&text);
    if trimmed.is_empty() {
        return;
    }
    if keyword == "XML:com.adobe.xmp" {
        extract_xmp_entries(&trimmed, &mut meta.text_and_xmp);
    } else {
        push_unique_entry(
            &mut meta.text_and_xmp,
            MetadataEntry {
                key: keyword.to_owned(),
                value: trimmed,
            },
        );
    }
}

fn parse_jpeg_metadata(bytes: &[u8], meta: &mut ImageMetadata, icc_out: &mut Vec<u8>) {
    let mut pos = 2usize;
    let mut icc_segments: BTreeMap<u8, Vec<u8>> = BTreeMap::new();

    while pos + 1 < bytes.len() {
        // Scan to the next 0xFF marker prefix.
        while pos < bytes.len() && bytes[pos] != 0xFF {
            pos += 1;
        }
        while pos < bytes.len() && bytes[pos] == 0xFF {
            pos += 1;
        }
        if pos >= bytes.len() {
            break;
        }
        let marker = bytes[pos];
        pos += 1;

        if marker == 0x00 || (0xD0..=0xD8).contains(&marker) {
            continue;
        }
        // Stop cleanly at Start Of Scan or End Of Image.
        if marker == 0xDA || marker == 0xD9 {
            break;
        }
        if pos + 2 > bytes.len() {
            break;
        }
        let seg_len = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]) as usize;
        if seg_len < 2 || pos + seg_len > bytes.len() {
            break;
        }
        let payload = &bytes[pos + 2..pos + seg_len];
        pos += seg_len;

        match marker {
            0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF if payload.len() >= 6 => {
                if meta.color_info.is_none() {
                    let precision = payload[0];
                    let comps = payload[5];
                    let space = match comps {
                        1 => "Grayscale",
                        3 => "YCbCr",
                        4 => "CMYK / YCCK",
                        _ => "Channels",
                    };
                    meta.color_info = Some(format!("{precision}-bit {space}"));
                }
            }
            0xFE => {
                let text = String::from_utf8_lossy(payload).into_owned();
                let cleaned = clean_text_value(&text);
                if !cleaned.is_empty() {
                    push_unique_entry(
                        &mut meta.text_and_xmp,
                        MetadataEntry {
                            key: "Comment".to_owned(),
                            value: cleaned,
                        },
                    );
                }
            }
            0xE1 => {
                const XMP_HDR: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
                if let Some(xmp_bytes) = payload.strip_prefix(XMP_HDR) {
                    let xml = String::from_utf8_lossy(xmp_bytes);
                    extract_xmp_entries(&xml, &mut meta.text_and_xmp);
                }
            }
            0xE2 => {
                const ICC_HDR: &[u8] = b"ICC_PROFILE\0";
                if let Some(rest) = payload.strip_prefix(ICC_HDR)
                    && rest.len() >= 2
                {
                    let seq_no = rest[0];
                    let total = rest[1];
                    if seq_no >= 1 && (total == 0 || seq_no <= total) {
                        icc_segments.insert(seq_no, rest[2..].to_vec());
                    }
                }
            }
            _ => {}
        }
    }

    for (_, seg) in icc_segments {
        icc_out.extend_from_slice(&seg);
    }
}

fn parse_gif_metadata(bytes: &[u8], meta: &mut ImageMetadata) {
    meta.color_info = Some("8-bit Indexed".to_owned());
    if bytes.len() < 13 {
        return;
    }

    let packed = bytes[10];
    let mut pos = 13usize;
    if packed & 0x80 != 0 {
        let gct_len = 3usize * (1usize << ((packed & 0x07) + 1));
        pos = pos.saturating_add(gct_len);
    }

    while pos < bytes.len() {
        let intro = bytes[pos];
        pos += 1;
        match intro {
            0x3B => break,
            0x21 => {
                let Some(&label) = bytes.get(pos) else {
                    break;
                };
                pos += 1;
                let mut data = Vec::new();
                loop {
                    let Some(&len_b) = bytes.get(pos) else {
                        return;
                    };
                    pos += 1;
                    if len_b == 0 {
                        break;
                    }
                    let len = len_b as usize;
                    if pos + len > bytes.len() {
                        return;
                    }
                    if label == 0xFE {
                        data.extend_from_slice(&bytes[pos..pos + len]);
                    }
                    pos += len;
                }
                if label == 0xFE && !data.is_empty() {
                    let text = clean_text_value(&String::from_utf8_lossy(&data));
                    if !text.is_empty() {
                        push_unique_entry(
                            &mut meta.text_and_xmp,
                            MetadataEntry {
                                key: "Comment".to_owned(),
                                value: text,
                            },
                        );
                    }
                }
            }
            0x2C => {
                if pos + 9 > bytes.len() {
                    break;
                }
                let local_packed = bytes[pos + 8];
                pos += 9;
                if local_packed & 0x80 != 0 {
                    let lct_len = 3usize * (1usize << ((local_packed & 0x07) + 1));
                    pos = pos.saturating_add(lct_len);
                }
                if pos >= bytes.len() {
                    break;
                }
                pos += 1; // LZW min code size
                loop {
                    let Some(&len_b) = bytes.get(pos) else {
                        return;
                    };
                    pos += 1;
                    if len_b == 0 {
                        break;
                    }
                    pos = pos.saturating_add(len_b as usize);
                }
            }
            _ => break,
        }
    }
}

fn parse_webp_metadata(bytes: &[u8], meta: &mut ImageMetadata, icc_out: &mut Vec<u8>) {
    let mut pos = 12usize;
    let mut has_alpha = false;
    while pos + 8 <= bytes.len() {
        let fourcc = &bytes[pos..pos + 4];
        let Ok(len_bytes) = bytes[pos + 4..pos + 8].try_into() else {
            break;
        };
        let size = u32::from_le_bytes(len_bytes) as usize;
        pos += 8;
        let padded = size.saturating_add(size & 1);
        if pos + size > bytes.len() {
            break;
        }
        let payload = &bytes[pos..pos + size];
        match fourcc {
            b"VP8X" if !payload.is_empty() => {
                has_alpha = payload[0] & 0x10 != 0;
            }
            b"ICCP" => icc_out.extend_from_slice(payload),
            b"XMP " => {
                let xml = String::from_utf8_lossy(payload);
                extract_xmp_entries(&xml, &mut meta.text_and_xmp);
            }
            _ => {}
        }
        pos = pos.saturating_add(padded);
    }
    meta.color_info = Some(if has_alpha {
        "8-bit RGBA".to_owned()
    } else {
        "8-bit RGB".to_owned()
    });
}

fn parse_jxl_metadata(
    bytes: &[u8],
    meta: &mut ImageMetadata,
    icc_out: &mut Vec<u8>,
    raw_exif_out: &mut Option<Vec<u8>>,
) {
    if let Ok(image) = jxl_oxide::JxlImage::builder().read(Cursor::new(bytes))
        && let Some(icc) = image.original_icc()
        && !icc.is_empty()
    {
        icc_out.extend_from_slice(icc);
    }

    // ISOBMFF-container JXL stores Exif / XML boxes cleanly at top level.
    if bytes.len() < 12 || &bytes[0..12] != b"\x00\x00\x00\x0cJXL \x0d\x0a\x87\x0a" {
        return;
    }
    let mut pos = 0usize;
    while pos + 8 <= bytes.len() {
        let Ok(size32) = bytes[pos..pos + 4].try_into().map(u32::from_be_bytes) else {
            break;
        };
        let box_type = &bytes[pos + 4..pos + 8];
        let (hdr_len, total_size) = if size32 == 1 {
            if pos + 16 > bytes.len() {
                break;
            }
            let Ok(size64) = bytes[pos + 8..pos + 16].try_into().map(u64::from_be_bytes) else {
                break;
            };
            (16usize, size64 as usize)
        } else if size32 == 0 {
            (8usize, bytes.len() - pos)
        } else {
            (8usize, size32 as usize)
        };
        if total_size < hdr_len || pos + total_size > bytes.len() {
            break;
        }
        let payload = &bytes[pos + hdr_len..pos + total_size];
        if box_type == b"Exif" && payload.len() > 4 {
            // JXL Exif box prepends a 4-byte TIFF header offset.
            let tiff_offset =
                u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
            if 4 + tiff_offset < payload.len() {
                *raw_exif_out = Some(payload[4 + tiff_offset..].to_vec());
            } else {
                *raw_exif_out = Some(payload[4..].to_vec());
            }
        } else if box_type == b"xml " {
            let xml = String::from_utf8_lossy(payload);
            extract_xmp_entries(&xml, &mut meta.text_and_xmp);
        }
        pos += total_size;
    }
}

fn parse_avif_metadata(bytes: &[u8], icc_out: &mut Vec<u8>, cicp_out: &mut Option<CicpColorInfo>) {
    match super::avif::parse_avif_color_profile(bytes) {
        Some(SourceColorProfile::Icc(icc)) => icc_out.extend_from_slice(&icc),
        Some(SourceColorProfile::Cicp(cicp)) => *cicp_out = Some(cicp),
        None => {}
    }
}

fn parse_tiff_metadata(bytes: &[u8], meta: &mut ImageMetadata, icc_out: &mut Vec<u8>) {
    let Ok(mut decoder) = tiff::decoder::Decoder::new(Cursor::new(bytes)) else {
        return;
    };
    if let Ok(ct) = decoder.colortype() {
        let bits = ct.bit_depth();
        let label = match ct {
            tiff::ColorType::Gray(_) => "Grayscale",
            tiff::ColorType::GrayA(_) => "Grayscale + Alpha",
            tiff::ColorType::RGB(_) => "RGB",
            tiff::ColorType::RGBA(_) => "RGBA",
            tiff::ColorType::CMYK(_) => "CMYK",
            tiff::ColorType::CMYKA(_) => "CMYK + Alpha",
            tiff::ColorType::Palette(_) => "Indexed",
            tiff::ColorType::YCbCr(_) => "YCbCr",
            tiff::ColorType::Lab(_) => "CIE Lab",
            _ => "Channels",
        };
        meta.color_info = Some(format!("{bits}-bit {label}"));
    }
    if let Some(icc) = super::read_tiff_icc_profile(&mut decoder) {
        icc_out.extend_from_slice(&icc);
    }
}

pub(crate) fn parse_icc_description(bytes: &[u8]) -> Option<String> {
    if bytes.len() < 132 {
        return None;
    }
    let tag_count = u32::from_be_bytes(bytes[128..132].try_into().ok()?) as usize;
    let table_end = 132usize.checked_add(tag_count.checked_mul(12)?)?;
    if table_end > bytes.len() {
        return None;
    }
    for i in 0..tag_count {
        let off = 132 + i * 12;
        if &bytes[off..off + 4] == b"desc" {
            let data_off = u32::from_be_bytes(bytes[off + 4..off + 8].try_into().ok()?) as usize;
            let data_len = u32::from_be_bytes(bytes[off + 8..off + 12].try_into().ok()?) as usize;
            let tag = bytes.get(data_off..data_off.checked_add(data_len)?)?;
            if tag.starts_with(b"desc") && tag.len() >= 12 {
                let ascii_len = u32::from_be_bytes(tag[8..12].try_into().ok()?) as usize;
                let ascii_slice = tag.get(12..12 + ascii_len.min(tag.len() - 12))?;
                let s = clean_text_value(&String::from_utf8_lossy(ascii_slice));
                if !s.is_empty() {
                    return Some(s);
                }
            } else if tag.starts_with(b"mluc") && tag.len() >= 28 {
                let rec_count = u32::from_be_bytes(tag[8..12].try_into().ok()?) as usize;
                if rec_count > 0 {
                    let str_len = u32::from_be_bytes(tag[20..24].try_into().ok()?) as usize;
                    let str_off = u32::from_be_bytes(tag[24..28].try_into().ok()?) as usize;
                    let utf16_bytes = tag.get(str_off..str_off.checked_add(str_len)?)?;
                    let units: Vec<u16> = utf16_bytes
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_be_bytes([c[0], c[1]]))
                        .collect();
                    let s = clean_text_value(&String::from_utf16_lossy(&units));
                    if !s.is_empty() {
                        return Some(s);
                    }
                }
            }
        }
    }
    None
}

fn extract_xmp_entries(xml: &str, out: &mut Vec<MetadataEntry>) {
    // Scan attributes like `xmp:CreatorTool="Adobe Lightroom"` outside xmlns/rdf boilerplate.
    let mut rest = xml;
    while let Some(eq_idx) = rest.find('=') {
        let before = &rest[..eq_idx];
        let key_start = before
            .rfind(|c: char| c.is_whitespace() || c == '<' || c == '"' || c == '\'')
            .map_or(0, |i| i + 1);
        let key = before[key_start..].trim();
        let after = &rest[eq_idx + 1..];
        let after_trimmed = after.trim_start();
        if let Some(quote) = after_trimmed
            .chars()
            .next()
            .filter(|&q| q == '"' || q == '\'')
            && let Some(end_q) = after_trimmed[1..].find(quote)
        {
            let val = &after_trimmed[1..1 + end_q];
            if is_useful_xmp_key(key) {
                let cleaned = clean_text_value(&decode_xml_entities(val));
                if !cleaned.is_empty() {
                    push_unique_entry(
                        out,
                        MetadataEntry {
                            key: pretty_xmp_key(key),
                            value: cleaned,
                        },
                    );
                }
            }
            rest = &after_trimmed[2 + end_q..];
            continue;
        }
        rest = &rest[eq_idx + 1..];
    }

    // Also scan simple elements like `<dc:description>...<rdf:li>Text</rdf:li>...</dc:description>`.
    let mut scan = xml;
    let mut parent_tag: Option<String> = None;
    while let Some(open_idx) = scan.find('<') {
        scan = &scan[open_idx + 1..];
        let Some(close_idx) = scan.find('>') else {
            break;
        };
        let tag_inner = scan[..close_idx].trim();
        scan = &scan[close_idx + 1..];
        if tag_inner.starts_with('?') || tag_inner.starts_with('!') || tag_inner.ends_with('/') {
            continue;
        }
        if let Some(closing) = tag_inner.strip_prefix('/') {
            let name = closing.split_whitespace().next().unwrap_or("");
            if parent_tag.as_deref() == Some(name) {
                parent_tag = None;
            }
            continue;
        }
        let name = tag_inner.split_whitespace().next().unwrap_or("");
        if is_useful_xmp_key(name) {
            parent_tag = Some(name.to_owned());
        }
        if let Some(text_end) = scan.find('<') {
            let inner_text = clean_text_value(&decode_xml_entities(&scan[..text_end]));
            if !inner_text.is_empty() {
                let effective_key = if name == "rdf:li" {
                    parent_tag.as_deref().unwrap_or(name)
                } else {
                    name
                };
                if is_useful_xmp_key(effective_key) {
                    push_unique_entry(
                        out,
                        MetadataEntry {
                            key: pretty_xmp_key(effective_key),
                            value: inner_text,
                        },
                    );
                }
            }
        }
    }
}

fn is_useful_xmp_key(key: &str) -> bool {
    if !key.contains(':')
        || key.starts_with("xmlns:")
        || key.starts_with("rdf:")
        || key.starts_with("x:")
    {
        return false;
    }
    key.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_' | '-' | '.'))
}

fn pretty_xmp_key(key: &str) -> String {
    let short = key.split(':').nth(1).unwrap_or(key);
    format!("XMP {short}")
}

fn decode_xml_entities(input: &str) -> String {
    input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

fn format_exif_entries(exif: &exif::Exif) -> Vec<MetadataEntry> {
    let mut entries = Vec::new();
    let mut seen_tags: HashSet<Tag> = HashSet::new();

    // Priority photography summary tags shown cleanly first.
    let priority: &[(Tag, &str)] = &[
        (Tag::Make, "Camera Make"),
        (Tag::Model, "Camera Model"),
        (Tag::LensModel, "Lens"),
        (Tag::DateTimeOriginal, "Date Taken"),
        (Tag::ExposureTime, "Exposure"),
        (Tag::FNumber, "Aperture"),
        (Tag::PhotographicSensitivity, "ISO"),
        (Tag::FocalLength, "Focal Length"),
        (Tag::FocalLengthIn35mmFilm, "Focal Length (35mm)"),
        (Tag::Flash, "Flash"),
        (Tag::Orientation, "Orientation"),
        (Tag::Software, "Software"),
        (Tag::Artist, "Artist"),
        (Tag::Copyright, "Copyright"),
        (Tag::ImageDescription, "Description"),
    ];

    for &(tag, label) in priority {
        if let Some(field) = find_preferred_field(exif, tag) {
            let val = format_exif_field_value(exif, field);
            if !val.is_empty() {
                entries.push(MetadataEntry {
                    key: label.to_owned(),
                    value: val,
                });
                seen_tags.insert(tag);
            }
        }
    }

    if let Some(gps_str) = format_exif_gps(exif) {
        entries.push(MetadataEntry {
            key: "GPS Location".to_owned(),
            value: gps_str,
        });
    }

    // Collect every remaining EXIF tag cleanly sorted so nothing present is dropped.
    let mut remaining: Vec<(&Field, String)> = Vec::new();
    for field in exif.fields() {
        if seen_tags.contains(&field.tag) {
            continue;
        }
        // Skip thumbnail-IFD duplicate if primary IFD already defines the same tag.
        if field.ifd_num == In::THUMBNAIL && exif.get_field(field.tag, In::PRIMARY).is_some() {
            continue;
        }
        let val = format_exif_field_value(exif, field);
        if val.is_empty() {
            continue;
        }
        let name = if field.ifd_num == In::THUMBNAIL {
            format!("{} (Thumbnail)", field.tag)
        } else {
            field.tag.to_string()
        };
        remaining.push((field, format!("{name}\0{val}")));
    }

    remaining.sort_by(|a, b| a.1.cmp(&b.1));
    let mut seen_names: HashSet<String> = HashSet::new();
    for (_, combined) in remaining {
        if let Some((name, val)) = combined.split_once('\0')
            && seen_names.insert(name.to_owned())
        {
            entries.push(MetadataEntry {
                key: name.to_owned(),
                value: val.to_owned(),
            });
        }
    }

    entries
}

fn find_preferred_field(exif: &exif::Exif, tag: Tag) -> Option<&Field> {
    exif.get_field(tag, In::PRIMARY)
        .or_else(|| {
            exif.fields()
                .find(|f| f.tag == tag && f.ifd_num != In::THUMBNAIL)
        })
        .or_else(|| exif.fields().find(|f| f.tag == tag))
}

fn format_exif_field_value(exif: &exif::Exif, field: &Field) -> String {
    match &field.value {
        Value::Undefined(bytes, _) | Value::Byte(bytes) if bytes.len() > 96 => {
            return format!("({} bytes binary)", bytes.len());
        }
        _ => {}
    }
    let raw = field.display_value().with_unit(exif).to_string();
    let unquoted = strip_outer_quotes(raw.trim());
    clean_text_value(unquoted)
}

fn format_exif_gps(exif: &exif::Exif) -> Option<String> {
    let lat = parse_gps_coord(
        exif.get_field(Tag::GPSLatitude, In::PRIMARY)?,
        exif.get_field(Tag::GPSLatitudeRef, In::PRIMARY),
        'S',
    )?;
    let lon = parse_gps_coord(
        exif.get_field(Tag::GPSLongitude, In::PRIMARY)?,
        exif.get_field(Tag::GPSLongitudeRef, In::PRIMARY),
        'W',
    )?;
    Some(format!("{lat:.6}, {lon:.6}"))
}

fn parse_gps_coord(coord_field: &Field, ref_field: Option<&Field>, neg_ref: char) -> Option<f64> {
    let Value::Rational(vals) = &coord_field.value else {
        return None;
    };
    if vals.len() < 3 || vals[0].denom == 0 || vals[1].denom == 0 || vals[2].denom == 0 {
        return None;
    }
    let deg = vals[0].to_f64();
    let min = vals[1].to_f64();
    let sec = vals[2].to_f64();
    let mut decimal = deg + min / 60.0 + sec / 3600.0;
    if let Some(rf) = ref_field {
        let ref_txt = rf.display_value().to_string();
        if ref_txt.contains(neg_ref) {
            decimal = -decimal;
        }
    }
    if decimal.is_finite() {
        Some(decimal)
    } else {
        None
    }
}

fn strip_outer_quotes(s: &str) -> &str {
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        &s[1..s.len() - 1]
    } else {
        s
    }
}

fn clean_text_value(s: &str) -> String {
    s.trim_matches(|c: char| c == '\0' || c.is_whitespace())
        .replace('\0', "")
}

fn push_unique_entry(list: &mut Vec<MetadataEntry>, entry: MetadataEntry) {
    if !list
        .iter()
        .any(|existing| existing.key == entry.key && existing.value == entry.value)
    {
        list.push(entry);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::{extract_image_metadata, parse_icc_description};

    #[test]
    fn extract_png_text_chunks_and_color_info() {
        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(Cursor::new(&mut png_bytes), 2, 2);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .add_text_chunk("Software".to_owned(), "QuicklimeTest".to_owned())
                .expect("add tEXt");
            encoder
                .add_ztxt_chunk("Comment".to_owned(), "Compressed note".to_owned())
                .expect("add zTXt");
            encoder
                .add_itxt_chunk("Author".to_owned(), "Tim".to_owned())
                .expect("add iTXt");
            let mut writer = encoder.write_header().expect("write png header");
            writer.write_image_data(&[255; 16]).expect("write png data");
        }

        let meta = extract_image_metadata(&png_bytes, Some("png"));
        assert_eq!(meta.color_info.as_deref(), Some("8-bit RGBA"));
        assert!(
            meta.text_and_xmp
                .iter()
                .any(|e| e.key == "Software" && e.value == "QuicklimeTest")
        );
        assert!(
            meta.text_and_xmp
                .iter()
                .any(|e| e.key == "Comment" && e.value == "Compressed note")
        );
        assert!(
            meta.text_and_xmp
                .iter()
                .any(|e| e.key == "Author" && e.value == "Tim")
        );
    }

    #[test]
    fn extract_jpeg_comment_xmp_and_icc_v2_description() {
        let mut icc = vec![0u8; 132 + 12 + 20];
        icc[128..132].copy_from_slice(&1u32.to_be_bytes());
        let tag_off = 132;
        icc[tag_off..tag_off + 4].copy_from_slice(b"desc");
        let data_off = 132 + 12;
        icc[tag_off + 4..tag_off + 8].copy_from_slice(&(data_off as u32).to_be_bytes());
        icc[tag_off + 8..tag_off + 12].copy_from_slice(&20u32.to_be_bytes());
        icc[data_off..data_off + 4].copy_from_slice(b"desc");
        icc[data_off + 8..data_off + 12].copy_from_slice(&5u32.to_be_bytes());
        icc[data_off + 12..data_off + 17].copy_from_slice(b"sRGB\0");

        assert_eq!(parse_icc_description(&icc).as_deref(), Some("sRGB"));

        // Minimal JPEG containing COM, XMP APP1, ICC APP2, and EOI.
        let mut jpeg = vec![0xFF, 0xD8];
        // COM
        let comment = b"Camera note";
        jpeg.extend_from_slice(&[0xFF, 0xFE]);
        jpeg.extend_from_slice(&((comment.len() + 2) as u16).to_be_bytes());
        jpeg.extend_from_slice(comment);
        // XMP APP1
        let mut xmp_payload = b"http://ns.adobe.com/xap/1.0/\0".to_vec();
        xmp_payload.extend_from_slice(br#"<rdf:Description xmp:CreatorTool="TestCam"/>"#);
        jpeg.extend_from_slice(&[0xFF, 0xE1]);
        jpeg.extend_from_slice(&((xmp_payload.len() + 2) as u16).to_be_bytes());
        jpeg.extend_from_slice(&xmp_payload);
        // ICC APP2
        let mut icc_payload = b"ICC_PROFILE\0\x01\x01".to_vec();
        icc_payload.extend_from_slice(&icc);
        jpeg.extend_from_slice(&[0xFF, 0xE2]);
        jpeg.extend_from_slice(&((icc_payload.len() + 2) as u16).to_be_bytes());
        jpeg.extend_from_slice(&icc_payload);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);

        let meta = extract_image_metadata(&jpeg, Some("jpg"));
        assert_eq!(meta.icc_profile.as_deref(), Some("sRGB"));
        assert!(
            meta.text_and_xmp
                .iter()
                .any(|e| e.key == "Comment" && e.value == "Camera note")
        );
        assert!(
            meta.text_and_xmp
                .iter()
                .any(|e| e.key == "XMP CreatorTool" && e.value == "TestCam")
        );
    }

    #[test]
    fn extract_gif_comment_extension() {
        let mut gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00".to_vec();
        gif.extend_from_slice(&[0x21, 0xFE]);
        let msg = b"Looping test";
        gif.push(msg.len() as u8);
        gif.extend_from_slice(msg);
        gif.push(0x00);
        gif.push(0x3B);

        let meta = extract_image_metadata(&gif, Some("gif"));
        assert_eq!(meta.color_info.as_deref(), Some("8-bit Indexed"));
        assert!(
            meta.text_and_xmp
                .iter()
                .any(|e| e.key == "Comment" && e.value == "Looping test")
        );
    }

    #[test]
    fn extract_exif_camera_and_gps_from_jpeg_app1() {
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II\x2A\x00\x08\x00\x00\x00");
        let ifd0_count = 3u16;
        let data_start = 8 + 2 + usize::from(ifd0_count) * 12 + 4;
        tiff.extend_from_slice(&ifd0_count.to_le_bytes());

        let make_val = b"Ricoh\0";
        let model_val = b"GR IIIx\0";
        let make_off = data_start as u32;
        let model_off = make_off + make_val.len() as u32;
        let gps_ifd_off = model_off + model_val.len() as u32;

        tiff.extend_from_slice(&0x010Fu16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&(make_val.len() as u32).to_le_bytes());
        tiff.extend_from_slice(&make_off.to_le_bytes());
        tiff.extend_from_slice(&0x0110u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&(model_val.len() as u32).to_le_bytes());
        tiff.extend_from_slice(&model_off.to_le_bytes());
        tiff.extend_from_slice(&0x8825u16.to_le_bytes());
        tiff.extend_from_slice(&4u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&gps_ifd_off.to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());
        tiff.extend_from_slice(make_val);
        tiff.extend_from_slice(model_val);
        assert_eq!(tiff.len(), gps_ifd_off as usize);

        let gps_count = 4u16;
        let gps_data_start = gps_ifd_off + 2 + u32::from(gps_count) * 12 + 4;
        let lat_off = gps_data_start;
        let lon_off = lat_off + 24;
        tiff.extend_from_slice(&gps_count.to_le_bytes());
        tiff.extend_from_slice(&0x0001u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&2u32.to_le_bytes());
        tiff.extend_from_slice(b"N\0\0\0");
        tiff.extend_from_slice(&0x0002u16.to_le_bytes());
        tiff.extend_from_slice(&5u16.to_le_bytes());
        tiff.extend_from_slice(&3u32.to_le_bytes());
        tiff.extend_from_slice(&lat_off.to_le_bytes());
        tiff.extend_from_slice(&0x0003u16.to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        tiff.extend_from_slice(&2u32.to_le_bytes());
        tiff.extend_from_slice(b"E\0\0\0");
        tiff.extend_from_slice(&0x0004u16.to_le_bytes());
        tiff.extend_from_slice(&5u16.to_le_bytes());
        tiff.extend_from_slice(&3u32.to_le_bytes());
        tiff.extend_from_slice(&lon_off.to_le_bytes());
        tiff.extend_from_slice(&0u32.to_le_bytes());

        for (num, den) in [(35u32, 1u32), (30, 1), (0, 1), (139, 1), (45, 1), (0, 1)] {
            tiff.extend_from_slice(&num.to_le_bytes());
            tiff.extend_from_slice(&den.to_le_bytes());
        }

        let mut jpeg = vec![0xFF, 0xD8, 0xFF, 0xE1];
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        jpeg.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        jpeg.extend_from_slice(&app1);
        jpeg.extend_from_slice(&[0xFF, 0xD9]);

        let meta = extract_image_metadata(&jpeg, Some("jpg"));
        assert!(
            meta.exif
                .iter()
                .any(|e| e.key == "Camera Make" && e.value == "Ricoh")
        );
        assert!(
            meta.exif
                .iter()
                .any(|e| e.key == "Camera Model" && e.value == "GR IIIx")
        );
        assert!(
            meta.exif
                .iter()
                .any(|e| e.key == "GPS Location" && e.value == "35.500000, 139.750000")
        );
    }
}
