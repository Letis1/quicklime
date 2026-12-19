use std::fmt;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use image::codecs::png::PngEncoder;
use image::{ColorType, ImageEncoder};

use super::{EntryId, EntryMeta, EntryRevision, EntrySummary, ImageSource, SourceError};

static NEXT_MEMORY_SOURCE_ID: AtomicU64 = AtomicU64::new(1);

enum MemoryPayload {
    Encoded(Vec<u8>),
    LazyRgba {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
}

/// Single-image in-memory `ImageSource` used for clipboard pastes and synthetic buffers.
pub struct MemorySource {
    memory_id: u64,
    label: String,
    name: String,
    extension: Option<String>,
    byte_hint: u64,
    payload: Mutex<MemoryPayload>,
}

impl fmt::Debug for MemorySource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemorySource")
            .field("memory_id", &self.memory_id)
            .field("label", &self.label)
            .field("name", &self.name)
            .field("extension", &self.extension)
            .field("byte_hint", &self.byte_hint)
            .finish()
    }
}

impl MemorySource {
    /// Creates an in-memory image source from already encoded image bytes (such as PNG).
    pub fn from_encoded(
        label: impl Into<String>,
        name: impl Into<String>,
        extension: Option<String>,
        bytes: Vec<u8>,
    ) -> Self {
        let byte_hint = bytes.len() as u64;
        Self {
            memory_id: NEXT_MEMORY_SOURCE_ID.fetch_add(1, Ordering::Relaxed),
            label: label.into(),
            name: name.into(),
            extension,
            byte_hint,
            payload: Mutex::new(MemoryPayload::Encoded(bytes)),
        }
    }

    /// Creates a lazy PNG-backed source from `RGBA8` pixels without encoding upfront.
    pub fn from_rgba_buffer(
        label: impl Into<String>,
        name: impl Into<String>,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    ) -> Self {
        let byte_hint = rgba.len() as u64;
        Self {
            memory_id: NEXT_MEMORY_SOURCE_ID.fetch_add(1, Ordering::Relaxed),
            label: label.into(),
            name: name.into(),
            extension: Some("png".to_string()),
            byte_hint,
            payload: Mutex::new(MemoryPayload::LazyRgba {
                width,
                height,
                rgba,
            }),
        }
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
        let guard = self.payload.lock().expect("memory source mutex poisoned");
        let size = match &*guard {
            MemoryPayload::Encoded(bytes) => bytes.len() as u64,
            MemoryPayload::LazyRgba { .. } => self.byte_hint,
        };
        Some(EntryMeta {
            display_name: self.name.clone(),
            full_label: format!("{} / {}", self.label, self.name),
            byte_size: Some(size),
            extension: self.extension.clone(),
        })
    }

    fn read_bytes(&self, index: usize) -> Result<Vec<u8>, SourceError> {
        if index != 0 {
            return Err(SourceError::Other(format!(
                "entry index {index} out of bounds"
            )));
        }
        let mut guard = self.payload.lock().expect("memory source mutex poisoned");
        match &*guard {
            MemoryPayload::Encoded(bytes) => Ok(bytes.clone()),
            MemoryPayload::LazyRgba {
                width,
                height,
                rgba,
            } => {
                let expected = (*width as usize)
                    .checked_mul(*height as usize)
                    .and_then(|px| px.checked_mul(4))
                    .ok_or_else(|| {
                        SourceError::Other("clipboard image dimensions overflow".to_string())
                    })?;
                if rgba.len() < expected {
                    return Err(SourceError::Other(format!(
                        "clipboard image buffer too small ({} < {expected})",
                        rgba.len()
                    )));
                }
                let mut png_bytes = Vec::new();
                let encoder = PngEncoder::new(Cursor::new(&mut png_bytes));
                encoder
                    .write_image(&rgba[..expected], *width, *height, ColorType::Rgba8.into())
                    .map_err(|err| {
                        SourceError::Other(format!(
                            "failed to encode clipboard image as PNG: {err}"
                        ))
                    })?;
                *guard = MemoryPayload::Encoded(png_bytes.clone());
                Ok(png_bytes)
            }
        }
    }

    fn entry_path(&self, _index: usize) -> Option<PathBuf> {
        None
    }

    fn entry_id(&self, index: usize) -> Option<EntryId> {
        (index == 0).then_some(EntryId::Memory(self.memory_id))
    }

    fn entry_revision(&self, index: usize) -> EntryRevision {
        if index == 0 {
            EntryRevision {
                byte_size: self.byte_hint,
                modified: None,
            }
        } else {
            EntryRevision::default()
        }
    }

    fn entry_summaries(&self) -> Vec<EntrySummary> {
        vec![EntrySummary {
            display_path: self.name.clone(),
            byte_size: Some(self.byte_hint),
        }]
    }
}
