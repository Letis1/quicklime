use winit::event::{ElementState, KeyEvent};
use winit::keyboard::{Key, KeyCode, PhysicalKey};
use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;

use crate::ops::{CropTransform, QuickFilter, nudge_crop_rect};
use crate::platform;
use crate::render::ZoomMode;
use crate::source::{FolderSortOrder, SourceError};
use crate::ui::{UiAction, WindowsIntegrationState};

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
                            "Image file associations updated."
                        } else {
                            "Image file associations removed."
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

    pub(super) fn handle_key_event(&mut self, key_event: &KeyEvent) -> bool {
        if key_event.state != ElementState::Pressed {
            return false;
        }
        let PhysicalKey::Code(code) = key_event.physical_key else {
            return false;
        };
        let (base_ch, logical_ch) =
            shortcut_chars(&key_event.key_without_modifiers(), &key_event.logical_key);
        let ctrl = self.camera.modifiers.control_key();
        let alt = self.camera.modifiers.alt_key();
        let shift = self.camera.modifiers.shift_key();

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
                KeyCode::Space
                | KeyCode::PageUp
                | KeyCode::PageDown
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::F2 => {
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
                KeyCode::ArrowLeft
                | KeyCode::ArrowRight
                | KeyCode::Space
                | KeyCode::PageUp
                | KeyCode::PageDown
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::Backspace
                | KeyCode::Delete
                | KeyCode::F2 => {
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
                KeyCode::Space
                | KeyCode::PageUp
                | KeyCode::PageDown
                | KeyCode::Home
                | KeyCode::End
                | KeyCode::F2 => {
                    return false;
                }
                _ => {}
            }
        }

        // Physical navigation, function, numpad, and escape keys (independent of character layout).
        if self.media.video_player.is_some() {
            match code {
                KeyCode::Space if !ctrl && !alt => {
                    if !key_event.repeat {
                        self.toggle_video_play();
                    }
                    return true;
                }
                KeyCode::ArrowRight if shift && !ctrl && !alt => {
                    self.seek_video_relative(5.0);
                    return true;
                }
                KeyCode::ArrowLeft if shift && !ctrl && !alt => {
                    self.seek_video_relative(-5.0);
                    return true;
                }
                KeyCode::ArrowUp if !ctrl && !alt && !shift => {
                    self.set_video_volume(self.media.video_volume + 0.05);
                    return true;
                }
                KeyCode::ArrowDown if !ctrl && !alt && !shift => {
                    self.set_video_volume(self.media.video_volume - 0.05);
                    return true;
                }
                _ => {}
            }
        }

        match code {
            KeyCode::ArrowRight | KeyCode::Space | KeyCode::PageDown => {
                self.step_entry(1);
                return true;
            }
            KeyCode::ArrowLeft | KeyCode::Backspace | KeyCode::PageUp => {
                self.step_entry(-1);
                return true;
            }
            KeyCode::Home => {
                self.select_entry(0);
                return true;
            }
            KeyCode::End => {
                if let Some(source) = &self.source.source
                    && !source.is_empty()
                {
                    self.select_entry(source.len() - 1);
                }
                return true;
            }
            KeyCode::NumpadDivide if !ctrl => {
                if shift {
                    self.set_zoom_mode(ZoomMode::FitToWindow);
                } else {
                    self.set_zoom_mode(ZoomMode::ShrinkToFit);
                }
                return true;
            }
            KeyCode::NumpadMultiply if !ctrl => {
                self.set_zoom_mode(ZoomMode::ActualSize);
                return true;
            }
            KeyCode::NumpadAdd => {
                self.zoom_by(ZOOM_STEP_FACTOR, None);
                return true;
            }
            KeyCode::NumpadSubtract => {
                self.zoom_by(1.0 / ZOOM_STEP_FACTOR, None);
                return true;
            }
            KeyCode::F11 if !key_event.repeat && !ctrl => {
                self.toggle_fullscreen();
                return true;
            }
            KeyCode::Escape if !key_event.repeat && self.ui_state.context_menu_pos.is_some() => {
                self.ui_state.context_menu_pos = None;
                self.request_redraw();
                return true;
            }
            KeyCode::Escape if !key_event.repeat && self.ui_state.qr_reader.is_some() => {
                self.close_qr_reader();
                return true;
            }
            KeyCode::Escape if !key_event.repeat && self.ui_state.fullscreen => {
                self.toggle_fullscreen();
                return true;
            }
            KeyCode::F2 if !key_event.repeat && !ctrl && !alt && !shift => {
                self.request_open_rename_modal();
                return true;
            }
            KeyCode::Delete if !key_event.repeat && !ctrl && !alt => {
                self.request_delete_active(shift);
                return true;
            }
            _ => {}
        }

        // Character & punctuation shortcuts use OS keyboard layout characters (QWERTZ/AZERTY safe).
        if !ctrl && !alt && logical_ch == Some('/') {
            self.set_zoom_mode(ZoomMode::ShrinkToFit);
            return true;
        }
        if !ctrl && !alt && base_ch == Some('0') {
            if shift {
                self.set_zoom_mode(ZoomMode::FitToWindow);
            } else {
                self.set_zoom_mode(ZoomMode::ShrinkToFit);
            }
            return true;
        }
        if !ctrl && !alt && base_ch == Some('1') {
            self.set_zoom_mode(ZoomMode::ActualSize);
            return true;
        }
        if logical_ch == Some('+') || (!ctrl && !alt && !shift && base_ch == Some('=')) {
            self.zoom_by(ZOOM_STEP_FACTOR, None);
            return true;
        }
        if logical_ch == Some('-') || (!alt && base_ch == Some('-')) {
            self.zoom_by(1.0 / ZOOM_STEP_FACTOR, None);
            return true;
        }
        if !ctrl && !alt && (logical_ch == Some(',') || base_ch == Some(',')) {
            if self.media.video_player.is_some() {
                self.step_video_frame(false);
            } else {
                self.step_anim_frame(-1);
            }
            return true;
        }
        if !ctrl && !alt && (logical_ch == Some('.') || base_ch == Some('.')) {
            if self.media.video_player.is_some() {
                self.step_video_frame(true);
            } else {
                self.step_anim_frame(1);
            }
            return true;
        }

        let Some(ch) = base_ch else {
            return false;
        };

        match ch {
            's' if !key_event.repeat && ctrl && !alt => {
                let _ = self.save_active_image(shift);
                true
            }
            's' if !key_event.repeat && !ctrl && !alt => {
                self.toggle_smooth();
                true
            }
            'g' if !key_event.repeat && !ctrl && !alt && !shift => {
                self.apply_monochrome();
                true
            }
            'x' if !key_event.repeat && !ctrl && !alt => {
                self.enter_crop_mode();
                true
            }
            'c' if !key_event.repeat && !ctrl && !alt && !shift => {
                self.enter_censor_mode();
                true
            }
            'a' if !key_event.repeat && ctrl && shift && !alt => {
                self.apply_quick_filter(QuickFilter::AutoContrast);
                true
            }
            'a' if !key_event.repeat && !ctrl && !alt && !shift => {
                self.enter_color_adjust_mode();
                true
            }
            'q' if !key_event.repeat && !ctrl && !alt && !shift => {
                self.toggle_qr_reader();
                true
            }
            'r' if !key_event.repeat && ctrl && !alt => {
                self.open_resize_dialog();
                true
            }
            'r' if !key_event.repeat && !ctrl && !alt && !shift => {
                self.apply_orientation_edit(CropTransform::RotateCw);
                true
            }
            'l' if !key_event.repeat && ctrl && shift && !alt => {
                self.apply_quick_filter(QuickFilter::AutoLevels);
                true
            }
            'l' if !key_event.repeat && ctrl && !shift && !alt => {
                self.enter_color_adjust_mode();
                true
            }
            'l' if !key_event.repeat && !ctrl && !alt && !shift => {
                self.apply_orientation_edit(CropTransform::RotateCcw);
                true
            }
            'h' if !key_event.repeat && !ctrl && !alt && !shift => {
                self.apply_orientation_edit(CropTransform::FlipHorizontal);
                true
            }
            'v' if !key_event.repeat && !ctrl && !alt && !shift => {
                self.apply_orientation_edit(CropTransform::FlipVertical);
                true
            }
            'p' if !key_event.repeat && ctrl && !alt && !shift => {
                self.open_print_dialog();
                true
            }
            'p' if !key_event.repeat && !ctrl && !alt => {
                if self.media.video_player.is_some() {
                    self.toggle_video_play();
                } else {
                    self.toggle_anim_play();
                }
                true
            }
            'm' if !key_event.repeat
                && !ctrl
                && !alt
                && !shift
                && self.media.video_player.is_some() =>
            {
                self.toggle_video_mute();
                true
            }
            'f' if !key_event.repeat && ctrl && shift && !alt => {
                self.enter_color_adjust_mode();
                true
            }
            'f' if !key_event.repeat && !ctrl && !alt => {
                self.toggle_fullscreen();
                true
            }
            'b' if !key_event.repeat && !ctrl && !alt && !self.ui_state.fullscreen => {
                self.toggle_files_sidebar();
                true
            }
            'i' if !key_event.repeat && ctrl && !shift && !alt => {
                self.apply_quick_filter(QuickFilter::Negative);
                true
            }
            'i' if !key_event.repeat && !ctrl && !alt && !self.ui_state.fullscreen => {
                self.toggle_info_panel();
                true
            }
            'c' if !key_event.repeat && ctrl && !alt => {
                self.copy_active_image_to_clipboard();
                true
            }
            'v' if !key_event.repeat && ctrl && !alt => {
                self.paste_from_clipboard();
                true
            }
            'o' if !key_event.repeat && ctrl && !alt => {
                self.request_open_file_dialog();
                true
            }
            'e' if !key_event.repeat && ctrl && shift && !alt => {
                self.reveal_active_in_explorer();
                true
            }
            'y' if !key_event.repeat && ctrl && !alt && !shift => {
                self.redo_edit();
                true
            }
            'z' if !key_event.repeat && ctrl && !alt => {
                if shift {
                    self.redo_edit();
                } else if self.edit.can_undo() {
                    self.undo_edit();
                } else {
                    self.request_restore_last_deleted();
                }
                true
            }
            _ => false,
        }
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

fn shortcut_chars(key_without_mods: &Key, logical_key: &Key) -> (Option<char>, Option<char>) {
    (
        single_ascii_lower(key_without_mods),
        single_ascii_lower(logical_key),
    )
}

#[cfg(test)]
mod tests {
    use winit::keyboard::Key;

    use super::shortcut_chars;

    #[test]
    fn shortcut_chars_respect_qwertz_and_international_key_mappings() {
        // German QWERTZ Z/Y and Ctrl+Y / Ctrl+Z base chars map cleanly to printed letters.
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
        // German Shift+0 yields '=' while base remains '0' so Shift+0 fits without triggering '+' zoom.
        assert_eq!(
            shortcut_chars(&Key::Character("0".into()), &Key::Character("=".into())),
            (Some('0'), Some('='))
        );
        // US Shift+'=' yields '+' on logical key; German '+' key yields '+' directly.
        assert_eq!(
            shortcut_chars(&Key::Character("=".into()), &Key::Character("+".into())),
            (Some('='), Some('+'))
        );
    }
}
