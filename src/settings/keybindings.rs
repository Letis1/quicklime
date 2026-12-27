use std::collections::BTreeMap;
use std::fmt;

use winit::event::KeyEvent;
use winit::keyboard::{Key, KeyCode, PhysicalKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

/// Logical grouping for displaying shortcuts in the Preferences editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShortcutCategory {
    Navigation,
    View,
    File,
    Edit,
    Playback,
}

impl ShortcutCategory {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Navigation => "Navigation",
            Self::View => "View & Panels",
            Self::File => "File & System",
            Self::Edit => "Edit & Filters",
            Self::Playback => "Playback",
        }
    }
}

/// Every user-rebindable application shortcut action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ShortcutAction {
    // Navigation
    NextImage,
    PrevImage,
    FirstImage,
    LastImage,
    // View & Panels
    ZoomIn,
    ZoomOut,
    ZoomShrinkToFit,
    ZoomFitWindow,
    ZoomActual,
    ToggleSmooth,
    ToggleFullscreen,
    ToggleFilesSidebar,
    ToggleInfoPanel,
    ToggleQrReader,
    // File & System
    OpenFile,
    Save,
    SaveAs,
    CopyImage,
    PasteImage,
    Rename,
    DeleteToRecycleBin,
    DeletePermanently,
    RevealInExplorer,
    Print,
    OpenSettings,
    // Edit & Filters
    CropMode,
    CensorMode,
    AdjustMode,
    RotateCw,
    RotateCcw,
    FlipHorizontal,
    FlipVertical,
    Resize,
    Monochrome,
    QuickNegative,
    QuickAutoContrast,
    QuickAutoLevels,
    Undo,
    Redo,
    // Playback
    PlayPause,
    StepFramePrev,
    StepFrameNext,
    VideoMute,
    VideoSeekForward,
    VideoSeekBackward,
    VideoVolumeUp,
    VideoVolumeDown,
}

impl ShortcutAction {
    pub const ALL: &[Self] = &[
        Self::NextImage,
        Self::PrevImage,
        Self::FirstImage,
        Self::LastImage,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::ZoomShrinkToFit,
        Self::ZoomFitWindow,
        Self::ZoomActual,
        Self::ToggleSmooth,
        Self::ToggleFullscreen,
        Self::ToggleFilesSidebar,
        Self::ToggleInfoPanel,
        Self::ToggleQrReader,
        Self::OpenFile,
        Self::Save,
        Self::SaveAs,
        Self::CopyImage,
        Self::PasteImage,
        Self::Rename,
        Self::DeleteToRecycleBin,
        Self::DeletePermanently,
        Self::RevealInExplorer,
        Self::Print,
        Self::OpenSettings,
        Self::CropMode,
        Self::CensorMode,
        Self::AdjustMode,
        Self::RotateCw,
        Self::RotateCcw,
        Self::FlipHorizontal,
        Self::FlipVertical,
        Self::Resize,
        Self::Monochrome,
        Self::QuickNegative,
        Self::QuickAutoContrast,
        Self::QuickAutoLevels,
        Self::Undo,
        Self::Redo,
        Self::PlayPause,
        Self::StepFramePrev,
        Self::StepFrameNext,
        Self::VideoMute,
        Self::VideoSeekForward,
        Self::VideoSeekBackward,
        Self::VideoVolumeUp,
        Self::VideoVolumeDown,
    ];

