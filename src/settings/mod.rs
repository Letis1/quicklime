pub mod keybindings;

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use toml_edit::{Array, DocumentMut, Item, Table, value};

pub use self::keybindings::{KeyBinding, KeyMap, ShortcutAction, ShortcutCategory};
use crate::render::ZoomMode;
use crate::source::{FolderSortOrder, SortDirection, SortKey};

pub const SETTINGS_VERSION: i64 = 1;
pub const VIDEO_AUTO_PLAY_MAX_MB_DEFAULT: u64 = 500;
pub const VIDEO_AUTO_PLAY_MAX_MB_CAP: u64 = 100_000;
pub const FILES_SIDEBAR_DEFAULT_WIDTH: f32 = 260.0;
pub const FILES_SIDEBAR_MIN_WIDTH: f32 = 200.0;
pub const FILES_SIDEBAR_MAX_WIDTH: f32 = 420.0;
pub const INFO_PANEL_DEFAULT_WIDTH: f32 = 250.0;
pub const INFO_PANEL_MIN_WIDTH: f32 = 200.0;
pub const INFO_PANEL_MAX_WIDTH: f32 = 380.0;

const SETTINGS_FILENAME: &str = "quicklime.toml";
const WALLPAPER_FILENAME: &str = "wallpaper.png";

/// Saved outer window position and inner physical pixel dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Physical bounds of an attached display monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// Persistent user preferences and remembered window/panel layout.
#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub single_instance: bool,
    pub window_rect: Option<WindowRect>,
    pub window_maximized: bool,
    pub zoom_mode: ZoomMode,
    pub smooth_scaling: bool,
    pub files_sidebar_open: bool,
    pub files_sidebar_width: f32,
    pub info_panel_open: bool,
    pub info_panel_width: f32,
    pub sort_order: FolderSortOrder,
    pub match_explorer_sort: bool,
    pub video_volume: f32,
    pub video_muted: bool,
    pub video_loop: bool,
    pub video_auto_play_max_mb: u64,
    pub keybindings: KeyMap,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            single_instance: false,
            window_rect: None,
            window_maximized: false,
            zoom_mode: ZoomMode::ShrinkToFit,
            smooth_scaling: true,
            files_sidebar_open: false,
            files_sidebar_width: FILES_SIDEBAR_DEFAULT_WIDTH,
            info_panel_open: false,
            info_panel_width: INFO_PANEL_DEFAULT_WIDTH,
            sort_order: FolderSortOrder::default(),
            match_explorer_sort: true,
            video_volume: 1.0,
            video_muted: false,
            video_loop: true,
            video_auto_play_max_mb: VIDEO_AUTO_PLAY_MAX_MB_DEFAULT,
            keybindings: KeyMap::default(),
        }
    }
}

fn resolve_sibling_or_appdata_path(
    filename: &str,
    exe_dir: Option<&Path>,
    appdata_dir: Option<&Path>,
) -> Option<PathBuf> {
    if let Some(dir) = exe_dir {
        let portable_settings = dir.join(SETTINGS_FILENAME);
        if portable_settings.is_file() {
            return Some(dir.join(filename));
        }
    }
    if let Some(dir) = appdata_dir {
        return Some(dir.join("Quicklime").join(filename));
    }
    exe_dir.map(|d| d.join(filename))
}

/// Resolves the active `quicklime.toml` path, preferring portable mode beside `quicklime.exe`.
pub fn resolve_settings_path(
    exe_dir: Option<&Path>,
    appdata_dir: Option<&Path>,
) -> Option<PathBuf> {
    resolve_sibling_or_appdata_path(SETTINGS_FILENAME, exe_dir, appdata_dir)
}

/// Resolves the settings path using the running executable directory and OS config root.
pub fn default_settings_path() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let appdata_dir = config_root_dir();
    resolve_settings_path(exe_dir.as_deref(), appdata_dir.as_deref())
}

/// Returns true when `settings_path` points to a portable `quicklime.toml` beside the executable.
pub fn is_portable_settings_path(settings_path: &Path) -> bool {
    let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    else {
        return false;
    };
    settings_path.parent().is_some_and(|p| p == exe_dir)
}

