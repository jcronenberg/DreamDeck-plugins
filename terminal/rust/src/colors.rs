use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::color::{Colors, COUNT};
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use godot::builtin::{Color as GdColor, PackedColorArray};

/// Colors set from GDScript: the 16 ANSI colors, then foreground, background and cursor.
pub const PALETTE_LEN: usize = 19;

// Alacritty's factor for dim colors.
const DIM_FACTOR: f32 = 0.66;

/// All 269 colors a terminal can refer to, filled from the configured palette. Colors a program
/// changes through OSC 4 and co. live in the term's [`Colors`] and take precedence.
pub struct Palette {
    colors: [Rgb; COUNT],
    pub bold_is_bright: bool,
}

impl Default for Palette {
    fn default() -> Self {
        // Alacritty's default scheme, as in color_schemes.gd, until the panel sets its own.
        let base: [u32; PALETTE_LEN] = [
            0x181818, 0xac4242, 0x90a959, 0xf4bf75, 0x6a9fb5, 0xaa759f, 0x75b5aa, 0xd8d8d8,
            0x6b6b6b, 0xc55555, 0xaac474, 0xfeca88, 0x82b8c8, 0xc28cb8, 0x93d3c3, 0xf8f8f8,
            0xd8d8d8, 0x181818, 0xd8d8d8,
        ];
        Self::new(base.map(|hex| Rgb {
            r: (hex >> 16) as u8,
            g: (hex >> 8) as u8,
            b: hex as u8,
        }))
    }
}

impl Palette {
    pub fn new(base: [Rgb; PALETTE_LEN]) -> Self {
        let mut colors = [Rgb::default(); COUNT];
        colors[..16].copy_from_slice(&base[..16]);

        // 6x6x6 color cube.
        let level = |v: usize| if v == 0 { 0 } else { (v * 40 + 55) as u8 };
        for i in 0..216 {
            colors[16 + i] = Rgb {
                r: level(i / 36),
                g: level(i / 6 % 6),
                b: level(i % 6),
            };
        }
        // Gray ramp.
        for i in 0..24 {
            let v = (i * 10 + 8) as u8;
            colors[232 + i] = Rgb { r: v, g: v, b: v };
        }

        let foreground = base[16];
        colors[NamedColor::Foreground as usize] = foreground;
        colors[NamedColor::Background as usize] = base[17];
        colors[NamedColor::Cursor as usize] = base[18];
        for i in 0..8 {
            colors[NamedColor::DimBlack as usize + i] = dim(base[i]);
        }
        colors[NamedColor::BrightForeground as usize] = foreground;
        colors[NamedColor::DimForeground as usize] = dim(foreground);

        Self {
            colors,
            bold_is_bright: false,
        }
    }

    /// Reads [`PALETTE_LEN`] colors, `None` if there are fewer.
    pub fn from_godot(colors: &PackedColorArray) -> Option<Self> {
        let slice = colors.as_slice();
        if slice.len() < PALETTE_LEN {
            return None;
        }
        let mut base = [Rgb::default(); PALETTE_LEN];
        for (dst, src) in base.iter_mut().zip(slice) {
            *dst = from_godot(*src);
        }
        Some(Self::new(base))
    }

    /// Color at `index`, as the program set it or else from the palette.
    pub fn get(&self, term: &Colors, index: usize) -> Rgb {
        term[index].unwrap_or(self.colors[index])
    }

    pub fn foreground(&self, term: &Colors, color: Color, flags: Flags) -> Rgb {
        let dim_bold = flags & Flags::DIM_BOLD;
        match color {
            Color::Spec(rgb) if dim_bold == Flags::DIM => dim(rgb),
            Color::Spec(rgb) => rgb,
            Color::Named(named) => {
                let index = match (self.bold_is_bright, dim_bold) {
                    (true, Flags::BOLD) => named.to_bright(),
                    (_, Flags::DIM) | (false, Flags::DIM_BOLD) => named.to_dim(),
                    _ => named,
                };
                self.get(term, index as usize)
            }
            Color::Indexed(index) => {
                let index = match (self.bold_is_bright, dim_bold, index) {
                    (true, Flags::BOLD, 0..=7) => index as usize + 8,
                    (_, Flags::DIM, 8..=15) => index as usize - 8,
                    (_, Flags::DIM, 0..=7) => NamedColor::DimBlack as usize + index as usize,
                    _ => index as usize,
                };
                self.get(term, index)
            }
        }
    }

    pub fn background(&self, term: &Colors, color: Color) -> Rgb {
        match color {
            Color::Spec(rgb) => rgb,
            Color::Named(named) => self.get(term, named as usize),
            Color::Indexed(index) => self.get(term, index as usize),
        }
    }
}

fn dim(rgb: Rgb) -> Rgb {
    let scale = |v: u8| (v as f32 * DIM_FACTOR) as u8;
    Rgb {
        r: scale(rgb.r),
        g: scale(rgb.g),
        b: scale(rgb.b),
    }
}

pub fn to_godot(rgb: Rgb) -> GdColor {
    GdColor::from_rgba8(rgb.r, rgb.g, rgb.b, 255)
}

fn from_godot(color: GdColor) -> Rgb {
    let to_u8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    Rgb {
        r: to_u8(color.r),
        g: to_u8(color.g),
        b: to_u8(color.b),
    }
}
