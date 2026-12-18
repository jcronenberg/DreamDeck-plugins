use alacritty_terminal::event::EventListener;
use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::term::{point_to_viewport, Term};
use alacritty_terminal::vte::ansi::{CursorShape, NamedColor, Rgb};
use godot::classes::{Control, Font};
use godot::prelude::*;

use crate::colors::{to_godot, Palette};

/// The four faces the terminal draws with.
pub struct Fonts {
    pub regular: Gd<Font>,
    pub bold: Gd<Font>,
    pub italic: Gd<Font>,
    pub bold_italic: Gd<Font>,
}

impl Fonts {
    fn face(&self, flags: Flags) -> &Gd<Font> {
        match (flags.contains(Flags::BOLD), flags.contains(Flags::ITALIC)) {
            (false, false) => &self.regular,
            (true, false) => &self.bold,
            (false, true) => &self.italic,
            (true, true) => &self.bold_italic,
        }
    }
}

/// Cell size and font metrics, in whole pixels so rows and columns don't drift.
#[derive(Clone, Copy, PartialEq)]
pub struct Metrics {
    pub cell_width: f32,
    pub cell_height: f32,
    ascent: f32,
    underline_position: f32,
    underline_thickness: f32,
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            cell_width: 8.0,
            cell_height: 16.0,
            ascent: 12.0,
            underline_position: 2.0,
            underline_thickness: 1.0,
        }
    }
}

impl Metrics {
    pub fn measure(font: &Gd<Font>, size: i32) -> Self {
        let cell_width = font.get_char_size('M' as u32, size).x.round().max(1.0);
        let cell_height = font.get_height_ex().font_size(size).done().ceil().max(1.0);
        Self {
            cell_width,
            cell_height,
            ascent: font.get_ascent_ex().font_size(size).done().round(),
            underline_position: font
                .get_underline_position_ex()
                .font_size(size)
                .done()
                .round()
                .max(1.0),
            underline_thickness: font
                .get_underline_thickness_ex()
                .font_size(size)
                .done()
                .round()
                .max(1.0),
        }
    }
}

pub struct Renderer<'a> {
    pub canvas: Gd<Control>,
    pub fonts: &'a Fonts,
    pub font_size: i32,
    pub metrics: Metrics,
    pub palette: &'a Palette,
    /// Top left of the grid, inside the padding.
    pub origin: Vector2,
    pub focused: bool,
}

struct Glyph {
    pos: Vector2,
    c: char,
    zerowidth: Vec<char>,
    flags: Flags,
    color: Rgb,
    underline_color: Rgb,
    cells: f32,
}

