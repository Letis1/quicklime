use std::collections::VecDeque;
use std::fmt;
use std::sync::{Arc, Mutex, OnceLock};

use moxcms::{
    CicpColorPrimaries, CicpProfile, ColorProfile, DataColorSpace, Layout, MatrixCoefficients,
    RenderingIntent, ToneReprCurve, TransferCharacteristics, Transform8BitExecutor,
    TransformOptions,
};

use crate::platform::MonitorIccProfile;

const TRANSFORM_CACHE_CAPACITY: usize = 32;
const CHUNK_PIXELS: usize = 4096;

/// Coding-Independent Code Points identifying a color space without an embedded ICC profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CicpColorInfo {
    pub color_primaries: u8,
    pub transfer_characteristics: u8,
    pub matrix_coefficients: u8,
    pub full_range: bool,
}

impl CicpColorInfo {
    /// Returns true if these code points represent standard sRGB / BT.709-sRGB.
    pub fn is_srgb(self) -> bool {
        self.color_primaries == 1 && matches!(self.transfer_characteristics, 1 | 13)
    }

    /// Returns a human-readable label for common wide-gamut CICP configurations.
    pub fn display_label(self) -> Option<&'static str> {
        match (self.color_primaries, self.transfer_characteristics) {
            (1, 13) => Some("sRGB (CICP)"),
            (1, 1) => Some("BT.709 (CICP)"),
            (12, 13) => Some("Display P3 (CICP)"),
            (12, 16) => Some("Display P3 PQ (CICP)"),
            (11, _) => Some("DCI-P3 (CICP)"),
            (9, 16) => Some("BT.2020 PQ (CICP)"),
            (9, 18) => Some("BT.2020 HLG (CICP)"),
            (9, _) => Some("BT.2020 (CICP)"),
            _ => None,
        }
    }

    fn to_moxcms_profile(self) -> Option<ColorProfile> {
        let color_primaries = CicpColorPrimaries::try_from(self.color_primaries).ok()?;
        if matches!(
            color_primaries,
            CicpColorPrimaries::Reserved | CicpColorPrimaries::Unspecified
        ) {
            return None;
        }
        let transfer_characteristics =
            TransferCharacteristics::try_from(self.transfer_characteristics).ok()?;
        if matches!(
            transfer_characteristics,
            TransferCharacteristics::Reserved | TransferCharacteristics::Unspecified
        ) {
            return None;
        }
        let matrix_coefficients = MatrixCoefficients::try_from(self.matrix_coefficients)
            .unwrap_or(MatrixCoefficients::Identity);

        let mut profile = ColorProfile::new_srgb();
        let cicp = CicpProfile {
            color_primaries,
            transfer_characteristics,
            matrix_coefficients,
            full_range: self.full_range,
        };
        if !profile.update_rgb_colorimetry_from_cicp(cicp) {
            return None;
        }
        Some(profile)
    }
}

/// Source color description extracted from an image container.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceColorProfile {
    Icc(Arc<[u8]>),
    Cicp(CicpColorInfo),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ProfileFingerprint {
    hash_a: u64,
    hash_b: u64,
    len: usize,
}

impl ProfileFingerprint {
    const SRGB: Self = Self {
        hash_a: 0,
        hash_b: 0,
        len: 0,
    };

    fn from_bytes(bytes: &[u8]) -> Self {
        let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
        let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
        for &b in bytes {
            h1 ^= u64::from(b);
            h1 = h1.wrapping_mul(0x0000_0100_0000_01b3);
            h2 = h2.wrapping_mul(0x9e37_79b9_7f4a_7c15).rotate_left(13) ^ u64::from(b);
        }
        // Reserve (0, 0, 0) exclusively for the built-in sRGB sentinel.
        if h1 == 0 && h2 == 0 {
            h1 = 1;
        }
        Self {
            hash_a: h1,
            hash_b: h2,
            len: bytes.len(),
        }
    }
}

struct OutputColorProfileInner {
    fingerprint: ProfileFingerprint,
    is_srgb: bool,
    raw_icc: Option<Arc<[u8]>>,
    profile: ColorProfile,
}

