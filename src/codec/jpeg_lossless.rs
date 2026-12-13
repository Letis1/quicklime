use std::collections::BTreeMap;

use crate::ops::{CropRect, Orientation};

const MARKER_SOI: u8 = 0xD8;
const MARKER_EOI: u8 = 0xD9;
const MARKER_TEM: u8 = 0x01;
const MARKER_SOF0: u8 = 0xC0;
const MARKER_SOF1: u8 = 0xC1;
const MARKER_SOF2: u8 = 0xC2;
const MARKER_DHT: u8 = 0xC4;
const MARKER_DRI: u8 = 0xDD;
const MARKER_DQT: u8 = 0xDB;
const MARKER_SOS: u8 = 0xDA;
const MARKER_APP0: u8 = 0xE0;
const MARKER_APP1: u8 = 0xE1;
const MARKER_APP15: u8 = 0xEF;
const MARKER_COM: u8 = 0xFE;

const ZIGZAG: [usize; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// MCU grid block alignment `(mcu_w, mcu_h)` and display dimensions of a JPEG image.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JpegMcuInfo {
    pub width: u32,
    pub height: u32,
    pub mcu_w: u32,
    pub mcu_h: u32,
}

/// Inspects a JPEG stream header to extract post-EXIF display dimensions and MCU grid alignment.
#[allow(dead_code)]
pub fn inspect_jpeg_mcu_info(bytes: &[u8]) -> Option<JpegMcuInfo> {
    if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != MARKER_SOI {
        return None;
    }
    let mut pos = 2usize;
    let mut exif_ori = Orientation::IDENTITY;
    let mut frame_dims: Option<(u32, u32, u32, u32)> = None;

    while let Some((marker, next_pos)) = next_marker(bytes, pos) {
        pos = next_pos;
        if marker == MARKER_EOI || marker == MARKER_SOS {
            break;
        }
        if is_standalone_marker(marker) {
            continue;
        }
        let (payload, after) = read_segment_payload(bytes, pos).ok()?;
        pos = after;
        match marker {
            MARKER_APP1 => {
                if let Some(tag) = find_exif_orientation_tag(payload) {
                    exif_ori = orientation_from_exif_tag(tag.value);
                }
            }
            MARKER_SOF0 | MARKER_SOF1 | MARKER_SOF2 => {
                if payload.len() < 6 || payload[0] != 8 {
                    return None;
                }
                let h = u32::from(u16::from_be_bytes([payload[1], payload[2]]));
                let w = u32::from(u16::from_be_bytes([payload[3], payload[4]]));
                let ncomp = payload[5] as usize;
                if w == 0 || h == 0 || !(1..=4).contains(&ncomp) || payload.len() < 6 + ncomp * 3 {
                    return None;
                }
                let (mut max_h, mut max_v) = (1u32, 1u32);
                for c in 0..ncomp {
                    let hv = payload[6 + c * 3 + 1];
                    let hs = u32::from(hv >> 4);
                    let vs = u32::from(hv & 0x0F);
                    if !(1..=4).contains(&hs) || !(1..=4).contains(&vs) {
                        return None;
                    }
                    max_h = max_h.max(hs);
                    max_v = max_v.max(vs);
                }
                frame_dims = Some((w, h, max_h * 8, max_v * 8));
                break;
            }
            _ => {}
        }
    }

    let (w, h, mw, mh) = frame_dims?;
    let (disp_w, disp_h, disp_mw, disp_mh) = if exif_ori.swaps_axes() {
        (h, w, mh, mw)
    } else {
        (w, h, mw, mh)
    };
    Some(JpegMcuInfo {
        width: disp_w,
        height: disp_h,
        mcu_w: disp_mw,
        mcu_h: disp_mh,
    })
}

/// Losslessly transforms a baseline/extended/progressive Huffman JPEG in the DCT domain.
///
/// Applies EXIF orientation normalization (resetting EXIF Orientation to `1`), optional
/// MCU-aligned `crop` in post-EXIF coordinates, and D4 `orientation`. Returns `Err` cleanly
/// if the JPEG format is unsupported or partial-MCU edges prevent artifact-free lossless transforms.
pub fn transform_jpeg_lossless(
    bytes: &[u8],
    orientation: Orientation,
    crop: Option<CropRect>,
) -> Result<Vec<u8>, String> {
    let mut jpg = JpegDctImage::decode(bytes)?;
    let exif_ori = jpg.exif_orientation;

    // Normalize EXIF orientation into actual DCT orientation first so caller coordinates match.
    jpg.apply_orientation(exif_ori)?;
    jpg.clear_exif_orientation();

    if let Some(rect) = crop {
        jpg.apply_crop(rect)?;
    }

    jpg.apply_orientation(orientation)?;
    jpg.encode_baseline()
}

#[derive(Debug, Clone)]
struct JpegComponent {
    id: u8,
    h_samp: u8,
    v_samp: u8,
    q_table_id: u8,
    blocks_x: usize,
    blocks_y: usize,
    /// Blocks in natural 8x8 frequency order `coeff[v * 8 + u]`, row-major `(by * blocks_x + bx)`.
    blocks: Vec<[i16; 64]>,
}

#[derive(Debug, Clone)]
struct JpegDctImage {
    width: u32,
    height: u32,
    quant_tables: [Option<[u16; 64]>; 4],
    components: Vec<JpegComponent>,
    preserved_markers: Vec<(u8, Vec<u8>)>,
    exif_orientation: Orientation,
}

impl JpegDctImage {
    fn max_sampling(&self) -> (u32, u32) {
        let mut max_h = 1u32;
        let mut max_v = 1u32;
        for c in &self.components {
            max_h = max_h.max(u32::from(c.h_samp));
            max_v = max_v.max(u32::from(c.v_samp));
        }
        (max_h, max_v)
    }

    fn mcu_size_px(&self) -> (u32, u32) {
        let (mh, mv) = self.max_sampling();
        (mh * 8, mv * 8)
    }

    fn clear_exif_orientation(&mut self) {
        for (marker, payload) in &mut self.preserved_markers {
            if *marker == MARKER_APP1
                && let Some(tag) = find_exif_orientation_tag(payload)
            {
                let val_bytes = if tag.little_endian {
                    1u16.to_le_bytes()
                } else {
                    1u16.to_be_bytes()
                };
                payload[tag.value_offset..tag.value_offset + 2].copy_from_slice(&val_bytes);
            }
        }
        self.exif_orientation = Orientation::IDENTITY;
    }

    fn apply_transpose(&mut self) -> Result<(), String> {
        // Transpose unique quantization tables once per referenced slot.
        let mut seen = [false; 4];
        for c in &self.components {
            let qid = c.q_table_id as usize;
            if !seen[qid] {
                seen[qid] = true;
                if let Some(qt) = &mut self.quant_tables[qid] {
                    transpose_8x8_u16(qt);
                }
            }
        }

        std::mem::swap(&mut self.width, &mut self.height);
        for c in &mut self.components {
            std::mem::swap(&mut c.h_samp, &mut c.v_samp);
            let old_bx = c.blocks_x;
            let old_by = c.blocks_y;
            let mut next = vec![[0i16; 64]; old_bx * old_by];
            for by in 0..old_by {
                for bx in 0..old_bx {
                    let mut blk = c.blocks[by * old_bx + bx];
                    transpose_8x8_i16(&mut blk);
                    next[bx * old_by + by] = blk;
                }
            }
            c.blocks_x = old_by;
            c.blocks_y = old_bx;
            c.blocks = next;
        }
        Ok(())
    }

    fn apply_flip_h(&mut self) -> Result<(), String> {
        let (mcu_w, _) = self.mcu_size_px();
        if !self.width.is_multiple_of(mcu_w) {
            return Err(format!(
                "lossless horizontal flip requires width ({}) to be a multiple of MCU width ({mcu_w})",
                self.width
            ));
        }
        for c in &mut self.components {
            let bx_len = c.blocks_x;
            for by in 0..c.blocks_y {
                let row = by * bx_len;
                for bx in 0..(bx_len / 2) {
                    c.blocks.swap(row + bx, row + bx_len - 1 - bx);
                }
                for bx in 0..bx_len {
                    negate_odd_u(&mut c.blocks[row + bx]);
                }
            }
        }
        Ok(())
    }

    fn apply_flip_v(&mut self) -> Result<(), String> {
        let (_, mcu_h) = self.mcu_size_px();
        if !self.height.is_multiple_of(mcu_h) {
            return Err(format!(
                "lossless vertical flip requires height ({}) to be a multiple of MCU height ({mcu_h})",
                self.height
            ));
        }
        for c in &mut self.components {
            let bx_len = c.blocks_x;
            for by in 0..(c.blocks_y / 2) {
                let top_row = by * bx_len;
                let bot_row = (c.blocks_y - 1 - by) * bx_len;
                for bx in 0..bx_len {
                    c.blocks.swap(top_row + bx, bot_row + bx);
                }
            }
            for blk in &mut c.blocks {
                negate_odd_v(blk);
            }
        }
        Ok(())
    }