impl Renderer<'_> {
    /// Draws the visible part of `term`. The caller fills the background first.
    pub fn draw<T: EventListener>(&mut self, term: &Term<T>) {
        let content = term.renderable_content();
        let colors = content.colors;
        let display_offset = content.display_offset;
        let default_bg = self.palette.get(colors, NamedColor::Background as usize);
        let columns = term.columns();

        let cursor = content.cursor;
        let cursor_point = point_to_viewport(display_offset, cursor.point)
            .filter(|_| display_offset == 0 && cursor.shape != CursorShape::Hidden);
        let cursor_shape = if self.focused {
            cursor.shape
        } else {
            CursorShape::HollowBlock
        };
        let cursor_color = self.palette.get(colors, NamedColor::Cursor as usize);
        let mut cursor_cells = 1.0;

        let mut glyphs: Vec<Glyph> = Vec::new();
        // Background run of the current row: line, first column, color.
        let mut run: Option<(usize, usize, Rgb)> = None;

        for indexed in content.display_iter {
            let Some(point) = point_to_viewport(display_offset, indexed.point) else {
                continue;
            };
            let (line, column) = (point.line, point.column.0);
            let cell: &Cell = indexed.cell;
            let flags = cell.flags;

            let mut fg = self.palette.foreground(colors, cell.fg, flags);
            let mut bg = self.palette.background(colors, cell.bg);
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }

            match run {
                Some((run_line, _, color)) if run_line == line && color == bg => {}
                _ => {
                    if let Some((run_line, start, color)) = run {
                        let end = if run_line == line { column } else { columns };
                        self.fill_cells(run_line, start, end, color, default_bg);
                    }
                    run = Some((line, column, bg));
                }
            }

            let is_cursor = cursor_point == Some(point);
            if is_cursor && flags.contains(Flags::WIDE_CHAR) {
                cursor_cells = 2.0;
            }

            if flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let zerowidth = cell.zerowidth().map(|z| z.to_vec()).unwrap_or_default();
            let draws_text = (cell.c != ' ' && cell.c != '\t') || !zerowidth.is_empty();
            let decorated = flags.intersects(Flags::ALL_UNDERLINES | Flags::STRIKEOUT);
            if flags.contains(Flags::HIDDEN) || !(draws_text || decorated) {
                continue;
            }

            let underline_color = cell
                .underline_color()
                .map(|c| self.palette.foreground(colors, c, flags))
                .unwrap_or(fg);
            // A filled block cursor shows the glyph in the cell's background color.
            let color = if is_cursor && cursor_shape == CursorShape::Block {
                bg
            } else {
                fg
            };
            glyphs.push(Glyph {
                pos: self.cell_pos(line, column),
                c: if draws_text { cell.c } else { ' ' },
                zerowidth,
                flags,
                color,
                underline_color,
                cells: if flags.contains(Flags::WIDE_CHAR) {
                    2.0
                } else {
                    1.0
                },
            });
        }
        if let Some((line, start, color)) = run {
            self.fill_cells(line, start, columns, color, default_bg);
        }

        let cursor_rect = cursor_point.map(|point| {
            let size = Vector2::new(
                self.metrics.cell_width * cursor_cells,
                self.metrics.cell_height,
            );
            Rect2::new(self.cell_pos(point.line, point.column.0), size)
        });
        if let (Some(rect), CursorShape::Block) = (cursor_rect, cursor_shape) {
            self.canvas.draw_rect(rect, to_godot(cursor_color));
        }

        let rid = self.canvas.get_canvas_item();
        for glyph in &glyphs {
            self.draw_glyph(rid, glyph);
        }

        if let Some(rect) = cursor_rect {
            self.draw_cursor(rect, cursor_shape, cursor_color);
        }
    }

    fn cell_pos(&self, line: usize, column: usize) -> Vector2 {
        self.origin
            + Vector2::new(
                column as f32 * self.metrics.cell_width,
                line as f32 * self.metrics.cell_height,
            )
    }

    fn fill_cells(&mut self, line: usize, start: usize, end: usize, color: Rgb, default: Rgb) {
        if color == default || end <= start {
            return;
        }
        let size = Vector2::new(
            (end - start) as f32 * self.metrics.cell_width,
            self.metrics.cell_height,
        );
        let rect = Rect2::new(self.cell_pos(line, start), size);
        self.canvas.draw_rect(rect, to_godot(color));
    }

    fn draw_glyph(&mut self, rid: Rid, glyph: &Glyph) {
        let font = self.fonts.face(glyph.flags);
        let color = to_godot(glyph.color);
        let baseline = glyph.pos + Vector2::new(0.0, self.metrics.ascent);
        for c in std::iter::once(glyph.c).chain(glyph.zerowidth.iter().copied()) {
            if c == ' ' {
                continue;
            }
            font.draw_char_ex(rid, baseline, c as u32, self.font_size)
                .modulate(color)
                .done();
        }

        let width = self.metrics.cell_width * glyph.cells;
        let thickness = self.metrics.underline_thickness;
        let underline_y = baseline.y + self.metrics.underline_position;
        let x = glyph.pos.x;
        let underline_color = to_godot(glyph.underline_color);
        let flags = glyph.flags;

        if flags.contains(Flags::UNDERLINE) {
            self.hline(x, width, underline_y, thickness, underline_color);
        }
        if flags.contains(Flags::DOUBLE_UNDERLINE) {
            self.hline(
                x,
                width,
                underline_y - thickness,
                thickness,
                underline_color,
            );
            self.hline(
                x,
                width,
                underline_y + thickness,
                thickness,
                underline_color,
            );
        }
        if flags.intersects(Flags::DOTTED_UNDERLINE | Flags::DASHED_UNDERLINE) {
            let dash = if flags.contains(Flags::DOTTED_UNDERLINE) {
                thickness
            } else {
                (self.metrics.cell_width / 3.0).max(2.0)
            };
            self.canvas
                .draw_dashed_line_ex(
                    Vector2::new(x, underline_y),
                    Vector2::new(x + width, underline_y),
                    underline_color,
                )
                .width(thickness)
                .dash(dash)
                .done();
        }
        if flags.contains(Flags::UNDERCURL) {
            let amplitude = thickness.max(1.5);
            let steps = (width / 2.0).ceil().max(2.0) as usize;
            let points: PackedVector2Array = (0..=steps)
                .map(|i| {
                    let t = i as f32 / steps as f32;
                    let phase = t * glyph.cells * std::f32::consts::TAU;
                    Vector2::new(x + t * width, underline_y + amplitude * phase.sin())
                })
                .collect();
            self.canvas
                .draw_polyline_ex(&points, underline_color)
                .width(thickness)
                .done();
        }
        if flags.contains(Flags::STRIKEOUT) {
            let y = baseline.y - (self.metrics.ascent * 0.3).round();
            self.hline(x, width, y, thickness, color);
        }
    }

    fn hline(&mut self, x: f32, width: f32, y: f32, thickness: f32, color: Color) {
        let rect = Rect2::new(
            Vector2::new(x, y - (thickness / 2.0).floor()),
            Vector2::new(width, thickness),
        );
        self.canvas.draw_rect(rect, color);
    }

    fn draw_cursor(&mut self, rect: Rect2, shape: CursorShape, color: Rgb) {
        let color = to_godot(color);
        let thickness = (self.metrics.cell_width / 8.0).round().max(1.0);
        match shape {
            CursorShape::HollowBlock => {
                let inset = Rect2::new(
                    rect.position + Vector2::splat(thickness / 2.0),
                    rect.size - Vector2::splat(thickness),
                );
                self.canvas
                    .draw_rect_ex(inset, color)
                    .filled(false)
                    .width(thickness)
                    .done();
            }
            CursorShape::Beam => {
                let beam = Rect2::new(rect.position, Vector2::new(thickness, rect.size.y));
                self.canvas.draw_rect(beam, color);
            }
            CursorShape::Underline => {
                let underline = Rect2::new(
                    rect.position + Vector2::new(0.0, rect.size.y - thickness),
                    Vector2::new(rect.size.x, thickness),
                );
                self.canvas.draw_rect(underline, color);
            }
            CursorShape::Block | CursorShape::Hidden => {}
        }
    }
}
