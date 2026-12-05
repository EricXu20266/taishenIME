pub use engine_session::{start_host, stop_host};
pub use installer::installer_command;
pub use taishen_engine::ffi;

mod candidate_layout;
mod candidate_view;
mod engine_bridge;
mod engine_session;
mod input_key_state;
mod input_routing;
mod input_session;
mod installer;
mod interface_language;
mod overlay_views;
mod popup;
mod preferences;
mod punctuation;
mod settings_model;
mod settings_view;
mod settings_window;
mod surface_colors;
mod voice_session;

use std::{
    ffi::c_void,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use dispatch2::DispatchQueue;
use nsh_core::{
    access::Capabilities,
    prelude::{Signal, host_post, on_host_event, signal},
};
use nsh_platform_macos::{AppOptions, AppView, Root, objc2::MainThreadMarker};
use serde::de::DeserializeOwned;

type ActionCallback = extern "C" fn(*mut c_void, u64, i32, i32);

struct Surface {
    view: std::rc::Rc<AppView>,
    alive: Arc<AtomicBool>,
    candidates: candidate_layout::Navigation,
    popup: Option<nsh_platform_macos::objc2::rc::Retained<popup::Popup>>,
    context: *mut c_void,
    callback: ActionCallback,
}

fn dispatch(generation: u64, kind: i32, value: i32) {
    host_post("action", serde_json::json!([generation, kind, value]));
}

fn surface_model<T: DeserializeOwned + Default + Clone + PartialEq + 'static>() -> Signal<T> {
    let model = signal(T::default());
    on_host_event("surface", move |value| {
        if let Ok(update) = serde_json::from_value(value.clone()) {
            model.set(update);
        }
    });
    model
}

#[derive(Clone, Copy, PartialEq)]
enum SurfaceKind {
    Candidate,
    Settings,
    Toolbar,
    ModeIndicator,
}

fn create_surface(
    main_thread: MainThreadMarker,
    context: *mut c_void,
    callback: ActionCallback,
    root: SurfaceKind,
) -> Box<Surface> {
    let view = AppView::new(
        main_thread,
        AppOptions {
            transparent: root != SurfaceKind::Settings,
            ..AppOptions::default()
        },
    );
    let alive = Arc::new(AtomicBool::new(true));
    let callback_alive = alive.clone();
    let context = context as usize;
    view.host().handle("action", move |call| {
        let Ok((generation, kind, value)) = serde_json::from_value(call.data().clone()) else {
            return;
        };
        let alive = callback_alive.clone();
        DispatchQueue::main().exec_async(move || {
            if alive.load(Ordering::Acquire) {
                callback(context as *mut c_void, generation, kind, value);
            }
        });
    });
    let mut capabilities = Capabilities::default();
    capabilities.host.push("action".into());
    let popup =
        (root != SurfaceKind::Settings).then(|| popup::Popup::new(main_thread, &view.view(), root));
    let root = match root {
        SurfaceKind::Candidate => Root::of::<candidate_view::CandidateUi>(),
        SurfaceKind::Settings => Root::of::<settings_view::SettingsUi>(),
        SurfaceKind::Toolbar => Root::of::<overlay_views::Toolbar>(),
        SurfaceKind::ModeIndicator => Root::of::<overlay_views::ModeIndicator>(),
    };
    view.load(root.capabilities(capabilities).into());
    Box::new(Surface {
        view,
        alive,
        candidates: candidate_layout::Navigation::default(),
        popup,
        context: context as *mut c_void,
        callback,
    })
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.alive.store(false, Ordering::Release);
        if let Some(popup) = &self.popup {
            popup.hide();
        }
        self.view.stop();
    }
}
