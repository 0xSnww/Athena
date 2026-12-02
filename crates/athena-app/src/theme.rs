use athena_core::ContextSeverity;
use gpui_kit::{Hsla, hsla};

/// Refined monochrome obsidian design system inspired by Zeron, Grok Build, and Shipspace.
/// Neutral charcoal surfaces, whisper-thin 1px hairlines, crisp off-white typography,
/// and surgical semantic accents only where status matters.
pub struct AthenaTheme;

impl AthenaTheme {
    /// Deep near-black obsidian window canvas (with slight translucency for macOS vibrancy).
    pub fn shell_bg() -> Hsla {
        hsla(240.0 / 360.0, 0.06, 0.045, 0.90)
    }

    /// Slightly recessed frameless rail / header surface.
    pub fn rail_bg() -> Hsla {
        hsla(240.0 / 360.0, 0.05, 0.055, 0.88)
    }

    /// Quiet matte dark sidebar panel (`#101012`).
    pub fn sidebar_bg() -> Hsla {
        hsla(240.0 / 360.0, 0.05, 0.065, 0.92)
    }

    /// Elevated floating drawer / panel surface (`#121214`).
    pub fn panel_bg() -> Hsla {
        hsla(240.0 / 360.0, 0.05, 0.075, 0.94)
    }

    /// Floating card surface (`#151518`) — used for right-hand workspace/team cards & diff panes.
    pub fn card_bg() -> Hsla {
        hsla(240.0 / 360.0, 0.05, 0.086, 0.92)
    }

    /// Subtle lifted hover / selected list-row surface (`#1E1E22`).
    pub fn card_hover() -> Hsla {
        hsla(240.0 / 360.0, 0.05, 0.135, 0.96)
    }

    /// User chat bubble surface (`#1F1F23`, clean matte charcoal).
    pub fn bubble_bg() -> Hsla {
        hsla(240.0 / 360.0, 0.05, 0.135, 0.95)
    }

    /// Floating composer pill surface (`#161619`).
    pub fn composer_bg() -> Hsla {
        hsla(240.0 / 360.0, 0.06, 0.095, 0.96)
    }

    /// Crisp elevated menu / command palette popover (`#141417`).
    pub fn popover_bg() -> Hsla {
        hsla(240.0 / 360.0, 0.06, 0.082, 0.98)
    }

    /// Recessed input / code well (`#0D0D0F`).
    pub fn input_well() -> Hsla {
        hsla(240.0 / 360.0, 0.06, 0.052, 0.95)
    }

    /// Pure high-contrast white primary circular CTA (Send / Download / Action).
    pub fn cta_primary_bg() -> Hsla {
        hsla(0.0, 0.0, 0.96, 1.0)
    }

    /// Deep obsidian glyph color inside pure-white CTA buttons.
    pub fn cta_primary_fg() -> Hsla {
        hsla(240.0 / 360.0, 0.08, 0.06, 1.0)
    }

    /// Whisper-quiet button fill (`rgba(255,255,255,0.04)`).
    pub fn glass_button_bg() -> Hsla {
        hsla(0.0, 0.0, 1.0, 0.04)
    }

    /// Clean neutral hover fill (`rgba(255,255,255,0.085)`).
    pub fn glass_button_hover() -> Hsla {
        hsla(0.0, 0.0, 1.0, 0.085)
    }

    /// Active pill fill — neutral lifted graphite (`rgba(255,255,255,0.12)`).
    pub fn glass_button_active() -> Hsla {
        hsla(0.0, 0.0, 1.0, 0.12)
    }

    /// Ultra-subtle 1px structural hairline (`rgba(255,255,255,0.07)`).
    pub fn border_hairline() -> Hsla {
        hsla(0.0, 0.0, 1.0, 0.07)
    }

    /// Hover / elevated border (`rgba(255,255,255,0.14)`).
    pub fn border_specular() -> Hsla {
        hsla(0.0, 0.0, 1.0, 0.14)
    }

    /// Focus ring — crisp neutral silver-white (`rgba(255,255,255,0.28)`).
    pub fn border_focus() -> Hsla {
        hsla(0.0, 0.0, 1.0, 0.28)
    }

    /// Primary crisp off-white text (`#F4F4F6`).
    pub fn text_primary() -> Hsla {
        hsla(240.0 / 360.0, 0.08, 0.95, 0.98)
    }

    /// Secondary neutral silver text (`#A1A1AA`).
    pub fn text_secondary() -> Hsla {
        hsla(240.0 / 360.0, 0.04, 0.67, 0.90)
    }

    /// Quiet muted metadata text (`#6E6E77`).
    pub fn text_muted() -> Hsla {
        hsla(240.0 / 360.0, 0.04, 0.46, 0.85)
    }

    /// Subtle monochrome halftone / stipple cloud tint.
    pub fn ascii_tint() -> Hsla {
        hsla(240.0 / 360.0, 0.04, 0.86, 0.11)
    }

    /// Primary studio accent — crisp platinum-silver (replaces loud cyberpunk cyan).
    pub fn accent_cyan() -> Hsla {
        hsla(220.0 / 360.0, 0.14, 0.84, 1.0)
    }

    /// Subtle muted violet accent (like Zeron inline code chips & project badges).
    pub fn accent_indigo() -> Hsla {
        hsla(252.0 / 360.0, 0.56, 0.72, 1.0)
    }

    /// Tasteful desaturated emerald for running/success dots & diff additions.
    pub fn status_emerald() -> Hsla {
        hsla(152.0 / 360.0, 0.52, 0.54, 1.0)
    }

    /// Warm muted amber for approvals / warnings / modified files.
    pub fn status_amber() -> Hsla {
        hsla(36.0 / 360.0, 0.76, 0.60, 1.0)
    }

    /// Desaturated crimson for errors / diff removals / destructive actions.
    pub fn status_rose() -> Hsla {
        hsla(352.0 / 360.0, 0.68, 0.62, 1.0)
    }

    /// Subtle project badge color derived deterministically by index.
    pub fn project_tint(idx: usize) -> Hsla {
        match idx % 5 {
            0 => hsla(252.0 / 360.0, 0.62, 0.66, 1.0), // violet (Zeron `api`)
            1 => hsla(208.0 / 360.0, 0.70, 0.60, 1.0), // clean blue (Zeron `web`)
            2 => hsla(152.0 / 360.0, 0.54, 0.52, 1.0), // emerald (Zeron `uptime`)
            3 => hsla(32.0 / 360.0, 0.78, 0.60, 1.0),  // warm amber
            _ => hsla(336.0 / 360.0, 0.62, 0.64, 1.0), // soft rose
        }
    }

    pub fn context_color(sev: ContextSeverity) -> Hsla {
        match sev {
            ContextSeverity::Healthy => Self::text_secondary(),
            ContextSeverity::Warning => Self::status_amber(),
            ContextSeverity::Critical => Self::status_rose(),
        }
    }
}
