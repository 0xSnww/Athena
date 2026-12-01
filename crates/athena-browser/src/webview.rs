use crate::{
    BrowserIpcEvent, DESIGN_MODE_BRIDGE_JS, ElementSnapshot, parse_browser_ipc_message,
};
use anyhow::Result;
use raw_window_handle::HasWindowHandle;
use std::sync::{Arc, Mutex};
use wry::dpi::{LogicalPosition, LogicalSize};
use wry::{Rect, WebView, WebViewBuilder};

/// Thin wrapper around an OS-native child WebView (`WKWebView` on macOS) hosted inside GPUI.
pub struct EmbeddedWebView {
    inner: WebView,
    last_selected: Arc<Mutex<Option<ElementSnapshot>>>,
    console_buffer: Arc<Mutex<Vec<(String, String)>>>,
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
        let slot = last_selected.clone();
        let console_slot = console_buffer.clone();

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
                    }
                }
            })
            .build_as_child(window)?;

        Ok(Self {
            inner: webview,
            last_selected,
            console_buffer,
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
}