/// Target display color profile used to convert decoded image frames for accurate rendering.
#[derive(Clone)]
pub struct OutputColorProfile {
    inner: Arc<OutputColorProfileInner>,
}

impl fmt::Debug for OutputColorProfile {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OutputColorProfile")
            .field("is_srgb", &self.inner.is_srgb)
            .field(
                "icc_len",
                &self.inner.raw_icc.as_ref().map_or(0, |b| b.len()),
            )
            .finish()
    }
}

impl PartialEq for OutputColorProfile {
    fn eq(&self, other: &Self) -> bool {
        if self.inner.is_srgb && other.inner.is_srgb {
            return true;
        }
        self.inner.fingerprint == other.inner.fingerprint
            && self.inner.raw_icc.as_deref() == other.inner.raw_icc.as_deref()
    }
}

impl Eq for OutputColorProfile {}

impl Default for OutputColorProfile {
    fn default() -> Self {
        Self::srgb()
    }
}

impl OutputColorProfile {
    /// Returns the shared standard sRGB output color profile.
    pub fn srgb() -> Self {
        static SRGB: OnceLock<OutputColorProfile> = OnceLock::new();
        SRGB.get_or_init(|| Self {
            inner: Arc::new(OutputColorProfileInner {
                fingerprint: ProfileFingerprint::SRGB,
                is_srgb: true,
                raw_icc: None,
                profile: ColorProfile::new_srgb(),
            }),
        })
        .clone()
    }

    /// Parses raw display ICC bytes into an [`OutputColorProfile`], returning `None` if invalid
    /// or not an RGB display profile. Standard sRGB profiles normalize to [`Self::srgb`].
    pub fn from_icc_bytes(bytes: &[u8]) -> Option<Self> {
        let profile = ColorProfile::new_from_slice(bytes).ok()?;
        if profile.color_space != DataColorSpace::Rgb {
            return None;
        }
        if is_standard_srgb_profile(&profile) {
            return Some(Self::srgb());
        }
        // Verify moxcms can actually build a transform targeting this profile before adopting it.
        ColorProfile::new_srgb()
            .create_transform_8bit(Layout::Rgba, &profile, Layout::Rgba, transform_options())
            .ok()?;

        Some(Self {
            inner: Arc::new(OutputColorProfileInner {
                fingerprint: ProfileFingerprint::from_bytes(bytes),
                is_srgb: false,
                raw_icc: Some(Arc::from(bytes)),
                profile,
            }),
        })
    }

    /// Resolves an OS-reported monitor ICC profile, falling back cleanly to standard sRGB.
    pub fn from_monitor(monitor: Option<&MonitorIccProfile>) -> Self {
        monitor
            .and_then(|m| Self::from_icc_bytes(&m.icc_bytes))
            .unwrap_or_else(Self::srgb)
    }

    /// Returns true if this target represents standard sRGB.
    pub fn is_srgb(&self) -> bool {
        self.inner.is_srgb
    }

    /// Returns the raw display ICC bytes when targeting a non-sRGB monitor profile.
    pub fn raw_icc(&self) -> Option<&[u8]> {
        self.inner.raw_icc.as_deref()
    }

    pub(crate) fn profile(&self) -> &ColorProfile {
        &self.inner.profile
    }

    fn fingerprint(&self) -> ProfileFingerprint {
        self.inner.fingerprint
    }
}

/// Returns true if `bytes` parse as a valid ICC profile usable by `moxcms`.
pub fn is_valid_icc_profile(bytes: &[u8]) -> bool {
    ColorProfile::new_from_slice(bytes).is_ok()
}

