//! vt100 support for the `/sh` pane: terminal query replies and drawing
//! the mirrored screen into a ratatui buffer.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

fn color(c: vt100::Color) -> Color {
    match c {
        vt100::Color::Default => Color::Reset,
        vt100::Color::Idx(i) => Color::Indexed(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

pub fn draw_screen(screen: &vt100::Screen, area: Rect, buf: &mut Buffer) {
    draw_screen_rows(screen, 0, area, buf);
}

/// Draws `area.height` rows of `screen` starting at `src_start_row` into `area`.
pub fn draw_screen_rows(screen: &vt100::Screen, src_start_row: u16, area: Rect, buf: &mut Buffer) {
    let (rows, cols) = screen.size();
    let max_src = rows.get();
    let cols = cols.get().min(area.width);
    for dy in 0..area.height {
        let row = src_start_row.saturating_add(dy);
        if row >= max_src {
            break;
        }
        for col in 0..cols {
            let Some(cell) = screen.cell(row, col) else {
                continue;
            };
            let pos = (area.x + col, area.y + dy);
            let target = &mut buf[pos];
            if cell.is_wide_continuation() {
                // The wide character to the left covers this cell.
                target.reset();
                continue;
            }
            let contents = cell.contents();
            target.set_symbol(if contents.is_empty() { " " } else { contents });
            let mut style = Style::default()
                .fg(color(cell.fgcolor()))
                .bg(color(cell.bgcolor()));
            let mut m = Modifier::empty();
            if cell.bold() {
                m |= Modifier::BOLD;
            }
            if cell.dim() {
                m |= Modifier::DIM;
            }
            if cell.italic() {
                m |= Modifier::ITALIC;
            }
            if cell.underline() {
                m |= Modifier::UNDERLINED;
            }
            if cell.inverse() {
                m |= Modifier::REVERSED;
            }
            style = style.add_modifier(m);
            target.set_style(style);
        }
    }
}

/// Answers the queries a TUI sends its terminal at startup. Without a
/// reply some programs wait for a timeout before drawing.
#[derive(Default)]
pub struct Term {
    pub replies: Vec<u8>,
    pub title: Option<String>,
}

impl vt100::Callbacks for Term {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        _i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, c) {
            (None, 'n') if first == 6 => {
                let (row, col) = screen.cursor_position();
                self.replies
                    .extend(format!("\x1b[{};{}R", row + 1, col + 1).as_bytes());
            }
            (None, 'n') if first == 5 => self.replies.extend(b"\x1b[0n"),
            // Primary device attributes: a VT220 with ANSI colour.
            (None, 'c') => self.replies.extend(b"\x1b[?62;22c"),
            (Some(b'>'), 'c') => self.replies.extend(b"\x1b[>1;10;0c"),
            _ => {}
        }
    }

    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.title = Some(String::from_utf8_lossy(title).into_owned());
    }
}
