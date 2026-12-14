//! Browser tab visibility tracking.
//!
//! Chrome throttles or suspends background tabs. A WebSocket can be closed
//! while the UI is suspended without the close event being processed, so the
//! page must replace the socket and resynchronize when it becomes visible
//! again. The listener publishes a generation counter; `App` consumes it at the
//! start of a frame and forces an immediate reconnect when it changes.
//!
//! Native builds have no tab visibility, so the generation stays at zero.

#[cfg(target_arch = "wasm32")]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[cfg(target_arch = "wasm32")]
static INSTALLED: AtomicBool = AtomicBool::new(false);
#[cfg(target_arch = "wasm32")]
static VISIBLE_GENERATION: AtomicU64 = AtomicU64::new(0);

/// Generation of the last transition from hidden to visible.
#[cfg(target_arch = "wasm32")]
pub fn visible_generation() -> u64 {
    VISIBLE_GENERATION.load(Ordering::SeqCst)
}

#[cfg(not(target_arch = "wasm32"))]
pub fn visible_generation() -> u64 {
    0
}

/// Installs the document `visibilitychange` listener once.
#[cfg(target_arch = "wasm32")]
pub fn install(ctx: egui::Context) {
    use wasm_bindgen::JsCast;

    if INSTALLED.swap(true, Ordering::SeqCst) {
        return;
    }
    let Some(document) = web_sys::window().and_then(|window| window.document()) else {
        INSTALLED.store(false, Ordering::SeqCst);
        log::warn!("cannot install the tab visibility listener: document is unavailable");
        return;
    };
    let event_document = document.clone();
    let handler = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::Event)>::new(
        move |_event: web_sys::Event| {
            if event_document.hidden() {
                return;
            }
            VISIBLE_GENERATION.fetch_add(1, Ordering::SeqCst);
            ctx.request_repaint();
        },
    );
    if let Err(error) = document
        .add_event_listener_with_callback("visibilitychange", handler.as_ref().unchecked_ref())
    {
        INSTALLED.store(false, Ordering::SeqCst);
        log::warn!("cannot install the tab visibility listener: {error:?}");
        return;
    }
    handler.forget();
}

#[cfg(not(target_arch = "wasm32"))]
pub fn install(_ctx: egui::Context) {}

/// Reloads the page when the browser cannot recover the connection itself.
#[cfg(target_arch = "wasm32")]
pub fn reload_page() {
    let Some(window) = web_sys::window() else {
        return;
    };
    if let Err(error) = window.location().reload() {
        log::warn!("cannot reload the page: {error:?}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn reload_page() {}