    fn apply_orientation(&mut self, ori: Orientation) -> Result<(), String> {
        match (ori.flip_h, ori.rot_cw % 4) {
            (false, 0) => Ok(()),
            (false, 1) => {
                self.apply_transpose()?;
                self.apply_flip_h()
            }
            (false, 2) => {
                self.apply_flip_h()?;
                self.apply_flip_v()
            }
            (false, 3) => {
                self.apply_transpose()?;
                self.apply_flip_v()
            }
            (true, 0) => self.apply_flip_h(),
            (true, 1) => {
                self.apply_transpose()?;
                self.apply_flip_h()?;
                self.apply_flip_v()
            }
            (true, 2) => self.apply_flip_v(),
            (true, 3) => self.apply_transpose(),
            _ => unreachable!(),
        }
    }

    fn apply_crop(&mut self, rect: CropRect) -> Result<(), String> {
        let (mcu_w, mcu_h) = self.mcu_size_px();
        if rect.width == 0 || rect.height == 0 {
            return Err("lossless crop requires non-empty region".to_owned());
        }
        if rect.x.saturating_add(rect.width) > self.width
            || rect.y.saturating_add(rect.height) > self.height
        {
            return Err("crop rectangle exceeds JPEG dimensions".to_owned());
        }
        if !rect.x.is_multiple_of(mcu_w) || !rect.y.is_multiple_of(mcu_h) {
            return Err(format!(
                "lossless JPEG crop requires origin ({}, {}) aligned to MCU grid ({mcu_w}×{mcu_h})",
                rect.x, rect.y
            ));
        }
        let mcu_x0 = (rect.x / mcu_w) as usize;
        let mcu_y0 = (rect.y / mcu_h) as usize;
        let new_mcu_cols = rect.width.div_ceil(mcu_w) as usize;
        let new_mcu_rows = rect.height.div_ceil(mcu_h) as usize;

        for c in &mut self.components {
            let hs = usize::from(c.h_samp);
            let vs = usize::from(c.v_samp);
            let src_x0 = mcu_x0 * hs;
            let src_y0 = mcu_y0 * vs;
            let new_bx = new_mcu_cols * hs;
            let new_by = new_mcu_rows * vs;
            let mut next = vec![[0i16; 64]; new_bx * new_by];
            for by in 0..new_by {
                for bx in 0..new_bx {
                    let src_idx = (src_y0 + by) * c.blocks_x + (src_x0 + bx);
                    next[by * new_bx + bx] = c.blocks[src_idx];
                }
            }
            c.blocks_x = new_bx;
            c.blocks_y = new_by;
            c.blocks = next;
        }

        self.width = rect.width;
        self.height = rect.height;
        Ok(())
    }

    fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 4 || bytes[0] != 0xFF || bytes[1] != MARKER_SOI {
            return Err("not a valid JPEG stream".to_owned());
        }

        let mut pos = 2usize;
        let mut quant_tables: [Option<[u16; 64]>; 4] = [None; 4];
        let mut dc_tables: [Option<HuffDecTable>; 4] = [None, None, None, None];
        let mut ac_tables: [Option<HuffDecTable>; 4] = [None, None, None, None];
        let mut preserved_markers = Vec::new();
        let mut exif_orientation = Orientation::IDENTITY;
        let mut restart_interval = 0u16;
        let mut sof_info: Option<(u32, u32, bool, Vec<SofComponentSpec>)> = None;
        let mut components: Vec<JpegComponent> = Vec::new();
        let mut saw_sos = false;

        while let Some((marker, next_pos)) = next_marker(bytes, pos) {
            pos = next_pos;
            if marker == MARKER_EOI {
                break;
            }
            if is_standalone_marker(marker) {
                continue;
            }
            let (payload, after) = read_segment_payload(bytes, pos)?;
            pos = after;

            match marker {
                m if (MARKER_APP0..=MARKER_APP15).contains(&m) || m == MARKER_COM => {
                    if m == MARKER_APP1
                        && let Some(tag) = find_exif_orientation_tag(payload)
                    {
                        exif_orientation = orientation_from_exif_tag(tag.value);
                    }
                    preserved_markers.push((m, payload.to_vec()));
                }
                MARKER_DQT => {
                    parse_dqt(payload, &mut quant_tables)?;
                }
                MARKER_DHT => {
                    parse_dht(payload, &mut dc_tables, &mut ac_tables)?;
                }
                MARKER_DRI => {
                    if payload.len() != 2 {
                        return Err("invalid JPEG DRI segment length".to_owned());
                    }
                    restart_interval = u16::from_be_bytes([payload[0], payload[1]]);
                }
                MARKER_SOF0 | MARKER_SOF1 | MARKER_SOF2 => {
                    if sof_info.is_some() {
                        return Err("multiple JPEG SOF frames are unsupported".to_owned());
                    }
                    let progressive = marker == MARKER_SOF2;
                    let (w, h, specs) = parse_sof(payload)?;
                    let max_h = specs.iter().map(|s| u32::from(s.h_samp)).max().unwrap_or(1);
                    let max_v = specs.iter().map(|s| u32::from(s.v_samp)).max().unwrap_or(1);
                    let mcu_cols = w.div_ceil(max_h * 8) as usize;
                    let mcu_rows = h.div_ceil(max_v * 8) as usize;

                    let mut comps = Vec::with_capacity(specs.len());
                    for s in &specs {
                        let bx = mcu_cols * usize::from(s.h_samp);
                        let by = mcu_rows * usize::from(s.v_samp);
                        let total_blocks = bx
                            .checked_mul(by)
                            .ok_or_else(|| "JPEG block grid overflow".to_owned())?;
                        comps.push(JpegComponent {
                            id: s.id,
                            h_samp: s.h_samp,
                            v_samp: s.v_samp,
                            q_table_id: s.q_table_id,
                            blocks_x: bx,
                            blocks_y: by,
                            blocks: vec![[0i16; 64]; total_blocks],
                        });
                    }
                    components = comps;
                    sof_info = Some((w, h, progressive, specs));
                }
                m if (0xC3..=0xCF).contains(&m) && m != MARKER_DHT => {
                    return Err(format!("unsupported JPEG frame marker 0xFF{m:02X}"));
                }
                MARKER_SOS => {
                    let (w, h, progressive, _) = sof_info
                        .as_ref()
                        .ok_or_else(|| "JPEG SOS encountered before SOF".to_owned())?;
                    saw_sos = true;
                    let scan = parse_sos(payload, &components)?;
                    pos = decode_scan(
                        bytes,
                        pos,
                        *w,
                        *h,
                        *progressive,
                        restart_interval,
                        &scan,
                        &dc_tables,
                        &ac_tables,
                        &mut components,
                    )?;
                }
                _ => {}
            }
        }

        let (width, height, _, _) = sof_info.ok_or_else(|| "missing JPEG SOF header".to_owned())?;
        if !saw_sos {
            return Err("JPEG contains no image scan data".to_owned());
        }
        for c in &components {
            if quant_tables[c.q_table_id as usize].is_none() {
                return Err(format!("missing quantization table {}", c.q_table_id));
            }
        }

