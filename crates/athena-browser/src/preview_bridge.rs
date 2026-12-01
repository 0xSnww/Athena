use crate::BrowserState;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;

/// Commands sent by autonomous agents (`athena-mcp` / `athena-daemon`) to drive the live preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreviewCommand {
    GetStatus,
    Navigate { url: String },
    ClickSelector { selector: String },
    TypeText { selector: String, text: String },
    EvalJs { script: String },
    CaptureSnapshot,
}

impl PreviewCommand {
    /// Returns `true` for commands that mutate or inspect the live page and should be blocked
    /// while the user has manually taken control (`user_override_control == true`).
    pub fn requires_agent_control(&self) -> bool {
        !matches!(self, Self::GetStatus)
    }
}

/// Read-only status summary of the embedded browser preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewStatusSnapshot {
    pub active_url: String,
    pub title: String,
    pub tab_count: usize,
    pub design_mode_enabled: bool,
    pub user_override_control: bool,
    pub console_log_count: usize,
    pub last_selected_selector: Option<String>,
}

impl PreviewStatusSnapshot {
    pub fn from_browser_state(state: &BrowserState) -> Self {
        Self {
            active_url: state.url.clone(),
            title: state.title.clone(),
            tab_count: state.tabs.len(),
            design_mode_enabled: state.design_mode_enabled,
            user_override_control: state.user_override_control,
            console_log_count: state.console_logs.len(),
            last_selected_selector: state
                .selected_element
                .as_ref()
                .map(|el| el.selector.clone()),
        }
    }
}

/// Response returned to an agent after executing (or rejecting) a [`PreviewCommand`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum PreviewResponse {
    Ok(Value),
    UserHasControl(String),
    Error(String),
}

/// A queued preview command paired with its one-shot response channel.
pub struct PreviewRequest {
    pub id: String,
    pub command: PreviewCommand,
    pub responder: oneshot::Sender<PreviewResponse>,
}

impl PreviewRequest {
    pub fn respond(self, response: PreviewResponse) {
        let _ = self.responder.send(response);
    }

    pub fn respond_ok(self, payload: Value) {
        self.respond(PreviewResponse::Ok(payload));
    }

    pub fn respond_user_has_control(self, message: impl Into<String>) {
        self.respond(PreviewResponse::UserHasControl(message.into()));
    }

    pub fn respond_error(self, message: impl Into<String>) {
        self.respond(PreviewResponse::Error(message.into()));
    }
}

/// Cloneable `Arc`-backed async command bridge between agent callers (`athena-mcp` / `athena-daemon`)
/// and the GPUI UI loop owning the live [`crate::EmbeddedWebView`].
#[derive(Clone, Default)]
pub struct PreviewBridge {
    queue: Arc<Mutex<Vec<PreviewRequest>>>,
    user_override_control: Arc<AtomicBool>,
}

impl std::fmt::Debug for PreviewBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewBridge")
            .field("pending_count", &self.pending_count())
            .field("user_override_control", &self.user_override_control())
            .finish()
    }
}

impl PreviewBridge {
    pub fn new() -> Self {
        Self::default()
    }

    /// Updates whether the user currently holds manual override control over the preview.
    pub fn set_user_override_control(&self, user_override: bool) {
        self.user_override_control
            .store(user_override, Ordering::SeqCst);
    }

    /// Returns whether the user currently holds manual override control over the preview.
    pub fn user_override_control(&self) -> bool {
        self.user_override_control.load(Ordering::SeqCst)
    }

    /// Syncs the bridge's `user_override_control` flag from a [`BrowserState`].
    pub fn sync_from_state(&self, state: &BrowserState) {
        self.set_user_override_control(state.user_override_control);
    }

    /// Checks whether a command should be rejected under the given [`BrowserState`].
    pub fn check_control_for_state(
        state: &BrowserState,
        command: &PreviewCommand,
    ) -> Option<PreviewResponse> {
        if state.user_override_control && command.requires_agent_control() {
            Some(PreviewResponse::UserHasControl(
                "User currently has manual control of the browser preview (Take Control is active)."
                    .into(),
            ))
        } else {
            None
        }
    }

    /// Enqueues a [`PreviewCommand`] and asynchronously waits for the GPUI preview loop to answer.
    ///
    /// If `user_override_control` is active and the command requires agent control, returns
    /// [`PreviewResponse::UserHasControl`] immediately without enqueueing.
    pub async fn request(&self, command: PreviewCommand) -> PreviewResponse {
        if self.user_override_control() && command.requires_agent_control() {
            return PreviewResponse::UserHasControl(
                "User currently has manual control of the browser preview (Take Control is active)."
                    .into(),
            );
        }

        let (tx, rx) = oneshot::channel();
        let request = PreviewRequest {
            id: format!("preview-{}", uuid::Uuid::new_v4()),
            command,
            responder: tx,
        };

        match self.queue.lock() {
            Ok(mut guard) => guard.push(request),
            Err(_) => {
                return PreviewResponse::Error("Preview bridge queue lock was poisoned".into());
            }
        }

        rx.await.unwrap_or_else(|_| {
            PreviewResponse::Error("Preview bridge closed before responding to command".into())
        })
    }