/// Resolves the persistent wallpaper file path, matching portable vs AppData storage.
pub fn resolve_wallpaper_path(
    exe_dir: Option<&Path>,
    appdata_dir: Option<&Path>,
) -> Option<PathBuf> {
    resolve_sibling_or_appdata_path(WALLPAPER_FILENAME, exe_dir, appdata_dir)
}

/// Resolves the persistent wallpaper path using the running executable directory and OS config root.
pub fn default_wallpaper_path() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let appdata_dir = config_root_dir();
    resolve_wallpaper_path(exe_dir.as_deref(), appdata_dir.as_deref())
}

fn config_root_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }
}

/// Parses `quicklime.toml` text into `Settings`, falling back per-field on invalid values.
pub fn parse_toml(text: &str) -> Result<Settings, String> {
    let doc: DocumentMut = text
        .parse()
        .map_err(|err| format!("invalid TOML syntax in {SETTINGS_FILENAME}: {err}"))?;

    let mut settings = Settings::default();

    if let Some(general) = doc.get("general").and_then(Item::as_table_like)
        && let Some(single) = general.get("single_instance").and_then(Item::as_bool)
    {
        settings.single_instance = single;
    }

    if let Some(window) = doc.get("window").and_then(Item::as_table_like) {
        if let Some(maximized) = window.get("maximized").and_then(Item::as_bool) {
            settings.window_maximized = maximized;
        }
        let x = window
            .get("x")
            .and_then(Item::as_integer)
            .and_then(|v| i32::try_from(v).ok());
        let y = window
            .get("y")
            .and_then(Item::as_integer)
            .and_then(|v| i32::try_from(v).ok());
        let width = window
            .get("width")
            .and_then(Item::as_integer)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&w| w > 0);
        let height = window
            .get("height")
            .and_then(Item::as_integer)
            .and_then(|v| u32::try_from(v).ok())
            .filter(|&h| h > 0);
        if let (Some(x), Some(y), Some(width), Some(height)) = (x, y, width, height) {
            settings.window_rect = Some(WindowRect {
                x,
                y,
                width,
                height,
            });
        }
    }

    if let Some(view) = doc.get("view").and_then(Item::as_table_like) {
        if let Some(mode_str) = view.get("zoom_mode").and_then(Item::as_str) {
            settings.zoom_mode = match mode_str {
                "shrink_to_fit" => ZoomMode::ShrinkToFit,
                "fit_to_window" => ZoomMode::FitToWindow,
                "actual_size" => ZoomMode::ActualSize,
                _ => settings.zoom_mode,
            };
        }
        if let Some(smooth) = view.get("smooth_scaling").and_then(Item::as_bool) {
            settings.smooth_scaling = smooth;
        }
    }

    if let Some(panels) = doc.get("panels").and_then(Item::as_table_like) {
        if let Some(open) = panels.get("files_sidebar_open").and_then(Item::as_bool) {
            settings.files_sidebar_open = open;
        }
        if let Some(w) = panels.get("files_sidebar_width").and_then(as_f32_num)
            && w.is_finite()
        {
            settings.files_sidebar_width =
                w.clamp(FILES_SIDEBAR_MIN_WIDTH, FILES_SIDEBAR_MAX_WIDTH);
        }
        if let Some(open) = panels.get("info_panel_open").and_then(Item::as_bool) {
            settings.info_panel_open = open;
        }
        if let Some(w) = panels.get("info_panel_width").and_then(as_f32_num)
            && w.is_finite()
        {
            settings.info_panel_width = w.clamp(INFO_PANEL_MIN_WIDTH, INFO_PANEL_MAX_WIDTH);
        }
    }

    if let Some(sort) = doc.get("sort").and_then(Item::as_table_like) {
        if let Some(key_str) = sort.get("key").and_then(Item::as_str) {
            settings.sort_order.key = match key_str {
                "name" => SortKey::Name,
                "date_modified" => SortKey::DateModified,
                "size" => SortKey::Size,
                "type" => SortKey::Type,
                _ => settings.sort_order.key,
            };
        }
        if let Some(dir_str) = sort.get("direction").and_then(Item::as_str) {
            settings.sort_order.direction = match dir_str {
                "ascending" => SortDirection::Ascending,
                "descending" => SortDirection::Descending,
                _ => settings.sort_order.direction,
            };
        }
        if let Some(match_exp) = sort.get("match_explorer").and_then(Item::as_bool) {
            settings.match_explorer_sort = match_exp;
        }
    }

    if let Some(video) = doc.get("video").and_then(Item::as_table_like) {
        if let Some(vol) = video.get("volume").and_then(as_f32_num)
            && vol.is_finite()
        {
            settings.video_volume = (vol.clamp(0.0, 1.0) * 100.0).round() / 100.0;
        }
        if let Some(muted) = video.get("muted").and_then(Item::as_bool) {
            settings.video_muted = muted;
        }
        if let Some(loop_playback) = video.get("loop_playback").and_then(Item::as_bool) {
            settings.video_loop = loop_playback;
        }
        if let Some(max_mb) = video.get("auto_play_max_mb").and_then(Item::as_integer)
            && max_mb >= 0
        {
            settings.video_auto_play_max_mb = (max_mb as u64).min(VIDEO_AUTO_PLAY_MAX_MB_CAP);
        }
    }

    if let Some(kb) = doc.get("keybindings").and_then(Item::as_table_like) {
        for (k, item) in kb.iter() {
            let Some(action) = ShortcutAction::from_id(k) else {
                continue;
            };
            if let Some(single_str) = item.as_str() {
                if single_str.trim().is_empty() {
                    settings.keybindings.set_bindings(action, Vec::new());
                } else if let Some(parsed) = KeyBinding::parse(single_str) {
                    settings.keybindings.set_bindings(action, vec![parsed]);
                }
            } else if let Some(arr) = item.as_array() {
                let mut bindings = Vec::new();
                let mut valid = true;
                for elem in arr.iter() {
                    let Some(s) = elem.as_str() else {
                        valid = false;
                        break;
                    };
                    if let Some(parsed) = KeyBinding::parse(s) {
                        bindings.push(parsed);
                    }
                }
                if valid && (arr.is_empty() || !bindings.is_empty()) {
                    settings.keybindings.set_bindings(action, bindings);
                }
            }
        }
    }

    Ok(settings)
}

