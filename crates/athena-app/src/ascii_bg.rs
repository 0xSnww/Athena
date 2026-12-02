use crate::theme::AthenaTheme;
use athena_core::AsciiPreset;
use gpui_kit::{Animation, AnimationExt, IntoElement, ParentElement, Styled, div, px};
use std::time::Duration;

/// Generates a monochrome halftone stippled dot-cloud backdrop inspired by Shipspace & Zeron Scenes:
/// sculptural organic stipple clouds frame the left & right flanks while leaving the center corridor calm.
fn render_halftone_field(preset: AsciiPreset, cols: usize, rows: usize, phase: f32) -> String {
    let ramp: &[char] = match preset {
        AsciiPreset::Topography => &[' ', ' ', ' ', '·', '∙', '•', '░', '▒'],
        AsciiPreset::Starfield => &[' ', ' ', ' ', ' ', '·', '∙', '✦', '•'],
        AsciiPreset::Circuit => &[' ', ' ', ' ', '·', '┼', '─', '│', '•'],
        AsciiPreset::Matrix => &[' ', ' ', ' ', '⠂', '⠆', '⠇', '⠏', '⠿'],
        AsciiPreset::Off => return String::new(),
    };

    let t = phase * std::f32::consts::TAU;
    let mut out = String::with_capacity((cols + 1) * rows);

    for y in 0..rows {
        let ny = y as f32 / rows.max(1) as f32;
        for x in 0..cols {
            let nx = x as f32 / cols.max(1) as f32;

            // Organic edge vignette: keep the center reading lane clean, let clouds swell on left & right flanks.
            let dist_from_center = ((nx - 0.48) * 2.0).abs();
            let edge_mask = ((dist_from_center - 0.34) / 0.66).clamp(0.0, 1.0);
            let edge_weight = edge_mask.powf(1.55);

            if edge_weight < 0.03 {
                out.push(' ');
                continue;
            }

            // Sculptural multi-octave wave clouds (gives dense stippled clusters like the Shipspace reference).
            let w1 = (nx * 6.4 + ny * 4.6 + t * 0.35).sin();
            let w2 = (nx * 11.5 - ny * 8.4 - t * 0.25).cos();
            let w3 = (nx * 3.8 + ny * 9.6).sin() * (ny * 5.2 - nx * 2.9).cos();
            let density = ((w1 * 0.44 + w2 * 0.34 + w3 * 0.42) * 0.5 + 0.5) * edge_weight;

            let hash = ((x.wrapping_mul(374761393) ^ y.wrapping_mul(668265263)) & 0xff) as f32
                / 255.0;
            let stippled = (density * 1.28 - hash * 0.24).clamp(0.0, 1.0);
            let idx = ((stippled * (ramp.len() - 1) as f32).round() as usize).min(ramp.len() - 1);
            out.push(ramp[idx]);
        }
        if y + 1 < rows {
            out.push('\n');
        }
    }

    out
}

/// Ambient monochrome halftone stipple backdrop rendered behind the main obsidian canvas.
/// Renders statically when idle (`animate == false`) to keep GPU/battery usage near zero.
pub fn ascii_background_layer(preset: AsciiPreset, animate: bool) -> impl IntoElement {
    if matches!(preset, AsciiPreset::Off) {
        return div().into_any_element();
    }

    let base = div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .font_family("Menlo")
        .text_size(px(10.0))
        .line_height(px(12.0))
        .text_color(AthenaTheme::ascii_tint().opacity(1.55));

    if !animate {
        return base
            .child(render_halftone_field(preset, 196, 78, 0.0))
            .into_any_element();
    }

    base.with_animation(
        "athena-halftone-bg-anim",
        Animation::new(Duration::from_secs(24))
            .repeat()
            .with_max_fps(4.0),
        move |el, delta| {
            let frame = render_halftone_field(preset, 196, 78, delta);
            el.child(frame)
        },
    )
    .into_any_element()
}
