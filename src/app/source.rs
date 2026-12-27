use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::cache::{CacheKey, DecodeError, SourceId, cache_key_for};
use crate::ops::{dirs_match, next_index_after_delete};
use crate::platform::{self, FolderWatcher};
use crate::source::archive::{self, ArchiveOpenError};
use crate::source::{
    EntryId, EntryRevision, FolderSortOrder, FolderSource, ImageSource, SourceError,
    is_archive_path, is_supported_video_extension, normalized_path_id,
};
use crate::ui::PasswordPromptState;
use crate::video::VideoLoadState;

use super::edit::PendingUnsavedAction;
use super::{AppEvent, QuicklimeApp, absolutize_path, archive_password_key, resolve_folder_dir};

pub(super) struct OpenOutcome {
    pub(super) generation: u64,
    edit_generation: u64,
    pub(super) path: PathBuf,
    pub(super) result: OpenResult,
}

pub(super) enum OpenResult {
    Folder(Result<(FolderSource, usize, bool), String>),
    Archive {
        explicit_password: Option<String>,
        resume_entry_index: Option<usize>,
        result: Result<Arc<dyn ImageSource>, ArchiveOpenError>,
    },
}

pub(super) struct SourceState {
    pub(super) source: Option<Arc<dyn ImageSource>>,
    pub(super) active_folder: Option<Arc<FolderSource>>,
    pub(super) source_id: SourceId,
    pub(super) open_generation: u64,
    pub(super) open_results: Arc<Mutex<Vec<OpenOutcome>>>,
    pub(super) active_archive_path: Option<PathBuf>,
    pub(super) archive_passwords: HashMap<PathBuf, String>,
    pub(super) active_index: usize,
    pub(super) active_entry_id: Option<EntryId>,
    /// Disk revision represented by the displayed image or its most recent in-place save.
    pub(super) backing_revision: Option<EntryRevision>,
    pub(super) folder_watcher: Option<FolderWatcher>,
    pub(super) folder_rescan_at: Option<Instant>,
    pub(super) folder_rescan_in_flight: bool,
    pub(super) folder_rescan_pending: bool,
    unavailable_entry: Option<EntryId>,
    pub(super) pending_reload_notice_key: Option<CacheKey>,
    pub(super) pending_write_retry_key: Option<CacheKey>,
}

impl SourceState {
    pub(super) fn active_file_unavailable(&self) -> bool {
        self.unavailable_entry.is_some() && self.unavailable_entry == self.active_entry_id
    }

    /// Keeps the active index tied to its original revision while edits are unresolved.
    fn defer_rescan_for_edits(&mut self, dirty: bool, scan: Option<&FolderSource>) -> bool {
        if dirty
            && let Some(id) = &self.active_entry_id
            && !scan.is_some_and(|folder| {
                folder.index_of(id).is_some_and(|idx| {
                    self.backing_revision
                        .is_none_or(|rev| rev == folder.entry_revision(idx))
                })
            })
        {
            self.unavailable_entry = Some(id.clone());
        }
        dirty && self.active_file_unavailable()
    }

    pub(super) fn new() -> Self {
        Self {
            source: None,
            active_folder: None,
            source_id: SourceId(0),
            open_generation: 0,
            open_results: Arc::new(Mutex::new(Vec::new())),
            active_archive_path: None,
            archive_passwords: HashMap::new(),
            active_index: 0,
            active_entry_id: None,
            backing_revision: None,
            folder_watcher: None,
            folder_rescan_at: None,
            folder_rescan_in_flight: false,
            folder_rescan_pending: false,
            unavailable_entry: None,
            pending_reload_notice_key: None,
            pending_write_retry_key: None,
        }
    }
}

impl QuicklimeApp {
    pub(super) fn open_path(&mut self, path: PathBuf) {
        if !self.guard_unsaved(PendingUnsavedAction::OpenPath(path.clone())) {
            return;
        }
        self.open_path_immediate(path);
    }

    pub(super) fn open_path_immediate(&mut self, path: PathBuf) {
        if is_archive_path(&path) && !path.is_dir() {
            self.open_archive_path(path, None, None);
            return;
        }

        self.source.open_generation += 1;
        let generation = self.source.open_generation;
        self.ui_state.password_prompt = None;
        self.ui_state.opening_label = Some("Scanning folder...".to_owned());
        self.ui_state.loading = true;
        self.ui_state.error_message = None;
        self.request_redraw();

        let worker_path = path.clone();
        let default_sort = self.settings.current.sort_order;
        let match_explorer = self.settings.current.match_explorer_sort;
        self.spawn_open_worker(path, generation, move || {
            let explorer_sort = if match_explorer {
                resolve_folder_dir(&worker_path)
                    .and_then(|dir| platform::query_explorer_sort_order(&dir))
            } else {
                None
            };
            let matched_explorer = explorer_sort.is_some();
            let chosen_sort = explorer_sort.unwrap_or(default_sort);
            OpenResult::Folder(
                FolderSource::open_with_sort(&worker_path, chosen_sort)
                    .map(|(folder, idx)| (folder, idx, matched_explorer)),
            )
        });
    }

    pub(super) fn open_archive_path(
        &mut self,
        path: PathBuf,
        explicit_password: Option<String>,
        resume_entry_index: Option<usize>,
    ) {
        let abs_path = absolutize_path(&path);
        let pw_key = archive_password_key(&abs_path);
        let cached_pw = if explicit_password.is_none() {
            self.source.archive_passwords.get(&pw_key).cloned()
        } else {
            None
        };
        let worker_pw = explicit_password.clone().or(cached_pw);

        self.source.open_generation += 1;
        let generation = self.source.open_generation;
        self.ui_state.password_prompt = None;
        self.ui_state.opening_label = Some(if explicit_password.is_some() {
            "Unlocking archive...".to_owned()
        } else {
            "Opening archive...".to_owned()
        });
        self.ui_state.loading = true;
        self.ui_state.error_message = None;
        self.request_redraw();

        let worker_path = abs_path.clone();
        self.spawn_open_worker(abs_path, generation, move || {
            let res = archive::open_archive(&worker_path, worker_pw.as_deref());
            OpenResult::Archive {
                explicit_password,
                resume_entry_index,
                result: res,
            }
        });
    }

