//! hodeco admin and diagnostics frontend.
//!
//! The crate is split into pure, testable modules (endpoint parsing, gateway
//! state machine, demo fixtures) and the egui shell. The shell only renders
//! model state and sends tagged requests; it never speaks HTTP.

pub mod app;
pub mod client;
pub mod demo;
pub mod model;
pub mod runtime;
pub mod startup;
pub mod theme;
pub mod ui;
pub mod visibility;

/// Set while the Messages view can handle F3.
#[cfg(target_arch = "wasm32")]
pub(crate) static FIND_SHORTCUT_ACTIVE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

// Text produced by egui for the current browser copy event.
//
// eframe cannot write to the clipboard outside a secure context. The app
// stages the text here, then a document-level listener writes it through
// `ClipboardEvent::clipboardData` while the copy event is still active.
#[cfg(target_arch = "wasm32")]
thread_local! {
    static PENDING_COPY_TEXT: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn stage_copy_text(text: String) {
    PENDING_COPY_TEXT.with(|slot| *slot.borrow_mut() = Some(text));
}

/// Runs after egui's label-selection plugin has emitted its `CopyText` command
/// for the pass, and stages that text for the browser copy listener.
#[cfg(target_arch = "wasm32")]
struct CopyFallbackPlugin;

#[cfg(target_arch = "wasm32")]
impl egui::Plugin for CopyFallbackPlugin {
    fn debug_name(&self) -> &'static str {
        "HodecoCopyFallback"
    }

    fn on_end_pass(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx();
        if web_sys::window().is_some_and(|window| window.is_secure_context()) {
            return;
        }
        let copy_event = ctx.input(|input| {
            input
                .events
                .iter()
                .any(|event| matches!(event, egui::Event::Copy | egui::Event::Cut))
        });
        if !copy_event {
            return;
        }
        let texts: Vec<String> = ctx.output(|output| {
            output
                .commands
                .iter()
                .filter_map(|command| match command {
                    egui::OutputCommand::CopyText(text) => Some(text.clone()),
                    _ => None,
                })
                .collect()
        });
        for text in texts {
            stage_copy_text(text);
        }
    }
}

/// Adds a copy listener after eframe has installed its own handler, so egui has
/// already generated the `CopyText` command and staged the selected text.
#[cfg(target_arch = "wasm32")]
fn install_copy_event_fallback() {
    use wasm_bindgen::JsCast;

    let Some(document) = web_sys::window().and_then(|window| window.document()) else {
        return;
    };
    let handler = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::ClipboardEvent)>::new(
        |event: web_sys::ClipboardEvent| {
            let text = PENDING_COPY_TEXT.with(|slot| slot.borrow_mut().take());
            let Some(text) = text else {
                return;
            };
            let Some(data) = event.clipboard_data() else {
                log::warn!("copy event has no clipboard data");
                return;
            };
            if let Err(error) = data.set_data("text/plain", &text) {
                log::warn!("could not set clipboard text: {error:?}");
                return;
            }
            event.prevent_default();
        },
    );
    let _ = document.add_event_listener_with_callback("copy", handler.as_ref().unchecked_ref());
    handler.forget();
}

/// F3 normally opens the browser's find bar before egui can handle the key.
/// While the Messages view is active, the page-level keydown handler prevents
/// that default so egui receives the key.
#[cfg(target_arch = "wasm32")]
fn install_find_shortcut_guard() {
    use std::sync::atomic::Ordering;
    use wasm_bindgen::JsCast;

    let Some(window) = web_sys::window() else {
        return;
    };
    let handler = wasm_bindgen::closure::Closure::<dyn FnMut(web_sys::KeyboardEvent)>::new(
        |event: web_sys::KeyboardEvent| {
            if event.key() == "F3" && FIND_SHORTCUT_ACTIVE.load(Ordering::Relaxed) {
                event.prevent_default();
            }
        },
    );
    let _ = window.add_event_listener_with_callback("keydown", handler.as_ref().unchecked_ref());
    handler.forget();
}

/// Browser entry point. The generated JS loader calls the exported
/// `#[wasm_bindgen(start)]` function while initializing the module.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen::prelude::wasm_bindgen(start)]
pub fn start() -> Result<(), wasm_bindgen::JsValue> {
    use wasm_bindgen::JsCast;

    eframe::WebLogger::init(log::LevelFilter::Debug).ok();
    install_find_shortcut_guard();

    let startup = startup::from_web()
        .map_err(|error| wasm_bindgen::JsValue::from_str(&format!("startup error: {error}")))?;

    let canvas = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("hodeco-canvas"))
        .and_then(|element| element.dyn_into::<web_sys::HtmlCanvasElement>().ok())
        .ok_or_else(|| {
            wasm_bindgen::JsValue::from_str("canvas element #hodeco-canvas was not found")
        })?;

    wasm_bindgen_futures::spawn_local(async move {
        runtime::install_adjacent_web().await;
        let runner = eframe::WebRunner::new();
        // Leave copy/cut default handling to the document-level fallback below;
        // eframe would otherwise prevent the default before the fallback can
        // write `clipboardData`.
        let web_options = eframe::WebOptions {
            should_prevent_default: Box::new(|event| {
                !matches!(event, egui::Event::Copy | egui::Event::Cut)
            }),
            ..Default::default()
        };
        let result = runner
            .start(
                canvas,
                web_options,
                Box::new(move |cc| {
                    cc.egui_ctx.add_plugin(CopyFallbackPlugin);
                    Ok(Box::new(app::App::new(cc, startup)))
                }),
            )
            .await;
        if let Err(error) = result {
            log::error!("failed to start hodeco-ui: {error:?}");
        } else {
            install_copy_event_fallback();
        }
        // The runner is also referenced by the installed event callbacks, but
        // keep this handle alive for the lifetime of the page.
        std::mem::forget(runner);
    });

    Ok(())
}
