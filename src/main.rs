mod app;
mod cache;
mod codec;
mod ops;
mod platform;
mod render;
mod settings;
mod source;
mod ui;

use std::path::PathBuf;
use winit::event_loop::{ControlFlow, EventLoop};

use app::AppEvent;

fn main() {
    let initial_path = std::env::args_os().nth(1).map(PathBuf::from);

    let event_loop = EventLoop::<AppEvent>::with_user_event()
        .build()
        .expect("failed to create event loop");
    event_loop.set_control_flow(ControlFlow::Wait);

    let proxy = event_loop.create_proxy();
    let mut app = app::QuicklimeApp::new(initial_path, proxy);
    if let Err(err) = event_loop.run_app(&mut app) {
        eprintln!("quicklime event loop error: {err}");
    }
}
