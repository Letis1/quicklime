use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{KeyCode, PhysicalKey};

use crate::ops::{CropTransform, QuickFilter, nudge_crop_rect};
use crate::platform;
use crate::render::ZoomMode;
use crate::settings::{KeyBinding, ShortcutAction};
use crate::source::{FolderSortOrder, SourceError};
use crate::ui::{ShortcutConflictPrompt, UiAction, WindowsIntegrationState};

use super::edit::SaveOutcome;
use super::{QuicklimeApp, ZOOM_STEP_FACTOR};

impl QuicklimeApp {
    pub(super) fn handle_ui_actions(&mut self, actions: Vec<UiAction>) {
        for action in actions {
            match action {
                UiAction::OpenFileDialog => self.request_open_file_dialog(),
                UiAction::PrevImage => self.step_entry(-1),
                UiAction::NextImage => self.step_entry(1),
                UiAction::SelectEntry(idx) => self.select_entry(idx),
                UiAction::ZoomIn => self.zoom_by(ZOOM_STEP_FACTOR, None),
                UiAction::ZoomOut => self.zoom_by(1.0 / ZOOM_STEP_FACTOR, None),
                UiAction::ZoomShrinkToFit => self.set_zoom_mode(ZoomMode::ShrinkToFit),
                UiAction::ZoomFitWindow => self.set_zoom_mode(ZoomMode::FitToWindow),
                UiAction::ZoomActual => self.set_zoom_mode(ZoomMode::ActualSize),
                UiAction::ToggleSmooth => self.toggle_smooth(),
                UiAction::ApplyMonochrome => self.apply_monochrome(),
                UiAction::ApplyQuickFilter(filter) => self.apply_quick_filter(filter),
                UiAction::AutoFillLevels => self.auto_fill_levels(),
                UiAction::OpenWallpaperDialog => self.open_wallpaper_dialog(),
                UiAction::SetWallpaper(style) => self.apply_wallpaper_from_modal(style),
                UiAction::CancelWallpaperDialog => {
                    self.ui_state.wallpaper_modal = None;
                    self.request_redraw();
                }
                UiAction::OpenPrintDialog => self.open_print_dialog(),
                UiAction::OpenPrinterProperties => self.request_open_printer_properties(),
                UiAction::SubmitPrint => self.submit_print_from_modal(),
                UiAction::CancelPrintDialog => {
                    self.close_print_modal();
                    self.request_redraw();
                }
                UiAction::CopyImage => self.copy_active_image_to_clipboard(),
                UiAction::PasteImage => self.paste_from_clipboard(),
                UiAction::StartDragOut => self.request_drag_out(),
                UiAction::OpenRenameDialog => self.request_open_rename_modal(),
                UiAction::SubmitRename(new_name) => self.submit_rename(new_name),
                UiAction::CancelRename => {
                    self.ui_state.rename_prompt = None;
                    self.request_redraw();
                }
                UiAction::RevealInExplorer => self.reveal_active_in_explorer(),
                UiAction::OpenWindowsIntegration => {
                    self.ui_state.windows_integration = Some(WindowsIntegrationState {
                        status: platform::query_windows_integration_status(),
                        status_message: None,
                        error_message: None,
                    });
                    self.request_redraw();
                }
                UiAction::CloseWindowsIntegration => {
                    self.ui_state.windows_integration = None;
                    self.request_redraw();
                }
                UiAction::SetImageAssociations(enabled) => {
                    let res = platform::set_image_associations(enabled);
                    self.update_windows_integration_feedback(
                        res,
                        if enabled {
                            "File associations updated."
                        } else {
                            "File associations removed."
                        },
                    );
                }
                UiAction::SetArchiveContextMenu(enabled) => {
                    let res = platform::set_archive_context_menu(enabled);
                    self.update_windows_integration_feedback(
                        res,
                        if enabled {
                            "Archive right-click menu enabled."
                        } else {
                            "Archive right-click menu removed."
                        },
                    );
                }
                UiAction::SetFolderContextMenu(enabled) => {
                    let res = platform::set_folder_context_menu(enabled);
                    self.update_windows_integration_feedback(
                        res,
                        if enabled {
                            "Folder right-click menu enabled."
                        } else {
                            "Folder right-click menu removed."
                        },
                    );
                }
                UiAction::OpenWindowsDefaultApps => {
                    if let Err(err) = platform::open_windows_default_apps() {
                        if let Some(integ) = &mut self.ui_state.windows_integration {
                            integ.error_message = Some(err);
                            integ.status_message = None;
                        }
                        self.request_redraw();
                    }
                }
                UiAction::OpenSettings => self.open_settings_modal(),
                UiAction::CloseSettings => self.close_settings_modal(),
                UiAction::ApplySettings(next) => self.apply_settings_from_modal(*next),
                UiAction::RevealSettingsFile => self.reveal_settings_file(),
                UiAction::DeleteImage => self.request_delete_active(false),
                UiAction::RestoreLastDeleted => self.request_restore_last_deleted(),
                UiAction::ConfirmPermanentDelete => self.confirm_permanent_delete(),
                UiAction::CancelPermanentDelete => {
                    self.ui_state.delete_confirm = None;
                    self.request_redraw();
                }
                UiAction::SetSortKey(key) => {
                    let order = FolderSortOrder {
                        key,
                        direction: self.ui_state.sort_order.direction,
                    };
                    self.apply_user_sort_order(order);
                }
                UiAction::SetSortDirection(direction) => {
                    let order = FolderSortOrder {
                        key: self.ui_state.sort_order.key,
                        direction,
                    };
                    self.apply_user_sort_order(order);
                }
                UiAction::ToggleMatchExplorerSort => {
                    self.ui_state.match_explorer_sort = !self.ui_state.match_explorer_sort;
                    self.sync_settings_from_runtime();
                    self.request_redraw();
                }
                UiAction::ToggleFullscreen => self.toggle_fullscreen(),
                UiAction::ToggleFilesSidebar => self.toggle_files_sidebar(),
                UiAction::ToggleInfoPanel => self.toggle_info_panel(),
                UiAction::AnimTogglePlay => self.toggle_anim_play(),
                UiAction::AnimStepPrev => self.step_anim_frame(-1),
                UiAction::AnimStepNext => self.step_anim_frame(1),
                UiAction::VideoTogglePlay => self.toggle_video_play(),
                UiAction::VideoSeek(secs) => self.seek_video(secs),
                UiAction::VideoStepPrev => self.step_video_frame(false),
                UiAction::VideoStepNext => self.step_video_frame(true),
                UiAction::VideoToggleMute => self.toggle_video_mute(),
                UiAction::VideoSetVolume(vol) => self.set_video_volume(vol),
                UiAction::VideoToggleLoop => self.toggle_video_loop(),
                UiAction::VideoPlayGated => self.play_gated_video(),
                UiAction::OpenActiveInDefaultApp => self.open_active_in_default_app(),
                UiAction::SubmitArchivePassword {
                    path,
                    password,
                    resume_entry_index,
                } => {
                    if let Some(idx) = resume_entry_index
                        && self.source.active_archive_path.as_deref() == Some(path.as_path())
                        && let Some(source) = self.source.source.clone()
                    {
                        match source.unlock_entry(idx, &password) {
                            Ok(()) => {
                                self.ui_state.password_prompt = None;
                                self.select_entry(idx);
                            }
                            Err(SourceError::WrongPassword) => {
                                self.open_password_prompt(
                                    path,
                                    Some("Incorrect password.".to_owned()),
                                    resume_entry_index,
                                );
                                self.request_redraw();
                            }
                            Err(_) => {
                                self.open_archive_path(path, Some(password), resume_entry_index)
                            }
                        }
                    } else {
                        self.open_archive_path(path, Some(password), resume_entry_index);
                    }
                }
                UiAction::CancelArchivePassword => {
                    self.ui_state.password_prompt = None;
                    self.request_redraw();
                }
                UiAction::ToggleCropMode => self.enter_crop_mode(),
                UiAction::ApplyCrop => self.apply_crop(),
                UiAction::CropToClipboard => self.crop_to_clipboard(),
                UiAction::CropToFile => self.crop_to_file(),
                UiAction::CancelCrop => self.cancel_crop_mode(),
                UiAction::ToggleCensorMode => self.enter_censor_mode(),
                UiAction::ApplyCensor => self.apply_censor(),
                UiAction::CancelCensor => self.cancel_censor_mode(),
                UiAction::ToggleColorAdjustMode => self.enter_color_adjust_mode(),
                UiAction::ApplyColorAdjust => self.apply_color_adjust(),
                UiAction::CancelColorAdjust => self.cancel_color_adjust_mode(),
                UiAction::ToggleQrReader => self.toggle_qr_reader(),
                UiAction::CloseQrReader => self.close_qr_reader(),
                UiAction::RescanQrReader => self.rescan_qr_reader(),
                UiAction::OpenQrUrl(url) => self.open_qr_url(url),
                UiAction::RotateCw => {
                    self.apply_orientation_edit(CropTransform::RotateCw);
                }
                UiAction::RotateCcw => {
                    self.apply_orientation_edit(CropTransform::RotateCcw);
                }
                UiAction::Rotate180 => {
                    self.apply_orientation_edit(CropTransform::Rotate180);
                }
                UiAction::FlipHorizontal => {
                    self.apply_orientation_edit(CropTransform::FlipHorizontal);
                }
                UiAction::FlipVertical => {
                    self.apply_orientation_edit(CropTransform::FlipVertical);
                }
                UiAction::OpenResizeDialog => self.open_resize_dialog(),
                UiAction::ApplyResize {
                    width,
                    height,
                    filter,
                } => self.apply_resize(width, height, filter),
                UiAction::CancelResize => {
                    self.ui_state.resize_modal = None;
                    self.request_redraw();
                }
                UiAction::EditUndo => self.undo_edit(),
                UiAction::EditRedo => self.redo_edit(),
                UiAction::SaveImage => {
                    let _ = self.save_active_image(false);
                }
                UiAction::SaveImageAs => {
                    let _ = self.save_active_image(true);
                }
                UiAction::SavePanelOptionsChanged => self.schedule_save_estimate(),
                UiAction::ConfirmSavePanel => self.confirm_save_panel(),
                UiAction::CancelSavePanel => self.close_save_panel(true),
                UiAction::UnsavedSave => {
                    self.ui_state.unsaved_modal = None;
                    match self.save_active_image(false) {
                        SaveOutcome::Saved => {
                            if let Some(action) = self.edit.pending_unsaved_action.take() {
                                self.execute_pending_unsaved_action(action);
                            }
                        }
                        SaveOutcome::OpenedSaveAsPanel => {}
                        SaveOutcome::Failed => {
                            self.edit.pending_unsaved_action = None;
                        }
                    }
                }
                UiAction::UnsavedSaveAs => {
                    self.ui_state.unsaved_modal = None;
                    if !self.open_save_as_panel() {
                        self.edit.pending_unsaved_action = None;
                    }
                }
                UiAction::UnsavedDiscard => {
                    self.ui_state.unsaved_modal = None;
                    self.edit.session = None;
                    self.edit.jpeg_lossless = None;
                    self.clear_anim_edit_state();
                    self.ui_state.crop = None;
                    self.ui_state.censor = None;
                    self.clear_adjust_panel();
                    self.close_qr_reader();
                    self.close_save_panel(false);
                    self.sync_edit_ui_state();
                    self.update_window_title();
                    if let Some(action) = self.edit.pending_unsaved_action.take() {
                        self.execute_pending_unsaved_action(action);
                    }
                }
                UiAction::UnsavedCancel => {
                    self.ui_state.unsaved_modal = None;
                    self.edit.pending_unsaved_action = None;
                    self.request_redraw();
                }
            }
        }
    }

