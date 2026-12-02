use athena_core::ContextSeverity;
use gpui_kit::component::theme::{Theme, ThemeMode};
use gpui_kit::{App, Hsla, Rgba, px};

/// Builds an `Hsla` from a `0xRRGGBB` literal plus alpha.
fn hex(rgb: u32, a: f32) -> Hsla {
    Rgba {
        r: ((rgb >> 16) & 0xff) as f32 / 255.0,
        g: ((rgb >> 8) & 0xff) as f32 / 255.0,
        b: (rgb & 0xff) as f32 / 255.0,
        a,
    }
    .into()
}

/// Athena's design tokens.
///
/// Direction (from Zeron, Grok Build and the Shipspace reference): a flat,
/// near-black neutral canvas; surfaces separated by 2–4% luminance steps and
/// hairlines rather than by color; white is the only "accent" for primary
/// actions; hue is reserved for small status dots and project glyphs.
pub struct AthenaTheme;

impl AthenaTheme {
    // ── Surfaces (darkest → lightest) ────────────────────────────────────
    /// Window canvas.
    pub fn shell_bg() -> Hsla {
        hex(0x0C0C0E, 1.0)
    }
    /// Sidebar: one step up from the canvas.
    pub fn sidebar_bg() -> Hsla {
        hex(0x111113, 1.0)
    }
    /// Docked panels (terminal drawer, settings sections).
    pub fn panel_bg() -> Hsla {
        hex(0x111113, 1.0)
    }
    /// Floating cards (right-hand inspector, diff panes, approval cards).
    pub fn card_bg() -> Hsla {
        hex(0x161618, 0.96)
    }
    /// Selected list row / hovered card.
    pub fn card_hover() -> Hsla {
        hex(0x222225, 1.0)
    }
    /// User message bubble.
    pub fn bubble_bg() -> Hsla {
        hex(0x1C1C1F, 1.0)
    }
    /// Composer surface.
    pub fn composer_bg() -> Hsla {
        hex(0x151517, 1.0)
    }
    /// Menus, palette, popovers.
    pub fn popover_bg() -> Hsla {
        hex(0x18181B, 1.0)
    }
    /// Recessed wells: inputs, code blocks, terminal screen.
    pub fn input_well() -> Hsla {
        hex(0x09090B, 1.0)
    }
    /// Kept for header strip compatibility.
    #[allow(dead_code)]
    pub fn rail_bg() -> Hsla {
        hex(0x0C0C0E, 1.0)
    }

    // ── Interactive fills ────────────────────────────────────────────────
    pub fn glass_button_bg() -> Hsla {
        hex(0xFFFFFF, 0.035)
    }
    pub fn glass_button_hover() -> Hsla {
        hex(0xFFFFFF, 0.06)
    }
    pub fn glass_button_active() -> Hsla {
        hex(0xFFFFFF, 0.09)
    }
    /// White primary button (Send, Approve, Create).
    pub fn cta_primary_bg() -> Hsla {
        hex(0xF2F2F3, 1.0)
    }
    pub fn cta_primary_fg() -> Hsla {
        hex(0x0C0C0E, 1.0)
    }

    // ── Lines ────────────────────────────────────────────────────────────
    pub fn border_hairline() -> Hsla {
        hex(0xFFFFFF, 0.06)
    }
    pub fn border_specular() -> Hsla {
        hex(0xFFFFFF, 0.10)
    }
    pub fn border_focus() -> Hsla {
        hex(0xFFFFFF, 0.22)
    }

    // ── Text ─────────────────────────────────────────────────────────────
    pub fn text_primary() -> Hsla {
        hex(0xEDEDEF, 1.0)
    }
    pub fn text_secondary() -> Hsla {
        hex(0xA0A0A8, 1.0)
    }
    pub fn text_muted() -> Hsla {
        hex(0x6B6B73, 1.0)
    }
    /// Barely-there text for the stipple backdrop.
    pub fn ascii_tint() -> Hsla {
        hex(0xFFFFFF, 0.075)
    }