    pub(super) fn spawn_open_worker(
        &mut self,
        path: PathBuf,
        generation: u64,
        task: impl FnOnce() -> OpenResult + Send + 'static,
    ) {
        let results = Arc::clone(&self.source.open_results);
        let edit_generation = self.edit.generation;
        let proxy = self.proxy.clone();
        let err_path = path.clone();
        let spawn_res = std::thread::Builder::new()
            .name("quicklime-open".to_owned())
            .spawn(move || {
                let result = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(task)) {
                    Ok(res) => res,
                    Err(_) => OpenResult::Folder(Err(
                        "unexpected internal error while opening path".to_owned(),
                    )),
                };
                if let Ok(mut guard) = results.lock() {
                    guard.push(OpenOutcome {
                        generation,
                        edit_generation,
                        path,
                        result,
                    });
                }
                let _ = proxy.send_event(AppEvent::SourceOpened);
            });
        if let Err(err) = spawn_res {
            self.apply_open_error(err_path, format!("failed to start open worker: {err}"));
        }
    }

    pub(super) fn handle_source_opened(&mut self) {
        let outcomes = {
            let mut lock = self
                .source
                .open_results
                .lock()
                .expect("open results lock poisoned");
            std::mem::take(&mut *lock)
        };

        for outcome in outcomes {
            if outcome.generation != self.source.open_generation {
                continue;
            }
            self.ui_state.opening_label = None;
            if self.edit.has_unsaved_edits()
                && self.edit.generation != outcome.edit_generation
                && !self.completes_startup_image(&outcome.result)
            {
                self.ui_state.loading = false;
                self.ui_state.show_toast(
                    "Open canceled because the current image was edited.",
                    Duration::from_secs(4),
                );
                self.request_redraw();
                continue;
            }

            match outcome.result {
                OpenResult::Folder(Ok((folder, start_index, matched_explorer))) => {
                    let source_label = folder.source_label().to_owned();
                    let folder_arc = Arc::new(folder);
                    let source: Arc<dyn ImageSource> = folder_arc.clone();
                    self.apply_opened_source(
                        source,
                        Some(folder_arc),
                        matched_explorer,
                        source_label,
                        None,
                        Some(outcome.path),
                        start_index,
                        "No supported images found in folder.",
                    );
                }
                OpenResult::Folder(Err(err)) => {
                    self.apply_open_error(outcome.path, err);
                }
                OpenResult::Archive {
                    explicit_password,
                    resume_entry_index,
                    result,
                } => match result {
                    Ok(source) => {
                        if let Some(pw) = explicit_password {
                            let pw_key = archive_password_key(&outcome.path);
                            self.source.archive_passwords.insert(pw_key, pw);
                        }
                        let source_label = source.source_label().to_owned();
                        self.apply_opened_source(
                            source,
                            None,
                            false,
                            source_label,
                            Some(outcome.path),
                            None,
                            resume_entry_index.unwrap_or(0),
                            "No supported images found in archive.",
                        );
                    }
                    Err(ArchiveOpenError::PasswordRequired) => {
                        self.ui_state.loading = false;
                        self.open_password_prompt(outcome.path, None, resume_entry_index);
                        self.request_redraw();
                    }
                    Err(ArchiveOpenError::WrongPassword) => {
                        self.ui_state.loading = false;
                        self.source
                            .archive_passwords
                            .remove(&archive_password_key(&outcome.path));
                        self.open_password_prompt(
                            outcome.path,
                            Some("Incorrect password.".to_owned()),
                            resume_entry_index,
                        );
                        self.request_redraw();
                    }
                    Err(ArchiveOpenError::Other(err)) => {
                        self.apply_open_error(outcome.path, err);
                    }
                },
            }
        }
    }

    fn completes_startup_image(&self, result: &OpenResult) -> bool {
        let OpenResult::Folder(Ok((folder, index, _))) = result else {
            return false;
        };
        self.startup
            .fast_opened_image
            .as_ref()
            .is_some_and(|(path, revision, img)| {
                self.media
                    .active_image
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, img))
                    && folder.entry_path(*index).as_ref() == Some(path)
                    && folder.entry_revision(*index) == *revision
            })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_opened_source(
        &mut self,
        source: Arc<dyn ImageSource>,
        folder: Option<Arc<FolderSource>>,
        matched_explorer: bool,
        source_label: String,
        archive_path: Option<PathBuf>,
        empty_folder_path: Option<PathBuf>,
        start_index: usize,
        empty_message: &str,
    ) {
        self.ui_state.password_prompt = None;
        self.ui_state.delete_confirm = None;
        self.ui_state.rename_prompt = None;
        self.ui_state.can_delete_entry = false;
        self.ui_state.can_rename_entry = false;
        self.camera.wheel_nav_accum = 0.0;
        self.camera.gestures.reset_horizontal_scroll();
        self.source.source_id = SourceId(self.source.source_id.0 + 1);
        self.source.pending_reload_notice_key = None;
        self.source.pending_write_retry_key = None;
        self.source.folder_rescan_at = None;
        self.source.folder_rescan_pending = false;
        self.source.unavailable_entry = None;
        let same_folder = self
            .source
            .active_folder
            .as_ref()
            .zip(folder.as_ref())
            .is_some_and(|(old, new)| dirs_match(old.dir_path(), new.dir_path()));
        if !same_folder {
            self.os_ops.active_file_op_id = None;
            self.ui_state.file_op_label = None;
        }
        self.source.active_folder = folder;
        self.os_ops.file_undo_stack.reset_for_dir(
            self.source
                .active_folder
                .as_ref()
                .map(|f| f.dir_path().to_path_buf()),
        );
        self.sync_undo_ui_state();
        self.source.active_archive_path = archive_path;
        self.ui_state.source_label = Some(source_label);
        self.ui_state.active_full_label = None;
        self.ui_state.source_kind = "Folder";
        self.ui_state.archive_format = source.archive_format();
        let caps = source.capabilities();
        self.ui_state.can_delete_entry = caps.can_delete_entry;
        self.ui_state.can_rename_entry = caps.can_rename_entry;
        self.ui_state.can_resort = caps.can_resort;
        if let Some(folder_ref) = &self.source.active_folder {
            self.ui_state.sort_order = folder_ref.sort_order();
            self.ui_state.sort_matched_explorer = matched_explorer;
            let watch_dir = folder_ref.dir_path().to_path_buf();
            self.start_watcher_for_folder(&watch_dir);
        } else {
            self.source.folder_watcher = None;
            self.ui_state.sort_matched_explorer = false;
        }
        self.ui_state.set_entries(source.entry_summaries());
        let warning = source.open_warning();
        let is_empty = source.is_empty();
        self.apply_startup_fast_decode_if_ready();
        if let Some((fast_path, fast_rev, fast_img)) = self.startup.fast_opened_image.take()
            && !is_empty
            && let Some(entry_path) = source.entry_path(start_index)
            && normalized_path_id(&entry_path) == normalized_path_id(&fast_path)
            && source
                .entry_meta(start_index)
                .and_then(|m| m.byte_size)
                .is_some()
            && source.entry_revision(start_index) == fast_rev
            && let Some(key) = cache_key_for(source.as_ref(), self.source.source_id, start_index)
        {
            self.cache.insert(key, fast_img);
        }
        let skip_active_decode =
            !is_empty && self.startup_fast_decode_matches_entry(source.as_ref(), start_index);
        self.source.source = Some(source);

        if is_empty {
            self.startup.fast_opened_image = None;
            self.startup.fast_target = None;
            self.source.active_entry_id = None;
            self.clear_active_media();
            self.ui_state.active_path = empty_folder_path;
            self.ui_state.fs_metadata = None;
            self.ui_state.display_name = None;
            self.ui_state.entry_index = 0;
            self.ui_state.entry_count = 0;
            self.ui_state.image_dimensions = None;
            self.ui_state.file_size = None;
            self.ui_state.format_name = None;
            self.ui_state.anim_frame_count = 0;
            self.ui_state.anim_playing = false;
            self.ui_state.anim_is_multi_page = false;
            self.ui_state.loading = false;
            if self.source.active_folder.is_some() {
                self.ui_state.error_title = None;
                self.ui_state.error_message = None;
            } else {
                self.ui_state.error_title = Some("No images found".to_owned());
                self.ui_state.error_message = Some(empty_message.to_owned());
            }
            if let Some(gpu) = &mut self.gpu {
                gpu.frame_renderer.viewport_mut().clear_image();
            }
            self.update_window_title();
            self.request_redraw();
        } else {
            self.select_entry_with_options(start_index, skip_active_decode);
        }

        if let Some(msg) = warning {
            self.ui_state.show_toast(msg, Duration::from_secs(5));
            self.request_redraw();
        }
    }

    pub(super) fn apply_open_error(&mut self, path: PathBuf, err: String) {
        self.ui_state.opening_label = None;
        if self.source.source.is_some() || self.edit.has_unsaved_edits() {
            self.ui_state.loading = self.media.active_image.is_none()
                && self.media.video_player.is_none()
                && self.ui_state.error_message.is_none();
            self.ui_state.show_toast(err, Duration::from_secs(4));
            self.request_redraw();
            return;
        }

        // Invalidate any in-flight decode from the previous source so it cannot overwrite the error.
        self.startup.fast_opened_image = None;
        self.startup.fast_target = None;
        self.source.source_id = SourceId(self.source.source_id.0 + 1);
        self.source.source = None;
        self.source.active_folder = None;
        self.source.folder_watcher = None;
        self.source.folder_rescan_at = None;
        self.source.folder_rescan_pending = false;
        self.source.unavailable_entry = None;
        self.source.pending_reload_notice_key = None;
        self.source.pending_write_retry_key = None;
        self.os_ops.active_file_op_id = None;
        self.ui_state.file_op_label = None;
        self.ui_state.delete_confirm = None;
        self.ui_state.rename_prompt = None;
        self.os_ops.file_undo_stack.clear();
        self.sync_undo_ui_state();
        self.source.active_archive_path = None;
        self.source.active_index = 0;
        self.source.active_entry_id = None;
        self.clear_active_media();
        self.ui_state.password_prompt = None;
        self.ui_state.active_path = Some(path);
        self.ui_state.fs_metadata = None;
        self.ui_state.source_label = None;
        self.ui_state.active_full_label = None;
        self.ui_state.display_name = None;
        self.ui_state.source_kind = "Folder";
        self.ui_state.archive_format = None;
        self.ui_state.can_delete_entry = false;
        self.ui_state.can_rename_entry = false;
        self.ui_state.can_resort = false;
        self.ui_state.sort_matched_explorer = false;
        self.ui_state.clear_entries();
        self.ui_state.entry_index = 0;
        self.ui_state.entry_count = 0;
        self.ui_state.file_size = None;
        self.ui_state.loading = false;
        self.ui_state.image_dimensions = None;
        self.ui_state.format_name = None;
        self.ui_state.anim_frame_count = 0;
        self.ui_state.anim_playing = false;
        self.ui_state.anim_is_multi_page = false;
        self.ui_state.error_title = Some("Unable to open source".to_owned());
        self.ui_state.error_message = Some(err.clone());
        self.ui_state.show_toast(err, Duration::from_secs(3));
        if let Some(gpu) = &mut self.gpu {
            gpu.frame_renderer.viewport_mut().clear_image();
        }
        self.update_window_title();
        self.request_redraw();
    }

    pub(super) fn open_password_prompt(
        &mut self,
        archive_path: PathBuf,
        error_message: Option<String>,
        resume_entry_index: Option<usize>,
    ) {
        if self.ui_state.settings_modal.is_some() {
            self.close_settings_modal();
        }
        let archive_name = archive_path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| archive_path.display().to_string());
        self.ui_state.password_prompt = Some(PasswordPromptState {
            archive_path,
            archive_name,
            password: String::new(),
            error_message,
            request_focus: true,
            resume_entry_index,
        });
    }

    pub(super) fn select_entry(&mut self, index: usize) {
        let Some(source) = self.source.source.clone() else {
            return;
        };
        if source.is_empty() {
            return;
        }
        let index = index.min(source.len() - 1);
        let entry_key = cache_key_for(source.as_ref(), self.source.source_id, index);
        let already_active = if entry_is_video(source.as_ref(), index) {
            self.media.video_player.is_some()
                && entry_key.is_some()
                && self.media.active_video_key == entry_key
        } else {
            entry_key
                .as_ref()
                .and_then(|key| self.cache.get(key))
                .is_some_and(|cached| {
                    self.media
                        .active_image
                        .as_ref()
                        .is_some_and(|cur| Arc::ptr_eq(cur, &cached))
                })
        };

        if !already_active {
            let Some(id) = source.entry_id(index) else {
                return;
            };
            if !self.guard_unsaved(PendingUnsavedAction::SelectEntry(id)) {
                return;
            }
        }
        self.select_entry_immediate(index);
    }

    pub(super) fn select_entry_immediate(&mut self, index: usize) {
        self.select_entry_with_options(index, false);
    }

    fn select_entry_with_options(&mut self, index: usize, skip_active_decode: bool) {
        self.startup.fast_opened_image = None;
        if !skip_active_decode {
            self.startup.fast_target = None;
        }
        let Some(source) = self.source.source.clone() else {
            return;
        };
        if source.is_empty() {
            return;
        }
        let index = index.min(source.len() - 1);
        let entry_key = cache_key_for(source.as_ref(), self.source.source_id, index);
        let is_video = entry_is_video(source.as_ref(), index);
        let already_active = if is_video {
            (self
                .media
                .video_player
                .as_ref()
                .is_some_and(|p| p.snapshot().state != VideoLoadState::Error)
                || self.ui_state.video_gate.is_some())
                && entry_key.is_some()
                && self.media.active_video_key == entry_key
        } else {
            entry_key
                .as_ref()
                .and_then(|key| self.cache.get(key))
                .is_some_and(|cached| {
                    self.media
                        .active_image
                        .as_ref()
                        .is_some_and(|cur| Arc::ptr_eq(cur, &cached))
                })
        };

        if self.source.active_file_unavailable() && !already_active {
            self.schedule_folder_rescan(self.source.source_id);
        }
        self.source.active_index = index;
        self.source.active_entry_id = source.entry_id(index);
        self.source.pending_reload_notice_key = None;
        self.source.pending_write_retry_key = None;

        if already_active {
            if let Some(meta) = source.entry_meta(index) {
                self.ui_state.active_path = source.entry_path(index);
                self.ui_state.active_full_label = Some(meta.full_label);
                self.ui_state.display_name = Some(meta.display_name);
                self.ui_state.file_size = meta.byte_size;
            }
            self.ui_state.entry_index = index;
            self.ui_state.entry_count = source.len();
            self.ui_state.expand_ancestors_of(index);
            self.ui_state.loading = false;
            self.sync_edit_ui_state();
            self.refresh_fs_metadata();
            self.request_or_prefetch_active(&source, index);
            self.update_window_title();
            self.request_redraw();
            return;
        }

        self.clear_active_media();
        self.camera.zoom_mode = self.camera.base_zoom_mode;
        self.camera.pan_offset = [0.0, 0.0];

        if let Some(meta) = source.entry_meta(index) {
            self.ui_state.active_path = source.entry_path(index);
            self.ui_state.active_full_label = Some(meta.full_label);
            self.ui_state.display_name = Some(meta.display_name);
            self.ui_state.file_size = meta.byte_size;
        } else {
            self.ui_state.active_path = None;
            self.ui_state.fs_metadata = None;
            self.ui_state.active_full_label = None;
            self.ui_state.display_name = None;
            self.ui_state.file_size = None;
        }
        self.ui_state.entry_index = index;
        self.ui_state.entry_count = source.len();
        self.ui_state.expand_ancestors_of(index);
        self.ui_state.image_dimensions = None;
        self.ui_state.format_name = None;
        self.ui_state.error_title = None;
        self.ui_state.error_message = None;
        self.ui_state.anim_frame_index = 0;
        self.ui_state.anim_frame_count = 0;
        self.ui_state.anim_playing = false;
        self.ui_state.anim_is_multi_page = false;

        if is_video {
            if let Some(gpu) = &mut self.gpu {
                gpu.frame_renderer.viewport_mut().clear_image();
            }
            self.open_video_entry(&source, index);
        } else if let Some(key) = entry_key
            && let Some(cached) = self.cache.get(&key)
        {
            self.activate_decoded_image(cached);
        } else {
            self.ui_state.loading = true;
            if let Some(gpu) = &mut self.gpu {
                gpu.frame_renderer.viewport_mut().clear_image();
            }
        }

        if skip_active_decode && self.media.active_image.is_none() {
            self.cache
                .prefetch_neighbors_only(&source, self.source.source_id, index);
        } else {
            self.cache
                .request_and_prefetch(&source, self.source.source_id, index);
        }
        self.update_window_title();
        self.request_redraw();
    }

    pub(super) fn refresh_fs_metadata(&mut self) {
        self.ui_state.fs_metadata = self
            .ui_state
            .active_path
            .as_deref()
            .filter(|_| self.ui_state.archive_format.is_none())
            .and_then(platform::query_filesystem_metadata);
    }

    pub(super) fn step_entry(&mut self, delta: isize) {
        let Some(source) = &self.source.source else {
            return;
        };
        let len = source.len();
        if len <= 1 {
            return;
        }
        let next = (self.source.active_index as isize + delta).rem_euclid(len as isize) as usize;
        self.select_entry(next);
    }

    fn request_or_prefetch_active(&mut self, source: &Arc<dyn ImageSource>, index: usize) {
        if (self.media.active_image.is_some() && self.source.pending_reload_notice_key.is_none())
            || self.startup_fast_decode_matches_entry(source.as_ref(), index)
        {
            self.cache
                .prefetch_neighbors_only(source, self.source.source_id, index);
        } else {
            self.cache
                .request_and_prefetch(source, self.source.source_id, index);
        }
    }

    pub(super) fn active_cache_key(&self) -> Option<crate::cache::CacheKey> {
        let source = self.source.source.as_deref()?;
        cache_key_for(source, self.source.source_id, self.source.active_index)
    }

    pub(super) fn handle_decode_ready(&mut self) {
        let results = self.cache.poll_results();
        let Some(active_key) = self.active_cache_key() else {
            return;
        };

        for res in results {
            if res.key != active_key {
                continue;
            }
            if res.cancelled {
                if (self.media.active_image.is_none()
                    || self.source.pending_reload_notice_key.as_ref() == Some(&res.key))
                    && let Some(source) = self.source.source.clone()
                {
                    self.request_or_prefetch_active(&source, self.source.active_index);
                }
                continue;
            }
            let is_reload = self.source.pending_reload_notice_key.as_ref() == Some(&res.key);
            let color_profile_refresh = self
                .media
                .active_image
                .as_ref()
                .is_some_and(|cur| cur.color_target != self.color_target);
            if self.edit.has_unsaved_edits()
                || (self.media.active_image.is_some() && !is_reload && !color_profile_refresh)
            {
                if is_reload {
                    self.source.pending_reload_notice_key = None;
                }
                continue;
            }
            match res.result {
                Ok(img) => {
                    self.source.pending_reload_notice_key = None;
                    self.source.pending_write_retry_key = None;
                    self.activate_decoded_image(img);
                    if is_reload {
                        self.ui_state
                            .show_toast("Reloaded updated image", Duration::from_secs(2));
                    }
                    self.request_redraw();
                }
                Err(DecodeError::Source(SourceError::PasswordRequired)) => {
                    self.ui_state.loading = false;
                    if let Some(archive_path) = self.source.active_archive_path.clone() {
                        self.open_password_prompt(
                            archive_path,
                            None,
                            Some(self.source.active_index),
                        );
                    } else {
                        self.ui_state.error_title = Some("Password required".to_owned());
                        self.ui_state.error_message =
                            Some(SourceError::PasswordRequired.to_string());
                    }
                    self.request_redraw();
                }
                Err(DecodeError::Source(SourceError::WrongPassword)) => {
                    self.ui_state.loading = false;
                    if let Some(archive_path) = self.source.active_archive_path.clone() {
                        self.source
                            .archive_passwords
                            .remove(&archive_password_key(&archive_path));
                        self.open_password_prompt(
                            archive_path,
                            Some("Incorrect password.".to_owned()),
                            Some(self.source.active_index),
                        );
                    } else {
                        self.ui_state.error_title = Some("Incorrect password".to_owned());
                        self.ui_state.error_message = Some(SourceError::WrongPassword.to_string());
                    }
                    self.request_redraw();
                }
                Err(DecodeError::Source(SourceError::NotFound(msg))) => {
                    self.source.pending_reload_notice_key = None;
                    self.ui_state.loading = false;
                    self.ui_state.error_title = Some("File not found".to_owned());
                    self.ui_state.error_message = Some(msg);
                    if let Some(gpu) = &mut self.gpu {
                        gpu.frame_renderer.viewport_mut().clear_image();
                    }
                    if self.source.active_folder.is_some() {
                        self.schedule_folder_rescan(self.source.source_id);
                    }
                    self.request_redraw();
                }
                Err(DecodeError::Source(SourceError::PermissionDenied(msg))) => {
                    self.source.pending_reload_notice_key = None;
                    self.ui_state.loading = false;
                    self.ui_state.error_title = Some("Permission denied".to_owned());
                    self.ui_state.error_message = Some(msg);
                    if let Some(gpu) = &mut self.gpu {
                        gpu.frame_renderer.viewport_mut().clear_image();
                    }
                    self.request_redraw();
                }
                Err(DecodeError::Source(SourceError::TooLarge(msg))) => {
                    self.source.pending_reload_notice_key = None;
                    self.ui_state.loading = false;
                    self.ui_state.error_title = Some("File too large".to_owned());
                    self.ui_state.error_message = Some(msg);
                    if let Some(gpu) = &mut self.gpu {
                        gpu.frame_renderer.viewport_mut().clear_image();
                    }
                    self.request_redraw();
                }
                Err(err) => {
                    // An external writer may have been mid-flush when the 180 ms rescan fired; schedule one retry.
                    if is_reload
                        && self.source.active_folder.is_some()
                        && self.source.pending_write_retry_key.as_ref() != Some(&res.key)
                    {
                        self.source.pending_write_retry_key = Some(res.key.clone());
                        self.source.folder_rescan_at =
                            Some(Instant::now() + Duration::from_millis(450));
                    } else {
                        self.source.pending_reload_notice_key = None;
                    }
                    self.ui_state.loading = false;
                    self.ui_state.error_title = Some("Unable to decode image".to_owned());
                    self.ui_state.error_message = Some(err.to_string());
                    if let Some(gpu) = &mut self.gpu {
                        gpu.frame_renderer.viewport_mut().clear_image();
                    }
                    self.request_redraw();
                }
            }
        }
    }

    pub(super) fn reconcile_entry_removed(
        &mut self,
        removed_id: &EntryId,
        removed_path: &Path,
        edit_generation: u64,
    ) {
        let Some(folder) = self.source.active_folder.clone() else {
            return;
        };
        let Some(resolved_id) = folder.entry_id_matching_path(removed_id, removed_path) else {
            return;
        };
        let was_active = self.source.active_entry_id.as_ref() == Some(&resolved_id);
        if was_active && self.edit.has_unsaved_edits() && self.edit.generation != edit_generation {
            self.apply_folder_rescan_result(Ok(folder.without_entry(&resolved_id)));
            return;
        }
        let old_len = folder.len();
        let removed_idx = folder
            .index_of(&resolved_id)
            .unwrap_or(self.source.active_index);
        let updated = Arc::new(folder.without_entry(&resolved_id));
        let source: Arc<dyn ImageSource> = updated.clone();
        self.source.active_folder = Some(updated.clone());
        self.ui_state
            .update_entries_preserving_filter(source.entry_summaries());
        self.source.source = Some(source);

        if was_active {
            if let Some(next_idx) = next_index_after_delete(removed_idx, old_len) {
                self.select_entry_immediate(next_idx);
            } else {
                self.enter_empty_folder_state();
            }
        } else if let Some(active_id) = &self.source.active_entry_id
            && let Some(new_idx) = updated.index_of(active_id)
        {
            self.source.active_index = new_idx;
            self.ui_state.entry_index = new_idx;
            self.ui_state.entry_count = updated.len();
            self.update_window_title();
        }
    }

    pub(super) fn apply_user_sort_order(&mut self, order: FolderSortOrder) {
        self.settings.current.sort_order = order;
        self.ui_state.sort_order = order;
        self.ui_state.sort_matched_explorer = false;
        self.sync_settings_from_runtime();

        let Some(folder) = self.source.active_folder.clone() else {
            self.request_redraw();
            return;
        };
        let resorted = Arc::new(folder.resorted(order));
        let source: Arc<dyn ImageSource> = resorted.clone();
        self.source.active_folder = Some(resorted.clone());
        self.ui_state
            .update_entries_preserving_filter(source.entry_summaries());
        self.source.source = Some(source.clone());

        if !resorted.is_empty()
            && let Some(active_id) = &self.source.active_entry_id
            && let Some(new_idx) = resorted.index_of(active_id)
        {
            self.source.active_index = new_idx;
            self.ui_state.entry_index = new_idx;
            self.ui_state.entry_count = resorted.len();
            self.ui_state.expand_ancestors_of(new_idx);
            self.request_or_prefetch_active(&source, new_idx);
            self.update_window_title();
        }

        self.request_redraw();
    }

    pub(super) fn start_watcher_for_folder(&mut self, dir: &Path) {
        let watched_source_id = self.source.source_id;
        let proxy = self.proxy.clone();
        self.source.folder_watcher = match FolderWatcher::start(dir, move || {
            let _ = proxy.send_event(AppEvent::FolderWatchDirty(watched_source_id));
        }) {
            Ok(watcher) => Some(watcher),
            Err(err) => {
                eprintln!("warning: {err}");
                None
            }
        };
    }

    pub(super) fn schedule_folder_rescan(&mut self, source_id: SourceId) {
        if source_id != self.source.source_id || self.source.active_folder.is_none() {
            return;
        }
        self.source.folder_rescan_at = Some(Instant::now() + Duration::from_millis(180));
    }

    pub(super) fn start_folder_rescan_if_ready(&mut self) {
        self.source.folder_rescan_at = None;
        if self.source.active_file_unavailable() && self.edit.has_unsaved_edits() {
            self.source.folder_rescan_pending = false;
            return;
        }
        if self.has_file_op_in_flight() || self.source.folder_rescan_in_flight {
            self.source.folder_rescan_pending = true;
            return;
        }
        let Some(folder) = self.source.active_folder.clone() else {
            self.source.folder_rescan_pending = false;
            return;
        };
        self.source.folder_rescan_pending = false;
        self.source.folder_rescan_in_flight = true;

        let source_id = self.source.source_id;
        let proxy = self.proxy.clone();
        let spawn_res = std::thread::Builder::new()
            .name("quicklime-rescan".to_owned())
            .spawn(move || {
                let result = folder.rescan();
                let _ = proxy.send_event(AppEvent::FolderRescanned { source_id, result });
            });
        if spawn_res.is_err() {
            self.source.folder_rescan_in_flight = false;
        }
    }

    pub(super) fn handle_folder_rescanned(
        &mut self,
        source_id: SourceId,
        res: Result<FolderSource, String>,
    ) {
        self.source.folder_rescan_in_flight = false;

        if source_id == self.source.source_id && !self.source.folder_rescan_pending {
            self.apply_folder_rescan_result(res);
        }

        if self.source.folder_rescan_pending && !self.has_file_op_in_flight() {
            self.start_folder_rescan_if_ready();
        }
        self.request_redraw();
    }

    pub(super) fn apply_folder_rescan_result(&mut self, res: Result<FolderSource, String>) {
        if self
            .source
            .defer_rescan_for_edits(self.edit.has_unsaved_edits(), res.as_ref().ok())
        {
            self.ui_state.delete_confirm = None;
            self.ui_state.rename_prompt = None;
            self.sync_edit_ui_state();
            self.ui_state.show_toast(
                "Original file changed or unavailable. Unsaved edits are still open.",
                Duration::from_secs(5),
            );
            return;
        }
        let rescanned = match res {
            Ok(rescanned) => rescanned,
            Err(err) => {
                let Some(prev_folder) = self.source.active_folder.clone() else {
                    return;
                };
                let dir = prev_folder.dir_path();
                if !dir.is_dir() || std::fs::read_dir(dir).is_err() {
                    self.source.folder_watcher = None;
                    self.source.folder_rescan_at = None;
                    self.source.folder_rescan_pending = false;
                    self.source.pending_reload_notice_key = None;
                    self.source.pending_write_retry_key = None;
                    self.enter_empty_folder_state();
                    self.ui_state.clear_entries();
                    self.ui_state.error_title = Some("Folder unavailable".to_owned());
                    self.ui_state.error_message = Some(err.clone());
                    if let Some(gpu) = &mut self.gpu {
                        gpu.frame_renderer.viewport_mut().clear_image();
                    }
                    self.ui_state.show_toast(err, Duration::from_secs(4));
                }
                return;
            }
        };
        let Some(prev_folder) = self.source.active_folder.clone() else {
            return;
        };
        if self.source.unavailable_entry.take().is_some() {
            self.sync_edit_ui_state();
        }
        // A user sort can change while the worker is scanning the folder.
        let rescanned = if rescanned.sort_order() != prev_folder.sort_order() {
            rescanned.resorted(prev_folder.sort_order())
        } else {
            rescanned
        };
        if prev_folder.content_matches(&rescanned) {
            if self.source.pending_write_retry_key.is_some()
                && self.source.pending_write_retry_key == self.source.pending_reload_notice_key
                && !self.edit.has_unsaved_edits()
                && let Some(source) = self.source.source.clone()
            {
                self.cache.request_and_prefetch(
                    &source,
                    self.source.source_id,
                    self.source.active_index,
                );
            }
            return;
        }

        let old_len = prev_folder.len();
        let old_index = self.source.active_index;
        let old_active_id = self.source.active_entry_id.clone();
        let old_revision = old_active_id
            .as_ref()
            .and_then(|id| prev_folder.index_of(id))
            .map(|idx| prev_folder.entry_revision(idx));

        let updated_arc = Arc::new(rescanned);
        let source: Arc<dyn ImageSource> = updated_arc.clone();
        self.source.active_folder = Some(updated_arc.clone());
        self.ui_state
            .update_entries_preserving_filter(source.entry_summaries());
        self.source.source = Some(source.clone());

        if updated_arc.is_empty() {
            self.source.pending_reload_notice_key = None;
            self.enter_empty_folder_state();
        } else if let Some(active_id) = &old_active_id {
            if let Some(new_idx) = updated_arc.index_of(active_id) {
                let new_rev = updated_arc.entry_revision(new_idx);
                self.source.active_index = new_idx;
                self.ui_state.entry_index = new_idx;
                self.ui_state.entry_count = updated_arc.len();
                if let Some(meta) = updated_arc.entry_meta(new_idx) {
                    self.ui_state.active_path = updated_arc.entry_path(new_idx);
                    self.ui_state.active_full_label = Some(meta.full_label);
                    self.ui_state.display_name = Some(meta.display_name);
                    self.ui_state.file_size = meta.byte_size;
                }
                self.ui_state.expand_ancestors_of(new_idx);
                self.update_window_title();

                if old_revision != Some(new_rev) {
                    self.source.pending_write_retry_key = None;
                    self.source.pending_reload_notice_key = None;
                    if self.source.backing_revision == Some(new_rev) {
                        self.refresh_fs_metadata();
                    } else if entry_is_video(updated_arc.as_ref(), new_idx) {
                        self.open_video_entry(&source, new_idx);
                        self.ui_state
                            .show_toast("Reloaded updated video", Duration::from_secs(2));
                        self.cache
                            .request_and_prefetch(&source, self.source.source_id, new_idx);
                    } else {
                        self.source.pending_reload_notice_key =
                            cache_key_for(updated_arc.as_ref(), self.source.source_id, new_idx);
                        if let Some(key) = &self.source.pending_reload_notice_key
                            && let Some(cached) = self.cache.get(key)
                        {
                            self.source.pending_reload_notice_key = None;
                            self.activate_decoded_image(cached);
                            self.ui_state
                                .show_toast("Reloaded updated image", Duration::from_secs(2));
                        } else {
                            self.cache.request_and_prefetch(
                                &source,
                                self.source.source_id,
                                new_idx,
                            );
                        }
                    }
                } else {
                    self.request_or_prefetch_active(&source, new_idx);
                }
            } else {
                self.source.pending_reload_notice_key = None;
                let next_idx = next_index_after_delete(old_index, old_len).unwrap_or(0);
                self.select_entry_immediate(next_idx);
            }
        } else {
            self.source.pending_reload_notice_key = None;
            self.select_entry_immediate(0);
        }
    }

    pub(super) fn enter_empty_folder_state(&mut self) {
        self.startup.fast_opened_image = None;
        self.startup.fast_target = None;
        self.source.active_index = 0;
        self.source.active_entry_id = None;
        self.clear_active_media();
        self.ui_state.active_path = None;
        self.ui_state.fs_metadata = None;
        self.ui_state.active_full_label = None;
        self.ui_state.display_name = None;
        self.ui_state.entry_index = 0;
        self.ui_state.entry_count = 0;
        self.ui_state.image_dimensions = None;
        self.ui_state.file_size = None;
        self.ui_state.format_name = None;
        self.ui_state.anim_frame_index = 0;
        self.ui_state.anim_frame_count = 0;
        self.ui_state.anim_playing = false;
        self.ui_state.anim_is_multi_page = false;
        self.ui_state.loading = false;
        self.ui_state.error_title = None;
        self.ui_state.error_message = None;
        self.cache.cancel_pending();
        if let Some(gpu) = &mut self.gpu {
            gpu.frame_renderer.viewport_mut().clear_image();
        }
        self.update_window_title();
    }
}