    pub(super) fn handle_shortcut_capture_key(&mut self, key_event: &KeyEvent) {
        if key_event.state != ElementState::Pressed || key_event.repeat {
            return;
        }
        let PhysicalKey::Code(code) = key_event.physical_key else {
            return;
        };
        if code == KeyCode::Escape {
            if let Some(modal) = &mut self.ui_state.settings_modal {
                modal.capturing = None;
            }
            return;
        }
        let ctrl = self.camera.modifiers.control_key();
        let shift = self.camera.modifiers.shift_key();
        let alt = self.camera.modifiers.alt_key();
        let Some(binding) = KeyBinding::from_key_event(key_event, ctrl, shift, alt) else {
            return;
        };

        let mut apply_draft = None;
        if let Some(modal) = &mut self.ui_state.settings_modal
            && let Some(target) = modal.capturing.take()
        {
            let conflicts = modal
                .draft
                .keybindings
                .conflicts_for(target.action, binding);
            if conflicts.is_empty() {
                modal
                    .draft
                    .keybindings
                    .assign_binding(target.action, target.slot_index, binding);
                modal.conflict_prompt = None;
                apply_draft = Some(modal.draft.clone());
            } else {
                modal.conflict_prompt = Some(ShortcutConflictPrompt {
                    target,
                    binding,
                    conflicts,
                });
            }
        }
        if let Some(draft) = apply_draft {
            self.apply_settings_from_modal(draft);
        }
    }

