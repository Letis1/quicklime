use std::io::Cursor;
use std::path::PathBuf;

use image::codecs::png::PngEncoder;
use image::{ColorType, ImageEncoder};

use super::{EntryMeta, EntrySummary, ImageSource, SourceError};

/// Single-image in-memory `ImageSource` used for clipboard pastes and synthetic buffers.
pub struct MemorySource {
    label: String,
    name: String,
    extension: Option<String>,
    bytes: Vec<u8>,
}

impl MemorySource {
    /// Creates an in-memory image source from already encoded image bytes (such as PNG).
    pub fn from_encoded(
        label: impl Into<String>,
        name: impl Into<String>,
        extension: Option<String>,
        bytes: Vec<u8>,
    ) -> Self {
        Self {
            label: label.into(),
            name: name.into(),
            extension,
            bytes,
        }
    }

    /// Encodes tightly packed `RGBA8` pixels as PNG into a single-entry `MemorySource`.
    pub fn from_rgba(
        label: impl Into<String>,
        name: impl Into<String>,
        width: u32,
        height: u32,
        rgba: &[u8],
    ) -> Result<Self, String> {
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "clipboard image dimensions overflow".to_string())?;
        if rgba.len() < expected {
            return Err(format!(
                "clipboard image buffer too small ({} < {expected})",
                rgba.len()
            ));
        }

        let mut png_bytes = Vec::new();
        let encoder = PngEncoder::new(Cursor::new(&mut png_bytes));
        encoder
            .write_image(&rgba[..expected], width, height, ColorType::Rgba8.into())
            .map_err(|err| format!("failed to encode clipboard image as PNG: {err}"))?;
        Ok(Self::from_encoded(
            label,
            name,
            Some("png".to_string()),
            png_bytes,
        ))
    }
}

impl ImageSource for MemorySource {
    fn source_label(&self) -> &str {
        &self.label
    }

    fn len(&self) -> usize {
        1
    }

    fn entry_meta(&self, index: usize) -> Option<EntryMeta> {
        if index != 0 {
            return None;
        }
        Some(EntryMeta {
            display_name: self.name.clone(),
            full_label: format!("{} / {}", self.label, self.name),
            byte_size: Some(self.bytes.len() as u64),
            extension: self.extension.clone(),
        })
    }

    fn read_bytes(&self, index: usize) -> Result<Vec<u8>, SourceError> {
        if index != 0 {
            return Err(SourceError::Other(format!(
                "entry index {index} out of bounds"
            )));
        }
        Ok(self.bytes.clone())
    }

    fn entry_path(&self, _index: usize) -> Option<PathBuf> {
        None
    }

    fn entry_summaries(&self) -> Vec<EntrySummary> {
        vec![EntrySummary {
            display_path: self.name.clone(),
            byte_size: Some(self.bytes.len() as u64),
        }]
    }
}
