use crate::{ClickableAttribute, ElementSnapshot};
use anyhow::Result;
use serde::Deserialize;

/// Self-contained DOM Design Mode + Console Bridge script injected into WKWebView.
pub const DESIGN_MODE_BRIDGE_JS: &str = r#"
(function() {
  if (window.__athenaDesignInstalled) return;
  window.__athenaDesignInstalled = true;
  window.__athenaDesignEnabled = true;

  ['log', 'warn', 'error'].forEach(function(level) {
    var orig = console[level];
    console[level] = function() {
      try {
        var text = Array.prototype.slice.call(arguments).map(function(a) {
          return typeof a === 'string' ? a : JSON.stringify(a);
        }).join(' ');
        if (window.ipc && window.ipc.postMessage) {
          window.ipc.postMessage(JSON.stringify({ type: 'athena_console', level: level, text: text.slice(0, 300) }));
        }
      } catch (_) {}
      if (orig) return orig.apply(console, arguments);
    };
  });

  var overlay = document.createElement('div');
  overlay.id = '__athena-design-overlay';
  overlay.style.cssText = 'position:fixed;pointer-events:none;z-index:2147483647;border:1.5px solid #38BDF8;background:rgba(56,189,248,0.10);border-radius:6px;display:none;transition:all 60ms ease-out;';
  document.documentElement.appendChild(overlay);

  function detectComponentName(el) {
    try {
      for (var k in el) {
        if (k.indexOf('__reactFiber$') === 0 || k.indexOf('__reactInternalInstance$') === 0) {
          var f = el[k];
          while (f) {
            if (f.type && typeof f.type === 'function' && f.type.name) return f.type.name;
            f = f.return;
          }
        }
      }
      if (el.__vueParentComponent && el.__vueParentComponent.type && el.__vueParentComponent.type.name) {
        return el.__vueParentComponent.type.name;
      }
    } catch (_) {}
    return null;
  }

  function buildSelector(el) {
    if (!el || el.nodeType !== 1) return '';
    if (el.id) return el.tagName.toLowerCase() + '#' + el.id;
    var parts = [];
    var cur = el;
    while (cur && cur.nodeType === 1 && parts.length < 4) {
      var seg = cur.tagName.toLowerCase();
      if (cur.id) { seg += '#' + cur.id; parts.unshift(seg); break; }
      if (cur.className && typeof cur.className === 'string') {
        var cls = cur.className.trim().split(/\s+/).filter(Boolean).slice(0, 2);
        if (cls.length) seg += '.' + cls.join('.');
      }
      parts.unshift(seg);
      cur = cur.parentElement;
    }
    return parts.join(' > ');
  }

  document.addEventListener('mousemove', function(ev) {
    if (!window.__athenaDesignEnabled) { overlay.style.display = 'none'; return; }
    var el = ev.target;
    if (!el || el === overlay || !el.getBoundingClientRect) return;
    var r = el.getBoundingClientRect();
    overlay.style.display = 'block';
    overlay.style.left = r.left + 'px';
    overlay.style.top = r.top + 'px';
    overlay.style.width = r.width + 'px';
    overlay.style.height = r.height + 'px';
  }, true);

  document.addEventListener('click', function(ev) {
    if (!window.__athenaDesignEnabled) return;
    var el = ev.target;
    if (!el || el === overlay) return;
    ev.preventDefault();
    ev.stopPropagation();

    var attrs = [];
    for (var i = 0; i < el.attributes.length; i++) {
      var a = el.attributes[i];
      var cat = a.name.indexOf('data-') === 0 ? 'data' : (a.name.indexOf('aria-') === 0 ? 'a11y' : 'dom');
      attrs.push({ name: a.name, value: a.value, category: cat });
    }
    var cs = window.getComputedStyle(el);
    var r = el.getBoundingClientRect();
    ['display', 'padding', 'border-radius', 'color', 'background-color', 'font-size'].forEach(function(prop) {
      var val = cs.getPropertyValue(prop);
      if (val) attrs.push({ name: prop, value: val, category: 'style' });
    });

    var payload = {
      type: 'athena_element_selected',
      url: window.location.href,
      tag: el.tagName.toLowerCase(),
      id: el.id || null,
      selector: buildSelector(el),
      component_name: detectComponentName(el),
      text_preview: (el.innerText || '').trim().slice(0, 80),
      box_model: Math.round(r.width) + 'x' + Math.round(r.height) + 'px',
      attributes: attrs
    };
    if (window.ipc && window.ipc.postMessage) {
      window.ipc.postMessage(JSON.stringify(payload));
    }
  }, true);
})();
"#;