    // ── Accents (used sparingly) ─────────────────────────────────────────
    /// Neutral "accent": in this system emphasis is brightness, not hue.
    pub fn accent_cyan() -> Hsla {
        hex(0xEDEDEF, 1.0)
    }
    /// Code chips / file paths (Zeron's muted violet).
    pub fn accent_indigo() -> Hsla {
        hex(0xA79BF2, 1.0)
    }
    pub fn status_emerald() -> Hsla {
        hex(0x4CC38A, 1.0)
    }
    pub fn status_amber() -> Hsla {
        hex(0xE8A54B, 1.0)
    }
    pub fn status_rose() -> Hsla {
        hex(0xEB6F7C, 1.0)
    }

    /// Project glyph colors, cycled by index.
    pub fn project_tint(idx: usize) -> Hsla {
        const TINTS: [u32; 5] = [0x8B7CF6, 0x4F9CF0, 0x45C08A, 0xE79A4B, 0xE0679A];
        hex(TINTS[idx % TINTS.len()], 1.0)
    }

    pub fn context_color(sev: ContextSeverity) -> Hsla {
        match sev {
            ContextSeverity::Healthy => Self::text_secondary(),
            ContextSeverity::Warning => Self::status_amber(),
            ContextSeverity::Critical => Self::status_rose(),
        }
    }
}

/// Switches the component library to dark mode and maps its color slots onto
/// Athena's tokens, so inputs, markdown, selection, carets, scrollbars and
/// popovers match the hand-built chrome instead of the default light theme.
pub fn install_component_theme(cx: &mut App) {
    Theme::change(ThemeMode::Dark, None, cx);
    Theme::update(cx, |t| {
        t.font_size = px(14.0);
        t.mono_font_size = px(12.5);
        t.radius = px(8.0);
        t.radius_lg = px(12.0);
        t.shadow = false;

        let c = &mut t.colors;
        c.background = AthenaTheme::shell_bg();
        c.foreground = AthenaTheme::text_primary();
        c.border = AthenaTheme::border_hairline();
        c.input = hex(0x000000, 0.0);
        c.ring = AthenaTheme::border_focus();
        c.caret = AthenaTheme::text_primary();
        c.selection = hex(0x8B7CF6, 0.32);
        c.muted = AthenaTheme::glass_button_bg();
        c.muted_foreground = AthenaTheme::text_muted();
        c.accent = AthenaTheme::glass_button_hover();
        c.accent_foreground = AthenaTheme::text_primary();
        c.popover = AthenaTheme::popover_bg();
        c.popover_foreground = AthenaTheme::text_primary();
        c.primary = AthenaTheme::cta_primary_bg();
        c.primary_hover = hex(0xFFFFFF, 1.0);
        c.primary_active = hex(0xD8D8DC, 1.0);
        c.primary_foreground = AthenaTheme::cta_primary_fg();
        c.secondary = AthenaTheme::glass_button_bg();
        c.secondary_hover = AthenaTheme::glass_button_hover();
        c.secondary_active = AthenaTheme::glass_button_active();
        c.secondary_foreground = AthenaTheme::text_primary();
        c.link = hex(0xC4BCF7, 1.0);
        c.link_hover = hex(0xDDD8FB, 1.0);
        c.link_active = hex(0xA79BF2, 1.0);
        c.list = hex(0x000000, 0.0);
        c.list_hover = AthenaTheme::glass_button_hover();
        c.list_active = AthenaTheme::card_hover();
        c.list_active_border = hex(0x000000, 0.0);
        c.scrollbar = hex(0x000000, 0.0);
        c.scrollbar_thumb = hex(0xFFFFFF, 0.10);
        c.scrollbar_thumb_hover = hex(0xFFFFFF, 0.18);
        c.sidebar = AthenaTheme::sidebar_bg();
        c.sidebar_border = AthenaTheme::border_hairline();
        c.sidebar_foreground = AthenaTheme::text_secondary();
        c.title_bar = AthenaTheme::shell_bg();
        c.title_bar_border = AthenaTheme::border_hairline();
        c.window_border = AthenaTheme::border_hairline();
        c.overlay = hex(0x000000, 0.55);
        c.success = AthenaTheme::status_emerald();
        c.warning = AthenaTheme::status_amber();
        c.danger = AthenaTheme::status_rose();
    });
}