    /// Stable TOML key identifier under `[keybindings]`.
    pub const fn id(self) -> &'static str {
        match self {
            Self::NextImage => "next_image",
            Self::PrevImage => "prev_image",
            Self::FirstImage => "first_image",
            Self::LastImage => "last_image",
            Self::ZoomIn => "zoom_in",
            Self::ZoomOut => "zoom_out",
            Self::ZoomShrinkToFit => "zoom_shrink_to_fit",
            Self::ZoomFitWindow => "zoom_fit_window",
            Self::ZoomActual => "zoom_actual",
            Self::ToggleSmooth => "toggle_smooth",
            Self::ToggleFullscreen => "toggle_fullscreen",
            Self::ToggleFilesSidebar => "toggle_files_sidebar",
            Self::ToggleInfoPanel => "toggle_info_panel",
            Self::ToggleQrReader => "toggle_qr_reader",
            Self::OpenFile => "open_file",
            Self::Save => "save",
            Self::SaveAs => "save_as",
            Self::CopyImage => "copy_image",
            Self::PasteImage => "paste_image",
            Self::Rename => "rename",
            Self::DeleteToRecycleBin => "delete_to_recycle_bin",
            Self::DeletePermanently => "delete_permanently",
            Self::RevealInExplorer => "reveal_in_explorer",
            Self::Print => "print",
            Self::OpenSettings => "open_settings",
            Self::CropMode => "crop_mode",
            Self::CensorMode => "censor_mode",
            Self::AdjustMode => "adjust_mode",
            Self::RotateCw => "rotate_cw",
            Self::RotateCcw => "rotate_ccw",
            Self::FlipHorizontal => "flip_horizontal",
            Self::FlipVertical => "flip_vertical",
            Self::Resize => "resize",
            Self::Monochrome => "monochrome",
            Self::QuickNegative => "quick_negative",
            Self::QuickAutoContrast => "quick_auto_contrast",
            Self::QuickAutoLevels => "quick_auto_levels",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::PlayPause => "play_pause",
            Self::StepFramePrev => "step_frame_prev",
            Self::StepFrameNext => "step_frame_next",
            Self::VideoMute => "video_mute",
            Self::VideoSeekForward => "video_seek_forward",
            Self::VideoSeekBackward => "video_seek_backward",
            Self::VideoVolumeUp => "video_volume_up",
            Self::VideoVolumeDown => "video_volume_down",
        }
    }

    /// Parses a TOML key identifier into a [`ShortcutAction`].
    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|a| a.id() == id)
    }

    /// Human-readable action name displayed in the Shortcuts editor.
    pub const fn label(self) -> &'static str {
        match self {
            Self::NextImage => "Next Image",
            Self::PrevImage => "Previous Image",
            Self::FirstImage => "First Image",
            Self::LastImage => "Last Image",
            Self::ZoomIn => "Zoom In",
            Self::ZoomOut => "Zoom Out",
            Self::ZoomShrinkToFit => "Shrink to Fit",
            Self::ZoomFitWindow => "Fit to Window",
            Self::ZoomActual => "Actual Size (1:1)",
            Self::ToggleSmooth => "Toggle Smooth Scaling",
            Self::ToggleFullscreen => "Toggle Fullscreen",
            Self::ToggleFilesSidebar => "Toggle Files Sidebar",
            Self::ToggleInfoPanel => "Toggle Info Panel",
            Self::ToggleQrReader => "Scan QR Codes",
            Self::OpenFile => "Open File...",
            Self::Save => "Save",
            Self::SaveAs => "Save As...",
            Self::CopyImage => "Copy Image",
            Self::PasteImage => "Paste from Clipboard",
            Self::Rename => "Rename File...",
            Self::DeleteToRecycleBin => "Delete to Recycle Bin",
            Self::DeletePermanently => "Delete Permanently...",
            Self::RevealInExplorer => "Reveal in Explorer",
            Self::Print => "Print...",
            Self::OpenSettings => "Settings...",
            Self::CropMode => "Crop & Transform",
            Self::CensorMode => "Censor (Blur / Pixelate)",
            Self::AdjustMode => "Adjust & Filters",
            Self::RotateCw => "Rotate 90° Right",
            Self::RotateCcw => "Rotate 90° Left",
            Self::FlipHorizontal => "Flip Horizontal",
            Self::FlipVertical => "Flip Vertical",
            Self::Resize => "Resize Image...",
            Self::Monochrome => "Monochrome",
            Self::QuickNegative => "Negative (Invert)",
            Self::QuickAutoContrast => "Auto Contrast",
            Self::QuickAutoLevels => "Auto Levels",
            Self::Undo => "Undo / Restore Deleted",
            Self::Redo => "Redo Edit",
            Self::PlayPause => "Play / Pause",
            Self::StepFramePrev => "Previous Frame / Page",
            Self::StepFrameNext => "Next Frame / Page",
            Self::VideoMute => "Mute / Unmute Video",
            Self::VideoSeekForward => "Video Seek +5s",
            Self::VideoSeekBackward => "Video Seek -5s",
            Self::VideoVolumeUp => "Video Volume Up",
            Self::VideoVolumeDown => "Video Volume Down",
        }
    }

    pub const fn category(self) -> ShortcutCategory {
        match self {
            Self::NextImage | Self::PrevImage | Self::FirstImage | Self::LastImage => {
                ShortcutCategory::Navigation
            }
            Self::ZoomIn
            | Self::ZoomOut
            | Self::ZoomShrinkToFit
            | Self::ZoomFitWindow
            | Self::ZoomActual
            | Self::ToggleSmooth
            | Self::ToggleFullscreen
            | Self::ToggleFilesSidebar
            | Self::ToggleInfoPanel
            | Self::ToggleQrReader => ShortcutCategory::View,
            Self::OpenFile
            | Self::Save
            | Self::SaveAs
            | Self::CopyImage
            | Self::PasteImage
            | Self::Rename
            | Self::DeleteToRecycleBin
            | Self::DeletePermanently
            | Self::RevealInExplorer
            | Self::Print
            | Self::OpenSettings => ShortcutCategory::File,
            Self::CropMode
            | Self::CensorMode
            | Self::AdjustMode
            | Self::RotateCw
            | Self::RotateCcw
            | Self::FlipHorizontal
            | Self::FlipVertical
            | Self::Resize
            | Self::Monochrome
            | Self::QuickNegative
            | Self::QuickAutoContrast
            | Self::QuickAutoLevels
            | Self::Undo
            | Self::Redo => ShortcutCategory::Edit,
            Self::PlayPause
            | Self::StepFramePrev
            | Self::StepFrameNext
            | Self::VideoMute
            | Self::VideoSeekForward
            | Self::VideoSeekBackward
            | Self::VideoVolumeUp
            | Self::VideoVolumeDown => ShortcutCategory::Playback,
        }
    }

    /// Returns true when holding the key down should repeatedly trigger this action.
    pub const fn allows_repeat(self) -> bool {
        matches!(
            self,
            Self::NextImage
                | Self::PrevImage
                | Self::ZoomIn
                | Self::ZoomOut
                | Self::StepFramePrev
                | Self::StepFrameNext
                | Self::VideoSeekForward
                | Self::VideoSeekBackward
                | Self::VideoVolumeUp
                | Self::VideoVolumeDown
        )
    }

    /// Returns true when this action only applies while a video player is active.
    pub const fn is_video_only(self) -> bool {
        matches!(
            self,
            Self::VideoMute
                | Self::VideoSeekForward
                | Self::VideoSeekBackward
                | Self::VideoVolumeUp
                | Self::VideoVolumeDown
        )
    }

    /// Built-in default bindings for this action (primary binding first).
    pub const fn default_bindings(self) -> &'static [KeyBinding] {
        use KeyToken as K;
        macro_rules! keys {
            ($($b:expr),* $(,)?) => {
                const { &[$($b),*] }
            };
        }
        match self {
            Self::NextImage => keys![
                KeyBinding::plain(K::ArrowRight),
                KeyBinding::plain(K::Space),
                KeyBinding::plain(K::PageDown),
            ],
            Self::PrevImage => keys![
                KeyBinding::plain(K::ArrowLeft),
                KeyBinding::plain(K::Backspace),
                KeyBinding::plain(K::PageUp),
            ],
            Self::FirstImage => keys![KeyBinding::plain(K::Home)],
            Self::LastImage => keys![KeyBinding::plain(K::End)],
            Self::ZoomIn => keys![
                KeyBinding::plain(K::Char('+')),
                KeyBinding::plain(K::Char('=')),
                KeyBinding::plain(K::NumpadAdd),
            ],
            Self::ZoomOut => keys![
                KeyBinding::plain(K::Char('-')),
                KeyBinding::plain(K::NumpadSubtract),
            ],
            Self::ZoomShrinkToFit => keys![
                KeyBinding::plain(K::Char('0')),
                KeyBinding::plain(K::Char('/')),
                KeyBinding::plain(K::NumpadDivide),
            ],
            Self::ZoomFitWindow => keys![
                KeyBinding::shift(K::Char('0')),
                KeyBinding::shift(K::NumpadDivide),
            ],
            Self::ZoomActual => keys![
                KeyBinding::plain(K::Char('1')),
                KeyBinding::plain(K::NumpadMultiply),
            ],
            Self::ToggleSmooth => keys![KeyBinding::plain(K::Char('s'))],
            Self::ToggleFullscreen => {
                keys![KeyBinding::plain(K::Char('f')), KeyBinding::plain(K::F11)]
            }
            Self::ToggleFilesSidebar => keys![KeyBinding::plain(K::Char('b'))],
            Self::ToggleInfoPanel => keys![KeyBinding::plain(K::Char('i'))],
            Self::ToggleQrReader => keys![KeyBinding::plain(K::Char('q'))],
            Self::OpenFile => keys![KeyBinding::ctrl(K::Char('o'))],
            Self::Save => keys![KeyBinding::ctrl(K::Char('s'))],
            Self::SaveAs => keys![KeyBinding::ctrl_shift(K::Char('s'))],
            Self::CopyImage => keys![KeyBinding::ctrl(K::Char('c'))],
            Self::PasteImage => keys![KeyBinding::ctrl(K::Char('v'))],
            Self::Rename => keys![KeyBinding::plain(K::F2)],
            Self::DeleteToRecycleBin => keys![KeyBinding::plain(K::Delete)],
            Self::DeletePermanently => keys![KeyBinding::shift(K::Delete)],
            Self::RevealInExplorer => keys![KeyBinding::ctrl_shift(K::Char('e'))],
            Self::Print => keys![KeyBinding::ctrl(K::Char('p'))],
            Self::OpenSettings => keys![KeyBinding::ctrl(K::Char(','))],
            Self::CropMode => keys![KeyBinding::plain(K::Char('x'))],
            Self::CensorMode => keys![KeyBinding::plain(K::Char('c'))],
            Self::AdjustMode => keys![
                KeyBinding::plain(K::Char('a')),
                KeyBinding::ctrl(K::Char('l')),
                KeyBinding::ctrl_shift(K::Char('f')),
            ],
            Self::RotateCw => keys![KeyBinding::plain(K::Char('r'))],
            Self::RotateCcw => keys![KeyBinding::plain(K::Char('l'))],
            Self::FlipHorizontal => keys![KeyBinding::plain(K::Char('h'))],
            Self::FlipVertical => keys![KeyBinding::plain(K::Char('v'))],
            Self::Resize => keys![KeyBinding::ctrl(K::Char('r'))],
            Self::Monochrome => keys![KeyBinding::plain(K::Char('g'))],
            Self::QuickNegative => keys![KeyBinding::ctrl(K::Char('i'))],
            Self::QuickAutoContrast => keys![KeyBinding::ctrl_shift(K::Char('a'))],
            Self::QuickAutoLevels => keys![KeyBinding::ctrl_shift(K::Char('l'))],
            Self::Undo => keys![KeyBinding::ctrl(K::Char('z'))],
            Self::Redo => keys![
                KeyBinding::ctrl(K::Char('y')),
                KeyBinding::ctrl_shift(K::Char('z')),
            ],
            Self::PlayPause => keys![KeyBinding::plain(K::Char('p'))],
            Self::StepFramePrev => keys![KeyBinding::plain(K::Char(','))],
            Self::StepFrameNext => keys![KeyBinding::plain(K::Char('.'))],
            Self::VideoMute => keys![KeyBinding::plain(K::Char('m'))],
            Self::VideoSeekForward => keys![KeyBinding::shift(K::ArrowRight)],
            Self::VideoSeekBackward => keys![KeyBinding::shift(K::ArrowLeft)],
            Self::VideoVolumeUp => keys![KeyBinding::plain(K::ArrowUp)],
            Self::VideoVolumeDown => keys![KeyBinding::plain(K::ArrowDown)],
        }
    }
}