    pub(super) fn handle_key_event(&mut self, key_event: &KeyEvent) -> bool {
        if key_event.state != ElementState::Pressed {
            return false;
        }
        let PhysicalKey::Code(code) = key_event.physical_key else {
            return false;
        };
        let ctrl = self.camera.modifiers.control_key();
        let alt = self.camera.modifiers.alt_key();
        let shift = self.camera.modifiers.shift_key();
        let in_edit_panel = self.ui_state.crop.is_some()
            || self.ui_state.censor.is_some()
            || self.ui_state.color_adjust.is_some();

        if self.ui_state.crop.is_some() {
            match code {
                KeyCode::Enter | KeyCode::NumpadEnter => {
                    if !key_event.repeat {
                        self.apply_crop();
                        return true;
                    }
                    return false;
                }
                KeyCode::Escape => {
                    if !key_event.repeat {
                        if self.ui_state.context_menu_pos.is_some() {
                            self.ui_state.context_menu_pos = None;
                            self.request_redraw();
                        } else {
                            self.cancel_crop_mode();
                        }
                        return true;
                    }
                    return false;
                }
                KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::ArrowUp
                | KeyCode::ArrowDown => {
                    if alt {
                        return false;
                    }
                    let step = if ctrl { 10 } else { 1 };
                    let (dx, dy) = match code {
                        KeyCode::ArrowLeft => (-step, 0),
                        KeyCode::ArrowRight => (step, 0),
                        KeyCode::ArrowUp => (0, -step),
                        KeyCode::ArrowDown => (0, step),
                        _ => (0, 0),
                    };
                    let resize_edge = shift;
                    if let Some((img_w, img_h)) = self.ui_state.image_dimensions
                        && let Some(crop) = &mut self.ui_state.crop
                        && let Some(rect) = crop.rect
                    {
                        let mut next = nudge_crop_rect(rect, dx, dy, resize_edge, img_w, img_h);
                        if resize_edge
                            && let Some((rw, rh)) = crop.preset.ratio(img_w, img_h, crop.swapped)
                        {
                            next = crate::ops::fit_crop_to_aspect(next, img_w, img_h, rw, rh);
                        }
                        crop.rect = Some(next);
                        self.request_redraw();
                    }
                    return true;
                }
                KeyCode::Backspace | KeyCode::Delete => {
                    if !key_event.repeat
                        && let Some(crop) = &mut self.ui_state.crop
                        && crop.rect.is_some()
                    {
                        crop.rect = None;
                        crop.drag = None;
                        self.request_redraw();
                        return true;
                    }
                    return false;
                }
                _ => {}
            }
        } else if self.ui_state.color_adjust.is_some() {
            match code {
                KeyCode::Enter | KeyCode::NumpadEnter => {
                    if !key_event.repeat {
                        self.apply_color_adjust();
                        return true;
                    }
                    return false;
                }
                KeyCode::Escape => {
                    if !key_event.repeat {
                        if self.ui_state.context_menu_pos.is_some() {
                            self.ui_state.context_menu_pos = None;
                            self.request_redraw();
                        } else {
                            self.cancel_color_adjust_mode();
                        }
                        return true;
                    }
                    return false;
                }
                _ => {}
            }
        } else if self.ui_state.censor.is_some() {
            match code {
                KeyCode::Enter | KeyCode::NumpadEnter => {
                    if !key_event.repeat {
                        self.apply_censor();
                        return true;
                    }
                    return false;
                }
                KeyCode::Escape => {
                    if !key_event.repeat {
                        if self.ui_state.context_menu_pos.is_some() {
                            self.ui_state.context_menu_pos = None;
                            self.request_redraw();
                        } else {
                            self.cancel_censor_mode();
                        }
                        return true;
                    }
                    return false;
                }
                KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::ArrowUp
                | KeyCode::ArrowDown => {
                    if alt {
                        return false;
                    }
                    let step = if ctrl { 10 } else { 1 };
                    let (dx, dy) = match code {
                        KeyCode::ArrowLeft => (-step, 0),
                        KeyCode::ArrowRight => (step, 0),
                        KeyCode::ArrowUp => (0, -step),
                        KeyCode::ArrowDown => (0, step),
                        _ => (0, 0),
                    };
                    if let Some((img_w, img_h)) = self.ui_state.image_dimensions
                        && let Some(censor) = &mut self.ui_state.censor
                        && let Some(rect) = censor.rect
                    {
                        censor.rect = Some(nudge_crop_rect(rect, dx, dy, shift, img_w, img_h));
                        self.request_redraw();
                    }
                    return true;
                }
                KeyCode::Backspace | KeyCode::Delete => {
                    if !key_event.repeat
                        && let Some(censor) = &mut self.ui_state.censor
                        && censor.rect.is_some()
                    {
                        censor.rect = None;
                        censor.drag = None;
                        self.request_redraw();
                        return true;
                    }
                    return false;
                }
                _ => {}
            }
        }

        if code == KeyCode::Escape && !key_event.repeat {
            if self.ui_state.context_menu_pos.is_some() {
                self.ui_state.context_menu_pos = None;
                self.request_redraw();
                return true;
            }
            if self.ui_state.qr_reader.is_some() {
                self.close_qr_reader();
                return true;
            }
            if self.ui_state.fullscreen {
                self.toggle_fullscreen();
                return true;
            }
        }

        let is_video = self.media.video_player.is_some();
        let Some(mut action) = self
            .settings
            .current
            .keybindings
            .match_key_event(key_event, ctrl, shift, alt, is_video)
        else {
            return false;
        };

        // Preserve Space as video Play/Pause when Space is bound to NextImage (default).
        if is_video
            && code == KeyCode::Space
            && !ctrl
            && !alt
            && !shift
            && action == ShortcutAction::NextImage
        {
            action = ShortcutAction::PlayPause;
        }

        if in_edit_panel
            && matches!(
                action,
                ShortcutAction::NextImage
                    | ShortcutAction::PrevImage
                    | ShortcutAction::FirstImage
                    | ShortcutAction::LastImage
                    | ShortcutAction::Rename
                    | ShortcutAction::DeleteToRecycleBin
                    | ShortcutAction::DeletePermanently
                    | ShortcutAction::OpenFile
            )
        {
            return false;
        }

        if key_event.repeat && !action.allows_repeat() {
            return false;
        }

        self.execute_shortcut_action(action)
    }