/// Checks whether a parsed ICC profile is functionally identical to standard sRGB.
pub fn is_standard_srgb_profile(profile: &ColorProfile) -> bool {
    if profile.color_space != DataColorSpace::Rgb || profile.pcs != DataColorSpace::Xyz {
        return false;
    }
    if profile.lut_a_to_b_perceptual.is_some()
        || profile.lut_a_to_b_colorimetric.is_some()
        || profile.lut_a_to_b_saturation.is_some()
        || profile.lut_b_to_a_perceptual.is_some()
        || profile.lut_b_to_a_colorimetric.is_some()
        || profile.lut_b_to_a_saturation.is_some()
    {
        return false;
    }
    if let Some(cicp) = profile.cicp
        && (cicp.color_primaries != CicpColorPrimaries::Bt709
            || !matches!(
                cicp.transfer_characteristics,
                TransferCharacteristics::Srgb | TransferCharacteristics::Bt709
            ))
    {
        return false;
    }
    if !profile.is_matrix_shaper() {
        return false;
    }

    let srgb_mat = srgb_colorant_matrix();
    let mat = profile.colorant_matrix();
    for row in 0..3 {
        for col in 0..3 {
            if (mat.v[row][col] - srgb_mat.v[row][col]).abs() > 1e-3 {
                return false;
            }
        }
    }

    let (Some(r_trc), Some(g_trc), Some(b_trc)) =
        (&profile.red_trc, &profile.green_trc, &profile.blue_trc)
    else {
        return false;
    };
    trc_matches_srgb(r_trc) && trc_matches_srgb(g_trc) && trc_matches_srgb(b_trc)
}

fn srgb_colorant_matrix() -> moxcms::Matrix3d {
    static MAT: OnceLock<moxcms::Matrix3d> = OnceLock::new();
    *MAT.get_or_init(|| ColorProfile::new_srgb().colorant_matrix())
}

fn srgb_eotf(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn trc_matches_srgb(trc: &ToneReprCurve) -> bool {
    let Ok(eval) = trc.make_linear_evaluator() else {
        return false;
    };
    const SAMPLES: [f32; 9] = [0.0, 0.02, 0.04, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0];
    for &x in &SAMPLES {
        let actual = eval.evaluate_value(x);
        let expected = srgb_eotf(x);
        if !actual.is_finite() || (actual - expected).abs() > 2e-3 {
            return false;
        }
    }
    true
}

fn transform_options() -> TransformOptions {
    TransformOptions {
        rendering_intent: RenderingIntent::Perceptual,
        allow_use_cicp_transfer: true,
        prefer_fixed_point: true,
        ..TransformOptions::default()
    }
}

/// Compiled 8-bit color transform ready for fast chunked application to decoded RGBA8 buffers.
#[derive(Clone)]
pub enum CompiledRgbaTransform {
    Identity,
    RgbaToRgba(Arc<Transform8BitExecutor>),
    GrayAlphaToRgba(Arc<Transform8BitExecutor>),
}

impl fmt::Debug for CompiledRgbaTransform {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Identity => f.write_str("Identity"),
            Self::RgbaToRgba(_) => f.write_str("RgbaToRgba"),
            Self::GrayAlphaToRgba(_) => f.write_str("GrayAlphaToRgba"),
        }
    }
}

impl CompiledRgbaTransform {
    /// Returns true if applying this transform is a no-op.
    pub fn is_identity(&self) -> bool {
        matches!(self, Self::Identity)
    }