/// Base key identity independent of modifier flags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum KeyToken {
    /// Layout-aware ASCII lowercase character (`a`..`z`, `0`..`9`, or punctuation).
    Char(char),
    Space,
    Enter,
    Backspace,
    Tab,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    ArrowDown,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    NumpadAdd,
    NumpadSubtract,
    NumpadMultiply,
    NumpadDivide,
}

impl KeyToken {
    fn from_physical_special(code: KeyCode) -> Option<Self> {
        match code {
            KeyCode::Space => Some(Self::Space),
            KeyCode::Enter | KeyCode::NumpadEnter => Some(Self::Enter),
            KeyCode::Backspace => Some(Self::Backspace),
            KeyCode::Tab => Some(Self::Tab),
            KeyCode::Delete => Some(Self::Delete),
            KeyCode::Insert => Some(Self::Insert),
            KeyCode::Home => Some(Self::Home),
            KeyCode::End => Some(Self::End),
            KeyCode::PageUp => Some(Self::PageUp),
            KeyCode::PageDown => Some(Self::PageDown),
            KeyCode::ArrowLeft => Some(Self::ArrowLeft),
            KeyCode::ArrowRight => Some(Self::ArrowRight),
            KeyCode::ArrowUp => Some(Self::ArrowUp),
            KeyCode::ArrowDown => Some(Self::ArrowDown),
            KeyCode::F1 => Some(Self::F1),
            KeyCode::F2 => Some(Self::F2),
            KeyCode::F3 => Some(Self::F3),
            KeyCode::F4 => Some(Self::F4),
            KeyCode::F5 => Some(Self::F5),
            KeyCode::F6 => Some(Self::F6),
            KeyCode::F7 => Some(Self::F7),
            KeyCode::F8 => Some(Self::F8),
            KeyCode::F9 => Some(Self::F9),
            KeyCode::F10 => Some(Self::F10),
            KeyCode::F11 => Some(Self::F11),
            KeyCode::F12 => Some(Self::F12),
            KeyCode::NumpadAdd => Some(Self::NumpadAdd),
            KeyCode::NumpadSubtract => Some(Self::NumpadSubtract),
            KeyCode::NumpadMultiply => Some(Self::NumpadMultiply),
            KeyCode::NumpadDivide => Some(Self::NumpadDivide),
            _ => None,
        }
    }

