//! The input field. Fixed just above the bottom bar and grows with its content.
//!
//! **Puts up the real terminal cursor.** Drawing a fake cursor with reversed cells is possible,
//! but then the real cursor `ratatui::init()` hid lingers somewhere on screen and **the IME pops
//! its composition window right there** — which is why composing Hangul showed the in-progress
//! glyph in the wrong place. With the real cursor in place, the composition window follows, and the terminal handles blinking natively (more accurate than our counting).
//!
//! The composing glyph itself is out of our hands. fcitx5 draws it in its own overlay and sends
//! only the finished character, so the app cannot choose that glyph's font or size.

use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;
use ratatui::Frame;

use crate::app::State;
use crate::theme;

/// Cells the prompt `"> "` occupies.
const PROMPT_WIDTH: u16 = 2;

/// A single divider line.
///
/// The input is **bound by the same line above and below.** Leaving the space below blank would
/// make the bottom bar read as the input's tail, which erases the mode from view. With a single
/// line drawn, "this far is the input" is obvious at a glance.
pub fn rule(frame: &mut Frame, area: Rect) {
    let line = Line::from(Span::styled(
        "─".repeat(area.width as usize),
        Style::default().fg(theme::border()),
    ));
    frame.render_widget(Paragraph::new(line), area);
}

/// What the folder line ends with (`activity::note`), cut to at most half the row.
fn note(state: &State, width: u16) -> Option<(ratatui::style::Color, String)> {
    let (colour, text) = crate::widgets::activity::note(state)?;
    let text = crate::markdown::truncate_to(&crate::tool_view::one_line(&text), width as usize / 2);
    (!text.is_empty()).then_some((colour, text))
}

/// How wide the folder line's own part is: the row, less the note at its end, the blank either
/// side of it and the closing rule.
pub fn strip_width(state: &State, width: u16) -> u16 {
    match note(state, width) {
        Some((_, text)) => width.saturating_sub(crate::markdown::display_width(&text) as u16 + 3),
        None => width,
    }
}

pub fn draw(frame: &mut Frame, area: Rect, state: &State) -> bool {
    // **A terminal can report no size at all**, and everything below assumes there is a row to put
    // the cursor on: `area.height - 1` then goes negative and takes the whole app with it. Measured
    // on a pseudo-terminal opened without a window size — a debug build panics outright, and a
    // release build wraps to 65535 and draws the cursor somewhere off the screen.
    if area.width == 0 || area.height == 0 {
        return false;
    }
    let inner = area.width.saturating_sub(PROMPT_WIDTH);
    let (wrapped, (crow, ccol)) = state.input.wrapped(inner);

    // When space runs short, keep the **line with the cursor** visible by keeping the tail.
    // Keeping the head would grow the typed text off-screen.
    let rows = area.height.saturating_sub(1).max(1) as usize;
    let start = (crow as usize + 1).saturating_sub(rows).min(wrapped.len().saturating_sub(1));

    // **The strip belongs to the ordinary input state only.** This row is shared with `ask`,
    // which paints it `ACCENT` to say "this is a question", and with `approve`, which draws no
    // rule at all. Putting standing context into either would blunt a signal doing real work.
    let mut strip = crate::repo::spans(
        strip_width(state, area.width),
        &state.cwd,
        state.home.as_deref(),
        state.repo.as_ref(),
        state.pull.as_ref(),
    );
    // **The rule closes after the note** (user decision, 2026-12-05: `── Esc 중단 ─`, not a note
    // left hanging at the edge).
    if let Some((colour, text)) = note(state, area.width) {
        strip.push(Span::styled(format!(" {text} "), Style::default().fg(colour)));
        strip.push(Span::styled("─", Style::default().fg(theme::border())));
    }
    let mut lines = vec![Line::from(strip)];
    for (i, text) in wrapped[start..].iter().take(rows).enumerate() {
        // The prompt is only on the first line. Continuation lines start at the same column so the text stays tidy.
        let head = if start + i == 0 { "> " } else { "  " };
        lines.push(Line::from(vec![
            Span::styled(head, Style::default().fg(theme::accent())),
            Span::styled(text.clone(), Style::default().fg(theme::text())),
        ]));
    }
    frame.render_widget(Paragraph::new(lines), area);

    // Cursor position, counted with full-width glyphs as 2 cells — counting characters would push it left of Hangul.
    let col = PROMPT_WIDTH + ccol;
    let usable = area.width.saturating_sub(1);
    let y = area.y + 1 + (crow as usize).saturating_sub(start) as u16;
    frame.set_cursor_position((area.x + col.min(usable), y.min(area.y + area.height - 1)));
    // **Says it put the cursor on screen.** A frame that asks for no position makes ratatui hide
    // the cursor, and it stays hidden until some later frame asks — so a surface that leaves this
    // to somebody else is how the cursor disappeared altogether (`widgets::draw` puts one back).
    true
}