    /// Enqueues a [`PreviewCommand`] and waits up to `timeout` for a response.
    pub async fn request_with_timeout(
        &self,
        command: PreviewCommand,
        timeout: Duration,
    ) -> PreviewResponse {
        match tokio::time::timeout(timeout, self.request(command)).await {
            Ok(response) => response,
            Err(_) => PreviewResponse::Error(format!(
                "Timed out after {}ms waiting for live browser preview response",
                timeout.as_millis()
            )),
        }
    }

    /// Non-blocking drain intended for the GPUI UI loop to collect pending agent requests.
    pub fn try_drain(&self) -> Vec<PreviewRequest> {
        self.queue
            .lock()
            .ok()
            .map(|mut guard| std::mem::take(&mut *guard))
            .unwrap_or_default()
    }

    pub fn pending_count(&self) -> usize {
        self.queue.lock().map(|g| g.len()).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.pending_count() == 0
    }

    /// Generates a safe, escaped JavaScript snippet for browser actions that execute in-page and
    /// report their structured result back over `window.ipc.postMessage`.
    ///
    /// Returns `None` for commands handled natively in Rust (`GetStatus`, `Navigate`).
    pub fn build_action_js(cmd: &PreviewCommand) -> Option<String> {
        Self::build_action_js_with_id(cmd, "athena-preview")
    }