    fn is_supported_char(ch: char) -> bool {
        ch.is_ascii_lowercase()
            || ch.is_ascii_digit()
            || matches!(
                ch,
                '+' | '-' | '=' | '/' | ',' | '.' | '[' | ']' | ';' | '\'' | '\\' | '`'
            )
    }

    /// Formats the key token for UI labels and TOML serialization.
    pub fn display_name(self) -> String {
        match self {
            Self::Char(ch) => {
                if ch.is_ascii_lowercase() {
                    ch.to_ascii_uppercase().to_string()
                } else {
                    ch.to_string()
                }
            }
            Self::Space => "Space".to_owned(),
            Self::Enter => "Enter".to_owned(),
            Self::Backspace => "Backspace".to_owned(),
            Self::Tab => "Tab".to_owned(),
            Self::Delete => "Del".to_owned(),
            Self::Insert => "Ins".to_owned(),
            Self::Home => "Home".to_owned(),
            Self::End => "End".to_owned(),
            Self::PageUp => "PageUp".to_owned(),
            Self::PageDown => "PageDown".to_owned(),
            Self::ArrowLeft => "Left".to_owned(),
            Self::ArrowRight => "Right".to_owned(),
            Self::ArrowUp => "Up".to_owned(),
            Self::ArrowDown => "Down".to_owned(),
            Self::F1 => "F1".to_owned(),
            Self::F2 => "F2".to_owned(),
            Self::F3 => "F3".to_owned(),
            Self::F4 => "F4".to_owned(),
            Self::F5 => "F5".to_owned(),
            Self::F6 => "F6".to_owned(),
            Self::F7 => "F7".to_owned(),
            Self::F8 => "F8".to_owned(),
            Self::F9 => "F9".to_owned(),
            Self::F10 => "F10".to_owned(),
            Self::F11 => "F11".to_owned(),
            Self::F12 => "F12".to_owned(),
            Self::NumpadAdd => "Numpad+".to_owned(),
            Self::NumpadSubtract => "Numpad-".to_owned(),
            Self::NumpadMultiply => "Numpad*".to_owned(),
            Self::NumpadDivide => "Numpad/".to_owned(),
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        match lower.as_str() {
            "space" => return Some(Self::Space),
            "enter" | "return" => return Some(Self::Enter),
            "backspace" | "bksp" => return Some(Self::Backspace),
            "tab" => return Some(Self::Tab),
            "del" | "delete" => return Some(Self::Delete),
            "ins" | "insert" => return Some(Self::Insert),
            "home" => return Some(Self::Home),
            "end" => return Some(Self::End),
            "pageup" | "pgup" => return Some(Self::PageUp),
            "pagedown" | "pgdn" => return Some(Self::PageDown),
            "left" | "arrowleft" => return Some(Self::ArrowLeft),
            "right" | "arrowright" => return Some(Self::ArrowRight),
            "up" | "arrowup" => return Some(Self::ArrowUp),
            "down" | "arrowdown" => return Some(Self::ArrowDown),
            "f1" => return Some(Self::F1),
            "f2" => return Some(Self::F2),
            "f3" => return Some(Self::F3),
            "f4" => return Some(Self::F4),
            "f5" => return Some(Self::F5),
            "f6" => return Some(Self::F6),
            "f7" => return Some(Self::F7),
            "f8" => return Some(Self::F8),
            "f9" => return Some(Self::F9),
            "f10" => return Some(Self::F10),
            "f11" => return Some(Self::F11),
            "f12" => return Some(Self::F12),
            "numpad+" | "numpadadd" => return Some(Self::NumpadAdd),
            "numpad-" | "numpadsubtract" => return Some(Self::NumpadSubtract),
            "numpad*" | "numpadmultiply" => return Some(Self::NumpadMultiply),
            "numpad/" | "numpaddivide" => return Some(Self::NumpadDivide),
            "plus" => return Some(Self::Char('+')),
            "minus" => return Some(Self::Char('-')),
            "equals" => return Some(Self::Char('=')),
            "slash" => return Some(Self::Char('/')),
            "comma" => return Some(Self::Char(',')),
            "period" | "dot" => return Some(Self::Char('.')),
            _ => {}
        }
        let mut chars = lower.chars();
        let ch = chars.next()?;
        if chars.next().is_none() && Self::is_supported_char(ch) {
            Some(Self::Char(ch))
        } else {
            None
        }
    }
}

/// Modifier flags plus base key token representing one keyboard shortcut.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KeyBinding {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: KeyToken,
}

