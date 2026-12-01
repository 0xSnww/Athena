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
}

impl Default for BrowserState {
    fn default() -> Self {
        Self {
            url: "https://example.com".into(),
            title: "Athena Live Preview".into(),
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
        }
    }
}
