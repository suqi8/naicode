//! Test helper for turning rendered buffer cells into plain text.
//!
//! Ratatui resets the cells covered by a wide grapheme (for example a CJK
//! character) to a single space. Joining every cell's symbol therefore turns
//! `暂无` into `暂 无`. This helper skips those continuation cells so tests can
//! assert on the text a user actually sees.

use ratatui::buffer::Cell;
use unicode_width::UnicodeWidthStr;

/// Joins cell symbols, skipping the continuation cells of wide graphemes.
pub(crate) fn cells_text<'a>(cells: impl IntoIterator<Item = &'a Cell>) -> String {
    let mut out = String::new();
    let mut skip = 0usize;
    for cell in cells {
        let symbol = cell.symbol();
        if skip > 0 {
            skip -= 1;
            if symbol == " " || symbol.is_empty() {
                continue;
            }
        }
        out.push_str(symbol);
        // Hyperlinked cells carry OSC 8 escapes; only the visible glyph has width.
        let visible = crate::terminal_hyperlinks::strip_osc8(symbol);
        skip = UnicodeWidthStr::width(visible.as_str()).saturating_sub(1);
    }
    out
}