fn as_f32_num(item: &Item) -> Option<f32> {
    item.as_float()
        .map(|v| v as f32)
        .or_else(|| item.as_integer().map(|v| v as f32))
}

fn ensure_table<'a>(doc: &'a mut DocumentMut, key: &str) -> &'a mut Table {
    if !doc.get(key).is_some_and(Item::is_table) {
        let existing = doc.remove(key).unwrap_or_default();
        doc[key] = Item::Table(existing.into_table().unwrap_or_default());
    }
    doc[key]
        .as_table_mut()
        .expect("inserted table must be a Table")
}

impl Settings {
    /// Serializes `self` to TOML, preserving comments and unrecognized keys from `existing_text`.
    pub fn to_toml_string(&self, existing_text: Option<&str>) -> Result<String, String> {
        let mut doc = existing_text
            .map(str::parse::<DocumentMut>)
            .transpose()
            .map_err(|err| format!("invalid TOML syntax in {SETTINGS_FILENAME}: {err}"))?
            .unwrap_or_default();

        doc["version"] = value(SETTINGS_VERSION);

        {
            let general = ensure_table(&mut doc, "general");
            general["single_instance"] = value(self.single_instance);
        }

        {
            let window = ensure_table(&mut doc, "window");
            if let Some(rect) = self.window_rect {
                window["x"] = value(i64::from(rect.x));
                window["y"] = value(i64::from(rect.y));
                window["width"] = value(i64::from(rect.width));
                window["height"] = value(i64::from(rect.height));
            } else {
                window.remove("x");
                window.remove("y");
                window.remove("width");
                window.remove("height");
            }
            window["maximized"] = value(self.window_maximized);
        }

        {
            let view = ensure_table(&mut doc, "view");
            let mode_str = match self.zoom_mode {
                ZoomMode::ShrinkToFit => "shrink_to_fit",
                ZoomMode::FitToWindow => "fit_to_window",
                ZoomMode::ActualSize => "actual_size",
                ZoomMode::Manual(_) => "shrink_to_fit",
            };
            view["zoom_mode"] = value(mode_str);
            view["smooth_scaling"] = value(self.smooth_scaling);
        }

        {
            let panels = ensure_table(&mut doc, "panels");
            panels["files_sidebar_open"] = value(self.files_sidebar_open);
            panels["files_sidebar_width"] = value(round_tenth(
                self.files_sidebar_width
                    .clamp(FILES_SIDEBAR_MIN_WIDTH, FILES_SIDEBAR_MAX_WIDTH),
            ));
            panels["info_panel_open"] = value(self.info_panel_open);
            panels["info_panel_width"] = value(round_tenth(
                self.info_panel_width
                    .clamp(INFO_PANEL_MIN_WIDTH, INFO_PANEL_MAX_WIDTH),
            ));
        }

        {
            let sort = ensure_table(&mut doc, "sort");
            let key_str = match self.sort_order.key {
                SortKey::Name => "name",
                SortKey::DateModified => "date_modified",
                SortKey::Size => "size",
                SortKey::Type => "type",
            };
            let dir_str = match self.sort_order.direction {
                SortDirection::Ascending => "ascending",
                SortDirection::Descending => "descending",
            };
            sort["key"] = value(key_str);
            sort["direction"] = value(dir_str);
            sort["match_explorer"] = value(self.match_explorer_sort);
        }

        {
            let video = ensure_table(&mut doc, "video");
            let vol = f64::from((self.video_volume.clamp(0.0, 1.0) * 100.0).round()) / 100.0;
            video["volume"] = value(vol);
            video["muted"] = value(self.video_muted);
            video["loop_playback"] = value(self.video_loop);
            video["auto_play_max_mb"] =
                value(self.video_auto_play_max_mb.min(VIDEO_AUTO_PLAY_MAX_MB_CAP) as i64);
        }

        if self.keybindings.has_customizations() || doc.get("keybindings").is_some() {
            let kb = ensure_table(&mut doc, "keybindings");
            let overrides = self.keybindings.overrides();
            for &action in ShortcutAction::ALL {
                let id = action.id();
                if let Some(bindings) = overrides.get(&action) {
                    let mut arr = Array::new();
                    for b in bindings {
                        arr.push(b.to_string());
                    }
                    kb[id] = value(arr);
                } else {
                    kb.remove(id);
                }
            }
            if kb.is_empty() && kb.decor().prefix().is_none() {
                doc.remove("keybindings");
            }
        }

        Ok(doc.to_string())
    }
}