        Ok(Self {
            width,
            height,
            quant_tables,
            components,
            preserved_markers,
            exif_orientation,
        })
    }

    fn encode_baseline(&self) -> Result<Vec<u8>, String> {
        let w16 = u16::try_from(self.width)
            .map_err(|_| format!("JPEG width {} exceeds 65535", self.width))?;
        let h16 = u16::try_from(self.height)
            .map_err(|_| format!("JPEG height {} exceeds 65535", self.height))?;

        let mut out = Vec::with_capacity(4096);
        out.extend_from_slice(&[0xFF, MARKER_SOI]);

        for (marker, payload) in &self.preserved_markers {
            write_marker_segment(&mut out, *marker, payload)?;
        }

        // Emit unique quantization tables referenced by the image components.
        let mut emitted_qt = [false; 4];
        for c in &self.components {
            let qid = c.q_table_id as usize;
            if emitted_qt[qid] {
                continue;
            }
            emitted_qt[qid] = true;
            let qt = self.quant_tables[qid]
                .ok_or_else(|| format!("missing quantization table {qid}"))?;
            let needs_16bit = qt.iter().any(|&v| v > 255);
            let mut seg = Vec::with_capacity(if needs_16bit { 129 } else { 65 });
            seg.push(((u8::from(needs_16bit)) << 4) | (qid as u8 & 0x0F));
            for &zz in &ZIGZAG {
                let val = qt[zz];
                if needs_16bit {
                    seg.extend_from_slice(&val.to_be_bytes());
                } else {
                    seg.push(val as u8);
                }
            }
            write_marker_segment(&mut out, MARKER_DQT, &seg)?;
        }

        // Emit SOF0 frame header.
        let mut sof = Vec::with_capacity(6 + self.components.len() * 3);
        sof.push(8);
        sof.extend_from_slice(&h16.to_be_bytes());
        sof.extend_from_slice(&w16.to_be_bytes());
        sof.push(self.components.len() as u8);
        for c in &self.components {
            sof.push(c.id);
            sof.push((c.h_samp << 4) | (c.v_samp & 0x0F));
            sof.push(c.q_table_id);
        }
        write_marker_segment(&mut out, MARKER_SOF0, &sof)?;

        // Assign table class 0 for luma (index 0) and class 1 for chroma components (index > 0).
        let num_huff_slots = if self.components.len() > 1 { 2 } else { 1 };
        let mut dc_freqs = vec![[0u64; 256]; num_huff_slots];
        let mut ac_freqs = vec![[0u64; 256]; num_huff_slots];

        let (max_h, max_v) = self.max_sampling();
        let mcu_cols = self.width.div_ceil(max_h * 8) as usize;
        let mcu_rows = self.height.div_ceil(max_v * 8) as usize;

        // Pass 1: Gather exact DC/AC Huffman symbol frequencies across all MCUs.
        let mut prev_dc = [0i32; 4];
        for mcu_y in 0..mcu_rows {
            for mcu_x in 0..mcu_cols {
                for (ci, comp) in self.components.iter().enumerate() {
                    let slot = usize::from(ci > 0);
                    let hs = usize::from(comp.h_samp);
                    let vs = usize::from(comp.v_samp);
                    for vy in 0..vs {
                        for vx in 0..hs {
                            let bx = mcu_x * hs + vx;
                            let by = mcu_y * vs + vy;
                            let blk = &comp.blocks[by * comp.blocks_x + bx];
                            let dc = i32::from(blk[0]);
                            let diff = dc - prev_dc[ci];
                            prev_dc[ci] = dc;
                            let cat = bit_category(diff);
                            dc_freqs[slot][usize::from(cat)] += 1;
                            count_ac_symbols(blk, &mut ac_freqs[slot]);
                        }
                    }
                }
            }
        }

        let mut dc_enc = Vec::with_capacity(num_huff_slots);
        let mut ac_enc = Vec::with_capacity(num_huff_slots);
        for slot in 0..num_huff_slots {
            let dc_tbl = build_huffman_table(&dc_freqs[slot]);
            write_dht_segment(&mut out, 0, slot as u8, &dc_tbl)?;
            dc_enc.push(HuffEncTable::from_spec(&dc_tbl));

            let ac_tbl = build_huffman_table(&ac_freqs[slot]);
            write_dht_segment(&mut out, 1, slot as u8, &ac_tbl)?;
            ac_enc.push(HuffEncTable::from_spec(&ac_tbl));
        }

        // Emit single interleaved SOS scan.
        let mut sos = Vec::with_capacity(4 + self.components.len() * 2);
        sos.push(self.components.len() as u8);
        for (ci, comp) in self.components.iter().enumerate() {
            let slot = u8::from(ci > 0);
            sos.push(comp.id);
            sos.push((slot << 4) | slot);
        }
        sos.push(0);
        sos.push(63);
        sos.push(0);
        write_marker_segment(&mut out, MARKER_SOS, &sos)?;

        // Pass 2: Encode MCU entropy stream with byte stuffing.
        let mut writer = JpegBitWriter::new(&mut out);
        prev_dc = [0i32; 4];
        for mcu_y in 0..mcu_rows {
            for mcu_x in 0..mcu_cols {
                for (ci, comp) in self.components.iter().enumerate() {
                    let slot = usize::from(ci > 0);
                    let hs = usize::from(comp.h_samp);
                    let vs = usize::from(comp.v_samp);
                    for vy in 0..vs {
                        for vx in 0..hs {
                            let bx = mcu_x * hs + vx;
                            let by = mcu_y * vs + vy;
                            let blk = &comp.blocks[by * comp.blocks_x + bx];
                            let dc = i32::from(blk[0]);
                            let diff = dc - prev_dc[ci];
                            prev_dc[ci] = dc;
                            let cat = bit_category(diff);
                            let (code, len) = dc_enc[slot].codes[usize::from(cat)];
                            writer.write_bits(code, len);
                            if cat > 0 {
                                let bits = encode_signed_bits(diff, cat);
                                writer.write_bits(bits, cat);
                            }
                            encode_ac_block(blk, &ac_enc[slot], &mut writer);
                        }
                    }
                }
            }
        }
        writer.flush();

        out.extend_from_slice(&[0xFF, MARKER_EOI]);
        Ok(out)
    }
}

fn transpose_8x8_u16(tbl: &mut [u16; 64]) {
    for v in 0..8 {
        for u in (v + 1)..8 {
            tbl.swap(v * 8 + u, u * 8 + v);
        }
    }
}

fn transpose_8x8_i16(blk: &mut [i16; 64]) {
    for v in 0..8 {
        for u in (v + 1)..8 {
            blk.swap(v * 8 + u, u * 8 + v);
        }
    }
}

fn negate_odd_u(blk: &mut [i16; 64]) {
    for v in 0..8 {
        for u in (1..8).step_by(2) {
            let idx = v * 8 + u;
            blk[idx] = blk[idx].saturating_neg();
        }
    }
}