#[derive(Debug, Clone, PartialEq)]
pub enum BrowserIpcEvent {
    ElementSelected(ElementSnapshot),
    ConsoleLog {
        level: String,
        text: String,
    },
    PreviewResult {
        request_id: String,
        ok: bool,
        payload: serde_json::Value,
    },
}

#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum RawIpcPayload {
    #[serde(rename = "athena_element_selected")]
    ElementSelected {
        url: String,
        tag: String,
        id: Option<String>,
        selector: String,
        #[serde(default)]
        component_name: Option<String>,
        text_preview: String,
        box_model: String,
        attributes: Vec<ClickableAttribute>,
    },
    #[serde(rename = "athena_console")]
    Console { level: String, text: String },
    #[serde(rename = "athena_preview_result")]
    PreviewResult {
        request_id: String,
        ok: bool,
        #[serde(default)]
        payload: serde_json::Value,
    },
}

pub fn parse_browser_ipc_message(json: &str) -> Result<Option<BrowserIpcEvent>> {
    let payload: RawIpcPayload = serde_json::from_str(json)?;
    match payload {
        RawIpcPayload::ElementSelected {
            url,
            tag,
            id,
            selector,
            component_name,
            text_preview,
            box_model,
            attributes,
        } => Ok(Some(BrowserIpcEvent::ElementSelected(ElementSnapshot {
            url,
            tag,
            id,
            selector,
            component_name,
            text_preview,
            box_model,
            attributes,
        }))),
        RawIpcPayload::Console { level, text } => {
            Ok(Some(BrowserIpcEvent::ConsoleLog { level, text }))
        }
        RawIpcPayload::PreviewResult {
            request_id,
            ok,
            payload,
        } => Ok(Some(BrowserIpcEvent::PreviewResult {
            request_id,
            ok,
            payload,
        })),
    }
}

pub fn parse_ipc_element_message(json: &str) -> Result<Option<ElementSnapshot>> {
    match parse_browser_ipc_message(json)? {
        Some(BrowserIpcEvent::ElementSelected(s)) => Ok(Some(s)),
        _ => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_design_mode_and_console_ipc_payloads() {
        let msg = r#"{
            "type": "athena_element_selected",
            "url": "http://localhost:3000/dashboard",
            "tag": "button",
            "id": "submit-btn",
            "selector": "form > button#submit-btn",
            "component_name": "DeployButton",
            "text_preview": "Deploy",
            "box_model": "120x36px",
            "attributes": [
                {"name": "class", "value": "btn-glass", "category": "dom"},
                {"name": "border-radius", "value": "8px", "category": "style"}
            ]
        }"#;
        let snap = parse_ipc_element_message(msg).unwrap().unwrap();
        assert_eq!(snap.tag, "button");
        assert_eq!(snap.component_name.as_deref(), Some("DeployButton"));
        assert_eq!(snap.attributes.len(), 2);

        let console_msg = r#"{"type":"athena_console","level":"warn","text":"Hydration mismatch"}"#;
        let ev = parse_browser_ipc_message(console_msg).unwrap().unwrap();
        assert_eq!(
            ev,
            BrowserIpcEvent::ConsoleLog {
                level: "warn".into(),
                text: "Hydration mismatch".into()
            }
        );

        let preview_ok_msg = r#"{
            "type": "athena_preview_result",
            "request_id": "req-42",
            "ok": true,
            "payload": {"title": "Athena", "elements": [{"tag": "button", "text": "Deploy"}]}
        }"#;
        let preview_ev = parse_browser_ipc_message(preview_ok_msg).unwrap().unwrap();
        assert_eq!(
            preview_ev,
            BrowserIpcEvent::PreviewResult {
                request_id: "req-42".into(),
                ok: true,
                payload: serde_json::json!({
                    "title": "Athena",
                    "elements": [{"tag": "button", "text": "Deploy"}]
                }),
            }
        );
        assert!(parse_ipc_element_message(preview_ok_msg).unwrap().is_none());

        let preview_err_msg = r#"{
            "type": "athena_preview_result",
            "request_id": "req-43",
            "ok": false,
            "payload": {"error": "Element not found"}
        }"#;
        let preview_err = parse_browser_ipc_message(preview_err_msg).unwrap().unwrap();
        assert_eq!(
            preview_err,
            BrowserIpcEvent::PreviewResult {
                request_id: "req-43".into(),
                ok: false,
                payload: serde_json::json!({"error": "Element not found"}),
            }
        );
    }
}
