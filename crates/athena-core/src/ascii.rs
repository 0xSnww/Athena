use serde::{Deserialize, Serialize};
use std::f32::consts::TAU;

/// Procedural ASCII background presets rendered beneath Athena's frosted glass panels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum AsciiPreset {
    #[default]
    Topography,
    Circuit,
    Starfield,
    Matrix,
    Off,
}

impl AsciiPreset {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Topography => "Topography",
            Self::Circuit => "Circuit",
            Self::Starfield => "Starfield",
            Self::Matrix => "Matrix",
            Self::Off => "Off",
        }
    }

    pub fn next(self) -> Self {
        match self {
            Self::Topography => Self::Circuit,
            Self::Circuit => Self::Starfield,
            Self::Starfield => Self::Matrix,
            Self::Matrix => Self::Off,
            Self::Off => Self::Topography,
        }
    }
}

/// Generate a crisp deterministic ASCII field of `(cols x rows)` for a normalized `phase` in `[0.0, 1.0)`.
pub fn render_ascii_field(preset: AsciiPreset, cols: usize, rows: usize, phase: f32) -> String {
    if cols == 0 || rows == 0 || matches!(preset, AsciiPreset::Off) {
        return String::new();
    }

    let mut out = String::with_capacity((cols + 1) * rows);
    let t = phase * TAU;

    for r in 0..rows {
        for c in 0..cols {
            let ch = match preset {
                AsciiPreset::Topography => {
                    let x = c as f32 * 0.14;
                    let y = r as f32 * 0.28;
                    let v = ((x + t).sin() * (y - t * 0.5).cos()
                        + ((x * 0.6 - y * 0.7 + t).sin()) * 0.7)
                        * 0.5
                        + 0.5;
                    let band = (v * 10.0).fract();
                    if band < 0.14 {
                        '#'
                    } else if band < 0.26 {
                        '+'
                    } else if band < 0.38 {
                        '='
                    } else if band < 0.52 {
                        '-'
                    } else if band < 0.68 {
                        ':'
                    } else if band < 0.84 {
                        '·'
                    } else {
                        ' '
                    }
                }
                AsciiPreset::Circuit => {
                    let shift = (phase * 16.0) as usize;
                    let gx = (c + shift) % 8;
                    let gy = r % 4;
                    match (gx, gy) {
                        (0, 0) => '┌',
                        (4, 0) => '┐',
                        (0, 2) => '└',
                        (4, 2) => '┘',
                        (2, 1) | (6, 3) => '┼',
                        (1..=3, 0) | (5..=7, 2) => '─',
                        (0, 1) | (4, 1) => '│',
                        (6, 0) | (2, 2) => '·',
                        _ => ' ',
                    }
                }
                AsciiPreset::Starfield => {
                    let hash = ((c as u32)
                        .wrapping_mul(73856093)
                        ^ (r as u32).wrapping_mul(19349663))
                        % 97;
                    let pulse = ((phase * TAU) + hash as f32).sin();
                    if hash == 7 && pulse > 0.2 {
                        '✦'
                    } else if hash == 19 || hash == 41 {
                        '*'
                    } else if hash == 53 || hash == 67 {
                        '+'
                    } else if hash % 13 == 0 {
                        '·'
                    } else {
                        ' '
                    }
                }
                AsciiPreset::Matrix => {
                    const GLYPHS: [char; 16] = [
                        '0', '1', 'a', '7', 'f', '9', 'c', '3', 'e', '4', 'b', '2', 'd', '8', '5',
                        '6',
                    ];
                    let col_seed = (c as u32).wrapping_mul(2654435761) % 31;
                    let drop = ((phase * rows as f32 * 2.0) as usize + col_seed as usize) % rows;
                    let dist = (rows + r - drop) % rows;
                    if c % 3 != 0 {
                        ' '
                    } else if dist == 0 {
                        GLYPHS[(c + r) % GLYPHS.len()]
                    } else if dist < 4 {
                        ':'
                    } else if dist < 8 {
                        '·'
                    } else {
                        ' '
                    }
                }
                AsciiPreset::Off => ' ',
            };
            out.push(ch);
        }
        if r + 1 < rows {
            out.push('\n');
        }
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ascii_presets_render_expected_dimensions() {
        for preset in [
            AsciiPreset::Topography,
            AsciiPreset::Circuit,
            AsciiPreset::Starfield,
            AsciiPreset::Matrix,
        ] {
            let frame = render_ascii_field(preset, 40, 12, 0.25);
            let lines: Vec<&str> = frame.lines().collect();
            assert_eq!(lines.len(), 12);
            for line in lines {
                assert_eq!(line.chars().count(), 40);
            }
        }
        assert!(render_ascii_field(AsciiPreset::Off, 40, 12, 0.0).is_empty());
    }
}
