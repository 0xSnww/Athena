use crate::{
    BrowserIpcEvent, BrowserState, DESIGN_MODE_BRIDGE_JS, ElementSnapshot, PreviewBridge,
    PreviewCommand, PreviewRequest, PreviewResponse, PreviewStatusSnapshot,
    parse_browser_ipc_message,
};
use anyhow::{Result, bail};
use raw_window_handle::HasWindowHandle;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{Rect, WebView, WebViewBuilder};

/// Structured result posted back from in-page JavaScript via `window.ipc.postMessage`.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewIpcResult {
    pub request_id: String,
    pub ok: bool,
    pub payload: Value,
}

/// Thin wrapper around an OS-native child WebView (`WKWebView` on macOS) hosted inside GPUI.
pub struct EmbeddedWebView {
    inner: WebView,
    last_selected: Arc<Mutex<Option<ElementSnapshot>>>,
    console_buffer: Arc<Mutex<Vec<(String, String)>>>,
    preview_results: Arc<Mutex<Vec<PreviewIpcResult>>>,
    pending_responders: Arc<Mutex<HashMap<String, oneshot::Sender<PreviewResponse>>>>,
}

impl EmbeddedWebView {
    pub fn new_child<W: HasWindowHandle>(
        window: &W,
        initial_url: &str,
        x: f64,
        y: f64,
        width: f64,
        height: f64,
    ) -> Result<Self> {
        let last_selected = Arc::new(Mutex::new(None));
        let console_buffer = Arc::new(Mutex::new(Vec::new()));
        let preview_results = Arc::new(Mutex::new(Vec::new()));
        let pending_responders = Arc::new(Mutex::new(HashMap::new()));

        let slot = last_selected.clone();
        let console_slot = console_buffer.clone();
        let results_slot = preview_results.clone();
        let responders_slot = pending_responders.clone();

        let rect = Rect {
            position: LogicalPosition::new(x, y).into(),
            size: LogicalSize::new(width.max(100.0), height.max(100.0)).into(),
        };

        let webview = WebViewBuilder::new()
            .with_url(initial_url)
            .with_bounds(rect)
            .with_transparent(true)
            .with_devtools(true)
            .with_initialization_script(DESIGN_MODE_BRIDGE_JS)
            .with_ipc_handler(move |req| {
                if let Ok(Some(ev)) = parse_browser_ipc_message(req.body()) {
                    match ev {
                        BrowserIpcEvent::ElementSelected(snapshot) => {
                            if let Ok(mut guard) = slot.lock() {
                                *guard = Some(snapshot);
                            }
                        }
                        BrowserIpcEvent::ConsoleLog { level, text } => {
                            if let Ok(mut guard) = console_slot.lock() {
                                guard.push((level, text));
                                if guard.len() > 200 {
                                    let excess = guard.len() - 200;
                                    guard.drain(0..excess);
                                }
                            }
                        }
                        BrowserIpcEvent::PreviewResult {
                            request_id,
                            ok,
                            payload,
                        } => {
                            deliver_preview_ipc_result(
                                &responders_slot,
                                &results_slot,
                                PreviewIpcResult {
                                    request_id,
                                    ok,
                                    payload,
                                },
                            );
                        }
                    }
                }
            })
            .build_as_child(window)?;

        Ok(Self {
            inner: webview,
            last_selected,
            console_buffer,
            preview_results,
            pending_responders,
        })
    }

    pub fn navigate(&self, url: &str) -> Result<()> {
        self.inner.load_url(url)?;
        Ok(())
    }

    pub fn go_back(&self) -> Result<()> {
        self.inner.evaluate_script("window.history.back();")?;
        Ok(())
    }

    pub fn go_forward(&self) -> Result<()> {
        self.inner.evaluate_script("window.history.forward();")?;
        Ok(())
    }

    pub fn open_devtools(&self) {
        self.inner.open_devtools();
    }

    pub fn set_visible(&self, visible: bool) -> Result<()> {
        self.inner.set_visible(visible)?;
        Ok(())
    }

