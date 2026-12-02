use crate::theme::AthenaTheme;
use athena_core::ContextMetrics;
use gpui_kit::assets::IconName;
use gpui_kit::{
    Div, Hsla, InteractiveElement, ParentElement, SharedString, Stateful, Styled, div, px,
};

/// Matte obsidian floating card with whisper-thin 1px hairline border (`14px` radius).
pub fn glass_card() -> Div {
    div()
        .bg(AthenaTheme::card_bg())
        .border_1()
        .border_color(AthenaTheme::border_hairline())
        .rounded(px(14.0))
}

/// Quiet frameless square icon button (`8px` radius) that softly lights up on hover/active.
pub fn square_icon_btn(
    id: impl Into<gpui_kit::ElementId>,
    glyph: impl Into<SharedString>,
    active: bool,
    size_px: f32,
) -> Stateful<Div> {
    let bg = if active {
        AthenaTheme::glass_button_active()
    } else {
        AthenaTheme::shell_bg().opacity(0.0)
    };
    let fg = if active {
        AthenaTheme::text_primary()
    } else {
        AthenaTheme::text_muted()
    };

    div()
        .id(id)
        .w(px(size_px))
        .h(px(size_px))
        .rounded(px(8.0))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_xs()
        .text_color(fg)
        .hover(|s| {
            s.bg(AthenaTheme::glass_button_hover())
                .text_color(AthenaTheme::text_primary())
        })
        .child(glyph.into())
}

/// Quiet frameless Lucide vector icon button (`8px` radius, monochrome chrome).
pub fn square_lucide_btn(
    id: impl Into<gpui_kit::ElementId>,
    icon: IconName,
    active: bool,
    size_px: f32,
) -> Stateful<Div> {
    let bg = if active {
        AthenaTheme::glass_button_active()
    } else {
        AthenaTheme::shell_bg().opacity(0.0)
    };
    let fg = if active {
        AthenaTheme::text_primary()
    } else {
        AthenaTheme::text_muted()
    };

    div()
        .id(id)
        .w(px(size_px))
        .h(px(size_px))
        .rounded(px(8.0))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_size(px(15.0))
        .text_color(fg)
        .hover(|s| {
            s.bg(AthenaTheme::glass_button_hover())
                .text_color(AthenaTheme::text_primary())
        })
        .child(icon)
}

/// Clean neutral action pill (monochrome obsidian style — no neon outlines).
pub fn glass_pill_btn(
    id: impl Into<gpui_kit::ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    accent: Option<Hsla>,
) -> Stateful<Div> {
    let (bg, border, fg) = if active {
        (
            AthenaTheme::glass_button_active(),
            AthenaTheme::border_specular(),
            AthenaTheme::text_primary(),
        )
    } else {
        (
            AthenaTheme::glass_button_bg(),
            AthenaTheme::border_hairline(),
            AthenaTheme::text_secondary(),
        )
    };

    let dot = if active {
        accent.map(|c| div().w(px(6.0)).h(px(6.0)).rounded_full().bg(c))
    } else {
        None
    };

    div()
        .id(id)
        .px(px(10.0))
        .h(px(27.0))
        .rounded(px(8.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .cursor_pointer()
        .text_xs()
        .text_color(fg)
        .hover(|s| {
            s.bg(AthenaTheme::glass_button_hover())
                .border_color(AthenaTheme::border_specular())
                .text_color(AthenaTheme::text_primary())
        })
        .children(dot)
        .child(label.into())
}

/// Borderless quiet metadata trigger used beneath the composer (`⛨ Full access`, `⌥ main`, `This Mac`).
pub fn ghost_meta_btn(
    id: impl Into<gpui_kit::ElementId>,
    label: impl Into<SharedString>,
    dot_color: Option<Hsla>,
) -> Stateful<Div> {
    div()
        .id(id)
        .px(px(7.0))
        .h(px(24.0))
        .rounded(px(6.0))
        .flex()
        .items_center()
        .gap(px(5.0))
        .cursor_pointer()
        .text_xs()
        .text_color(AthenaTheme::text_muted())
        .hover(|s| {
            s.bg(AthenaTheme::glass_button_bg())
                .text_color(AthenaTheme::text_primary())
        })
        .children(dot_color.map(|c| div().w(px(6.0)).h(px(6.0)).rounded_full().bg(c)))
        .child(label.into())
}

/// High-contrast solid white circular button (Send / Stop) matching Shipspace & Grok Build.
pub fn primary_circle_btn(
    id: impl Into<gpui_kit::ElementId>,
    glyph: impl Into<SharedString>,
    size_px: f32,
) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(size_px))
        .h(px(size_px))
        .rounded_full()
        .bg(AthenaTheme::cta_primary_bg())
        .text_color(AthenaTheme::cta_primary_fg())
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_xs()
        .hover(|s| s.opacity(0.86))
        .child(glyph.into())
}

/// Whisper-quiet status chip with a tiny colored indicator dot instead of neon boxes.
pub fn status_badge(label: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(6.0))
        .bg(AthenaTheme::glass_button_bg())
        .border_1()
        .border_color(AthenaTheme::border_hairline())
        .flex()
        .items_center()
        .gap(px(5.0))
        .text_xs()
        .text_color(AthenaTheme::text_secondary())
        .child(div().w(px(5.0)).h(px(5.0)).rounded_full().bg(color))
        .child(label.into())
}

/// Minimal circular Context ring + percentage matching Grok Build & Shipspace (`16%` / `42%`).
pub fn context_circle(metrics: &ContextMetrics, compact: bool) -> Div {
    let pct = metrics.percentage();
    let color = AthenaTheme::context_color(metrics.severity());
    let ring_size = if compact { 14.0 } else { 16.0 };
    let core_size = ((pct as f32 / 100.0) * (ring_size - 6.0)).max(3.0);

    div()
        .flex()
        .items_center()
        .gap(px(5.0))
        .child(
            div()
                .w(px(ring_size))
                .h(px(ring_size))
                .rounded_full()
                .border_1()
                .border_color(color.opacity(0.65))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(px(core_size))
                        .h(px(core_size))
                        .rounded_full()
                        .bg(color),
                ),
        )
        .child(
            div()
                .text_xs()
                .text_color(AthenaTheme::text_muted())
                .child(format!("{pct}%")),
        )
}

/// Clean ultra-thin horizontal progress / usage meter.
pub fn glass_meter_bar(
    label: impl Into<SharedString>,
    pct: f32,
    detail: impl Into<SharedString>,
    color: Hsla,
) -> Div {
    let clamped = pct.clamp(0.0, 100.0);
    div()
        .flex()
        .flex_col()
        .gap(px(4.0))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_xs()
                .child(
                    div()
                        .text_color(AthenaTheme::text_secondary())
                        .child(label.into()),
                )
                .child(
                    div()
                        .text_color(AthenaTheme::text_muted())
                        .child(detail.into()),
                ),
        )
        .child(
            div()
                .w_full()
                .h(px(3.0))
                .rounded_full()
                .bg(AthenaTheme::glass_button_bg())
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(gpui_kit::relative(clamped / 100.0))
                        .rounded_full()
                        .bg(color.opacity(0.85)),
                ),
        )
}