impl KeyBinding {
    pub const fn new(ctrl: bool, shift: bool, alt: bool, key: KeyToken) -> Self {
        Self {
            ctrl,
            shift,
            alt,
            key,
        }
    }

    pub const fn plain(key: KeyToken) -> Self {
        Self::new(false, false, false, key)
    }

    pub const fn ctrl(key: KeyToken) -> Self {
        Self::new(true, false, false, key)
    }

    pub const fn shift(key: KeyToken) -> Self {
        Self::new(false, true, false, key)
    }

    pub const fn ctrl_shift(key: KeyToken) -> Self {
        Self::new(true, true, false, key)
    }

    /// Parses a human-readable shortcut string such as `"Ctrl+Shift+S"`, `"+"`, `"Ctrl++"`, or `"F2"`.
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.is_empty() {
            return None;
        }
        let mut ctrl = false;
        let mut shift = false;
        let mut alt = false;
        let mut rest = s;

        loop {
            if let Some(after) = strip_prefix_ignore_ascii_case(rest, "ctrl+") {
                ctrl = true;
                rest = after;
            } else if let Some(after) = strip_prefix_ignore_ascii_case(rest, "control+") {
                ctrl = true;
                rest = after;
            } else if let Some(after) = strip_prefix_ignore_ascii_case(rest, "shift+") {
                shift = true;
                rest = after;
            } else if let Some(after) = strip_prefix_ignore_ascii_case(rest, "alt+") {
                alt = true;
                rest = after;
            } else {
                break;
            }
        }