    pub fn set_bounds(&self, x: f64, y: f64, width: f64, height: f64) -> Result<()> {
        let rect = Rect {
            position: LogicalPosition::new(x, y).into(),
            size: LogicalSize::new(width.max(100.0), height.max(100.0)).into(),
        };
        self.inner.set_bounds(rect)?;
        Ok(())
    }

    pub fn set_design_mode(&self, enabled: bool) -> Result<()> {
        let js = format!("window.__athenaDesignEnabled = {};", enabled);
        self.inner.evaluate_script(&js)?;
        Ok(())
    }

    pub fn reload(&self) -> Result<()> {
        self.inner.evaluate_script("window.location.reload();")?;
        Ok(())
    }

    /// Evaluates JavaScript inside the live WebView and posts the serialized result back over
    /// `window.ipc.postMessage`, returning the correlation `request_id`.
    pub fn eval_script_result(&self, script: &str) -> Result<String> {
        let cmd = PreviewCommand::EvalJs {
            script: script.to_string(),
        };
        self.run_preview_command(&cmd)
    }

    /// Runs a [`PreviewCommand`] against the live WebView, returning a correlation `request_id`.
    ///
    /// Supports `Navigate`, `ClickSelector`, `TypeText`, `EvalJs`, and `CaptureSnapshot`.
    /// Results arrive asynchronously via IPC and can be retrieved with
    /// [`Self::take_preview_result`] / [`Self::drain_preview_results`] or automatically routed
    /// to a registered responder via [`Self::dispatch_preview_request`].
    pub fn run_preview_command(&self, cmd: &PreviewCommand) -> Result<String> {
        let request_id = format!("preview-{}", uuid::Uuid::new_v4());
        self.run_preview_command_with_id(cmd, &request_id)?;
        Ok(request_id)
    }

    fn run_preview_command_with_id(&self, cmd: &PreviewCommand, request_id: &str) -> Result<()> {
        match cmd {
            PreviewCommand::GetStatus => {
                bail!("PreviewCommand::GetStatus must be answered from BrowserState");
            }
            PreviewCommand::Navigate { url } => {
                self.navigate(url)?;
                deliver_preview_ipc_result(
                    &self.pending_responders,
                    &self.preview_results,
                    PreviewIpcResult {
                        request_id: request_id.to_string(),
                        ok: true,
                        payload: json!({
                            "navigated": true,
                            "url": url,
                        }),
                    },
                );
                Ok(())
            }
            PreviewCommand::ClickSelector { .. }
            | PreviewCommand::TypeText { .. }
            | PreviewCommand::EvalJs { .. }
            | PreviewCommand::CaptureSnapshot => {
                let Some(js) = PreviewBridge::build_action_js_with_id(cmd, request_id) else {
                    bail!("Failed to generate preview action JS for command");
                };
                self.inner.evaluate_script(&js)?;
                Ok(())
            }
        }
    }

    /// Executes a drained [`PreviewRequest`] from [`PreviewBridge::try_drain`] against this
    /// WebView and current [`BrowserState`], resolving the caller's oneshot channel either
    /// immediately (`GetStatus`, `Navigate`, or `UserHasControl` rejection) or once the
    /// `athena_preview_result` IPC event returns from JS.
    pub fn dispatch_preview_request(&self, request: PreviewRequest, state: &BrowserState) {
        if let Some(rejection) = PreviewBridge::check_control_for_state(state, &request.command) {
            request.respond(rejection);
            return;
        }

        if matches!(request.command, PreviewCommand::GetStatus) {
            let snapshot = PreviewStatusSnapshot::from_browser_state(state);
            match serde_json::to_value(snapshot) {
                Ok(val) => request.respond_ok(val),
                Err(err) => request.respond_error(format!("Failed to serialize status: {err}")),
            }
            return;
        }

        let request_id = request.id.clone();
        let command = request.command;
        self.register_preview_responder(request_id.clone(), request.responder);

        if let Err(err) = self.run_preview_command_with_id(&command, &request_id)
            && let Ok(mut map) = self.pending_responders.lock()
            && let Some(responder) = map.remove(&request_id)
        {
            let _ = responder.send(PreviewResponse::Error(err.to_string()));
        }
    }