    fn execute_shortcut_action(&mut self, action: ShortcutAction) -> bool {
        match action {
            ShortcutAction::NextImage => self.step_entry(1),
            ShortcutAction::PrevImage => self.step_entry(-1),
            ShortcutAction::FirstImage => self.select_entry(0),
            ShortcutAction::LastImage => {
                if let Some(source) = &self.source.source
                    && !source.is_empty()
                {
                    self.select_entry(source.len() - 1);
                }
            }
            ShortcutAction::ZoomIn => self.zoom_by(ZOOM_STEP_FACTOR, None),
            ShortcutAction::ZoomOut => self.zoom_by(1.0 / ZOOM_STEP_FACTOR, None),
            ShortcutAction::ZoomShrinkToFit => self.set_zoom_mode(ZoomMode::ShrinkToFit),
            ShortcutAction::ZoomFitWindow => self.set_zoom_mode(ZoomMode::FitToWindow),
            ShortcutAction::ZoomActual => self.set_zoom_mode(ZoomMode::ActualSize),
            ShortcutAction::ToggleSmooth => self.toggle_smooth(),
            ShortcutAction::ToggleFullscreen => self.toggle_fullscreen(),
            ShortcutAction::ToggleFilesSidebar => {
                if self.ui_state.fullscreen {
                    return false;
                }
                self.toggle_files_sidebar();
            }
            ShortcutAction::ToggleInfoPanel => {
                if self.ui_state.fullscreen {
                    return false;
                }
                self.toggle_info_panel();
            }
            ShortcutAction::ToggleQrReader => self.toggle_qr_reader(),
            ShortcutAction::OpenFile => self.request_open_file_dialog(),
            ShortcutAction::Save => {
                let _ = self.save_active_image(false);
            }
            ShortcutAction::SaveAs => {
                let _ = self.save_active_image(true);
            }
            ShortcutAction::CopyImage => self.copy_active_image_to_clipboard(),
            ShortcutAction::PasteImage => self.paste_from_clipboard(),
            ShortcutAction::Rename => self.request_open_rename_modal(),
            ShortcutAction::DeleteToRecycleBin => self.request_delete_active(false),
            ShortcutAction::DeletePermanently => self.request_delete_active(true),
            ShortcutAction::RevealInExplorer => self.reveal_active_in_explorer(),
            ShortcutAction::Print => self.open_print_dialog(),
            ShortcutAction::OpenSettings => self.open_settings_modal(),
            ShortcutAction::CropMode => self.enter_crop_mode(),
            ShortcutAction::CensorMode => self.enter_censor_mode(),
            ShortcutAction::AdjustMode => self.enter_color_adjust_mode(),
            ShortcutAction::RotateCw => self.apply_orientation_edit(CropTransform::RotateCw),
            ShortcutAction::RotateCcw => self.apply_orientation_edit(CropTransform::RotateCcw),
            ShortcutAction::FlipHorizontal => {
                self.apply_orientation_edit(CropTransform::FlipHorizontal);
            }
            ShortcutAction::FlipVertical => {
                self.apply_orientation_edit(CropTransform::FlipVertical);
            }
            ShortcutAction::Resize => self.open_resize_dialog(),
            ShortcutAction::Monochrome => self.apply_monochrome(),
            ShortcutAction::QuickNegative => self.apply_quick_filter(QuickFilter::Negative),
            ShortcutAction::QuickAutoContrast => {
                self.apply_quick_filter(QuickFilter::AutoContrast);
            }
            ShortcutAction::QuickAutoLevels => self.apply_quick_filter(QuickFilter::AutoLevels),
            ShortcutAction::Undo => {
                if self.edit.can_undo() {
                    self.undo_edit();
                } else {
                    self.request_restore_last_deleted();
                }
            }
            ShortcutAction::Redo => self.redo_edit(),
            ShortcutAction::PlayPause => {
                if self.media.video_player.is_some() {
                    self.toggle_video_play();
                } else {
                    self.toggle_anim_play();
                }
            }
            ShortcutAction::StepFramePrev => {
                if self.media.video_player.is_some() {
                    self.step_video_frame(false);
                } else {
                    self.step_anim_frame(-1);
                }
            }
            ShortcutAction::StepFrameNext => {
                if self.media.video_player.is_some() {
                    self.step_video_frame(true);
                } else {
                    self.step_anim_frame(1);
                }
            }
            ShortcutAction::VideoMute => self.toggle_video_mute(),
            ShortcutAction::VideoSeekForward => self.seek_video_relative(5.0),
            ShortcutAction::VideoSeekBackward => self.seek_video_relative(-5.0),
            ShortcutAction::VideoVolumeUp => self.set_video_volume(self.media.video_volume + 0.05),
            ShortcutAction::VideoVolumeDown => {
                self.set_video_volume(self.media.video_volume - 0.05);
            }
        }
        true
    }

    fn toggle_files_sidebar(&mut self) {
        let had_edit_panel = self.ui_state.crop.is_some()
            || self.ui_state.censor.is_some()
            || self.ui_state.color_adjust.is_some();
        if had_edit_panel {
            if self.ui_state.crop.is_some() {
                self.cancel_crop_mode();
            }
            if self.ui_state.censor.is_some() {
                self.cancel_censor_mode();
            }
            if self.ui_state.color_adjust.is_some() {
                self.cancel_color_adjust_mode();
            }
            self.ui_state.files_sidebar_open = true;
        } else {
            self.ui_state.files_sidebar_open = !self.ui_state.files_sidebar_open;
        }
        self.sync_settings_from_runtime();
        self.request_redraw();
    }

    fn toggle_info_panel(&mut self) {
        if self.ui_state.qr_reader.is_some() {
            self.close_qr_reader();
            self.ui_state.info_panel_open = true;
        } else {
            self.ui_state.info_panel_open = !self.ui_state.info_panel_open;
        }
        self.sync_settings_from_runtime();
        self.request_redraw();
    }
}
