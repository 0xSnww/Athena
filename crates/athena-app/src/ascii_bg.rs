use crate::theme::AthenaTheme;
use athena_core::AsciiPreset;
use gpui_kit::{Animation, AnimationExt, IntoElement, ParentElement, Styled, div, px};
use std::time::Duration;

/// Generates a monochrome halftone stippled dot-cloud backdrop inspired by Shipspace & Zeron Scenes:
/// organic stippled clouds hug the left & right margins while keeping the central reading corridor calm.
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

            // Keep the center reading corridor (0.28..0.72) calm and uncluttered; let halftone clouds
            // bloom organically on the left and right flanks just like the reference canvas.
            let dist_from_center = ((nx - 0.5) * 2.0).abs();
            let edge_mask = ((dist_from_center - 0.30) / 0.70).clamp(0.0, 1.0);
            let edge_weight = edge_mask * edge_mask;

            if edge_weight < 0.04 {
                out.push(' ');
                continue;
            }

            // Layered smooth wave noise for organic halftone contours.
            let w1 = (nx * 7.5 + ny * 5.2 + t * 0.4).sin();
            let w2 = (nx * 14.0 - ny * 9.8 - t * 0.25).cos();
            let w3 = (nx * 4.2 + ny * 11.5).sin() * (ny * 6.0 - nx * 3.1).cos();
            let density = ((w1 * 0.45 + w2 * 0.35 + w3 * 0.40) * 0.5 + 0.5) * edge_weight;

            // Subtle fine-grain dither so clouds feel like stippled print rather than solid stripes.
            let hash = ((x.wrapping_mul(374761393) ^ y.wrapping_mul(668265263)) & 0xff) as f32
                / 255.0;
            let stippled = (density * 1.18 - hash * 0.28).clamp(0.0, 1.0);
            let idx = ((stippled * (ramp.len() - 1) as f32).round() as usize).min(ramp.len() - 1);
            out.push(ramp[idx]);
        }
        if y + 1 < rows {
            out.push('\n');
        }
    }

    out
}

/// Ambient monochrome halftone stipple backdrop behind Athena's obsidian canvas.
/// Renders statically when idle (`animate == false`) to preserve GPU & battery efficiency.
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
        .text_color(AthenaTheme::ascii_tint());

    if !animate {
        return base
            .child(render_halftone_field(preset, 210, 82, 0.0))
            .into_any_element();
    }

    base.with_animation(
        "athena-halftone-bg-anim",
        Animation::new(Duration::from_secs(24))
            .repeat()
            .with_max_fps(4.0),
        move |el, delta| {
            let frame = render_halftone_field(preset, 210, 82, delta);
            el.child(frame)
        },
    )
    .into_any_element()
}