    /// Same as [`Self::build_action_js`], tagged with a specific `request_id` for correlating
    /// asynchronous `athena_preview_result` IPC responses.
    pub fn build_action_js_with_id(cmd: &PreviewCommand, request_id: &str) -> Option<String> {
        let req_id_js = escape_js_string(request_id);
        match cmd {
            PreviewCommand::GetStatus | PreviewCommand::Navigate { .. } => None,
            PreviewCommand::ClickSelector { selector } => {
                let selector_js = escape_js_string(selector);
                Some(format!(
                    r#"(function() {{
  var __reqId = {req_id_js};
  {post_helper}
  try {{
    var selector = {selector_js};
    var el = document.querySelector(selector);
    if (!el) {{
      __post(false, {{ error: 'Element not found', selector: selector }});
      return;
    }}
    if (typeof el.scrollIntoView === 'function') {{
      el.scrollIntoView({{ block: 'center', inline: 'center' }});
    }}
    var prevDesign = window.__athenaDesignEnabled;
    window.__athenaDesignEnabled = false;
    try {{
      if (typeof el.focus === 'function') el.focus();
      el.click();
    }} finally {{
      window.__athenaDesignEnabled = prevDesign;
    }}
    __post(true, {{
      clicked: true,
      selector: selector,
      tag: (el.tagName || '').toLowerCase(),
      text: (el.innerText || el.textContent || '').trim().slice(0, 120)
    }});
  }} catch (err) {{
    __post(false, {{ error: String(err) }});
  }}
}})();"#,
                    post_helper = IPC_POST_HELPER_JS
                ))
            }
            PreviewCommand::TypeText { selector, text } => {
                let selector_js = escape_js_string(selector);
                let text_js = escape_js_string(text);
                Some(format!(
                    r#"(function() {{
  var __reqId = {req_id_js};
  {post_helper}
  try {{
    var selector = {selector_js};
    var text = {text_js};
    var el = document.querySelector(selector);
    if (!el) {{
      __post(false, {{ error: 'Element not found', selector: selector }});
      return;
    }}
    if (typeof el.focus === 'function') el.focus();
    if (el.isContentEditable) {{
      el.textContent = text;
    }} else {{
      var proto = el.tagName === 'TEXTAREA'
        ? (window.HTMLTextAreaElement && window.HTMLTextAreaElement.prototype)
        : (window.HTMLInputElement && window.HTMLInputElement.prototype);
      var desc = proto ? Object.getOwnPropertyDescriptor(proto, 'value') : null;
      if (desc && typeof desc.set === 'function') {{
        desc.set.call(el, text);
      }} else {{
        el.value = text;
      }}
    }}
    el.dispatchEvent(new Event('input', {{ bubbles: true }}));
    el.dispatchEvent(new Event('change', {{ bubbles: true }}));
    __post(true, {{
      typed: true,
      selector: selector,
      tag: (el.tagName || '').toLowerCase(),
      length: text.length
    }});
  }} catch (err) {{
    __post(false, {{ error: String(err) }});
  }}
}})();"#,
                    post_helper = IPC_POST_HELPER_JS
                ))
            }
            PreviewCommand::EvalJs { script } => {
                let script_js = escape_js_string(script);
                Some(format!(
                    r#"(function() {{
  var __reqId = {req_id_js};
  {post_helper}
  try {{
    var __source = {script_js};
    var __res = (0, eval)(__source);
    if (__res && typeof __res.then === 'function') {{
      __res.then(
        function(val) {{ __post(true, {{ result: val === undefined ? null : val }}); }},
        function(err) {{ __post(false, {{ error: String(err) }}); }}
      );
    }} else {{
      __post(true, {{ result: __res === undefined ? null : __res }});
    }}
  }} catch (err) {{
    __post(false, {{ error: String(err) }});
  }}
}})();"#,
                    post_helper = IPC_POST_HELPER_JS
                ))
            }
            PreviewCommand::CaptureSnapshot => Some(format!(
                r#"(function() {{
  var __reqId = {req_id_js};
  {post_helper}
  function __buildSelector(el) {{
    if (!el || el.nodeType !== 1) return '';
    if (el.id) return el.tagName.toLowerCase() + '#' + el.id;
    var parts = [];
    var cur = el;
    while (cur && cur.nodeType === 1 && parts.length < 4) {{
      var seg = cur.tagName.toLowerCase();
      if (cur.id) {{ seg += '#' + cur.id; parts.unshift(seg); break; }}
      if (cur.className && typeof cur.className === 'string') {{
        var cls = cur.className.trim().split(/\s+/).filter(Boolean).slice(0, 2);
        if (cls.length) seg += '.' + cls.join('.');
      }}
      parts.unshift(seg);
      cur = cur.parentElement;
    }}
    return parts.join(' > ');
  }}
  try {{
    var nodes = document.querySelectorAll(
      'a, button, input, textarea, select, [role="button"], [role="link"], [role="textbox"], [role="checkbox"], [role="radio"], [role="tab"], [role="menuitem"], [tabindex], [contenteditable="true"]'
    );
    var elements = [];
    for (var i = 0; i < nodes.length && elements.length < 100; i++) {{
      var el = nodes[i];
      if (!el || el.id === '__athena-design-overlay') continue;
      var rect = el.getBoundingClientRect ? el.getBoundingClientRect() : null;
      if (!rect || rect.width <= 0 || rect.height <= 0) continue;
      var cs = window.getComputedStyle ? window.getComputedStyle(el) : null;
      if (cs && (cs.display === 'none' || cs.visibility === 'hidden' || cs.opacity === '0')) continue;
      var tag = (el.tagName || '').toLowerCase();
      var role = el.getAttribute('role') || (tag === 'a' ? 'link' : (tag === 'button' ? 'button' : (tag === 'input' || tag === 'textarea' ? 'textbox' : null)));
      var label = (el.innerText || el.value || el.getAttribute('aria-label') || el.getAttribute('placeholder') || '').trim().slice(0, 120);
      elements.push({{
        tag: tag,
        role: role,
        text: label,
        selector: __buildSelector(el),
        aria_label: el.getAttribute('aria-label') || null,
        disabled: Boolean(el.disabled || el.getAttribute('aria-disabled') === 'true'),
        bounds: {{
          x: Math.round(rect.left),
          y: Math.round(rect.top),
          width: Math.round(rect.width),
          height: Math.round(rect.height)
        }}
      }});
    }}
    __post(true, {{
      title: document.title || '',
      url: window.location.href || '',
      viewport: {{ width: window.innerWidth || 0, height: window.innerHeight || 0 }},
      element_count: elements.length,
      elements: elements,
      text_excerpt: (document.body && document.body.innerText ? document.body.innerText.trim().slice(0, 1000) : '')
    }});
  }} catch (err) {{
    __post(false, {{ error: String(err) }});
  }}
}})();"#,
                post_helper = IPC_POST_HELPER_JS
            )),
        }
    }
}

const IPC_POST_HELPER_JS: &str = r#"function __post(ok, payload) {
    try {
      if (window.ipc && window.ipc.postMessage) {
        var safePayload;
        try {
          safePayload = payload === undefined ? null : JSON.parse(JSON.stringify(payload));
        } catch (_) {
          safePayload = String(payload);
        }
        window.ipc.postMessage(JSON.stringify({
          type: 'athena_preview_result',
          request_id: __reqId,
          ok: !!ok,
          payload: safePayload
        }));
      }
    } catch (_) {}
  }"#;