fn round_tenth(v: f32) -> f64 {
    f64::from((v * 10.0).round()) / 10.0
}

/// Loads settings from `path`, returning defaults plus an optional non-fatal warning on failure.
pub fn load_from_path(path: &Path) -> (Settings, Option<String>) {
    match std::fs::read_to_string(path) {
        Ok(text) => match parse_toml(&text) {
            Ok(settings) => (settings, None),
            Err(err) => {
                eprintln!("warning: {err}; using defaults");
                (Settings::default(), Some(err))
            }
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (Settings::default(), None),
        Err(err) => {
            let msg = format!("failed to read {}: {err}", path.display());
            eprintln!("warning: {msg}; using defaults");
            (Settings::default(), Some(msg))
        }
    }
}

/// Atomically writes `settings` to `path` via a sibling temp file, preserving comments/unknown keys.
pub fn save_to_path(settings: &Settings, path: &Path) -> Result<(), String> {
    let existing = match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(format!("failed to read {}: {err}", path.display())),
    };
    let content = settings.to_toml_string(existing.as_deref())?;

    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|err| format!("failed to create settings directory: {err}"))?;

    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = parent.join(format!("{SETTINGS_FILENAME}.tmp.{pid}.{nanos}"));

    {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|err| format!("failed to create temp settings file: {err}"))?;
        if let Err(err) = file
            .write_all(content.as_bytes())
            .and_then(|()| file.sync_all())
        {
            drop(file);
            let _ = std::fs::remove_file(&tmp_path);
            return Err(format!("failed to write temp settings file: {err}"));
        }
    }

    let mut last_err = None;
    for attempt in 0..5 {
        match std::fs::rename(&tmp_path, path) {
            Ok(()) => return Ok(()),
            Err(err) => {
                last_err = Some(err);
                if attempt < 4 {
                    thread::sleep(Duration::from_millis(15));
                }
            }
        }
    }

    let _ = std::fs::remove_file(&tmp_path);
    Err(format!(
        "failed to replace {}: {}",
        path.display(),
        last_err.map_or_else(|| "unknown error".to_string(), |e| e.to_string())
    ))
}