    /// Registers a one-shot responder to be resolved automatically when a `PreviewResult` IPC
    /// message with matching `request_id` arrives.
    pub fn register_preview_responder(
        &self,
        request_id: String,
        responder: oneshot::Sender<PreviewResponse>,
    ) {
        if let Ok(mut map) = self.pending_responders.lock() {
            map.insert(request_id, responder);
        }
    }

    pub fn take_selected_element(&self) -> Option<ElementSnapshot> {
        self.last_selected
            .lock()
            .ok()
            .and_then(|mut guard| guard.take())
    }

    pub fn drain_console_logs(&self) -> Vec<(String, String)> {
        self.console_buffer
            .lock()
            .ok()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default()
    }

    pub fn drain_preview_results(&self) -> Vec<PreviewIpcResult> {
        self.preview_results
            .lock()
            .ok()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default()
    }

    pub fn take_preview_result(&self, request_id: &str) -> Option<PreviewIpcResult> {
        self.preview_results.lock().ok().and_then(|mut guard| {
            let idx = guard.iter().position(|r| r.request_id == request_id)?;
            Some(guard.remove(idx))
        })
    }
}

fn preview_ipc_result_to_response(result: PreviewIpcResult) -> PreviewResponse {
    if result.ok {
        PreviewResponse::Ok(result.payload)
    } else {
        let message = result
            .payload
            .get("error")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string())
            .unwrap_or_else(|| result.payload.to_string());
        PreviewResponse::Error(message)
    }
}

fn deliver_preview_ipc_result(
    pending_responders: &Arc<Mutex<HashMap<String, oneshot::Sender<PreviewResponse>>>>,
    preview_results: &Arc<Mutex<Vec<PreviewIpcResult>>>,
    result: PreviewIpcResult,
) {
    if let Ok(mut responders) = pending_responders.lock()
        && let Some(tx) = responders.remove(&result.request_id)
    {
        let _ = tx.send(preview_ipc_result_to_response(result));
        return;
    }

    if let Ok(mut guard) = preview_results.lock() {
        guard.push(result);
        if guard.len() > 200 {
            let excess = guard.len() - 200;
            guard.drain(0..excess);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn preview_ipc_result_routes_to_registered_responder_or_buffer() {
        let responders = Arc::new(Mutex::new(HashMap::new()));
        let results = Arc::new(Mutex::new(Vec::new()));

        let (tx, rx) = oneshot::channel();
        responders.lock().unwrap().insert("req-1".into(), tx);

        deliver_preview_ipc_result(
            &responders,
            &results,
            PreviewIpcResult {
                request_id: "req-1".into(),
                ok: true,
                payload: json!({ "title": "Athena" }),
            },
        );
        assert_eq!(
            rx.await.unwrap(),
            PreviewResponse::Ok(json!({ "title": "Athena" }))
        );
        assert!(results.lock().unwrap().is_empty());

        // Error result also maps cleanly to PreviewResponse::Error.
        let (tx_err, rx_err) = oneshot::channel();
        responders.lock().unwrap().insert("req-2".into(), tx_err);
        deliver_preview_ipc_result(
            &responders,
            &results,
            PreviewIpcResult {
                request_id: "req-2".into(),
                ok: false,
                payload: json!({ "error": "Element not found" }),
            },
        );
        assert_eq!(
            rx_err.await.unwrap(),
            PreviewResponse::Error("Element not found".into())
        );

        // Unregistered request_id falls back to the pollable preview_results buffer.
        deliver_preview_ipc_result(
            &responders,
            &results,
            PreviewIpcResult {
                request_id: "req-unregistered".into(),
                ok: true,
                payload: json!({ "clicked": true }),
            },
        );
        assert_eq!(results.lock().unwrap().len(), 1);
        assert_eq!(results.lock().unwrap()[0].request_id, "req-unregistered");
    }
}