/// Encodes an arbitrary Rust string as a safe double-quoted JavaScript string literal.
pub fn escape_js_string(value: &str) -> String {
    let encoded = serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string());
    encoded
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
        .replace("</", "<\\/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn preview_bridge_async_request_drain_response_round_trip() {
        let bridge = PreviewBridge::new();
        let worker_bridge = bridge.clone();

        let status_task = tokio::spawn(async move {
            worker_bridge
                .request(PreviewCommand::Navigate {
                    url: "http://localhost:3000/preview".into(),
                })
                .await
        });

        // Wait until the request lands in the queue, then drain like GPUI's loop.
        let mut drained = Vec::new();
        for _ in 0..50 {
            drained = bridge.try_drain();
            if !drained.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(drained.len(), 1);
        let req = drained.into_iter().next().unwrap();
        assert_eq!(
            req.command,
            PreviewCommand::Navigate {
                url: "http://localhost:3000/preview".into(),
            }
        );
        req.respond_ok(json!({ "navigated": true, "url": "http://localhost:3000/preview" }));

        let response = status_task.await.unwrap();
        assert_eq!(
            response,
            PreviewResponse::Ok(json!({
                "navigated": true,
                "url": "http://localhost:3000/preview"
            }))
        );
    }

    #[tokio::test]
    async fn preview_bridge_rejects_when_user_override_control_enabled() {
        let bridge = PreviewBridge::new();
        let mut state = BrowserState::default();
        state.toggle_take_control();
        assert!(state.user_override_control);
        bridge.sync_from_state(&state);

        // Mutating / interactive commands are rejected with UserHasControl.
        let click_resp = bridge
            .request(PreviewCommand::ClickSelector {
                selector: "#submit".into(),
            })
            .await;
        assert!(matches!(click_resp, PreviewResponse::UserHasControl(_)));
        assert!(bridge.is_empty());

        let nav_resp = bridge
            .request(PreviewCommand::Navigate {
                url: "https://example.org".into(),
            })
            .await;
        assert!(matches!(nav_resp, PreviewResponse::UserHasControl(_)));

        // GetStatus is still allowed so the agent can inspect why control is locked.
        let reader_bridge = bridge.clone();
        let status_handle =
            tokio::spawn(async move { reader_bridge.request(PreviewCommand::GetStatus).await });
        let mut drained = Vec::new();
        for _ in 0..50 {
            drained = bridge.try_drain();
            if !drained.is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert_eq!(drained.len(), 1);
        let snapshot = PreviewStatusSnapshot::from_browser_state(&state);
        assert!(snapshot.user_override_control);
        drained
            .into_iter()
            .next()
            .unwrap()
            .respond_ok(serde_json::to_value(&snapshot).unwrap());

        let status_resp = status_handle.await.unwrap();
        match status_resp {
            PreviewResponse::Ok(val) => {
                let parsed: PreviewStatusSnapshot = serde_json::from_value(val).unwrap();
                assert_eq!(parsed, snapshot);
            }
            other => panic!("expected Ok status snapshot, got {other:?}"),
        }
    }

    #[test]
    fn build_action_js_escapes_quotes_backslashes_and_newlines() {
        assert!(PreviewBridge::build_action_js(&PreviewCommand::GetStatus).is_none());
        assert!(
            PreviewBridge::build_action_js(&PreviewCommand::Navigate {
                url: "https://example.com".into(),
            })
            .is_none()
        );

        let click_js = PreviewBridge::build_action_js(&PreviewCommand::ClickSelector {
            selector: r#"button[data-label="Say \"Hi\" \\ now"]"#.into(),
        })
        .expect("click js");
        assert!(click_js.contains("athena_preview_result"));
        assert!(click_js.contains("el.click()"));
        assert!(click_js.contains(r#"button[data-label=\"Say \\\"Hi\\\" \\\\ now\"]"#));

        let type_js = PreviewBridge::build_action_js(&PreviewCommand::TypeText {
            selector: "textarea[name=\"bio\"]".into(),
            text: "Line 1\nLine 2\r\nPath: C:\\Users\\O'Neil </script>".into(),
        })
        .expect("type js");
        assert!(type_js.contains("new Event('input'"));
        assert!(type_js.contains("new Event('change'"));
        assert!(type_js.contains(r#"Line 1\nLine 2\r\nPath: C:\\Users\\O'Neil <\/script>"#));
        // Raw unescaped newline must never appear inside the escaped text literal.
        assert!(!type_js.contains("Line 1\nLine 2"));

        let snap_js = PreviewBridge::build_action_js(&PreviewCommand::CaptureSnapshot)
            .expect("snapshot js");
        assert!(snap_js.contains("document.title"));
        assert!(snap_js.contains("window.location.href"));
        assert!(snap_js.contains("querySelectorAll"));
        assert!(snap_js.contains("athena_preview_result"));

        let eval_js = PreviewBridge::build_action_js(&PreviewCommand::EvalJs {
            script: "const x = \"a\\nb\";\nx".into(),
        })
        .expect("eval js");
        assert!(eval_js.contains("athena_preview_result"));
        assert!(eval_js.contains(r#"const x = \"a\\nb\";\nx"#));
    }
}
