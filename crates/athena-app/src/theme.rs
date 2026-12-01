use athena_core::ContextSeverity;
use gpui_kit::{Hsla, hsla};

/// Zeron-inspired frosted-glass color system tuned for `WindowBackgroundAppearance::Blurred`.
pub struct AthenaTheme;

impl AthenaTheme {
    pub fn shell_bg() -> Hsla {
        hsla(228.0 / 360.0, 0.28, 0.06, 0.70)
    }

    pub fn rail_bg() -> Hsla {
        hsla(228.0 / 360.0, 0.26, 0.08, 0.62)
    }

    pub fn sidebar_bg() -> Hsla {
        hsla(228.0 / 360.0, 0.24, 0.08, 0.56)
    }

    pub fn panel_bg() -> Hsla {
        hsla(228.0 / 360.0, 0.22, 0.10, 0.62)
    }

    pub fn card_bg() -> Hsla {
        hsla(228.0 / 360.0, 0.22, 0.12, 0.72)
    }

    pub fn card_hover() -> Hsla {
        hsla(228.0 / 360.0, 0.22, 0.17, 0.78)
    }

    pub fn popover_bg() -> Hsla {
        hsla(228.0 / 360.0, 0.26, 0.09, 0.94)
    }

    pub fn glass_button_bg() -> Hsla {
        hsla(0.0, 0.0, 1.0, 0.06)
    }

    pub fn glass_button_hover() -> Hsla {
        hsla(0.0, 0.0, 1.0, 0.13)
    }

    pub fn glass_button_active() -> Hsla {
        hsla(199.0 / 360.0, 0.89, 0.60, 0.20)
    }

    pub fn border_hairline() -> Hsla {
        hsla(0.0, 0.0, 1.0, 0.10)
    }

    pub fn border_specular() -> Hsla {
        hsla(0.0, 0.0, 1.0, 0.18)
    }

    pub fn border_focus() -> Hsla {
        hsla(199.0 / 360.0, 0.89, 0.60, 0.58)
    }

    pub fn text_primary() -> Hsla {
        hsla(210.0 / 360.0, 0.30, 0.96, 0.96)
    }

    pub fn text_secondary() -> Hsla {
        hsla(215.0 / 360.0, 0.20, 0.76, 0.84)
    }

    pub fn text_muted() -> Hsla {
        hsla(215.0 / 360.0, 0.16, 0.58, 0.70)
    }

    pub fn ascii_tint() -> Hsla {
        hsla(199.0 / 360.0, 0.65, 0.72, 0.12)
    }

    pub fn accent_cyan() -> Hsla {
        hsla(199.0 / 360.0, 0.89, 0.60, 1.0)
    }

    pub fn accent_indigo() -> Hsla {
        hsla(239.0 / 360.0, 0.84, 0.74, 1.0)
    }

    pub fn status_emerald() -> Hsla {
        hsla(158.0 / 360.0, 0.64, 0.52, 1.0)
    }

    pub fn status_amber() -> Hsla {
        hsla(38.0 / 360.0, 0.92, 0.58, 1.0)
    }

    pub fn status_rose() -> Hsla {
        hsla(350.0 / 360.0, 0.89, 0.66, 1.0)
    }

    pub fn context_color(sev: ContextSeverity) -> Hsla {
        match sev {
            ContextSeverity::Healthy => Self::status_emerald(),
            ContextSeverity::Warning => Self::status_amber(),
            ContextSeverity::Critical => Self::status_rose(),
        }
    }
}