    /// Applies the color transform in place to a tightly packed straight-alpha `RGBA8` buffer.
    pub fn apply_in_place(&self, rgba: &mut [u8]) {
        match self {
            Self::Identity => {}
            Self::RgbaToRgba(exec) => {
                let mut scratch = [0u8; CHUNK_PIXELS * 4];
                for chunk in rgba.chunks_mut(CHUNK_PIXELS * 4) {
                    let valid_len = chunk.len() & !3;
                    if valid_len == 0 {
                        continue;
                    }
                    scratch[..valid_len].copy_from_slice(&chunk[..valid_len]);
                    let _ = exec.transform(&scratch[..valid_len], &mut chunk[..valid_len]);
                }
            }
            Self::GrayAlphaToRgba(exec) => {
                let mut scratch = [0u8; CHUNK_PIXELS * 2];
                for chunk in rgba.chunks_mut(CHUNK_PIXELS * 4) {
                    let pixels = chunk.len() / 4;
                    if pixels == 0 {
                        continue;
                    }
                    for (i, px) in chunk[..pixels * 4].as_chunks::<4>().0.iter().enumerate() {
                        scratch[i * 2] = px[0];
                        scratch[i * 2 + 1] = px[3];
                    }
                    let _ = exec.transform(&scratch[..pixels * 2], &mut chunk[..pixels * 4]);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum CacheSourceKey {
    Srgb,
    Icc(ProfileFingerprint),
    Cicp(CicpColorInfo),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct TransformCacheKey {
    src: CacheSourceKey,
    dst: ProfileFingerprint,
}

struct TransformCacheEntry {
    key: TransformCacheKey,
    transform: CompiledRgbaTransform,
}

fn transform_cache() -> &'static Mutex<VecDeque<TransformCacheEntry>> {
    static CACHE: OnceLock<Mutex<VecDeque<TransformCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(TRANSFORM_CACHE_CAPACITY)))
}

fn cache_lookup(key: TransformCacheKey) -> Option<CompiledRgbaTransform> {
    let mut cache = transform_cache().lock().unwrap_or_else(|e| e.into_inner());
    let pos = cache.iter().position(|e| e.key == key)?;
    let entry = cache.remove(pos)?;
    let transform = entry.transform.clone();
    cache.push_front(entry);
    Some(transform)
}

fn cache_insert(key: TransformCacheKey, transform: CompiledRgbaTransform) {
    let mut cache = transform_cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pos) = cache.iter().position(|e| e.key == key) {
        cache.remove(pos);
    }
    if cache.len() >= TRANSFORM_CACHE_CAPACITY {
        cache.pop_back();
    }
    cache.push_front(TransformCacheEntry { key, transform });
}

fn compile_srgb_to_target(target: &OutputColorProfile) -> CompiledRgbaTransform {
    if target.is_srgb() {
        return CompiledRgbaTransform::Identity;
    }
    let key = TransformCacheKey {
        src: CacheSourceKey::Srgb,
        dst: target.fingerprint(),
    };
    if let Some(cached) = cache_lookup(key) {
        return cached;
    }
    let built = ColorProfile::new_srgb()
        .create_transform_8bit(
            Layout::Rgba,
            target.profile(),
            Layout::Rgba,
            transform_options(),
        )
        .map(CompiledRgbaTransform::RgbaToRgba)
        .unwrap_or(CompiledRgbaTransform::Identity);
    cache_insert(key, built.clone());
    built
}

/// Compiles or fetches a cached 8-bit color transform from `source` (defaulting to sRGB) into `target`.
pub fn compile_rgba_transform(
    source: Option<&SourceColorProfile>,
    target: &OutputColorProfile,
) -> CompiledRgbaTransform {
    let Some(source) = source else {
        return compile_srgb_to_target(target);
    };

    match source {
        SourceColorProfile::Icc(src_bytes) => {
            if src_bytes.is_empty() {
                return compile_srgb_to_target(target);
            }
            if target
                .raw_icc()
                .is_some_and(|dst| dst == src_bytes.as_ref())
            {
                return CompiledRgbaTransform::Identity;
            }
            let key = TransformCacheKey {
                src: CacheSourceKey::Icc(ProfileFingerprint::from_bytes(src_bytes)),
                dst: target.fingerprint(),
            };
            if let Some(cached) = cache_lookup(key) {
                return cached;
            }
            let built = build_icc_rgba_transform(src_bytes, target);
            cache_insert(key, built.clone());
            built
        }
        SourceColorProfile::Cicp(cicp) => {
            if cicp.is_srgb() {
                return compile_srgb_to_target(target);
            }
            let key = TransformCacheKey {
                src: CacheSourceKey::Cicp(*cicp),
                dst: target.fingerprint(),
            };
            if let Some(cached) = cache_lookup(key) {
                return cached;
            }
            let built = cicp
                .to_moxcms_profile()
                .and_then(|src_profile| {
                    src_profile
                        .create_transform_8bit(
                            Layout::Rgba,
                            target.profile(),
                            Layout::Rgba,
                            transform_options(),
                        )
                        .ok()
                })
                .map(CompiledRgbaTransform::RgbaToRgba)
                .unwrap_or_else(|| compile_srgb_to_target(target));
            cache_insert(key, built.clone());
            built
        }
    }
}

fn build_icc_rgba_transform(
    src_bytes: &[u8],
    target: &OutputColorProfile,
) -> CompiledRgbaTransform {
    let Ok(src_profile) = ColorProfile::new_from_slice(src_bytes) else {
        return compile_srgb_to_target(target);
    };

    if is_standard_srgb_profile(&src_profile) {
        return compile_srgb_to_target(target);
    }

    match src_profile.color_space {
        DataColorSpace::Rgb => src_profile
            .create_transform_8bit(
                Layout::Rgba,
                target.profile(),
                Layout::Rgba,
                transform_options(),
            )
            .map(CompiledRgbaTransform::RgbaToRgba)
            .unwrap_or_else(|_| compile_srgb_to_target(target)),
        DataColorSpace::Gray => src_profile
            .create_transform_8bit(
                Layout::GrayAlpha,
                target.profile(),
                Layout::Rgba,
                transform_options(),
            )
            .map(CompiledRgbaTransform::GrayAlphaToRgba)
            .unwrap_or_else(|_| compile_srgb_to_target(target)),
        // Already-RGB buffers (e.g. CMYK JPEG pre-converted to RGB by the decoder) must not be
        // interpreted as raw CMYK ink channels; raw CMYK inputs use `convert_cmyk8_to_rgba`.
        _ => compile_srgb_to_target(target),
    }
}

/// Converts raw 8-bit `CMYK` pixels (`4` bytes/pixel) into `RGBA8` in `target` color space.
pub fn convert_cmyk8_to_rgba(
    cmyk: &[u8],
    icc_bytes: Option<&[u8]>,
    target: &OutputColorProfile,
) -> Vec<u8> {
    let valid_len = cmyk.len() & !3;
    let mut rgba = vec![255u8; valid_len];
    if valid_len == 0 {
        return rgba;
    }

    if let Some(src_bytes) = icc_bytes
        && let Ok(src_profile) = ColorProfile::new_from_slice(src_bytes)
        && src_profile.color_space == DataColorSpace::Cmyk
        && let Ok(exec) = src_profile.create_transform_8bit(
            Layout::Rgba,
            target.profile(),
            Layout::Rgba,
            transform_options(),
        )
        && exec.transform(&cmyk[..valid_len], &mut rgba).is_ok()
    {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
        return rgba;
    }

    for (src, dst) in cmyk[..valid_len]
        .as_chunks::<4>()
        .0
        .iter()
        .zip(rgba.as_chunks_mut::<4>().0.iter_mut())
    {
        let inv_k = 255 - u16::from(src[3]);
        dst[0] = ((u16::from(255 - src[0]) * inv_k + 127) / 255) as u8;
        dst[1] = ((u16::from(255 - src[1]) * inv_k + 127) / 255) as u8;
        dst[2] = ((u16::from(255 - src[2]) * inv_k + 127) / 255) as u8;
        dst[3] = 255;
    }
    compile_srgb_to_target(target).apply_in_place(&mut rgba);
    rgba
}

/// Converts display-referred `RGBA8` pixels from `from_target` back to standard sRGB for export.
pub fn convert_rgba_to_srgb_in_place(rgba: &mut [u8], from_target: &OutputColorProfile) {
    if from_target.is_srgb() {
        return;
    }
    let Some(raw) = from_target.raw_icc() else {
        return;
    };
    let source = SourceColorProfile::Icc(Arc::from(raw));
    let transform = compile_rgba_transform(Some(&source), &OutputColorProfile::srgb());
    transform.apply_in_place(rgba);
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::Arc;
    use std::time::Duration;

    use moxcms::{ColorProfile, LocalizableString, ProfileText};

    use super::{
        OutputColorProfile, SourceColorProfile, compile_rgba_transform,
        convert_rgba_to_srgb_in_place, is_standard_srgb_profile,
    };
    use crate::codec::{decode_bytes, decode_bytes_with_limit, decode_bytes_with_profile};

    fn make_channel_swapped_srgb_icc() -> Vec<u8> {
        let mut prof = ColorProfile::new_srgb();
        std::mem::swap(&mut prof.red_colorant, &mut prof.blue_colorant);
        prof.cicp = None;
        prof.description = Some(ProfileText::Localizable(vec![LocalizableString::new(
            "en".to_owned(),
            "US".to_owned(),
            "Swapped RB Test".to_owned(),
        )]));
        prof.encode().expect("encode swapped RB ICC")
    }

    fn encode_png_with_icc(width: u32, height: u32, rgba: &[u8], icc: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(Cursor::new(&mut out), width, height);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder.write_header().expect("png header");
            let mut iccp_data = b"TestICC\0\x00".to_vec();
            let compressed = compress_zlib(icc);
            iccp_data.extend_from_slice(&compressed);
            writer
                .write_chunk(png::chunk::iCCP, &iccp_data)
                .expect("write iCCP");
            writer.write_image_data(rgba).expect("write png pixels");
        }
        out
    }

    fn compress_zlib(data: &[u8]) -> Vec<u8> {
        // Store-only RFC 1950 zlib stream (no external deflate dependency needed for tests).
        let mut out = vec![0x78, 0x01];
        let chunks: Vec<&[u8]> = if data.is_empty() {
            vec![&[]]
        } else {
            data.chunks(65_535).collect()
        };
        for (idx, chunk) in chunks.iter().enumerate() {
            let is_final = u8::from(idx + 1 == chunks.len());
            out.push(is_final);
            let len = chunk.len() as u16;
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(!len).to_le_bytes());
            out.extend_from_slice(chunk);
        }
        let mut s1: u32 = 1;
        let mut s2: u32 = 0;
        for &b in data {
            s1 = (s1 + u32::from(b)) % 65_521;
            s2 = (s2 + s1) % 65_521;
        }
        let adler = (s2 << 16) | s1;
        out.extend_from_slice(&adler.to_be_bytes());
        out
    }