        let key = KeyToken::parse(rest)?;
        Some(Self {
            ctrl,
            shift,
            alt,
            key,
        })
    }

    /// Captures a keyboard event into a [`KeyBinding`] for the interactive shortcut recorder.
    /// Returns `None` for bare modifier presses or unsupported keys.
    pub fn from_key_event(
        key_event: &KeyEvent,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> Option<Self> {
        let PhysicalKey::Code(code) = key_event.physical_key else {
            return None;
        };
        if matches!(
            code,
            KeyCode::ControlLeft
                | KeyCode::ControlRight
                | KeyCode::ShiftLeft
                | KeyCode::ShiftRight
                | KeyCode::AltLeft
                | KeyCode::AltRight
                | KeyCode::SuperLeft
                | KeyCode::SuperRight
                | KeyCode::Escape
        ) {
            return None;
        }

        if let Some(special) = KeyToken::from_physical_special(code) {
            return Some(Self::new(ctrl, shift, alt, special));
        }

        let (base_ch, logical_ch) =
            shortcut_chars(&key_event.key_without_modifiers(), &key_event.logical_key);

        if let Some(base) = base_ch
            && KeyToken::is_supported_char(base)
        {
            // When Shift+punctuation yields another supported punctuation (e.g. Shift+= -> '+' on US),
            // record the punctuation directly if no Ctrl/Alt modifier is held.
            if !base.is_ascii_alphanumeric()
                && shift
                && !ctrl
                && !alt
                && let Some(logical) = logical_ch
                && logical != base
                && !logical.is_ascii_alphanumeric()
                && KeyToken::is_supported_char(logical)
            {
                return Some(Self::plain(KeyToken::Char(logical)));
            }
            return Some(Self::new(ctrl, shift, alt, KeyToken::Char(base)));
        }

        if let Some(logical) = logical_ch
            && !logical.is_ascii_alphanumeric()
            && KeyToken::is_supported_char(logical)
        {
            let eff_shift = if !ctrl && !alt { false } else { shift };
            return Some(Self::new(ctrl, eff_shift, alt, KeyToken::Char(logical)));
        }

        None
    }

    fn matches_exact(
        self,
        special: Option<KeyToken>,
        base_ch: Option<char>,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> bool {
        if self.ctrl != ctrl || self.shift != shift || self.alt != alt {
            return false;
        }
        match self.key {
            KeyToken::Char(ch) => base_ch == Some(ch),
            token => special == Some(token),
        }
    }

    fn matches_shifted_punctuation(self, logical_ch: Option<char>, ctrl: bool, alt: bool) -> bool {
        if self.ctrl != ctrl || self.alt != alt || self.shift {
            return false;
        }
        match self.key {
            KeyToken::Char(ch) if !ch.is_ascii_alphanumeric() => logical_ch == Some(ch),
            _ => false,
        }
    }
}

impl fmt::Display for KeyBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.ctrl {
            f.write_str("Ctrl+")?;
        }
        if self.shift {
            f.write_str("Shift+")?;
        }
        if self.alt {
            f.write_str("Alt+")?;
        }
        f.write_str(&self.key.display_name())
    }
}

/// Customizable keyboard shortcut table storing only overrides relative to defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KeyMap {
    overrides: BTreeMap<ShortcutAction, Vec<KeyBinding>>,
}

