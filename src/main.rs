#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod cache;
mod codec;
mod ops;
mod platform;
mod render;
mod settings;
mod source;
mod ui;
mod video;

use std::path::PathBuf;
use winit::event_loop::{ControlFlow, EventLoop};

use app::AppEvent;

fn main() {
    let initial_path = std::env::args_os().nth(1).map(PathBuf::from);

    let event_loop = match EventLoop::<AppEvent>::with_user_event().build() {
        Ok(el) => el,
        Err(err) => {
            platform::show_fatal_error_dialog(
                "Quicklime — Startup Error",
                &format!("Failed to initialize the application event loop:\n\n{err}"),
            );
            return;
        }
    };
    event_loop.set_control_flow(ControlFlow::Wait);

    let proxy = event_loop.create_proxy();
    let mut app = app::QuicklimeApp::new(initial_path, proxy);
    if let Err(err) = event_loop.run_app(&mut app) {
        platform::show_fatal_error_dialog(
            "Quicklime — Runtime Error",
            &format!("Quicklime encountered a fatal window loop error:\n\n{err}"),
        );
    }
}
