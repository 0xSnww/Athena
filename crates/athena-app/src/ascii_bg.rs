use crate::theme::AthenaTheme;
use athena_core::{AsciiPreset, render_ascii_field};
use gpui_kit::{Animation, AnimationExt, IntoElement, ParentElement, Styled, div, px};
use std::time::Duration;

/// Subtle ASCII background layer rendered behind Athena's frosted glass panels.
/// Renders statically when idle (`animate == false`) to avoid burning GPU cycles on high-refresh displays.
pub fn ascii_background_layer(preset: AsciiPreset, animate: bool) -> impl IntoElement {
    if matches!(preset, AsciiPreset::Off) {
        return div().into_any_element();
    }

    let base = div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .p(px(6.0))
        .font_family("Menlo")
        .text_xs()
        .line_height(px(15.0))
        .text_color(AthenaTheme::ascii_tint());

    if !animate {
        return base
            .child(render_ascii_field(preset, 170, 64, 0.0))
            .into_any_element();
    }

    base.with_animation(
        "athena-ascii-bg-anim",
        Animation::new(Duration::from_secs(16))
            .repeat()
            .with_max_fps(6.0),
        move |el, delta| {
            let frame = render_ascii_field(preset, 170, 64, delta);
            el.child(frame)
        },
    )
    .into_any_element()
}