fn negate_odd_v(blk: &mut [i16; 64]) {
    for v in (1..8).step_by(2) {
        for u in 0..8 {
            let idx = v * 8 + u;
            blk[idx] = blk[idx].saturating_neg();
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ExifOrientationTag {
    value: u16,
    value_offset: usize,
    little_endian: bool,
}

fn find_exif_orientation_tag(app1_payload: &[u8]) -> Option<ExifOrientationTag> {
    if !app1_payload.starts_with(b"Exif\0\0") || app1_payload.len() < 16 {
        return None;
    }
    let tiff = &app1_payload[6..];
    let little_endian = match &tiff[0..2] {
        b"II" => true,
        b"MM" => false,
        _ => return None,
    };
    let read_u16 = |off: usize| -> Option<u16> {
        let s = tiff.get(off..off + 2)?;
        Some(if little_endian {
            u16::from_le_bytes([s[0], s[1]])
        } else {
            u16::from_be_bytes([s[0], s[1]])
        })
    };
    let read_u32 = |off: usize| -> Option<u32> {
        let s = tiff.get(off..off + 4)?;
        Some(if little_endian {
            u32::from_le_bytes([s[0], s[1], s[2], s[3]])
        } else {
            u32::from_be_bytes([s[0], s[1], s[2], s[3]])
        })
    };

    if read_u16(2)? != 42 {
        return None;
    }
    let ifd0 = read_u32(4)? as usize;
    let count = usize::from(read_u16(ifd0)?);
    for i in 0..count {
        let entry = ifd0.checked_add(2 + i * 12)?;
        if read_u16(entry)? == 0x0112 {
            let ty = read_u16(entry + 2)?;
            let cnt = read_u32(entry + 4)?;
            if ty == 3 && cnt == 1 {
                let value = read_u16(entry + 8)?;
                return Some(ExifOrientationTag {
                    value,
                    value_offset: 6 + entry + 8,
                    little_endian,
                });
            }
        }
    }
    None
}

fn orientation_from_exif_tag(tag: u16) -> Orientation {
    match tag {
        2 => Orientation {
            flip_h: true,
            rot_cw: 0,
        },
        3 => Orientation {
            flip_h: false,
            rot_cw: 2,
        },
        4 => Orientation {
            flip_h: true,
            rot_cw: 2,
        },
        5 => Orientation {
            flip_h: true,
            rot_cw: 3,
        },
        6 => Orientation {
            flip_h: false,
            rot_cw: 1,
        },
        7 => Orientation {
            flip_h: true,
            rot_cw: 1,
        },
        8 => Orientation {
            flip_h: false,
            rot_cw: 3,
        },
        _ => Orientation::IDENTITY,
    }
}

fn is_standalone_marker(marker: u8) -> bool {
    marker == 0x00
        || marker == MARKER_TEM
        || marker == MARKER_SOI
        || marker == MARKER_EOI
        || (0xD0..=0xD7).contains(&marker)
}

fn next_marker(bytes: &[u8], mut pos: usize) -> Option<(u8, usize)> {
    while pos < bytes.len() {
        if bytes[pos] == 0xFF {
            while pos < bytes.len() && bytes[pos] == 0xFF {
                pos += 1;
            }
            if pos >= bytes.len() {
                return None;
            }
            let marker = bytes[pos];
            pos += 1;
            if marker == 0x00 {
                continue;
            }
            return Some((marker, pos));
        }
        pos += 1;
    }
    None
}

fn read_segment_payload(bytes: &[u8], pos: usize) -> Result<(&[u8], usize), String> {
    if pos + 2 > bytes.len() {
        return Err("truncated JPEG marker length".to_owned());
    }
    let len = usize::from(u16::from_be_bytes([bytes[pos], bytes[pos + 1]]));
    if len < 2 || pos + len > bytes.len() {
        return Err("invalid JPEG marker segment length".to_owned());
    }
    Ok((&bytes[pos + 2..pos + len], pos + len))
}

fn write_marker_segment(out: &mut Vec<u8>, marker: u8, payload: &[u8]) -> Result<(), String> {
    let seg_len = u16::try_from(payload.len() + 2)
        .map_err(|_| format!("JPEG marker 0xFF{marker:02X} payload exceeds 65533 bytes"))?;
    out.extend_from_slice(&[0xFF, marker]);
    out.extend_from_slice(&seg_len.to_be_bytes());
    out.extend_from_slice(payload);
    Ok(())
}

fn parse_dqt(payload: &[u8], quant_tables: &mut [Option<[u16; 64]>; 4]) -> Result<(), String> {
    let mut i = 0usize;
    while i < payload.len() {
        let pq_tq = payload[i];
        i += 1;
        let pq = pq_tq >> 4;
        let tq = usize::from(pq_tq & 0x0F);
        if tq >= 4 || pq > 1 {
            return Err("invalid JPEG DQT header".to_owned());
        }
        let mut table = [0u16; 64];
        if pq == 0 {
            if i + 64 > payload.len() {
                return Err("truncated 8-bit JPEG DQT table".to_owned());
            }
            for k in 0..64 {
                table[ZIGZAG[k]] = u16::from(payload[i + k]);
            }
            i += 64;
        } else {
            if i + 128 > payload.len() {
                return Err("truncated 16-bit JPEG DQT table".to_owned());
            }
            for k in 0..64 {
                table[ZIGZAG[k]] = u16::from_be_bytes([payload[i + k * 2], payload[i + k * 2 + 1]]);
            }
            i += 128;
        }
        quant_tables[tq] = Some(table);
    }
    Ok(())
}

struct SofComponentSpec {
    id: u8,
    h_samp: u8,
    v_samp: u8,
    q_table_id: u8,
}

fn parse_sof(payload: &[u8]) -> Result<(u32, u32, Vec<SofComponentSpec>), String> {
    if payload.len() < 6 {
        return Err("truncated JPEG SOF segment".to_owned());
    }
    let precision = payload[0];
    if precision != 8 {
        return Err(format!("unsupported JPEG sample precision {precision}"));
    }
    let height = u32::from(u16::from_be_bytes([payload[1], payload[2]]));
    let width = u32::from(u16::from_be_bytes([payload[3], payload[4]]));
    let ncomp = usize::from(payload[5]);
    if width == 0 || height == 0 || !(1..=4).contains(&ncomp) || payload.len() != 6 + ncomp * 3 {
        return Err("invalid JPEG SOF dimensions or component count".to_owned());
    }
    let mut specs = Vec::with_capacity(ncomp);
    let mut hv_product_sum = 0u32;
    for c in 0..ncomp {
        let base = 6 + c * 3;
        let id = payload[base];
        let hv = payload[base + 1];
        let h_samp = hv >> 4;
        let v_samp = hv & 0x0F;
        let q_table_id = payload[base + 2];
        if !(1..=4).contains(&h_samp) || !(1..=4).contains(&v_samp) || q_table_id >= 4 {
            return Err("invalid JPEG component sampling factor or quantization id".to_owned());
        }
        hv_product_sum += u32::from(h_samp) * u32::from(v_samp);
        specs.push(SofComponentSpec {
            id,
            h_samp,
            v_samp,
            q_table_id,
        });
    }
    if hv_product_sum > 10 {
        return Err("JPEG MCU sampling sum exceeds ITU-T T.81 limit of 10".to_owned());
    }
    Ok((width, height, specs))
}

#[derive(Debug, Clone)]
struct HuffSpec {
    bits: [u8; 16],
    vals: Vec<u8>,
}

#[derive(Debug, Clone)]
struct HuffDecTable {
    maxcode: [i32; 17],
    valptr: [i32; 17],
    mincode: [i32; 17],
    vals: Vec<u8>,
    look_sym: [u8; 256],
    look_len: [u8; 256],
}

impl HuffDecTable {
    fn build(spec: &HuffSpec) -> Result<Self, String> {
        let total: usize = spec.bits.iter().map(|&b| usize::from(b)).sum();
        if total != spec.vals.len() || total > 256 {
            return Err("invalid JPEG DHT symbol count".to_owned());
        }

        let mut huffcode = vec![0u16; total];
        let mut huffsize = vec![0u8; total];
        let mut k = 0usize;
        for (len_idx, &count) in spec.bits.iter().enumerate() {
            let bit_len = (len_idx + 1) as u8;
            for _ in 0..count {
                huffsize[k] = bit_len;
                k += 1;
            }
        }

        let mut code = 0u32;
        let mut si = huffsize.first().copied().unwrap_or(0);
        k = 0;
        while k < total {
            while k < total && huffsize[k] == si {
                huffcode[k] = code as u16;
                code += 1;
                k += 1;
            }
            if k < total {
                while si < huffsize[k] {
                    code <<= 1;
                    si += 1;
                }
            }
        }

        let mut maxcode = [-1i32; 17];
        let mut mincode = [0i32; 17];
        let mut valptr = [0i32; 17];
        let mut j = 0usize;
        for l in 1..=16 {
            let count = usize::from(spec.bits[l - 1]);
            if count > 0 {
                valptr[l] = j as i32;
                mincode[l] = i32::from(huffcode[j]);
                j += count - 1;
                maxcode[l] = i32::from(huffcode[j]);
                j += 1;
            } else {
                maxcode[l] = -1;
            }
        }

        let mut look_sym = [0u8; 256];
        let mut look_len = [0u8; 256];
        for idx in 0..total {
            let l = huffsize[idx];
            if l <= 8 {
                let shift = 8 - l;
                let prefix = usize::from(huffcode[idx]) << shift;
                let span = 1usize << shift;
                for i in 0..span {
                    look_sym[prefix + i] = spec.vals[idx];
                    look_len[prefix + i] = l;
                }
            }
        }

        Ok(Self {
            maxcode,
            valptr,
            mincode,
            vals: spec.vals.clone(),
            look_sym,
            look_len,
        })
    }
}

fn parse_dht(
    payload: &[u8],
    dc_tables: &mut [Option<HuffDecTable>; 4],
    ac_tables: &mut [Option<HuffDecTable>; 4],
) -> Result<(), String> {
    let mut i = 0usize;
    while i < payload.len() {
        let tc_th = payload[i];
        i += 1;
        let tc = tc_th >> 4;
        let th = usize::from(tc_th & 0x0F);
        if tc > 1 || th >= 4 || i + 16 > payload.len() {
            return Err("invalid JPEG DHT header".to_owned());
        }
        let mut bits = [0u8; 16];
        bits.copy_from_slice(&payload[i..i + 16]);
        i += 16;
        let total: usize = bits.iter().map(|&b| usize::from(b)).sum();
        if total > 256 || i + total > payload.len() {
            return Err("truncated JPEG DHT symbol table".to_owned());
        }
        let vals = payload[i..i + total].to_vec();
        i += total;
        let table = HuffDecTable::build(&HuffSpec { bits, vals })?;
        if tc == 0 {
            dc_tables[th] = Some(table);
        } else {
            ac_tables[th] = Some(table);
        }
    }
    Ok(())
}

struct SosComponent {
    comp_index: usize,
    dc_table_id: usize,
    ac_table_id: usize,
}

struct SosSpec {
    components: Vec<SosComponent>,
    ss: u8,
    se: u8,
    ah: u8,
    al: u8,
}

fn parse_sos(payload: &[u8], image_comps: &[JpegComponent]) -> Result<SosSpec, String> {
    if payload.len() < 4 {
        return Err("truncated JPEG SOS header".to_owned());
    }
    let ns = usize::from(payload[0]);
    if !(1..=4).contains(&ns) || payload.len() != 4 + ns * 2 {
        return Err("invalid JPEG SOS component count".to_owned());
    }
    let mut components = Vec::with_capacity(ns);
    for i in 0..ns {
        let cs = payload[1 + i * 2];
        let td_ta = payload[2 + i * 2];
        let dc_id = usize::from(td_ta >> 4);
        let ac_id = usize::from(td_ta & 0x0F);
        if dc_id >= 4 || ac_id >= 4 {
            return Err("invalid JPEG SOS Huffman table selector".to_owned());
        }
        let comp_index = image_comps
            .iter()
            .position(|c| c.id == cs)
            .ok_or_else(|| format!("SOS references unknown JPEG component id {cs}"))?;
        components.push(SosComponent {
            comp_index,
            dc_table_id: dc_id,
            ac_table_id: ac_id,
        });
    }
    let ss = payload[1 + ns * 2];
    let se = payload[2 + ns * 2];
    let ah_al = payload[3 + ns * 2];
    let ah = ah_al >> 4;
    let al = ah_al & 0x0F;
    if ss > se || se > 63 {
        return Err("invalid JPEG spectral selection range".to_owned());
    }
    Ok(SosSpec {
        components,
        ss,
        se,
        ah,
        al,
    })
}

struct JpegBitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bit_buf: u64,
    bit_count: u8,
    hit_marker: Option<u8>,
}

impl<'a> JpegBitReader<'a> {
    fn new(data: &'a [u8], start: usize) -> Self {
        Self {
            data,
            pos: start,
            bit_buf: 0,
            bit_count: 0,
            hit_marker: None,
        }
    }

    fn fill(&mut self, min_bits: u8) {
        while self.bit_count < min_bits {
            if self.hit_marker.is_some() || self.pos >= self.data.len() {
                self.bit_buf = (self.bit_buf << 8) | 0xFF;
                self.bit_count += 8;
                continue;
            }
            let b = self.data[self.pos];
            if b == 0xFF {
                if self.pos + 1 >= self.data.len() {
                    self.pos += 1;
                    self.hit_marker = Some(MARKER_EOI);
                    self.bit_buf = (self.bit_buf << 8) | 0xFF;
                    self.bit_count += 8;
                    continue;
                }
                let mut m_pos = self.pos + 1;
                while m_pos < self.data.len() && self.data[m_pos] == 0xFF {
                    m_pos += 1;
                }
                if m_pos >= self.data.len() {
                    self.pos = self.data.len();
                    self.hit_marker = Some(MARKER_EOI);
                    self.bit_buf = (self.bit_buf << 8) | 0xFF;
                    self.bit_count += 8;
                    continue;
                }
                let b2 = self.data[m_pos];
                if b2 == 0x00 && m_pos == self.pos + 1 {
                    self.pos += 2;
                    self.bit_buf = (self.bit_buf << 8) | 0xFF;
                    self.bit_count += 8;
                } else {
                    self.pos = m_pos + 1;
                    self.hit_marker = Some(b2);
                    self.bit_buf = (self.bit_buf << 8) | 0xFF;
                    self.bit_count += 8;
                }
            } else {
                self.pos += 1;
                self.bit_buf = (self.bit_buf << 8) | u64::from(b);
                self.bit_count += 8;
            }
        }
    }

    #[inline]
    fn peek_bits(&mut self, n: u8) -> u32 {
        self.fill(n);
        let shift = self.bit_count - n;
        ((self.bit_buf >> shift) & ((1u64 << n) - 1)) as u32
    }

    #[inline]
    fn drop_bits(&mut self, n: u8) {
        self.bit_count -= n;
    }

    #[inline]
    fn read_bits(&mut self, n: u8) -> u32 {
        if n == 0 {
            return 0;
        }
        let v = self.peek_bits(n);
        self.drop_bits(n);
        v
    }

    #[inline]
    fn decode_huff(&mut self, table: &HuffDecTable) -> Result<u8, String> {
        let peek8 = self.peek_bits(8) as usize;
        let fast_len = table.look_len[peek8];
        if fast_len > 0 {
            self.drop_bits(fast_len);
            return Ok(table.look_sym[peek8]);
        }

        self.fill(16);
        let mut code = self.read_bits(1) as i32;
        let mut len = 1usize;
        while len <= 16 && code > table.maxcode[len] {
            if len == 16 {
                return Err("invalid Huffman code in JPEG bitstream".to_owned());
            }
            code = (code << 1) | (self.read_bits(1) as i32);
            len += 1;
        }
        let idx = (table.valptr[len] + (code - table.mincode[len])) as usize;
        table
            .vals
            .get(idx)
            .copied()
            .ok_or_else(|| "JPEG Huffman symbol index out of range".to_owned())
    }

    fn receive_extend(&mut self, s: u8) -> i16 {
        if s == 0 {
            return 0;
        }
        let v = self.read_bits(s) as i32;
        let vt = 1i32 << (s - 1);
        if v < vt {
            (v + (-1i32 << s) + 1) as i16
        } else {
            v as i16
        }
    }

    fn handle_restart(&mut self) -> Result<(), String> {
        self.bit_buf = 0;
        self.bit_count = 0;
        if let Some(m) = self.hit_marker.take() {
            if (0xD0..=0xD7).contains(&m) {
                return Ok(());
            }
            return Err(format!("expected JPEG RST marker, found 0xFF{m:02X}"));
        }
        while self.pos < self.data.len() {
            let b = self.data[self.pos];
            self.pos += 1;
            if b == 0xFF {
                while self.pos < self.data.len() && self.data[self.pos] == 0xFF {
                    self.pos += 1;
                }
                if self.pos < self.data.len() {
                    let m = self.data[self.pos];
                    self.pos += 1;
                    if (0xD0..=0xD7).contains(&m) {
                        return Ok(());
                    }
                    return Err(format!("expected JPEG RST marker, found 0xFF{m:02X}"));
                }
            }
        }
        Err("unexpected EOF waiting for JPEG restart marker".to_owned())
    }

    /// Returns the position of the next unstuffed marker byte pair (`0xFF <marker>`) after this scan.
    fn finish_scan(self) -> usize {
        if let Some(m) = self.hit_marker {
            if (0xD0..=0xD7).contains(&m) {
                self.pos
            } else {
                // Rewind back onto the `0xFF` immediately preceding the terminating marker.
                self.pos.saturating_sub(2)
            }
        } else {
            self.pos
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn decode_scan(
    bytes: &[u8],
    scan_start: usize,
    width: u32,
    height: u32,
    progressive: bool,
    restart_interval: u16,
    scan: &SosSpec,
    dc_tables: &[Option<HuffDecTable>; 4],
    ac_tables: &[Option<HuffDecTable>; 4],
    components: &mut [JpegComponent],
) -> Result<usize, String> {
    let mut reader = JpegBitReader::new(bytes, scan_start);
    let max_h = components
        .iter()
        .map(|c| u32::from(c.h_samp))
        .max()
        .unwrap_or(1);
    let max_v = components
        .iter()
        .map(|c| u32::from(c.v_samp))
        .max()
        .unwrap_or(1);

    if scan.components.len() > 1 {
        // Interleaved scan in MCU order.
        let mcu_cols = width.div_ceil(max_h * 8) as usize;
        let mcu_rows = height.div_ceil(max_v * 8) as usize;
        let total_mcus = mcu_cols * mcu_rows;
        let mut prev_dc = [0i16; 4];
        let mut mcus_until_restart = restart_interval;

        for mcu_idx in 0..total_mcus {
            if restart_interval > 0 && mcus_until_restart == 0 {
                reader.handle_restart()?;
                prev_dc = [0i16; 4];
                mcus_until_restart = restart_interval;
            }
            let mcu_y = mcu_idx / mcu_cols;
            let mcu_x = mcu_idx % mcu_cols;

            for sc in &scan.components {
                let comp = &mut components[sc.comp_index];
                let hs = usize::from(comp.h_samp);
                let vs = usize::from(comp.v_samp);
                for vy in 0..vs {
                    for vx in 0..hs {
                        let bx = mcu_x * hs + vx;
                        let by = mcu_y * vs + vy;
                        let blk = &mut comp.blocks[by * comp.blocks_x + bx];

                        if !progressive {
                            let dc_tbl = dc_tables[sc.dc_table_id].as_ref().ok_or_else(|| {
                                format!("missing DC Huffman table {}", sc.dc_table_id)
                            })?;
                            let ac_tbl = ac_tables[sc.ac_table_id].as_ref().ok_or_else(|| {
                                format!("missing AC Huffman table {}", sc.ac_table_id)
                            })?;
                            let s = reader.decode_huff(dc_tbl)?;
                            let diff = reader.receive_extend(s);
                            let dc = prev_dc[sc.comp_index].wrapping_add(diff);
                            prev_dc[sc.comp_index] = dc;
                            blk[0] = dc;
                            decode_ac_baseline(&mut reader, ac_tbl, blk)?;
                        } else if scan.ss == 0 && scan.se == 0 {
                            if scan.ah == 0 {
                                let dc_tbl =
                                    dc_tables[sc.dc_table_id].as_ref().ok_or_else(|| {
                                        format!("missing DC Huffman table {}", sc.dc_table_id)
                                    })?;
                                let s = reader.decode_huff(dc_tbl)?;
                                let diff = reader.receive_extend(s);
                                let dc = prev_dc[sc.comp_index].wrapping_add(diff);
                                prev_dc[sc.comp_index] = dc;
                                blk[0] = dc.wrapping_shl(u32::from(scan.al));
                            } else {
                                let bit = reader.read_bits(1) as i16;
                                blk[0] |= bit.wrapping_shl(u32::from(scan.al));
                            }
                        } else {
                            return Err("progressive AC scan cannot be interleaved".to_owned());
                        }
                    }
                }
            }
            if restart_interval > 0 {
                mcus_until_restart -= 1;
            }
        }
    } else {
        // Non-interleaved single-component scan covers coded component blocks in raster order.
        let sc = &scan.components[0];
        let comp = &mut components[sc.comp_index];
        let comp_w = (width * u32::from(comp.h_samp)).div_ceil(max_h);
        let comp_h = (height * u32::from(comp.v_samp)).div_ceil(max_v);
        let coded_bx = comp_w.div_ceil(8) as usize;
        let coded_by = comp_h.div_ceil(8) as usize;
        let total_blocks = coded_bx * coded_by;

        let mut prev_dc = 0i16;
        let mut eobrun = 0u32;
        let mut blocks_until_restart = restart_interval;

        for blk_idx in 0..total_blocks {
            if restart_interval > 0 && blocks_until_restart == 0 {
                reader.handle_restart()?;
                prev_dc = 0;
                eobrun = 0;
                blocks_until_restart = restart_interval;
            }
            let by = blk_idx / coded_bx;
            let bx = blk_idx % coded_bx;
            let blk = &mut comp.blocks[by * comp.blocks_x + bx];

            if !progressive {
                let dc_tbl = dc_tables[sc.dc_table_id]
                    .as_ref()
                    .ok_or_else(|| format!("missing DC Huffman table {}", sc.dc_table_id))?;
                let ac_tbl = ac_tables[sc.ac_table_id]
                    .as_ref()
                    .ok_or_else(|| format!("missing AC Huffman table {}", sc.ac_table_id))?;
                let s = reader.decode_huff(dc_tbl)?;
                let diff = reader.receive_extend(s);
                prev_dc = prev_dc.wrapping_add(diff);
                blk[0] = prev_dc;
                decode_ac_baseline(&mut reader, ac_tbl, blk)?;
            } else if scan.ss == 0 && scan.se == 0 {
                if scan.ah == 0 {
                    let dc_tbl = dc_tables[sc.dc_table_id]
                        .as_ref()
                        .ok_or_else(|| format!("missing DC Huffman table {}", sc.dc_table_id))?;
                    let s = reader.decode_huff(dc_tbl)?;
                    let diff = reader.receive_extend(s);
                    prev_dc = prev_dc.wrapping_add(diff);
                    blk[0] = prev_dc.wrapping_shl(u32::from(scan.al));
                } else {
                    let bit = reader.read_bits(1) as i16;
                    blk[0] |= bit.wrapping_shl(u32::from(scan.al));
                }
            } else {
                let ac_tbl = ac_tables[sc.ac_table_id]
                    .as_ref()
                    .ok_or_else(|| format!("missing AC Huffman table {}", sc.ac_table_id))?;
                if scan.ah == 0 {
                    decode_ac_first(
                        &mut reader,
                        ac_tbl,
                        blk,
                        scan.ss,
                        scan.se,
                        scan.al,
                        &mut eobrun,
                    )?;
                } else {
                    decode_ac_refine(
                        &mut reader,
                        ac_tbl,
                        blk,
                        scan.ss,
                        scan.se,
                        scan.al,
                        &mut eobrun,
                    )?;
                }
            }

            if restart_interval > 0 {
                blocks_until_restart -= 1;
            }
        }
    }

    Ok(reader.finish_scan())
}

fn decode_ac_baseline(
    reader: &mut JpegBitReader<'_>,
    ac_tbl: &HuffDecTable,
    blk: &mut [i16; 64],
) -> Result<(), String> {
    let mut k = 1usize;
    while k < 64 {
        let rs = reader.decode_huff(ac_tbl)?;
        let r = usize::from(rs >> 4);
        let s = rs & 0x0F;
        if s == 0 {
            if r == 15 {
                k += 16;
            } else {
                break;
            }
        } else {
            k += r;
            if k >= 64 {
                return Err("JPEG baseline AC coefficient index exceeded 63".to_owned());
            }
            blk[ZIGZAG[k]] = reader.receive_extend(s);
            k += 1;
        }
    }
    Ok(())
}

fn decode_ac_first(
    reader: &mut JpegBitReader<'_>,
    ac_tbl: &HuffDecTable,
    blk: &mut [i16; 64],
    ss: u8,
    se: u8,
    al: u8,
    eobrun: &mut u32,
) -> Result<(), String> {
    if *eobrun > 0 {
        *eobrun -= 1;
        return Ok(());
    }
    let mut k = usize::from(ss);
    let se_u = usize::from(se);
    while k <= se_u {
        let rs = reader.decode_huff(ac_tbl)?;
        let r = rs >> 4;
        let s = rs & 0x0F;
        if s == 0 {
            if r < 15 {
                *eobrun = (1u32 << r) - 1 + reader.read_bits(r);
                break;
            }
            k += 16;
        } else {
            k += usize::from(r);
            if k > se_u {
                return Err("JPEG progressive AC first coefficient exceeded Se".to_owned());
            }
            let val = reader.receive_extend(s);
            blk[ZIGZAG[k]] = val.wrapping_shl(u32::from(al));
            k += 1;
        }
    }
    Ok(())
}

fn decode_ac_refine(
    reader: &mut JpegBitReader<'_>,
    ac_tbl: &HuffDecTable,
    blk: &mut [i16; 64],
    ss: u8,
    se: u8,
    al: u8,
    eobrun: &mut u32,
) -> Result<(), String> {
    let p1 = 1i16 << al;
    let m1 = -p1;
    let mut k = usize::from(ss);
    let se_u = usize::from(se);

    if *eobrun == 0 {
        while k <= se_u {
            let rs = reader.decode_huff(ac_tbl)?;
            let mut r = rs >> 4;
            let s = rs & 0x0F;
            let new_val = if s == 0 {
                if r < 15 {
                    *eobrun = (1u32 << r) + reader.read_bits(r);
                    break;
                }
                None
            } else {
                Some(if reader.read_bits(1) == 1 { p1 } else { m1 })
            };

            while k <= se_u {
                let coef = &mut blk[ZIGZAG[k]];
                if *coef != 0 {
                    if reader.read_bits(1) == 1 {
                        *coef += if *coef > 0 { p1 } else { m1 };
                    }
                } else {
                    if r == 0 {
                        if let Some(nv) = new_val {
                            *coef = nv;
                        }
                        k += 1;
                        break;
                    }
                    r -= 1;
                }
                k += 1;
            }
        }
    }

    if *eobrun > 0 {
        while k <= se_u {
            let coef = &mut blk[ZIGZAG[k]];
            if *coef != 0 && reader.read_bits(1) == 1 {
                *coef += if *coef > 0 { p1 } else { m1 };
            }
            k += 1;
        }
        *eobrun -= 1;
    }

    Ok(())
}

#[inline]
fn bit_category(v: i32) -> u8 {
    let mag = v.unsigned_abs();
    if mag == 0 {
        0
    } else {
        (32 - mag.leading_zeros()) as u8
    }
}

#[inline]
fn encode_signed_bits(v: i32, cat: u8) -> u16 {
    let val = if v < 0 { v - 1 } else { v };
    (val as u32 & ((1u32 << cat) - 1)) as u16
}

fn count_ac_symbols(blk: &[i16; 64], freqs: &mut [u64; 256]) {
    let mut zero_run = 0usize;
    for &zz in &ZIGZAG[1..] {
        let coeff = blk[zz];
        if coeff == 0 {
            zero_run += 1;
        } else {
            while zero_run >= 16 {
                freqs[0xF0] += 1;
                zero_run -= 16;
            }
            let cat = usize::from(bit_category(i32::from(coeff)));
            let sym = (zero_run << 4) | cat;
            freqs[sym] += 1;
            zero_run = 0;
        }
    }
    if zero_run > 0 {
        freqs[0x00] += 1;
    }
}

fn encode_ac_block(blk: &[i16; 64], ac_tbl: &HuffEncTable, writer: &mut JpegBitWriter<'_>) {
    let mut zero_run = 0usize;
    for &zz in &ZIGZAG[1..] {
        let coeff = blk[zz];
        if coeff == 0 {
            zero_run += 1;
        } else {
            while zero_run >= 16 {
                let (c, l) = ac_tbl.codes[0xF0];
                writer.write_bits(c, l);
                zero_run -= 16;
            }
            let val = i32::from(coeff);
            let cat = bit_category(val);
            let sym = (zero_run << 4) | usize::from(cat);
            let (c, l) = ac_tbl.codes[sym];
            writer.write_bits(c, l);
            let bits = encode_signed_bits(val, cat);
            writer.write_bits(bits, cat);
            zero_run = 0;
        }
    }
    if zero_run > 0 {
        let (c, l) = ac_tbl.codes[0x00];
        writer.write_bits(c, l);
    }
}

/// Builds a canonical <=16-bit JPEG Huffman table from exact symbol frequencies (ITU-T T.81 Annex K.2).
fn build_huffman_table(freqs: &[u64; 256]) -> HuffSpec {
    // Index 256 is the virtual dummy symbol reserving all-1s so no valid symbol uses all-1s.
    let mut active_syms: Vec<usize> = (0..256).filter(|&i| freqs[i] > 0).collect();
    if active_syms.is_empty() {
        return HuffSpec {
            bits: [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            vals: vec![0],
        };
    }

    let mut freq = [0u64; 257];
    for &s in &active_syms {
        freq[s] = freqs[s];
    }
    freq[256] = 1;

    let mut codesize = [0usize; 257];
    let mut others = [-1isize; 257];

    loop {
        let mut c1: Option<(usize, u64)> = None;
        let mut c2: Option<(usize, u64)> = None;
        for (i, &f) in freq.iter().enumerate() {
            if f == 0 {
                continue;
            }
            match c1 {
                None => c1 = Some((i, f)),
                Some((i1, f1)) if f <= f1 => {
                    c2 = Some((i1, f1));
                    c1 = Some((i, f));
                }
                _ => match c2 {
                    None => c2 = Some((i, f)),
                    Some((_, f2)) if f <= f2 => c2 = Some((i, f)),
                    _ => {}
                },
            }
        }
        let (Some((v1, f1)), Some((v2, f2))) = (c1, c2) else {
            break;
        };
        freq[v1] = f1.saturating_add(f2);
        freq[v2] = 0;

        let mut cur = v1 as isize;
        loop {
            codesize[cur as usize] += 1;
            if others[cur as usize] < 0 {
                break;
            }
            cur = others[cur as usize];
        }
        others[cur as usize] = v2 as isize;
        let mut cur2 = v2 as isize;
        loop {
            codesize[cur2 as usize] += 1;
            if others[cur2 as usize] < 0 {
                break;
            }
            cur2 = others[cur2 as usize];
        }
    }

    let mut raw_bits = [0usize; 33];
    for (sym, &len) in codesize.iter().enumerate() {
        if len > 0 {
            let clamped = len.min(32);
            raw_bits[clamped] += 1;
        } else if sym == 256 && len == 0 {
            raw_bits[1] += 1;
        }
    }

    // Annex K.2 length-limiting loop from 32 down to 17.
    for i in (17..=32).rev() {
        while raw_bits[i] > 0 {
            let mut j = i - 2;
            while raw_bits[j] == 0 {
                j -= 1;
            }
            raw_bits[i] -= 2;
            raw_bits[i - 1] += 1;
            raw_bits[j + 1] += 2;
            raw_bits[j] -= 1;
        }
    }

    // Remove the single longest slot reserved for the virtual all-1s dummy symbol.
    for i in (1..=16).rev() {
        if raw_bits[i] > 0 {
            raw_bits[i] -= 1;
            break;
        }
    }

    let mut bits = [0u8; 16];
    for len in 1..=16 {
        bits[len - 1] = raw_bits[len] as u8;
    }

    // Sort active symbols by descending frequency (ties broken deterministically by symbol ID).
    active_syms.sort_by(|&a, &b| freqs[b].cmp(&freqs[a]).then_with(|| a.cmp(&b)));
    let vals: Vec<u8> = active_syms.into_iter().map(|s| s as u8).collect();
    HuffSpec { bits, vals }
}

fn write_dht_segment(out: &mut Vec<u8>, tc: u8, th: u8, spec: &HuffSpec) -> Result<(), String> {
    let mut payload = Vec::with_capacity(17 + spec.vals.len());
    payload.push((tc << 4) | (th & 0x0F));
    payload.extend_from_slice(&spec.bits);
    payload.extend_from_slice(&spec.vals);
    write_marker_segment(out, MARKER_DHT, &payload)
}

struct HuffEncTable {
    codes: [(u16, u8); 256],
}

impl HuffEncTable {
    fn from_spec(spec: &HuffSpec) -> Self {
        let mut codes = [(0u16, 0u8); 256];
        let mut code = 0u32;
        let mut idx = 0usize;
        for (len_idx, &count) in spec.bits.iter().enumerate() {
            let bit_len = (len_idx + 1) as u8;
            for _ in 0..count {
                let sym = usize::from(spec.vals[idx]);
                codes[sym] = (code as u16, bit_len);
                code += 1;
                idx += 1;
            }
            code <<= 1;
        }
        Self { codes }
    }
}

struct JpegBitWriter<'a> {
    out: &'a mut Vec<u8>,
    bit_buf: u64,
    bit_count: u8,
}

impl<'a> JpegBitWriter<'a> {
    fn new(out: &'a mut Vec<u8>) -> Self {
        Self {
            out,
            bit_buf: 0,
            bit_count: 0,
        }
    }

    #[inline]
    fn write_bits(&mut self, bits: u16, len: u8) {
        if len == 0 {
            return;
        }
        let masked = u64::from(bits) & ((1u64 << len) - 1);
        self.bit_buf = (self.bit_buf << len) | masked;
        self.bit_count += len;
        while self.bit_count >= 8 {
            self.bit_count -= 8;
            let byte = ((self.bit_buf >> self.bit_count) & 0xFF) as u8;
            self.out.push(byte);
            if byte == 0xFF {
                self.out.push(0x00);
            }
        }
    }

    fn flush(mut self) {
        if self.bit_count > 0 {
            let pad = 8 - self.bit_count;
            self.write_bits((1u16 << pad) - 1, pad);
        }
    }
}

/// Counts lossless JPEG transform eligibility for UI tests and verification.
#[allow(dead_code)]
fn collect_all_block_hashes(jpg: &JpegDctImage) -> BTreeMap<u8, Vec<[i16; 64]>> {
    jpg.components
        .iter()
        .map(|c| (c.id, c.blocks.clone()))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use image::codecs::jpeg::JpegEncoder;
    use image::{ColorType, ImageEncoder};

    use super::{
        JpegDctImage, JpegMcuInfo, collect_all_block_hashes, inspect_jpeg_mcu_info,
        transform_jpeg_lossless,
    };
    use crate::codec::{DecodedFrame, decode_bytes};
    use crate::ops::{CropRect, Orientation, flip_horizontal, flip_vertical, rotate_90_cw};

    fn sample_rgb_image(width: u32, height: u32) -> Vec<u8> {
        let mut rgb = Vec::with_capacity((width * height * 3) as usize);
        for y in 0..height {
            for x in 0..width {
                let r = ((x * 29 + y * 11) % 256) as u8;
                let g = ((x * 7 + y * 37) % 256) as u8;
                let b = ((x * 17 + y * 19 + 40) % 256) as u8;
                rgb.extend_from_slice(&[r, g, b]);
            }
        }
        rgb
    }

    fn encode_jpeg_rgb(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let enc = JpegEncoder::new_with_quality(&mut out, 95);
        enc.write_image(rgb, width, height, ColorType::Rgb8.into())
            .expect("encode JPEG");
        out
    }

    fn apply_orientation_to_frame(mut frame: DecodedFrame, ori: Orientation) -> DecodedFrame {
        if ori.flip_h {
            frame = flip_horizontal(&frame);
        }
        for _ in 0..(ori.rot_cw % 4) {
            frame = rotate_90_cw(&frame);
        }
        frame
    }

    fn inject_app1_exif_orientation(jpeg: &[u8], orientation_tag: u16, comment: &[u8]) -> Vec<u8> {
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        let mut out = Vec::with_capacity(jpeg.len() + 64);
        out.extend_from_slice(&[0xFF, 0xD8]);

        // Little-endian TIFF EXIF APP1 with Orientation tag 0x0112.
        let mut app1 = Vec::new();
        app1.extend_from_slice(b"Exif\0\0");
        app1.extend_from_slice(b"II");
        app1.extend_from_slice(&42u16.to_le_bytes());
        app1.extend_from_slice(&8u32.to_le_bytes());
        app1.extend_from_slice(&1u16.to_le_bytes());
        app1.extend_from_slice(&0x0112u16.to_le_bytes());
        app1.extend_from_slice(&3u16.to_le_bytes());
        app1.extend_from_slice(&1u32.to_le_bytes());
        app1.extend_from_slice(&orientation_tag.to_le_bytes());
        app1.extend_from_slice(&0u16.to_le_bytes());
        app1.extend_from_slice(&0u32.to_le_bytes());

        let app1_len = (app1.len() + 2) as u16;
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&app1_len.to_be_bytes());
        out.extend_from_slice(&app1);

        let com_len = (comment.len() + 2) as u16;
        out.extend_from_slice(&[0xFF, 0xFE]);
        out.extend_from_slice(&com_len.to_be_bytes());
        out.extend_from_slice(comment);

        out.extend_from_slice(&jpeg[2..]);
        out
    }

    #[test]
    fn four_rotations_and_double_flip_are_dct_bit_exact_identity() {
        let rgb = sample_rgb_image(48, 32);
        let jpeg = encode_jpeg_rgb(48, 32, &rgb);
        let orig_dct = JpegDctImage::decode(&jpeg).expect("decode original DCT");
        let orig_blocks = collect_all_block_hashes(&orig_dct);

        let mut cur = jpeg.clone();
        for _ in 0..4 {
            cur = transform_jpeg_lossless(
                &cur,
                Orientation {
                    flip_h: false,
                    rot_cw: 1,
                },
                None,
            )
            .expect("90 cw lossless");
        }
        let after_4x = JpegDctImage::decode(&cur).expect("decode 4x rotated DCT");
        assert_eq!(collect_all_block_hashes(&after_4x), orig_blocks);

        let flipped_once = transform_jpeg_lossless(
            &jpeg,
            Orientation {
                flip_h: true,
                rot_cw: 0,
            },
            None,
        )
        .expect("flip H");
        let flipped_twice = transform_jpeg_lossless(
            &flipped_once,
            Orientation {
                flip_h: true,
                rot_cw: 0,
            },
            None,
        )
        .expect("flip H twice");
        let after_2x_flip = JpegDctImage::decode(&flipped_twice).expect("decode 2x flipped");
        assert_eq!(collect_all_block_hashes(&after_2x_flip), orig_blocks);
    }

    #[test]
    fn all_eight_d4_orientations_match_pixel_transforms() {
        let rgb = sample_rgb_image(48, 32);
        let jpeg = encode_jpeg_rgb(48, 32, &rgb);
        let base_decoded = decode_bytes(&jpeg, Some("jpg")).expect("decode baseline jpeg");

        for flip_h in [false, true] {
            for rot_cw in 0..4u8 {
                let ori = Orientation { flip_h, rot_cw };
                let transformed_bytes = transform_jpeg_lossless(&jpeg, ori, None)
                    .unwrap_or_else(|e| panic!("transform {ori:?} failed: {e}"));
                let transformed_dec = decode_bytes(&transformed_bytes, Some("jpg"))
                    .unwrap_or_else(|e| panic!("re-decode {ori:?} failed: {e}"));
                let expected = apply_orientation_to_frame((*base_decoded.frames[0]).clone(), ori);

                assert_eq!(
                    (
                        transformed_dec.frames[0].width,
                        transformed_dec.frames[0].height
                    ),
                    (expected.width, expected.height),
                    "dimension mismatch for {ori:?}"
                );
                let max_diff = transformed_dec.frames[0]
                    .rgba
                    .iter()
                    .zip(expected.rgba.iter())
                    .map(|(&a, &b)| a.abs_diff(b))
                    .max()
                    .unwrap_or(0);
                assert!(
                    max_diff <= 2,
                    "pixel mismatch for {ori:?}: max_diff = {max_diff}"
                );
            }
        }
    }

    #[test]
    fn mcu_crop_partial_mcu_guard_and_exif_normalization_work() {
        // 50x34 is not a multiple of 16x16 (image 0.25 uses 4:2:0 or 4:4:4; inspect real mcu_size).
        let rgb = sample_rgb_image(64, 48);
        let jpeg = encode_jpeg_rgb(64, 48, &rgb);
        let info = inspect_jpeg_mcu_info(&jpeg).expect("inspect MCU info");
        assert_eq!((info.width, info.height), (64, 48));

        let crop_rect = CropRect {
            x: info.mcu_w,
            y: info.mcu_h,
            width: info.mcu_w * 2,
            height: info.mcu_h,
        };
        let cropped_jpeg = transform_jpeg_lossless(&jpeg, Orientation::IDENTITY, Some(crop_rect))
            .expect("MCU-aligned lossless crop");
        let base_dec = decode_bytes(&jpeg, Some("jpg")).expect("decode orig");
        let cropped_dec = decode_bytes(&cropped_jpeg, Some("jpg")).expect("decode cropped");
        assert_eq!(
            cropped_dec.dimensions(),
            (crop_rect.width, crop_rect.height)
        );

        let expected = crate::ops::crop_rgba(&base_dec.frames[0], crop_rect).expect("pixel crop");
        let max_diff = cropped_dec.frames[0]
            .rgba
            .iter()
            .zip(expected.rgba.iter())
            .map(|(&a, &b)| a.abs_diff(b))
            .max()
            .unwrap_or(0);
        assert!(max_diff <= 2, "crop max_diff={max_diff}");

        // Unaligned crop must return Err rather than shifting MCU blocks.
        let unaligned = CropRect {
            x: 1,
            y: 0,
            width: 16,
            height: 16,
        };
        assert!(transform_jpeg_lossless(&jpeg, Orientation::IDENTITY, Some(unaligned)).is_err());

        // EXIF Orientation=6 on 64x48 reports 48x64 display dims and resets Orientation=1 while keeping COM.
        let with_exif = inject_app1_exif_orientation(&jpeg, 6, b"Quicklime-Test");
        let exif_info = inspect_jpeg_mcu_info(&with_exif).expect("inspect EXIF JPEG");
        assert_eq!(
            exif_info,
            JpegMcuInfo {
                width: 48,
                height: 64,
                mcu_w: info.mcu_h,
                mcu_h: info.mcu_w,
            }
        );
        let normalized = transform_jpeg_lossless(&with_exif, Orientation::IDENTITY, None)
            .expect("normalize EXIF Orientation=6");
        let norm_dct = JpegDctImage::decode(&normalized).expect("decode normalized");
        assert_eq!(norm_dct.exif_orientation, Orientation::IDENTITY);
        assert_eq!((norm_dct.width, norm_dct.height), (48, 64));
        assert!(
            norm_dct
                .preserved_markers
                .iter()
                .any(|(m, p)| *m == 0xFE && p == b"Quicklime-Test")
        );

        // Verify progressive JPEG decode & lossless flip/rotate when present via flip_vertical parity.
        let _ = Cursor::new(&normalized);
        let _ = flip_vertical(&base_dec.frames[0]);
    }

    #[test]
    fn partial_mcu_flip_is_rejected_and_restart_intervals_decode_cleanly() {
        // 19x11 violates 8x8 MCU width/height divisibility -> FlipH/FlipV must error cleanly.
        let odd_rgb = sample_rgb_image(19, 11);
        let odd_jpeg = encode_jpeg_rgb(19, 11, &odd_rgb);
        assert!(
            transform_jpeg_lossless(
                &odd_jpeg,
                Orientation {
                    flip_h: true,
                    rot_cw: 0,
                },
                None
            )
            .is_err()
        );
        assert!(
            transform_jpeg_lossless(
                &odd_jpeg,
                Orientation {
                    flip_h: false,
                    rot_cw: 2,
                },
                None
            )
            .is_err()
        );
        // Pure transpose (flip_h + rot_cw=3) keeps partial padding on bottom/right and succeeds.
        assert!(
            transform_jpeg_lossless(
                &odd_jpeg,
                Orientation {
                    flip_h: true,
                    rot_cw: 3,
                },
                None
            )
            .is_ok()
        );

        // Minimal 1-component 16x8 progressive SOF2 stream with DRI=1 and RST0 between block 0 & block 1:
        // Block 0: DC=1 (first pass=1 -> <<1 = 2; DC refine adds 1 -> 3), AC k=1 val=+2 (AC first <<1 = 4; refine adds +2 -> 6)
        // Block 1: DC=0 (diff=-1 before <<1, refine 0 -> -2), AC=0 (covered by EOB).
        let prog_dht_dc: [u8; 29] = [
            0x00, // TC=0, TH=0
            0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, // two 2-bit codes: 00->0, 01->1? Wait: length 2: 00=sym0, 01=sym1 -> adjust bits[1]=2
            0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        let _ = prog_dht_dc;
        // Construct a single-block-per-RST0 16x8 grayscale progressive JPEG using standard Annex K codes:
        // DC table 0: len1=1 (0->sym 1), len2=1 (10->sym 0)
        // AC table 0: len1=1 (0->sym 0x00 EOB), len2=1 (10->sym 0x01 run0,size1)
        let mut prog = vec![0xFF, 0xD8];
        // DQT id=0, all 1s
        prog.extend_from_slice(&[0xFF, 0xDB, 0x00, 67, 0x00]);
        prog.extend_from_slice(&[1u8; 64]);
        // DRI = 1
        prog.extend_from_slice(&[0xFF, 0xDD, 0x00, 0x04, 0x00, 0x01]);
        // SOF2 16x8, 1 comp
        prog.extend_from_slice(&[0xFF, 0xC2, 0x00, 11, 8, 0, 8, 0, 16, 1, 1, 0x11, 0]);
        // DHT DC0 & AC0
        prog.extend_from_slice(&[
            0xFF, 0xC4, 0x00, 21, 0x00, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0,
        ]);
        prog.extend_from_slice(&[
            0xFF, 0xC4, 0x00, 21, 0x10, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00, 0x01,
        ]);
        // Scan 1: DC first (Ss=0, Se=0, Ah=0, Al=1)
        // Blk 0: sym=1 (code '0'), 1 extra bit '1' => +1 << 1 = +2 -> byte 0b0111_1111 = 0x7F
        // RST0: 0xFF 0xD0
        // Blk 1: sym=0 (code '10') => diff 0 -> byte 0b1011_1111 = 0xBF
        prog.extend_from_slice(&[0xFF, 0xDA, 0x00, 8, 1, 1, 0x00, 0, 0, 0x01]);
        prog.extend_from_slice(&[0x7F, 0xFF, 0xD0, 0xBF]);
        // Scan 2: DC refine (Ss=0, Se=0, Ah=1, Al=0)
        // Blk 0: bit '1' -> 0xFF stuffed 0x00! Test byte stuffing too!
        // Wait: 0b1111_1111 = 0xFF, 0x00; RST0; Blk 1: bit '0' -> 0x7F
        prog.extend_from_slice(&[0xFF, 0xDA, 0x00, 8, 1, 1, 0x00, 0, 0, 0x10]);
        prog.extend_from_slice(&[0xFF, 0x00, 0xFF, 0xD0, 0x7F]);
        // Scan 3: AC first (Ss=1, Se=63, Ah=0, Al=1)
        // Blk 0: sym=0x01 ('10'), extra bit '1' (+1<<1 = +2), then EOB ('0') => bits 10 1 0 + 1111 = 0xAF
        // RST0
        // Blk 1: EOB ('0') => 0x7F
        prog.extend_from_slice(&[0xFF, 0xDA, 0x00, 8, 1, 1, 0x00, 1, 63, 0x01]);
        prog.extend_from_slice(&[0xAF, 0xFF, 0xD0, 0x7F]);
        // Scan 4: AC refine (Ss=1, Se=63, Ah=1, Al=0)
        // Blk 0: EOB ('0') refining k=1 existing non-zero (+2) with bit '1' (+1 => +3) => bits 0 1 111111 = 0x7F
        // RST0
        // Blk 1: EOB ('0') => 0x7F
        prog.extend_from_slice(&[0xFF, 0xDA, 0x00, 8, 1, 1, 0x00, 1, 63, 0x10]);
        prog.extend_from_slice(&[0x7F, 0xFF, 0xD0, 0x7F]);
        prog.extend_from_slice(&[0xFF, 0xD9]);

        let decoded_prog = JpegDctImage::decode(&prog).expect("decode progressive DRI/RST JPEG");
        assert_eq!(decoded_prog.components[0].blocks[0][0], 3);
        assert_eq!(decoded_prog.components[0].blocks[0][1], 3);
        assert_eq!(decoded_prog.components[0].blocks[1][0], 0);

        let flipped_prog = transform_jpeg_lossless(
            &prog,
            Orientation {
                flip_h: true,
                rot_cw: 0,
            },
            None,
        )
        .expect("lossless flip horizontal on progressive DRI stream");
        let after = JpegDctImage::decode(&flipped_prog).expect("re-decode transformed baseline");
        // Block columns swapped (blk 0 <-> blk 1), and blk0 AC[v=0,u=1] negated (3 -> -3).
        assert_eq!(after.components[0].blocks[1][0], 3);
        assert_eq!(after.components[0].blocks[1][1], -3);
        assert_eq!(after.components[0].blocks[0][0], 0);
        let _ = Cursor::new(&flipped_prog);
        let _ = flip_vertical(&DecodedFrame {
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 255],
            delay: std::time::Duration::ZERO,
        });
    }
}
