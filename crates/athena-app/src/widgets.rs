use crate::theme::AthenaTheme;
use athena_core::ContextMetrics;
use gpui_kit::assets::IconName;
use gpui_kit::{
    Div, Hsla, InteractiveElement, ParentElement, SharedString, Stateful, Styled, div, px,
};

/// Frosted glass container card with 1px specular border and rounded corners.
pub fn glass_card() -> Div {
    div()
        .bg(AthenaTheme::card_bg())
        .border_1()
        .border_color(AthenaTheme::border_hairline())
        .rounded(px(10.0))
}

/// Square button with rounded corners (`8px` radius), subtle glass fill, and smooth hover state.
pub fn square_icon_btn(
    id: impl Into<gpui_kit::ElementId>,
    glyph: impl Into<SharedString>,
    active: bool,
    size_px: f32,
) -> Stateful<Div> {
    let bg = if active {
        AthenaTheme::glass_button_active()
    } else {
        AthenaTheme::glass_button_bg()
    };
    let border = if active {
        AthenaTheme::border_focus()
    } else {
        AthenaTheme::border_hairline()
    };
    let fg = if active {
        AthenaTheme::accent_cyan()
    } else {
        AthenaTheme::text_secondary()
    };

    div()
        .id(id)
        .w(px(size_px))
        .h(px(size_px))
        .rounded(px(8.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_sm()
        .text_color(fg)
        .hover(|s| {
            s.bg(AthenaTheme::glass_button_hover())
                .border_color(AthenaTheme::border_specular())
                .text_color(AthenaTheme::text_primary())
        })
        .child(glyph.into())
}

/// Square rounded-corner button (`8px` radius) displaying a crisp Lucide SVG vector icon.
pub fn square_lucide_btn(
    id: impl Into<gpui_kit::ElementId>,
    icon: IconName,
    active: bool,
    size_px: f32,
) -> Stateful<Div> {
    let bg = if active {
        AthenaTheme::glass_button_active()
    } else {
        AthenaTheme::glass_button_bg()
    };
    let border = if active {
        AthenaTheme::border_focus()
    } else {
        AthenaTheme::border_hairline()
    };
    let fg = if active {
        AthenaTheme::accent_cyan()
    } else {
        AthenaTheme::text_secondary()
    };

    div()
        .id(id)
        .w(px(size_px))
        .h(px(size_px))
        .rounded(px(8.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .text_size(px(16.0))
        .text_color(fg)
        .hover(|s| {
            s.bg(AthenaTheme::glass_button_hover())
                .border_color(AthenaTheme::border_specular())
                .text_color(AthenaTheme::text_primary())
        })
        .child(icon)
}

/// Rounded-square action button with text label.
pub fn glass_pill_btn(
    id: impl Into<gpui_kit::ElementId>,
    label: impl Into<SharedString>,
    active: bool,
    accent: Option<Hsla>,
) -> Stateful<Div> {
    let accent_color = accent.unwrap_or_else(AthenaTheme::accent_cyan);
    let bg = if active {
        accent_color.opacity(0.20)
    } else {
        AthenaTheme::glass_button_bg()
    };
    let border = if active {
        accent_color.opacity(0.60)
    } else {
        AthenaTheme::border_hairline()
    };
    let fg = if active {
        accent_color
    } else {
        AthenaTheme::text_secondary()
    };

    div()
        .id(id)
        .px(px(10.0))
        .h(px(28.0))
        .rounded(px(8.0))
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .gap(px(5.0))
        .cursor_pointer()
        .text_xs()
        .text_color(fg)
        .hover(|s| {
            s.bg(AthenaTheme::glass_button_hover())
                .border_color(AthenaTheme::border_specular())
                .text_color(AthenaTheme::text_primary())
        })
        .child(label.into())
}

/// Compact rounded badge.
pub fn status_badge(label: impl Into<SharedString>, color: Hsla) -> Div {
    div()
        .px(px(7.0))
        .py(px(2.0))
        .rounded(px(6.0))
        .bg(color.opacity(0.16))
        .border_1()
        .border_color(color.opacity(0.40))
        .text_xs()
        .text_color(color)
        .child(label.into())
}

/// Visual Context Circle ring + percentage label.
pub fn context_circle(metrics: &ContextMetrics, compact: bool) -> Div {
    let pct = metrics.percentage();
    let color = AthenaTheme::context_color(metrics.severity());
    let ring_size = if compact { 18.0 } else { 24.0 };
    let core_size = ((pct as f32 / 100.0) * (ring_size - 8.0)).max(4.0);

    div()
        .flex()
        .items_center()
        .gap(px(6.0))
        .child(
            div()
                .w(px(ring_size))
                .h(px(ring_size))
                .rounded_full()
                .border_2()
                .border_color(color)
                .bg(color.opacity(0.14))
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
                .text_color(color)
                .child(format!("{pct}%")),
        )
}

/// Sleek glass horizontal usage/progress meter.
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
                .h(px(5.0))
                .rounded_full()
                .bg(AthenaTheme::glass_button_bg())
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(gpui_kit::relative(clamped / 100.0))
                        .rounded_full()
                        .bg(color),
                ),
        )
}