impl KeyMap {
    /// Returns the active bindings for `action` (either user override or built-in defaults).
    pub fn bindings_for(&self, action: ShortcutAction) -> Vec<KeyBinding> {
        if let Some(custom) = self.overrides.get(&action) {
            custom.clone()
        } else {
            action.default_bindings().to_vec()
        }
    }

    /// Returns the primary display shortcut string for menus/tooltips, or empty if unbound.
    pub fn primary_label(&self, action: ShortcutAction) -> String {
        self.bindings_for(action)
            .first()
            .map(ToString::to_string)
            .unwrap_or_default()
    }

    /// Returns true if `action` differs from its built-in default bindings.
    pub fn is_customized(&self, action: ShortcutAction) -> bool {
        self.overrides.contains_key(&action)
    }

    /// Returns true if any shortcut differs from defaults.
    pub fn has_customizations(&self) -> bool {
        !self.overrides.is_empty()
    }

    /// Returns the sparse map of customized overrides for TOML persistence.
    pub fn overrides(&self) -> &BTreeMap<ShortcutAction, Vec<KeyBinding>> {
        &self.overrides
    }

    /// Sets the bindings for `action`, deduplicating entries and dropping the override if identical to defaults.
    pub fn set_bindings(&mut self, action: ShortcutAction, bindings: Vec<KeyBinding>) {
        let mut deduped = Vec::with_capacity(bindings.len());
        for b in bindings {
            if !deduped.contains(&b) {
                deduped.push(b);
            }
        }
        if deduped.as_slice() == action.default_bindings() {
            self.overrides.remove(&action);
        } else {
            self.overrides.insert(action, deduped);
        }
    }

    /// Adds `binding` to `action` (or replaces `slot_index` if provided).
    pub fn assign_binding(
        &mut self,
        action: ShortcutAction,
        slot_index: Option<usize>,
        binding: KeyBinding,
    ) {
        let mut list = self.bindings_for(action);
        if let Some(idx) = slot_index
            && idx < list.len()
        {
            list[idx] = binding;
        } else if !list.contains(&binding) {
            list.push(binding);
        }
        self.set_bindings(action, list);
    }

    /// Removes a specific `binding` from `action`.
    pub fn remove_binding(&mut self, action: ShortcutAction, binding: KeyBinding) {
        let mut list = self.bindings_for(action);
        list.retain(|b| *b != binding);
        self.set_bindings(action, list);
    }

    /// Resets `action` back to its built-in default bindings.
    pub fn reset_action(&mut self, action: ShortcutAction) {
        self.overrides.remove(&action);
    }

    /// Resets all shortcuts back to built-in defaults.
    pub fn reset_all(&mut self) {
        self.overrides.clear();
    }

    /// Returns other actions currently bound to `binding`.
    pub fn conflicts_for(
        &self,
        action: ShortcutAction,
        binding: KeyBinding,
    ) -> Vec<ShortcutAction> {
        ShortcutAction::ALL
            .iter()
            .copied()
            .filter(|&other| other != action && self.bindings_for(other).contains(&binding))
            .collect()
    }

    /// Resolves a `winit` key press to a matching [`ShortcutAction`], respecting video context and repeat rules.
    pub fn match_key_event(
        &self,
        key_event: &KeyEvent,
        ctrl: bool,
        shift: bool,
        alt: bool,
        is_video_active: bool,
    ) -> Option<ShortcutAction> {
        let PhysicalKey::Code(code) = key_event.physical_key else {
            return None;
        };
        let special = KeyToken::from_physical_special(code);
        let (base_ch, logical_ch) =
            shortcut_chars(&key_event.key_without_modifiers(), &key_event.logical_key);

        // Pass 1: exact physical-special or base-character + modifier match.
        // Prefer video-only actions while a video player is active.
        let mut exact_match = None;
        for &action in ShortcutAction::ALL {
            if action.is_video_only() && !is_video_active {
                continue;
            }
            if self
                .bindings_for(action)
                .into_iter()
                .any(|b| b.matches_exact(special, base_ch, ctrl, shift, alt))
            {
                if action.is_video_only() {
                    exact_match = Some(action);
                    break;
                }
                if exact_match.is_none() {
                    exact_match = Some(action);
                }
            }
        }
        if let Some(action) = exact_match {
            return Some(action);
        }

        // Pass 2: shifted punctuation fallback (e.g. Shift+= -> '+' on US, Shift+7 -> '/' on DE).
        let mut punct_match = None;
        for &action in ShortcutAction::ALL {
            if action.is_video_only() && !is_video_active {
                continue;
            }
            if self
                .bindings_for(action)
                .into_iter()
                .any(|b| b.matches_shifted_punctuation(logical_ch, ctrl, alt))
            {
                if action.is_video_only() {
                    punct_match = Some(action);
                    break;
                }
                if punct_match.is_none() {
                    punct_match = Some(action);
                }
            }
        }
        if let Some(action) = punct_match {
            return Some(action);
        }

        // Ergonomic Ctrl+Zoom fallback when not bound to anything else (e.g. Ctrl+=, Ctrl+-, Ctrl+Numpad+/-).
        if ctrl && !alt && !shift {
            if special == Some(KeyToken::NumpadAdd)
                || base_ch == Some('=')
                || base_ch == Some('+')
                || logical_ch == Some('+')
            {
                return Some(ShortcutAction::ZoomIn);
            }
            if special == Some(KeyToken::NumpadSubtract)
                || base_ch == Some('-')
                || logical_ch == Some('-')
            {
                return Some(ShortcutAction::ZoomOut);
            }
        }

        None
    }
}

