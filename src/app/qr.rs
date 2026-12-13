use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::codec::DecodedFrame;
use crate::ops::{QrCodeDetection, scan_qr_codes_rgba_cancelable};
use crate::platform;
use crate::ui::QrReaderUiState;

use super::{AppEvent, QuicklimeApp};

struct QrPendingRequest {
    generation: u64,
    frame: Arc<DecodedFrame>,
}

#[derive(Default)]
pub(super) struct QrState {
    pub(super) generation: u64,
    pub(super) active_cancel: Option<Arc<AtomicBool>>,
    in_flight: bool,
    pending: Option<QrPendingRequest>,
}

pub(crate) struct QrScanResult {
    generation: u64,
    detections: Vec<QrCodeDetection>,
}

impl QuicklimeApp {
    pub(super) fn toggle_qr_reader(&mut self) {
        if self.ui_state.qr_reader.is_some() {
            self.close_qr_reader();
            return;
        }
        if self.media.video_player.is_some()
            || self.ui_state.video_gate.is_some()
            || self.active_frame_for_edit().is_none()
        {
            return;
        }
        self.ui_state.crop = None;
        self.edit.anim_resume_after_crop = false;
        if let Some(censor) = self.ui_state.censor.take() {
            self.edit.last_censor_mode = censor.mode;
            self.edit.last_censor_strength = censor.strength;
        }
        self.clear_adjust_panel();
        if self.ui_state.save_panel.is_some() {
            self.close_save_panel(true);
        }
        self.pause_animation_playback();
        self.sync_camera_transform();
        self.start_qr_scan();
    }

    pub(super) fn close_qr_reader(&mut self) {
        self.qr.generation = self.qr.generation.wrapping_add(1);
        self.qr.pending = None;
        if let Some(cancel) = &self.qr.active_cancel {
            cancel.store(true, Ordering::Relaxed);
        }
        if self.ui_state.qr_reader.take().is_some() {
            self.sync_camera_transform();
            self.request_redraw();
        }
    }

    pub(super) fn rescan_qr_reader(&mut self) {
        if self.ui_state.qr_reader.is_some() {
            self.start_qr_scan();
        }
    }

    pub(super) fn rescan_qr_if_open(&mut self) {
        if self.ui_state.qr_reader.is_some() {
            self.start_qr_scan();
        }
    }

    fn start_qr_scan(&mut self) {
        let Some(frame) = self.active_frame_for_edit() else {
            return;
        };
        self.qr.generation = self.qr.generation.wrapping_add(1);
        let generation = self.qr.generation;
        self.ui_state.qr_reader = Some(QrReaderUiState::scanning());
        if self.qr.in_flight {
            if let Some(cancel) = &self.qr.active_cancel {
                cancel.store(true, Ordering::Relaxed);
            }
            self.qr.pending = Some(QrPendingRequest { generation, frame });
            self.request_redraw();
            return;
        }
        self.spawn_qr_worker(generation, frame);
        self.request_redraw();
    }

    fn spawn_qr_worker(&mut self, generation: u64, frame: Arc<DecodedFrame>) {
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let proxy = self.proxy.clone();
        let spawned = std::thread::Builder::new()
            .name("quicklime-qr-scan".to_owned())
            .spawn(move || {
                let detections = scan_qr_codes_rgba_cancelable(
                    frame.width,
                    frame.height,
                    &frame.rgba,
                    &worker_cancel,
                );
                let _ = proxy.send_event(AppEvent::QrScanFinished(QrScanResult {
                    generation,
                    detections,
                }));
            });
        match spawned {
            Ok(_) => {
                self.qr.in_flight = true;
                self.qr.active_cancel = Some(cancel);
            }
            Err(err) => {
                self.qr.in_flight = false;
                self.qr.active_cancel = None;
                self.qr.pending = None;
                if let Some(qr_ui) = &mut self.ui_state.qr_reader {
                    qr_ui.scanning = false;
                }
                self.ui_state.show_toast(
                    format!("Unable to start QR scan: {err}"),
                    Duration::from_secs(3),
                );
            }
        }
    }

    pub(super) fn handle_qr_scan_finished(&mut self, result: QrScanResult) {
        self.qr.in_flight = false;
        self.qr.active_cancel = None;

        if let Some(next) = self.qr.pending.take()
            && next.generation == self.qr.generation
            && self.ui_state.qr_reader.is_some()
        {
            self.spawn_qr_worker(next.generation, next.frame);
            self.request_redraw();
            return;
        }

        if result.generation != self.qr.generation {
            return;
        }
        if let Some(qr_ui) = &mut self.ui_state.qr_reader {
            qr_ui.scanning = false;
            qr_ui.selected_index = (!result.detections.is_empty()).then_some(0);
            qr_ui.hovered_index = None;
            qr_ui.detections = result.detections;
            self.request_redraw();
        }
    }

    pub(super) fn open_qr_url(&mut self, url: String) {
        if let Err(err) = platform::open_external_url(&url) {
            self.ui_state.show_toast(
                format!("Unable to open link: {err}"),
                Duration::from_secs(3),
            );
            self.request_redraw();
        }
    }
}
