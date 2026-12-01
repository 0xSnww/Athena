use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum DevicePreset {
    #[default]
    Desktop1440,
    IPhone18Pro,
    IPadPro13,
    Pixel9Pro,
    Custom { width: u32, height: u32 },
}

impl DevicePreset {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Desktop1440 => "Desktop 1440",
            Self::IPhone18Pro => "iPhone 18 Pro",
            Self::IPadPro13 => "iPad Pro 13\"",
            Self::Pixel9Pro => "Pixel 9 Pro",
            Self::Custom { .. } => "Custom",
        }
    }

    pub fn dimensions(&self) -> (u32, u32) {
        match self {
            Self::Desktop1440 => (1440, 900),
            Self::IPhone18Pro => (402, 874),
            Self::IPadPro13 => (1032, 1376),
            Self::Pixel9Pro => (427, 952),
            Self::Custom { width, height } => (*width, *height),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClickableAttribute {
    pub name: String,
    pub value: String,
    pub category: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ElementSnapshot {
    pub url: String,
    pub tag: String,
    pub id: Option<String>,
    pub selector: String,
    pub component_name: Option<String>,
    pub text_preview: String,
    pub box_model: String,
    pub attributes: Vec<ClickableAttribute>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DesignAnnotation {
    pub id: String,
    pub url: String,
    pub selector: String,
    pub clicked_attr: String,
    pub clicked_value: String,
    pub note: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserTab {
    pub id: String,
    pub title: String,
    pub url: String,
    pub design_mode_enabled: bool,
    pub agent_controlled: bool,
}

fn derive_tab_title(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return "New Tab".into();
    }
    let stripped = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let host = stripped.split('/').next().unwrap_or(stripped);
    if host.is_empty() {
        "New Tab".into()
    } else {
        host.to_string()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowserState {
    pub url: String,
    pub title: String,
    pub design_mode_enabled: bool,
    pub show_console: bool,
    pub selected_device: DevicePreset,
    pub zoom: f32,
    pub selected_element: Option<ElementSnapshot>,
    pub selected_attribute_idx: Option<usize>,
    pub pending_annotations: Vec<DesignAnnotation>,
    pub console_logs: Vec<(String, String)>,
    #[serde(default)]
    pub tabs: Vec<BrowserTab>,
    #[serde(default)]
    pub active_tab_id: String,
    #[serde(default)]
    pub measured_viewport: Option<(f64, f64, f64, f64)>,
    #[serde(default)]
    pub user_override_control: bool,
}

impl BrowserState {
    fn sync_active_tab_from_fields(&mut self) {
        if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == self.active_tab_id) {
            tab.url = self.url.clone();
            tab.title = self.title.clone();
            tab.design_mode_enabled = self.design_mode_enabled;
        }
    }

    fn sync_fields_from_active_tab(&mut self) {
        if let Some(tab) = self
            .tabs
            .iter()
            .find(|t| t.id == self.active_tab_id)
            .cloned()
        {
            self.url = tab.url;
            self.title = tab.title;
            self.design_mode_enabled = tab.design_mode_enabled;
        }
    }

    pub fn open_tab(&mut self, url: impl Into<String>) -> String {
        self.sync_active_tab_from_fields();
        let url = url.into();
        let title = derive_tab_title(&url);
        let id = format!("tab-{}", uuid::Uuid::new_v4());
        let tab = BrowserTab {
            id: id.clone(),
            title,
            url,
            design_mode_enabled: self.design_mode_enabled,
            agent_controlled: false,
        };
        self.tabs.push(tab);
        self.active_tab_id = id.clone();
        self.sync_fields_from_active_tab();
        id
    }

    pub fn select_tab(&mut self, tab_id: &str) -> bool {
        if !self.tabs.iter().any(|t| t.id == tab_id) {
            return false;
        }
        self.sync_active_tab_from_fields();
        if self.active_tab_id != tab_id {
            self.active_tab_id = tab_id.to_string();
            self.sync_fields_from_active_tab();
        }
        true
    }

    pub fn close_tab(&mut self, tab_id: &str) -> bool {
        let Some(idx) = self.tabs.iter().position(|t| t.id == tab_id) else {
            return false;
        };
        let was_active = self.active_tab_id == tab_id;
        self.tabs.remove(idx);
        if was_active {
            if self.tabs.is_empty() {
                self.active_tab_id.clear();
            } else {
                let next_idx = idx.min(self.tabs.len() - 1);
                self.active_tab_id = self.tabs[next_idx].id.clone();
                self.sync_fields_from_active_tab();
            }
        }
        true
    }

    pub fn active_tab(&self) -> Option<&BrowserTab> {
        self.tabs.iter().find(|t| t.id == self.active_tab_id)
    }

    pub fn active_tab_mut(&mut self) -> Option<&mut BrowserTab> {
        let active_id = self.active_tab_id.clone();
        self.tabs.iter_mut().find(|t| t.id == active_id)
    }

    pub fn toggle_take_control(&mut self) -> bool {
        self.user_override_control = !self.user_override_control;
        let override_active = self.user_override_control;
        if let Some(tab) = self.active_tab_mut() {
            tab.agent_controlled = !override_active;
        }
        override_active
    }

    pub fn update_measured_viewport(&mut self, x: f64, y: f64, w: f64, h: f64) {
        self.measured_viewport = Some((x, y, w.max(0.0), h.max(0.0)));
    }
}

impl Default for BrowserState {
    fn default() -> Self {
        let initial_url = "https://example.com".to_string();
        let initial_title = "Athena Live Preview".to_string();
        let initial_tab_id = "tab-1".to_string();
        Self {
            url: initial_url.clone(),
            title: initial_title.clone(),
            design_mode_enabled: true,
            show_console: false,
            selected_device: DevicePreset::Desktop1440,
            zoom: 1.0,
            selected_element: Some(ElementSnapshot {
                url: "https://example.com".into(),
                tag: "button".into(),
                id: Some("hero-cta".into()),
                selector: "main > section.hero > button#hero-cta".into(),
                component_name: Some("LaunchWorkspaceButton".into()),
                text_preview: "Launch Workspace".into(),
                box_model: "168×40px · pad 10px 18px · radius 8px".into(),
                attributes: vec![
                    ClickableAttribute {
                        name: "class".into(),
                        value: "glass-btn rounded-lg px-4 py-2 text-sky-300".into(),
                        category: "dom".into(),
                    },
                    ClickableAttribute {
                        name: "data-testid".into(),
                        value: "launch-workspace-cta".into(),
                        category: "data".into(),
                    },
                    ClickableAttribute {
                        name: "border-radius".into(),
                        value: "8px".into(),
                        category: "style".into(),
                    },
                    ClickableAttribute {
                        name: "backdrop-filter".into(),
                        value: "blur(18px) saturate(140%)".into(),
                        category: "style".into(),
                    },
                    ClickableAttribute {
                        name: "aria-label".into(),
                        value: "Launch Athena Workspace".into(),
                        category: "a11y".into(),
                    },
                ],
            }),
            selected_attribute_idx: Some(0),
            pending_annotations: Vec::new(),
            console_logs: vec![(
                "info".into(),
                "Athena Design Mode bridge & console capture active.".into(),
            )],
            tabs: vec![BrowserTab {
                id: initial_tab_id.clone(),
                title: initial_title,
                url: initial_url,
                design_mode_enabled: true,
                agent_controlled: false,
            }],
            active_tab_id: initial_tab_id,
            measured_viewport: None,
            user_override_control: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_tab_lifecycle_and_url_sync() {
        let mut state = BrowserState::default();
        assert_eq!(state.tabs.len(), 1);
        let first_id = state.active_tab_id.clone();
        assert_eq!(
            state.active_tab().map(|t| t.url.as_str()),
            Some("https://example.com")
        );

        // Mutating state.url directly stays synced when opening a new tab.
        state.url = "https://first.local/app".into();
        let second_id = state.open_tab("https://second.local/docs");
        assert_ne!(first_id, second_id);
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.active_tab_id, second_id);
        assert_eq!(state.url, "https://second.local/docs");
        assert_eq!(
            state.active_tab().map(|t| t.title.as_str()),
            Some("second.local")
        );

        // Selecting the first tab restores its synced URL.
        assert!(state.select_tab(&first_id));
        assert_eq!(state.active_tab_id, first_id);
        assert_eq!(state.url, "https://first.local/app");

        // Selecting an unknown tab returns false and leaves active tab unchanged.
        assert!(!state.select_tab("nonexistent-tab"));
        assert_eq!(state.active_tab_id, first_id);

        // Opening a third tab and closing it returns focus to neighbor tab.
        let third_id = state.open_tab("https://third.local");
        assert_eq!(state.tabs.len(), 3);
        assert_eq!(state.url, "https://third.local");

        assert!(state.close_tab(&third_id));
        assert_eq!(state.tabs.len(), 2);
        assert_eq!(state.active_tab_id, second_id);
        assert_eq!(state.url, "https://second.local/docs");

        // Closing an inactive tab keeps the current active tab untouched.
        assert!(state.close_tab(&first_id));
        assert_eq!(state.tabs.len(), 1);
        assert_eq!(state.active_tab_id, second_id);

        // Closing the last tab clears active_tab_id cleanly.
        assert!(state.close_tab(&second_id));
        assert!(state.tabs.is_empty());
        assert!(state.active_tab().is_none());
        assert!(!state.close_tab(&second_id));
    }

    #[test]
    fn toggle_take_control_and_measured_viewport() {
        let mut state = BrowserState::default();
        assert!(!state.user_override_control);
        assert_eq!(state.measured_viewport, None);

        // Simulate agent taking control of active tab, then user overrides.
        state.active_tab_mut().unwrap().agent_controlled = true;
        assert!(state.toggle_take_control());
        assert!(state.user_override_control);
        assert!(!state.active_tab().unwrap().agent_controlled);

        // Toggling again hands control back to the agent.
        assert!(!state.toggle_take_control());
        assert!(!state.user_override_control);
        assert!(state.active_tab().unwrap().agent_controlled);

        // Updating measured viewport stores real GPUI bounds and clamps negatives.
        state.update_measured_viewport(240.5, 48.0, 1280.0, 820.25);
        assert_eq!(state.measured_viewport, Some((240.5, 48.0, 1280.0, 820.25)));

        state.update_measured_viewport(0.0, 0.0, -10.0, -5.0);
        assert_eq!(state.measured_viewport, Some((0.0, 0.0, 0.0, 0.0)));
    }

    #[test]
    fn deserializes_legacy_browser_state_without_new_fields() {
        let legacy_json = r#"{
            "url": "http://localhost:5173",
            "title": "Dev Server",
            "design_mode_enabled": false,
            "show_console": true,
            "selected_device": "Desktop1440",
            "zoom": 1.0,
            "selected_element": null,
            "selected_attribute_idx": null,
            "pending_annotations": [],
            "console_logs": []
        }"#;
        let state: BrowserState = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(state.url, "http://localhost:5173");
        assert!(state.tabs.is_empty());
        assert!(state.active_tab_id.is_empty());
        assert_eq!(state.measured_viewport, None);
        assert!(!state.user_override_control);
    }
}