fn strip_prefix_ignore_ascii_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

fn single_ascii_lower(key: &Key) -> Option<char> {
    let Key::Character(s) = key else {
        return None;
    };
    let mut chars = s.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    Some(ch.to_ascii_lowercase())
}

/// Extracts layout-aware base (unmodified) and logical ASCII characters from a key event.
pub fn shortcut_chars(key_without_mods: &Key, logical_key: &Key) -> (Option<char>, Option<char>) {
    (
        single_ascii_lower(key_without_mods),
        single_ascii_lower(logical_key),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keybinding_parse_and_display_round_trip() {
        let cases = [
            ("Ctrl+Shift+S", KeyBinding::ctrl_shift(KeyToken::Char('s'))),
            ("Ctrl+,", KeyBinding::ctrl(KeyToken::Char(','))),
            ("Ctrl++", KeyBinding::ctrl(KeyToken::Char('+'))),
            ("+", KeyBinding::plain(KeyToken::Char('+'))),
            ("Shift+0", KeyBinding::shift(KeyToken::Char('0'))),
            ("Shift+Numpad/", KeyBinding::shift(KeyToken::NumpadDivide)),
            ("F11", KeyBinding::plain(KeyToken::F11)),
            ("Del", KeyBinding::plain(KeyToken::Delete)),
            ("Right", KeyBinding::plain(KeyToken::ArrowRight)),
            (
                "Alt+Left",
                KeyBinding::new(false, false, true, KeyToken::ArrowLeft),
            ),
        ];
        for (expected_str, expected) in cases {
            assert_eq!(KeyBinding::parse(expected_str), Some(expected));
            assert_eq!(expected.to_string(), expected_str);
        }
        // Case-insensitive & alias parsing
        assert_eq!(
            KeyBinding::parse("control+shift+delete"),
            Some(KeyBinding::ctrl_shift(KeyToken::Delete))
        );
        assert_eq!(
            KeyBinding::parse("pgdn"),
            Some(KeyBinding::plain(KeyToken::PageDown))
        );
        assert_eq!(KeyBinding::parse("invalid_key_name"), None);
    }

    #[test]
    fn default_keymap_has_no_conflicts_and_sparse_overrides() {
        let mut map = KeyMap::default();
        assert!(!map.has_customizations());

        for &action in ShortcutAction::ALL {
            for b in map.bindings_for(action) {
                let conflicts = map.conflicts_for(action, b);
                assert!(
                    conflicts.is_empty(),
                    "default conflict on {b}: {action:?} vs {conflicts:?}"
                );
            }
        }

        // Customizing and resetting back to default clears the override.
        let custom = KeyBinding::ctrl(KeyToken::Char('k'));
        map.assign_binding(ShortcutAction::ToggleSmooth, Some(0), custom);
        assert!(map.is_customized(ShortcutAction::ToggleSmooth));
        assert_eq!(map.primary_label(ShortcutAction::ToggleSmooth), "Ctrl+K");

        map.reset_action(ShortcutAction::ToggleSmooth);
        assert!(!map.is_customized(ShortcutAction::ToggleSmooth));
        assert!(!map.has_customizations());
    }

    #[test]
    fn shortcut_chars_respect_qwertz_and_international_key_mappings() {
        assert_eq!(
            shortcut_chars(
                &Key::Character("z".into()),
                &Key::Character("\u{1a}".into())
            ),
            (Some('z'), Some('\u{1a}'))
        );
        assert_eq!(
            shortcut_chars(
                &Key::Character("y".into()),
                &Key::Character("\u{19}".into())
            ),
            (Some('y'), Some('\u{19}'))
        );
        assert_eq!(
            shortcut_chars(&Key::Character("0".into()), &Key::Character("=".into())),
            (Some('0'), Some('='))
        );
        assert_eq!(
            shortcut_chars(&Key::Character("=".into()), &Key::Character("+".into())),
            (Some('='), Some('+'))
        );
    }
}
