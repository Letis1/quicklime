mod app;
mod render;
mod ui;

use std::path::PathBuf;
use winit::event_loop::{ControlFlow, EventLoop};

fn main() {
    let initial_path = std::env::args_os().nth(1).map(PathBuf::from);

    let event_loop = EventLoop::new().expect("failed to create event loop");
    event_loop.set_control_flow(ControlFlow::Wait);

    let mut app = app::QuicklimeApp::new(initial_path);
    if let Err(err) = event_loop.run_app(&mut app) {
        eprintln!("quicklime event loop error: {err}");
    }
}