pub(super) fn entry_is_video(source: &dyn ImageSource, index: usize) -> bool {
    source
        .entry_meta(index)
        .and_then(|meta| meta.extension)
        .as_deref()
        .is_some_and(is_supported_video_extension)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn jpeg_session_preserves_visible_pixels_across_save_drag_and_undo() {
        use crate::app::edit::SaveOutcome;
        use crate::ui::UiAction;
        use winit::event_loop::EventLoop;
        use winit::platform::windows::EventLoopBuilderExtWindows;

        let event_loop = EventLoop::<AppEvent>::with_user_event()
            .with_any_thread(true)
            .build()
            .unwrap();
        let mut app = QuicklimeApp::new(
            None,
            event_loop.create_proxy(),
            None,
            Default::default(),
            None,
            None,
            None,
        );
        let dir =
            std::env::temp_dir().join(format!("quicklime_edit_session_{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("color.jpg");
        image::RgbImage::from_pixel(16, 16, image::Rgb([240u8, 24, 18]))
            .save(&path)
            .unwrap();
        let (folder, index) = FolderSource::open(&path).unwrap();
        let source = Arc::new(folder);
        app.source.active_folder = Some(source.clone());
        app.source.source = Some(source.clone());
        let decoded =
            crate::codec::decode_bytes(&std::fs::read(&path).unwrap(), Some("jpg")).unwrap();
        let key = cache_key_for(source.as_ref(), app.source.source_id, index).unwrap();
        app.cache.insert(key, Arc::new(decoded));
        app.select_entry_immediate(index);
        app.source.open_results.lock().unwrap().push(OpenOutcome {
            generation: app.source.open_generation,
            edit_generation: app.edit.generation,
            path: dir.clone(),
            result: OpenResult::Folder(Ok((source.rescan().unwrap(), index, false))),
        });
        app.apply_monochrome();
        app.handle_source_opened();
        assert!(app.edit.has_unsaved_edits());
        app.request_delete_active(true);
        assert!(
            !app.ui_state
                .unsaved_modal
                .as_ref()
                .unwrap()
                .can_save_in_place
        );
        app.handle_ui_actions(vec![UiAction::UnsavedDiscard]);
        assert!(app.ui_state.delete_confirm.take().is_some());
        assert!(app.edit.has_unsaved_edits());

        app.edit.session.as_mut().unwrap().mark_saved();
        let drag = app.prepare_drag_out_file().unwrap();
        assert_ne!(drag.path(), path);
        let gray = image::open(drag.path())
            .unwrap()
            .to_rgb8()
            .get_pixel(0, 0)
            .0;
        assert_eq!(gray[0], gray[1]);
        assert_eq!(app.save_active_image(false), SaveOutcome::Saved);
        app.undo_edit();
        assert_eq!(app.save_active_image(false), SaveOutcome::Saved);
        let restored = image::open(&path).unwrap().to_rgb8().get_pixel(0, 0).0;
        assert!(restored[0] > 200 && restored[1] < 60);

        let target = dir.join("next.jpg");
        std::fs::copy(&path, &target).unwrap();
        app.apply_folder_rescan_result(source.rescan());
        app.apply_monochrome();
        app.step_entry(1);
        std::fs::copy(&path, dir.join("a.jpg")).unwrap();
        app.apply_folder_rescan_result(source.rescan());
        app.handle_ui_actions(vec![UiAction::UnsavedDiscard]);
        assert_eq!(app.ui_state.active_path.as_ref(), Some(&target));
        drop(app);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rescan_preserves_a_missing_edited_entry_even_when_its_index_is_reused() {
        let dir =
            std::env::temp_dir().join(format!("quicklime_edited_rescan_{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("a.png");
        std::fs::write(&path, b"a").unwrap();
        std::fs::write(dir.join("b.png"), b"b").unwrap();
        let (folder, index) = FolderSource::open(&path).unwrap();
        let mut state = SourceState::new();
        state.active_entry_id = folder.entry_id(index);
        state.backing_revision = Some(folder.entry_revision(index));
        assert!(!state.defer_rescan_for_edits(true, Some(&folder)));

        std::fs::write(&path, b"replacement").unwrap();
        assert!(state.defer_rescan_for_edits(true, Some(&folder.rescan().unwrap())));
        state.unavailable_entry = None;

        std::fs::remove_file(&path).unwrap();
        let scan = folder.rescan().unwrap();
        assert_ne!(scan.entry_id(index), state.active_entry_id);
        assert!(!state.defer_rescan_for_edits(false, Some(&scan)));
        assert!(state.defer_rescan_for_edits(true, Some(&scan)));
        assert!(!state.defer_rescan_for_edits(false, Some(&scan)));
        assert!(state.active_file_unavailable());
        state.active_entry_id = scan.entry_id(index);
        assert!(!state.active_file_unavailable());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