    fn inject_jpeg_app2_icc(jpeg: &[u8], icc: &[u8]) -> Vec<u8> {
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
        let mut out = Vec::with_capacity(jpeg.len() + icc.len() + 32);
        out.extend_from_slice(&jpeg[..2]);
        let mut payload = b"ICC_PROFILE\0\x01\x01".to_vec();
        payload.extend_from_slice(icc);
        out.extend_from_slice(&[0xFF, 0xE2]);
        out.extend_from_slice(&((payload.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&payload);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    #[test]
    fn srgb_identity_fast_path_and_wide_gamut_detection() {
        let srgb = ColorProfile::new_srgb();
        assert!(is_standard_srgb_profile(&srgb));
        assert!(!is_standard_srgb_profile(&ColorProfile::new_display_p3()));
        assert!(!is_standard_srgb_profile(&ColorProfile::new_adobe_rgb()));

        let srgb_bytes = srgb.encode().expect("encode sRGB ICC");
        let src = SourceColorProfile::Icc(Arc::from(srgb_bytes));
        let transform = compile_rgba_transform(Some(&src), &OutputColorProfile::srgb());
        assert!(transform.is_identity());

        let swapped_src = SourceColorProfile::Icc(Arc::from(make_channel_swapped_srgb_icc()));
        let swapped_tx = compile_rgba_transform(Some(&swapped_src), &OutputColorProfile::srgb());
        assert!(!swapped_tx.is_identity());
    }

    #[test]
    fn display_p3_and_adobe_rgb_transform_into_srgb_preserving_alpha() {
        let p3_bytes = ColorProfile::new_display_p3().encode().expect("encode P3");
        let p3_src = SourceColorProfile::Icc(Arc::from(p3_bytes));
        let p3_tx = compile_rgba_transform(Some(&p3_src), &OutputColorProfile::srgb());

        // Mid-saturated P3 green (60, 200, 60) maps to a noticeably higher sRGB green / lower red.
        let mut p3_px = [60u8, 200, 60, 123];
        p3_tx.apply_in_place(&mut p3_px);
        assert_eq!(p3_px[3], 123, "alpha must be preserved");
        assert!(
            p3_px[0] < 50,
            "expected P3 green to reduce R in sRGB: {p3_px:?}"
        );
        assert!(p3_px[1] >= 198, "expected strong G in sRGB: {p3_px:?}");

        let adobe_bytes = ColorProfile::new_adobe_rgb()
            .encode()
            .expect("encode Adobe RGB");
        let adobe_src = SourceColorProfile::Icc(Arc::from(adobe_bytes));
        let adobe_tx = compile_rgba_transform(Some(&adobe_src), &OutputColorProfile::srgb());
        let mut adobe_px = [80u8, 200, 80, 200];
        adobe_tx.apply_in_place(&mut adobe_px);
        assert_eq!(adobe_px[3], 200, "alpha must be preserved");
        assert!(
            adobe_px[0] < 55,
            "expected Adobe RGB green to shift R lower in sRGB: {adobe_px:?}"
        );
    }

    #[test]
    fn png_and_jpeg_embedded_swapped_icc_transform_and_preserve_metadata() {
        let swapped_icc = make_channel_swapped_srgb_icc();

        // PNG with embedded swapped RB ICC profile: pure red (240, 20, 10, 180) -> blue-dominant.
        let png_bytes = encode_png_with_icc(1, 1, &[240, 20, 10, 180], &swapped_icc);
        let decoded_png = decode_bytes(&png_bytes, Some("png")).expect("decode PNG with ICC");
        assert_eq!(
            decoded_png.metadata.icc_profile.as_deref(),
            Some("Swapped RB Test")
        );
        let px = &decoded_png.frames[0].rgba[0..4];
        assert!(
            px[2] > 220 && px[0] < 40,
            "expected R/B swap in PNG: {px:?}"
        );
        assert_eq!(px[3], 180, "PNG alpha must be preserved");

        // JPEG with embedded APP2 swapped RB ICC profile.
        let mut raw_jpg = Vec::new();
        let img = image::RgbImage::from_pixel(4, 4, image::Rgb([240, 20, 10]));
        image::DynamicImage::ImageRgb8(img)
            .write_to(&mut Cursor::new(&mut raw_jpg), image::ImageFormat::Jpeg)
            .expect("encode jpeg");
        let icc_jpg = inject_jpeg_app2_icc(&raw_jpg, &swapped_icc);
        let decoded_jpg = decode_bytes(&icc_jpg, Some("jpg")).expect("decode JPEG with ICC");
        assert_eq!(
            decoded_jpg.metadata.icc_profile.as_deref(),
            Some("Swapped RB Test")
        );
        let jpx = &decoded_jpg.frames[0].rgba[0..4];
        assert!(
            jpx[2] > 200 && jpx[0] < 50,
            "expected R/B swap in JPEG: {jpx:?}"
        );
    }

    #[test]
    fn malformed_icc_falls_back_safely_without_failing_decode() {
        let garbage_icc = b"not a valid icc profile at all 12345";
        let png_bytes = encode_png_with_icc(1, 1, &[120, 140, 160, 255], garbage_icc);
        let decoded = decode_bytes(&png_bytes, Some("png")).expect("malformed ICC must not fail");
        assert_eq!(&decoded.frames[0].rgba[0..4], &[120, 140, 160, 255]);
        assert!(decoded.metadata.icc_profile.is_some());
    }

    #[test]
    fn gray_icc_profile_transforms_and_preserves_alpha() {
        let gray_icc = ColorProfile::new_gray_with_gamma(1.0)
            .encode()
            .expect("encode linear gray ICC");
        let src = SourceColorProfile::Icc(Arc::from(gray_icc));
        let tx = compile_rgba_transform(Some(&src), &OutputColorProfile::srgb());
        // Linear 0.5 (128/255) encoded into sRGB should brighten to ~188.
        let mut px = [128u8, 128, 128, 77];
        tx.apply_in_place(&mut px);
        assert_eq!(px[3], 77, "gray alpha must be preserved");
        assert!(
            px[0] > 175 && px[0] < 200 && px[0] == px[1] && px[1] == px[2],
            "expected linear gray 128 -> sRGB ~188: {px:?}"
        );
    }

    #[test]
    fn non_srgb_monitor_target_transforms_untagged_and_roundtrips_for_export() {
        let p3_bytes = ColorProfile::new_display_p3().encode().expect("encode P3");
        let monitor_target =
            OutputColorProfile::from_icc_bytes(&p3_bytes).expect("parse P3 monitor target");
        assert!(!monitor_target.is_srgb());

        let mut png_bytes = Vec::new();
        let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([220, 40, 40, 255]));
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut Cursor::new(&mut png_bytes), image::ImageFormat::Png)
            .expect("encode untagged sRGB PNG");

        let decoded = decode_bytes_with_profile(&png_bytes, Some("png"), &monitor_target)
            .expect("decode untagged PNG for P3 monitor");
        assert_eq!(decoded.color_target, monitor_target);
        let mut display_px = decoded.frames[0].rgba[0..4].to_vec();
        // sRGB red mapped into wider Display P3 gamut has noticeably lower R and higher G.
        assert!(
            display_px[0] < 210 && display_px[1] > 45,
            "expected sRGB -> P3 gamut compression: {display_px:?}"
        );

        // Converting back to sRGB for untagged export restores the original color closely.
        convert_rgba_to_srgb_in_place(&mut display_px, &decoded.color_target);
        assert!(
            (i16::from(display_px[0]) - 220).abs() <= 4
                && (i16::from(display_px[1]) - 40).abs() <= 4
                && (i16::from(display_px[2]) - 40).abs() <= 4,
            "expected P3 -> sRGB export roundtrip near [220, 40, 40]: {display_px:?}"
        );
    }

    #[test]
    fn streamed_apng_applies_embedded_icc_to_every_frame() {
        let swapped_icc = make_channel_swapped_srgb_icc();
        let mut apng_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(Cursor::new(&mut apng_bytes), 4, 4);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_animated(3, 0).expect("set animated");
            encoder.set_frame_delay(1, 10).expect("set delay");
            let mut writer = encoder.write_header().expect("write apng header");
            let mut iccp_data = b"TestICC\0\x00".to_vec();
            iccp_data.extend_from_slice(&compress_zlib(&swapped_icc));
            writer
                .write_chunk(png::chunk::iCCP, &iccp_data)
                .expect("write apng iCCP");
            for r in [240u8, 220, 200] {
                let frame = [r, 15, 10, 255].repeat(16);
                writer.write_image_data(&frame).expect("write apng frame");
            }
        }

        // 4x4 RGBA = 64 bytes/frame; 100-byte limit forces streaming after frame 0.
        let decoded =
            decode_bytes_with_limit(&apng_bytes, Some("png"), 100).expect("decode streamed APNG");
        let f0 = &decoded.frames[0].rgba[0..4];
        assert!(
            f0[2] > 220 && f0[0] < 35,
            "frame 0 should be swapped: {f0:?}"
        );

        let spec = decoded.stream.expect("APNG should stream");
        let player = crate::codec::stream::AnimationStreamPlayer::with_window_budget(
            spec,
            Arc::clone(&decoded.frames[0]),
            512,
            Arc::new(|| {}),
        );
        player.set_cursor(2, false);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        let f2 = loop {
            if let Some(f) = player.get_frame(2) {
                break f;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for streamed APNG frame 2"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        let px2 = &f2.rgba[0..4];
        assert!(
            px2[2] > 185 && px2[0] < 35,
            "streamed frame 2 should also be ICC-transformed: {px2:?}"
        );
    }

    #[test]
    fn os_monitor_icc_query_and_fallback_are_safe() {
        let monitor = crate::platform::query_monitor_icc_profile(None);
        let resolved = OutputColorProfile::from_monitor(monitor.as_ref());
        // Regardless of host monitor configuration, resolving always yields a usable RGB profile.
        let mut px = [100u8, 150, 200, 255];
        compile_rgba_transform(None, &resolved).apply_in_place(&mut px);
        assert_eq!(px[3], 255);
    }
}
