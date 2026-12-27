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
use std::sync::{Arc, Mutex};
use winit::event_loop::{ControlFlow, EventLoop, EventLoopProxy};

use app::AppEvent;

#[derive(Default)]
struct SingleInstanceBridge {
    proxy: Option<EventLoopProxy<AppEvent>>,
    pending: Vec<Option<PathBuf>>,
}

fn main() {
    let initial_path = std::env::args_os().nth(1).map(PathBuf::from);

    let settings_path = settings::default_settings_path();
    let (loaded_settings, settings_load_error) = match settings_path.as_deref() {
        Some(p) => settings::load_from_path(p),
        None => (settings::Settings::default(), None),
    };

    let ipc_bridge = Arc::new(Mutex::new(SingleInstanceBridge::default()));
    let single_instance_server = if loaded_settings.single_instance {
        let bridge = Arc::clone(&ipc_bridge);
        match platform::acquire_single_instance(initial_path.as_deref(), move |req| {
            let proxy = {
                let mut guard = bridge.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(proxy) = guard.proxy.clone() {
                    Some(proxy)
                } else {
                    guard.pending.push(req);
                    return;
                }
            };
            if let Some(proxy) = proxy {
                let _ = proxy.send_event(AppEvent::ExternalOpenRequest(req));
            }
        }) {
            platform::SingleInstanceAcquire::ForwardedToExisting => return,
            platform::SingleInstanceAcquire::Primary(server) => server,
        }
    } else {
        None
    };

    let gpu_bootstrap = app::GpuBootstrap::start();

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
    gpu_bootstrap.attach_proxy(proxy.clone());
    {
        let mut guard = ipc_bridge.lock().unwrap_or_else(|e| e.into_inner());
        guard.proxy = Some(proxy.clone());
        for req in guard.pending.drain(..) {
            let _ = proxy.send_event(AppEvent::ExternalOpenRequest(req));
        }
    }

    let mut app = app::QuicklimeApp::new(
        initial_path,
        proxy,
        settings_path,
        loaded_settings,
        settings_load_error,
        single_instance_server,
        Some(gpu_bootstrap),
    );
    if let Err(err) = event_loop.run_app(&mut app) {
        platform::show_fatal_error_dialog(
            "Quicklime — Runtime Error",
            &format!("Quicklime encountered a fatal window loop error:\n\n{err}"),
        );
    }
}