/// Clamps `rect` onto the best-matching monitor from `monitors` so it never opens off-screen.
pub fn clamp_window_rect_to_monitors(
    rect: WindowRect,
    monitors: &[MonitorRect],
    min_size: (u32, u32),
) -> WindowRect {
    let min_w = min_size.0.max(1);
    let min_h = min_size.1.max(1);

    let Some(monitor) = best_monitor_for_rect(rect, monitors) else {
        return WindowRect {
            x: rect.x,
            y: rect.y,
            width: rect.width.max(min_w),
            height: rect.height.max(min_h),
        };
    };

    let mon_w = monitor.width.max(1);
    let mon_h = monitor.height.max(1);
    let clamped_w = rect.width.clamp(min_w.min(mon_w), mon_w);
    let clamped_h = rect.height.clamp(min_h.min(mon_h), mon_h);

    let max_x = monitor.x.saturating_add((mon_w - clamped_w) as i32);
    let max_y = monitor.y.saturating_add((mon_h - clamped_h) as i32);

    WindowRect {
        x: rect.x.clamp(monitor.x, max_x.max(monitor.x)),
        y: rect.y.clamp(monitor.y, max_y.max(monitor.y)),
        width: clamped_w,
        height: clamped_h,
    }
}

fn best_monitor_for_rect(rect: WindowRect, monitors: &[MonitorRect]) -> Option<MonitorRect> {
    if monitors.is_empty() {
        return None;
    }

    let r_left = i64::from(rect.x);
    let r_top = i64::from(rect.y);
    let r_right = r_left + i64::from(rect.width);
    let r_bottom = r_top + i64::from(rect.height);

    let mut best_area = 0i64;
    let mut best = monitors[0];

    for &mon in monitors {
        let m_left = i64::from(mon.x);
        let m_top = i64::from(mon.y);
        let m_right = m_left + i64::from(mon.width);
        let m_bottom = m_top + i64::from(mon.height);

        let ix = (r_right.min(m_right) - r_left.max(m_left)).max(0);
        let iy = (r_bottom.min(m_bottom) - r_top.max(m_top)).max(0);
        let area = ix.saturating_mul(iy);
        if area > best_area {
            best_area = area;
            best = mon;
        }
    }

    Some(best)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    use super::{
        FILES_SIDEBAR_MAX_WIDTH, FILES_SIDEBAR_MIN_WIDTH, INFO_PANEL_MAX_WIDTH, MonitorRect,
        Settings, VIDEO_AUTO_PLAY_MAX_MB_CAP, VIDEO_AUTO_PLAY_MAX_MB_DEFAULT, WindowRect,
        clamp_window_rect_to_monitors, load_from_path, parse_toml, resolve_settings_path,
        resolve_wallpaper_path, save_to_path,
    };
    use crate::render::ZoomMode;
    use crate::source::{FolderSortOrder, SortDirection, SortKey};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        std::env::temp_dir().join(format!("{label}_{}_{nanos}", std::process::id()))
    }

    #[test]
    fn resolve_settings_path_prefers_portable_sibling_over_appdata() {
        let root = unique_temp_dir("quicklime_settings_path");
        let exe_dir = root.join("bin");
        let appdata = root.join("appdata");
        std::fs::create_dir_all(&exe_dir).expect("create exe dir");

        let default_path = resolve_settings_path(Some(&exe_dir), Some(&appdata))
            .expect("resolved default settings path");
        assert_eq!(
            default_path,
            appdata.join("Quicklime").join("quicklime.toml")
        );

        let portable_file = exe_dir.join("quicklime.toml");
        std::fs::write(&portable_file, "version = 1\n").expect("create portable quicklime.toml");
        let portable_path = resolve_settings_path(Some(&exe_dir), Some(&appdata))
            .expect("resolved portable settings path");
        assert_eq!(portable_path, portable_file);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn toml_round_trip_preserves_comments_unknown_keys_and_clamps_ranges() {
        let existing = "\
# User preferences
version = 1
custom_flag = true

[window]
x = 120
y = 80
width = 1400
height = 900
maximized = false

[view]
zoom_mode = \"fit_to_window\"
smooth_scaling = false

[panels]
files_sidebar_open = true
files_sidebar_width = 999.0
info_panel_open = true
info_panel_width = 310.5

[sort]
key = \"date_modified\"
direction = \"descending\"
match_explorer = false

[future_section]
keep_me = \"yes\"
";

        let parsed = parse_toml(existing).expect("parse valid TOML");
        assert_eq!(
            parsed.window_rect,
            Some(WindowRect {
                x: 120,
                y: 80,
                width: 1400,
                height: 900,
            })
        );
        assert!(!parsed.window_maximized);
        assert_eq!(parsed.zoom_mode, ZoomMode::FitToWindow);
        assert!(!parsed.smooth_scaling);
        assert!(parsed.files_sidebar_open);
        assert_eq!(parsed.files_sidebar_width, FILES_SIDEBAR_MAX_WIDTH);
        assert!(parsed.info_panel_open);
        assert_eq!(parsed.info_panel_width, 310.5);
        assert_eq!(
            parsed.sort_order,
            FolderSortOrder {
                key: SortKey::DateModified,
                direction: SortDirection::Descending,
            }
        );
        assert!(!parsed.match_explorer_sort);
        assert_eq!(parsed.video_volume, 1.0);
        assert!(!parsed.video_muted);
        assert!(parsed.video_loop);
        assert_eq!(
            parsed.video_auto_play_max_mb,
            VIDEO_AUTO_PLAY_MAX_MB_DEFAULT
        );

        let mut updated = Settings {
            single_instance: true,
            window_maximized: true,
            zoom_mode: ZoomMode::ActualSize,
            sort_order: FolderSortOrder {
                key: SortKey::Size,
                direction: SortDirection::Ascending,
            },
            video_volume: 0.65,
            video_muted: true,
            video_loop: false,
            video_auto_play_max_mb: 750,
            ..parsed
        };
        updated.keybindings.set_bindings(
            crate::settings::ShortcutAction::ToggleSmooth,
            vec![crate::settings::KeyBinding::ctrl(
                crate::settings::keybindings::KeyToken::Char('k'),
            )],
        );
        updated
            .keybindings
            .set_bindings(crate::settings::ShortcutAction::ToggleQrReader, Vec::new());
        let serialized = updated.to_toml_string(Some(existing)).unwrap();
        assert!(serialized.contains("# User preferences"));
        assert!(serialized.contains("custom_flag = true"));
        assert!(serialized.contains("[future_section]"));
        assert!(serialized.contains("keep_me = \"yes\""));

        let reparsed = parse_toml(&serialized).expect("reparse serialized TOML");
        assert_eq!(reparsed, updated);
        assert!(reparsed.single_instance);
        assert_eq!(
            reparsed
                .keybindings
                .primary_label(crate::settings::ShortcutAction::ToggleSmooth),
            "Ctrl+K"
        );
        assert!(
            reparsed
                .keybindings
                .bindings_for(crate::settings::ShortcutAction::ToggleQrReader)
                .is_empty()
        );

        // Invalid individual fields fall back safely without discarding valid fields.
        let partial = "\
[window]
x = 10
y = 20
width = 0
height = -5

[view]
zoom_mode = \"unknown_mode\"

[panels]
files_sidebar_width = 10
info_panel_width = 1000

[sort]
key = \"bogus\"
direction = \"sideways\"

[video]
auto_play_max_mb = 999999999
";
        let fallback = parse_toml(partial).expect("parse partial TOML");
        assert_eq!(fallback.window_rect, None);
        assert_eq!(fallback.zoom_mode, ZoomMode::ShrinkToFit);
        assert_eq!(fallback.files_sidebar_width, FILES_SIDEBAR_MIN_WIDTH);
        assert_eq!(fallback.info_panel_width, INFO_PANEL_MAX_WIDTH);
        assert_eq!(fallback.sort_order, FolderSortOrder::default());
        assert!(fallback.match_explorer_sort);
        assert_eq!(fallback.video_auto_play_max_mb, VIDEO_AUTO_PLAY_MAX_MB_CAP);
    }

    #[test]
    fn invalid_shortcuts_fall_back_without_losing_explicit_unbindings_or_inline_keys() {
        use super::ShortcutAction;
        let text = r#"
general = { single_instance = true, extra = 42 }
keybindings = { save = ["日本語"], print = [], undo = ["未知", "Ctrl+U"], extra = "ok" }
"#;
        let settings = parse_toml(text).unwrap();
        assert!(!settings.keybindings.is_customized(ShortcutAction::Save));
        assert!(
            settings
                .keybindings
                .bindings_for(ShortcutAction::Print)
                .is_empty()
        );
        assert_eq!(
            settings.keybindings.primary_label(ShortcutAction::Undo),
            "Ctrl+U"
        );
        let saved = settings.to_toml_string(Some(text)).unwrap();
        let doc = saved.parse::<toml_edit::DocumentMut>().unwrap();
        assert_eq!(doc["general"]["extra"].as_integer(), Some(42));
        assert_eq!(doc["keybindings"]["extra"].as_str(), Some("ok"));
        assert_eq!(parse_toml(&saved).unwrap(), settings);
    }

    #[test]
    fn clamp_window_rect_handles_disconnected_and_oversized_monitors() {
        let primary = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let secondary = MonitorRect {
            x: 1920,
            y: 0,
            width: 2560,
            height: 1440,
        };
        let monitors = [primary, secondary];

        // Disconnected third monitor at x = 6000 falls back to primary and clamps on-screen.
        let disconnected = WindowRect {
            x: 6000,
            y: 400,
            width: 1280,
            height: 800,
        };
        assert_eq!(
            clamp_window_rect_to_monitors(disconnected, &monitors, (480, 320)),
            WindowRect {
                x: 640,
                y: 280,
                width: 1280,
                height: 800,
            }
        );

        // Window primarily on secondary monitor stays on secondary and clamps oversized height.
        let on_secondary = WindowRect {
            x: 2000,
            y: -100,
            width: 1200,
            height: 2000,
        };
        assert_eq!(
            clamp_window_rect_to_monitors(on_secondary, &monitors, (480, 320)),
            WindowRect {
                x: 2000,
                y: 0,
                width: 1200,
                height: 1440,
            }
        );
    }

    #[test]
    fn atomic_save_creates_parent_and_leaves_no_temp_files() {
        let root = unique_temp_dir("quicklime_settings_save");
        let path = root.join("Quicklime").join("quicklime.toml");

        let settings = Settings {
            window_rect: Some(WindowRect {
                x: 40,
                y: 50,
                width: 1100,
                height: 700,
            }),
            window_maximized: false,
            zoom_mode: ZoomMode::ActualSize,
            smooth_scaling: false,
            files_sidebar_open: true,
            files_sidebar_width: 280.0,
            info_panel_open: false,
            info_panel_width: 250.0,
            ..Settings::default()
        };
        save_to_path(&settings, &path).expect("save quicklime.toml");

        let (loaded, warning) = load_from_path(&path);
        assert!(warning.is_none());
        assert_eq!(loaded, settings);

        // Overwrite cleanly and verify no leftover .tmp files exist.
        let updated = Settings {
            smooth_scaling: true,
            ..settings
        };
        save_to_path(&updated, &path).expect("overwrite quicklime.toml");
        let entries: Vec<String> = std::fs::read_dir(path.parent().expect("parent"))
            .expect("read settings dir")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["quicklime.toml".to_string()]);

        for invalid in [b"[unfinished".as_slice(), &[0xff, 0xfe]] {
            std::fs::write(&path, invalid).unwrap();
            assert!(save_to_path(&updated, &path).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), invalid);
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn resolve_wallpaper_path_matches_portable_vs_appdata_mode() {
        let root = unique_temp_dir("quicklime_wallpaper_path");
        let exe_dir = root.join("bin");
        let appdata_dir = root.join("appdata");
        std::fs::create_dir_all(&exe_dir).expect("create exe dir");

        // Without portable quicklime.toml, wallpaper lives under AppData\Quicklime.
        assert_eq!(
            resolve_wallpaper_path(Some(&exe_dir), Some(&appdata_dir)),
            Some(appdata_dir.join("Quicklime").join("wallpaper.png"))
        );

        // With portable quicklime.toml beside the executable, wallpaper stays portable.
        std::fs::write(exe_dir.join("quicklime.toml"), "version = 1\n").expect("write portable");
        assert_eq!(
            resolve_wallpaper_path(Some(&exe_dir), Some(&appdata_dir)),
            Some(exe_dir.join("wallpaper.png"))
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
