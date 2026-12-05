//! Text selection anywhere on the screen.
//!
//! Coordinates are **(row, screen column)**. A column is cells, not characters, so a full-width
//! glyph takes 2 — because the mouse reports in cells. Handling characters instead would skew
//! the selection on lines that contain Hangul.

use crate::markdown::display_width;

/// The range being dragged. The start and the current point; their order can be reversed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Drag {
    pub from: (usize, usize),
    pub to: (usize, usize),
}

impl Drag {
    pub fn new(at: (usize, usize)) -> Self {
        Self { from: at, to: at }
    }

    /// (Start, end) sorted top-to-bottom.
    pub fn ordered(&self) -> ((usize, usize), (usize, usize)) {
        if self.from <= self.to {
            (self.from, self.to)
        } else {
            (self.to, self.from)
        }
    }

    /// Has it not moved a single cell? Then it is a click, not a selection.
    pub fn is_click(&self) -> bool {
        self.from == self.to
    }
}

/// Extracts the selected text. Lines are joined with `\n`.
///
/// **The cell the drag ends on is part of the selection.** Ranges here are half-open, so the end
/// column has one added to it: without that, letting go on a character left that character out and
/// a line ending in `)` came back without its `)` (reported 2026-08-17). Nobody drags one past what
/// they mean to take, because there is nothing there to aim at.
///
/// `body` is **where each row's own text starts**, one entry per entry of `rows`, as the layout
/// recorded it while it drew (`rows::Rendered::body`). It is not read back out of the text: a row
/// drawn as `    ⎿ ok` and a row whose text genuinely begins with four spaces look identical on
/// screen, and the question is not what the row looks like but what the screen drew. A row with no
/// entry — a bar, an overlay, a screen that was never laid out — starts at column zero.
pub fn extract(rows: &[String], body: &[u16], drag: &Drag) -> String {
    if rows.is_empty() {
        return String::new();
    }
    let ((r0, c0), (r1, c1)) = drag.ordered();
    let last = rows.len() - 1;
    let (r0, r1) = (r0.min(last), r1.min(last));

    // **A selection starts at the text, never in the margin.** Reaching left past the words — which
    // is what selecting whole lines looks like — used to take the markers with it.
    let from = |row: usize, at: usize| at.max(start_of(body, row));

    // A boxed row ends where its text does (`BOXED`).
    let end = |row: usize, at: usize| match boxed(body, row) {
        true => at.min(text_end(&rows[row])),
        false => at,
    };
    let furniture =
        |row: usize| is_code_fence(&rows[row]) || (boxed(body, row) && all_wall(&rows[row]));

    if r0 == r1 {
        if furniture(r0) {
            return String::new();
        }
        let (a, b) = (c0.min(c1), c0.max(c1) + 1);
        return slice_cols(&rows[r0], from(r0, a), end(r0, b));
    }

    // **A fence is not a line of the text, so it does not leave one behind.** Dropping it rather
    // than emptying it is the difference between pasting the code and pasting the code with a
    // blank line top and bottom.
    //
    // **A row the layout split off the one above goes back onto it** ([`JOINED`]): a URL or a code
    // line wider than the screen is drawn over several rows, and it is one line of text.
    let mut out = String::new();
    let mut first = true;
    for (i, row) in rows.iter().enumerate().take(r1 + 1).skip(r0) {
        if furniture(i) {
            continue;
        }
        let a = if i == r0 { from(r0, c0) } else { start_of(body, i) };
        let b = end(i, if i == r1 { c1 + 1 } else { usize::MAX });
        // The row a joined one continues keeps its trailing spaces: they are text, not padding.
        let keep_tail = i < r1 && joined(body, i + 1);
        let piece = slice_cols_keeping(row, a, b, keep_tail);
        if !first && !joined(body, i) {
            out.push('\n');
        }
        out.push_str(&piece);
        first = false;
    }
    out
}

/// Set on a row's `body` entry when the row **continues the one above it without a break** — the
/// layout cut a word or a code line there only because the screen ran out. A copy joins such a
/// row back onto the one before rather than putting a line break the text never had.
///
/// A bit of the column it rides on, because the column is carried through every layer between
/// the renderer and the clipboard already; no column is anywhere near this wide.
pub const JOINED: u16 = 0x8000;

/// Whether row `row` continues the one above it (see [`JOINED`]).
pub fn joined(body: &[u16], row: usize) -> bool {
    body.get(row).is_some_and(|b| b & JOINED != 0)
}

/// **This row is inside a box the screen drew** — an opened tool row (`rows::tool_row`). Its right
/// wall is furniture as much as its left margin is, and a row that is all wall (the bottom edge)
/// is not a line of text: a copy leaves both out, and the highlight stops where the text does.
/// A bit of the column, like [`JOINED`].
pub const BOXED: u16 = 0x4000;

/// Whether row `row` is inside a drawn box (see [`BOXED`]).
pub fn boxed(body: &[u16], row: usize) -> bool {
    body.get(row).is_some_and(|b| b & BOXED != 0)
}

/// Where row `row`'s own text starts, from the layout's record — column zero when there is none.
pub fn start_of(body: &[u16], row: usize) -> usize {
    body.get(row).map_or(0, |b| b & !(JOINED | BOXED)) as usize
}

/// The characters a box is drawn with — what is left of a boxed row past its text.
const WALL: [char; 7] = [' ', '│', '─', '┐', '┤', '┘', '└'];

/// The column a boxed row's text ends at: the run of wall and padding on its right is not text.
pub fn text_end(row: &str) -> usize {
    display_width(row.trim_end_matches(WALL))
}

/// A boxed row that is nothing but wall: the bottom edge.
fn all_wall(row: &str) -> bool {
    row.trim().chars().all(|c| WALL.contains(&c) || c == '┌' || c == '├')
}

/// Is this row the top or bottom edge the screen draws around a code block?
///
/// **The whole row is furniture, not just its margin.** `body_start` takes the rule off the front
/// of a code line, but these two rows are drawn entirely by the renderer — dragging across a block
/// came back with `┌─ powershell` and `└─` around the code, which is neither code nor anything that
/// can be pasted (reported 2026-08-17). The language on the opening one goes with it: it labels the
/// frame, and it was never in what the agent wrote.
///
/// **A table's border is left alone.** It uses the same corners but closes them (`┐`, `┘`) and
/// divides its columns (`┬`, `┴`); dropping those rows would paste a table missing its top and
/// bottom while every row between kept its dividers, which reads as damage rather than tidying.
fn is_code_fence(row: &str) -> bool {
    let rest = row.trim_start_matches(' ');
    (rest.starts_with('┌') || rest.starts_with('└')) && !rest.contains(['┐', '┘', '┬', '┴'])
}

/// The per-row column spans the drag highlights, as `(row, from, to)` with `to` exclusive. Empty
/// when the drag never moved — that is a click, not a selection.
///
/// **This is text selection, not a box.** It mirrors `extract`, so the highlight shows exactly
/// the text that gets copied: a single line spans from its start column to its end column; a
/// multi-line drag takes the first line from its start column, the whole middle lines, and the
/// last line up to its end column. The blank cells before the start (and after the end on the
/// last line) stay untouched — a solid rectangle of colour around the words would read as
/// "box the text", not "select these letters".
///
/// `rows` is the band of the screen the highlight may occupy, and `moved` is how far down the
/// screen its text has travelled since — the conversation scrolling under a highlight moves the
/// highlight with it, so the colour stays on the words it was drawn around.
///
/// **What falls outside `rows` is dropped, not folded onto the edge.** A highlight can be scrolled
/// past either end now, and squashing what fell off the top onto the first visible line would
/// leave a stripe of colour over text nobody selected.
///
/// **A clipped end is covered to the edge.** If the selection carries on above or below what can
/// be seen, the visible line at that end is selected the whole way — stopping at the column the
/// drag happened to start or finish at would draw a ragged edge where the text is not ragged.
pub fn row_spans(
    drag: &Drag,
    width: u16,
    rows: std::ops::Range<u16>,
    moved: isize,
) -> Vec<(u16, u16, u16)> {
    if drag.is_click() || rows.is_empty() || width == 0 {
        return Vec::new();
    }
    let ((r0, c0), (r1, c1)) = drag.ordered();
    let (first, limit) = (rows.start as isize, rows.end as isize);
    let w = width as usize;
    let (r0, r1) = (r0 as isize + moved, r1 as isize + moved);
    if r0 >= limit || r1 < first {
        return Vec::new();
    }

    // Cut at the top: what is left starts at the beginning of the first line still on screen. The
    // column the drag began at belongs to a line that is no longer there.
    let (r0, c0) = if r0 < first { (first, 0) } else { (r0, c0) };
    // Cut at the bottom: the selection runs past the last line on screen, so that line is covered
    // to the edge rather than up to where the drag stopped.
    let cut = r1 >= limit;
    let r1 = if cut { limit - 1 } else { r1 };
    // The end column has one added to it for the same reason `extract` does — the cell the drag
    // ends on is inside the selection — and both are clamped to the width so the last column of a
    // line can be reached at all.
    let (c0, c1) = (c0.min(w.saturating_sub(1)), (c1 + 1).min(w));

    let (r0, r1) = (r0 as u16, r1 as u16);
    if r0 == r1 {
        let (from, to) = if cut { (c0, w) } else { (c0.min(c1), c0.max(c1)) };
        return vec![(r0, from as u16, to as u16)];
    }
    let mut out = vec![(r0, c0 as u16, w as u16)];
    for r in (r0 + 1)..r1 {
        out.push((r, 0, w as u16));
    }
    out.push((r1, 0, if cut { w as u16 } else { c1 as u16 }));
    out
}

/// The glyphs a row's left margin can hold: `▌` marks what a person said, `✻` a stretch of
/// working, `▸`/`▾` a fold, `●` a tool row and `◆` an answer; `│` runs down the left of a code
/// block and `┊` down an opened reasoning body.
///
/// **This is what a row with no record is read with** (`body_start`) — the bars, the input, an
/// overlay, a screen drawn before the first layout. Everything the conversation's layout drew is
/// counted as it is drawn (`rows::text_start`), which cannot be fooled by a line of text that
/// merely looks like a margin (2026-09-15 report).
const MARGIN_GLYPHS: [char; 8] = ['▌', '✻', '▸', '▾', '●', '◆', '│', '┊'];

/// The column a row's own text starts at, past whatever the screen drew in its margin.
///
/// **The margin is drawn, not written.** Dragging across a code block came back with `  │ ` on the
/// front of every line, and a tool row with its `●` — decoration nobody selected and nothing can
/// paste (reported 2026-08-17). `rows::PAD` is the margin the markers stand in, and a code block
/// adds its rule and one space on top of that.
///
/// **What comes after is left exactly as it is**, indentation included: the space the renderer put
/// after `│` is furniture, and every space after that belongs to the code.
pub fn body_start(row: &str) -> usize {
    let mut col = 0usize;
    let mut chars = row.chars().peekable();
    // The margin: at most `rows::PAD` columns, and blank ones at that.
    //
    // **Counted rather than assumed.** Not every row on screen has a margin — the bottom bar and
    // the status line start hard against the left edge — so taking `PAD` off every row would eat
    // two characters of those. A row whose first cell holds text has no margin to skip.
    while col < crate::rows::PAD as usize && chars.peek() == Some(&' ') {
        chars.next();
        col += 1;
    }
    // A marker standing in that margin, or a rule at the head of the body — a code block, an
    // opened reasoning body — together with the single space the renderer puts after it. What
    // comes after that is the row's own, indentation included.
    if chars.peek().is_some_and(|c| MARGIN_GLYPHS.contains(c)) {
        let c = chars.next().expect("just peeked at it");
        col += display_width(c.encode_utf8(&mut [0; 4])).max(1);
        if chars.peek() == Some(&' ') {
            col += 1;
        }
    }
    col
}

/// The characters in screen columns `[from, to)`. Full-width glyphs count as 2 cells.
fn slice_cols(row: &str, from: usize, to: usize) -> String {
    slice_cols_keeping(row, from, to, false)
}

/// [`slice_cols`], leaving trailing spaces on when `keep_tail` is set.
fn slice_cols_keeping(row: &str, from: usize, to: usize, keep_tail: bool) -> String {
    use unicode_segmentation::UnicodeSegmentation;

    let mut out = String::new();
    let mut col = 0usize;
    // A cluster at a time, as the row was drawn: counting by `char`, with at least a column each,
    // put a combining mark or an emoji's joiner in a column of its own and slid the copy sideways.
    for g in row.graphemes(true) {
        let w = display_width(g);
        if col >= to {
            break;
        }
        // **A glyph is taken when any of its cells is.** A drag that began on the right half of a
        // wide one — half of all drags over Hangul — highlighted that half and left the glyph out.
        if col + w.max(1) > from {
            out.push_str(g);
        }
        col += w;
    }
    if keep_tail {
        return out;
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **A drag begun on the right half of a wide glyph takes the glyph**, as one ending on its
    /// left half always did.
    #[test]
    fn a_wide_glyph_is_taken_from_either_half() {
        assert_eq!(slice_cols("안녕", 1, 4), "안녕");
        assert_eq!(slice_cols("안녕", 2, 3), "녕");
        assert_eq!(slice_cols("abc", 1, 2), "b");
    }

    fn rows() -> Vec<String> {
        vec![
            "안녕하세요 반갑습니다".to_string(),
            "second line".to_string(),
            "세 번째 줄".to_string(),
        ]
    }

    /// `extract` over rows whose margins are what the text heuristic finds — the shape every test
    /// below is about. Where the layout's own record matters, the body vector is spelled out.
    fn pick(rows: &[String], drag: &Drag) -> String {
        let body: Vec<u16> = rows.iter().map(|r| body_start(r) as u16).collect();
        extract(rows, &body, drag)
    }

    /// **A row the layout split off the one above is copied back onto it**, space and all — a
    /// URL or a line of code wrapped only because the screen ran out is one line of text.
    /// **A box's walls are not text**: a copy across an opened tool row takes the words inside and
    /// leaves out the right wall and the bottom edge.
    #[test]
    fn a_copy_leaves_a_boxs_walls_out() {
        let rows = vec![
            "  ┌─ ● exec  ls ──────┐".to_string(),
            "  │ total 3           │".to_string(),
            "  │ a.txt             │".to_string(),
            "  └───────────────────┘".to_string(),
            "after".to_string(),
        ];
        let body = [7 | BOXED, 4 | BOXED, 4 | BOXED, 4 | BOXED, 0];
        let all = Drag { from: (0, 0), to: (4, 80) };
        assert_eq!(extract(&rows, &body, &all), "exec  ls\ntotal 3\na.txt\nafter");
        assert_eq!(text_end(&rows[1]), 11);
        assert_eq!(extract(&rows, &body, &Drag { from: (1, 0), to: (1, 80) }), "total 3");
    }

    #[test]
    fn a_joined_row_is_copied_without_a_break() {
        let rows = vec!["│ let a = ".to_string(), "┊ 1;".to_string(), "│ next".to_string()];
        let body = [2, 2 | JOINED, 2];
        let drag = Drag { from: (0, 0), to: (2, 20) };
        assert_eq!(extract(&rows, &body, &drag), "let a = 1;\nnext");
        assert_eq!(start_of(&body, 1), 2);
    }

    /// **The record beats reading the text.** A report's body and an opened tool's detail are
    /// indented two levels deep for the eye's sake (`  ` + `◆ `, `    ` + `⎿ `) — text that looks
    /// exactly like content someone typed four spaces in front of. Dragging one used to bring the
    /// indent along, because the margin was guessed from the characters instead of known.
    #[test]
    fn a_row_starts_where_the_layout_drew_its_text() {
        let rows = vec!["    ⎿ ok".to_string(), "      output".to_string()];
        // What the layout recorded for those two rows: four columns of indent and `⎿ `, six for
        // the bare indent of the line under it.
        let body = vec![6u16, 6u16];
        let d = Drag { from: (0, 0), to: (1, 20) };
        assert_eq!(extract(&rows, &body, &d), "ok\noutput");
        // The same rows with no record at all start at column zero — nothing is guessed.
        let none = vec![0u16, 0u16];
        assert_eq!(extract(&rows, &none, &d), "    ⎿ ok\n      output");
    }

    /// A row the layout said nothing about — a bar, an overlay, a screen drawn before the first
    /// layout — is selectable from its first column. Guessing a margin there is what made the left
    /// two columns undraggable on a screen with nothing in it.
    #[test]
    fn a_row_with_no_record_starts_at_the_first_column() {
        let rows = vec!["  plain".to_string()];
        let d = Drag { from: (0, 0), to: (0, 8) };
        // As drawn: the spaces are the row's own when nobody recorded a margin.
        assert_eq!(extract(&rows, &[], &d), "  plain");
        assert_eq!(extract(&rows, &[0], &d), "  plain");
        assert_eq!(extract(&rows, &[2], &d), "plain");
    }

    #[test]
    fn a_drag_that_never_moved_is_a_click() {
        assert!(Drag::new((2, 3)).is_click());
        let mut d = Drag::new((2, 3));
        d.to = (2, 4);
        assert!(!d.is_click());
    }

    /// Selecting within one line yields just that span. Full-width is 2 cells, so column 4 is where
    /// the third character starts — and letting go on a character takes it.
    #[test]
    fn selecting_within_one_line_takes_that_span() {
        let d = Drag { from: (0, 0), to: (0, 4) };
        assert_eq!(pick(&rows(), &d), "안녕하");
    }

    #[test]
    fn selecting_backwards_gives_the_same_text() {
        let forward = Drag { from: (0, 0), to: (0, 4) };
        let backward = Drag { from: (0, 4), to: (0, 0) };
        assert_eq!(pick(&rows(), &forward), pick(&rows(), &backward));
    }

    /// Selecting across lines keeps the middle rows whole and clips the two ends.
    #[test]
    fn selecting_across_lines_keeps_the_middle_whole() {
        let d = Drag { from: (0, 10), to: (2, 4) };
        let got = pick(&rows(), &d);
        let lines: Vec<&str> = got.lines().collect();
        assert_eq!(lines.len(), 3, "{got:?}");
        assert_eq!(lines[1], "second line", "a middle line must be selected whole");
        // That glyph is full-width (columns 3–4), so dragging to column 4 covers it and includes it.
        assert_eq!(lines[2], "세 번", "the last line runs to the glyph covering column 4");
    }

    /// Pointing off-screen must not crash — the mouse can go anywhere.
    #[test]
    fn dragging_past_the_end_is_clamped() {
        let d = Drag { from: (0, 0), to: (99, 999) };
        let got = pick(&rows(), &d);
        assert!(got.ends_with("세 번째 줄"), "{got:?}");
    }

    /// A drag that moved selects text, not a box: the first row starts at its start column,
    /// the middle row is whole, and the last runs to its end column — the blank cells before
    /// the start and after the end stay untouched.
    #[test]
    fn row_spans_follow_the_text_not_a_rectangle() {
        let d = Drag { from: (1, 3), to: (3, 7) };
        assert_eq!(row_spans(&d, 80, 0..24, 0), vec![(1, 3, 80), (2, 0, 80), (3, 0, 8)]);
    }

    /// A single-line drag spans just its two ends.
    #[test]
    fn row_spans_on_one_line_span_the_two_ends() {
        let d = Drag { from: (0, 2), to: (0, 6) };
        assert_eq!(row_spans(&d, 80, 0..24, 0), vec![(0, 2, 7)]);
    }

    /// Dragging backwards gives the same spans as forwards.
    #[test]
    fn row_spans_are_the_same_either_way_around() {
        let down = Drag { from: (1, 3), to: (3, 7) };
        let up = Drag { from: (3, 7), to: (1, 3) };
        assert_eq!(row_spans(&down, 80, 0..24, 0), row_spans(&up, 80, 0..24, 0));
    }

    /// A drag that never moved is a click and highlights nothing.
    #[test]
    fn row_spans_is_empty_for_a_click() {
        assert_eq!(row_spans(&Drag::new((2, 3)), 80, 0..24, 0), Vec::<(u16, u16, u16)>::new());
    }

    /// The mouse can go past the edge of the terminal; the spans are clipped to it. The last
    /// visible line is covered to the edge, because the selection carries on below it.
    #[test]
    fn row_spans_are_clipped_to_the_terminal() {
        let d = Drag { from: (0, 0), to: (99, 999) };
        let spans = row_spans(&d, 80, 0..24, 0);
        assert_eq!(spans.len(), 24);
        assert_eq!(spans.first(), Some(&(0, 0, 80)));
        assert_eq!(spans.last(), Some(&(23, 0, 80)));
    }

    /// **The highlight rides the conversation.** Scrolling moves the text under it, so the colour
    /// moves the same distance and stays on the same words. Before this it was simply dropped, and
    /// a scroll of one notch looked like the selection had been lost — copied text and all.
    #[test]
    fn a_highlight_moves_with_the_text_it_was_drawn_around() {
        let d = Drag { from: (5, 3), to: (7, 7) };
        let still = row_spans(&d, 80, 0..24, 0);
        let moved = row_spans(&d, 80, 0..24, -4);
        assert_eq!(still, vec![(5, 3, 80), (6, 0, 80), (7, 0, 8)]);
        assert_eq!(moved, vec![(1, 3, 80), (2, 0, 80), (3, 0, 8)], "it did not follow the text");
    }

    /// Scrolled off the top, what is left starts at the beginning of the first line still on
    /// screen — the column the drag began at is on a line that is no longer there, and starting
    /// the colour at that column would indent a highlight whose text is not indented.
    #[test]
    fn a_highlight_scrolled_past_the_top_keeps_only_what_is_left() {
        let d = Drag { from: (5, 3), to: (9, 7) };
        assert_eq!(row_spans(&d, 80, 0..24, -7), vec![(0, 0, 80), (1, 0, 80), (2, 0, 8)]);
    }

    /// Scrolled away entirely, it draws nothing. Folding it onto the edge instead would leave a
    /// stripe of colour over text nobody selected.
    #[test]
    fn a_highlight_scrolled_out_of_sight_draws_nothing() {
        let d = Drag { from: (5, 3), to: (7, 7) };
        assert!(row_spans(&d, 80, 0..24, -8).is_empty(), "it was folded onto the top edge");
        assert!(row_spans(&d, 80, 0..24, 20).is_empty(), "it was folded onto the bottom edge");
    }

    /// **The band is the conversation, not the screen.** Below it are the activity line, the input
    /// and the bars, and those do not scroll — a highlight sliding down over them would sit on
    /// text that never moved.
    #[test]
    fn a_highlight_never_slides_over_what_does_not_scroll() {
        let d = Drag { from: (5, 3), to: (7, 7) };
        let spans = row_spans(&d, 80, 0..9, 2);
        assert_eq!(spans, vec![(7, 3, 80), (8, 0, 80)], "it was drawn past the conversation");
    }

    /// **The character the drag ends on is taken.** Ranges here are half-open, so without the one
    /// added to the end column, letting go on a character left it out — a line ending in `)` came
    /// back without its `)` (reported 2026-08-17). Nobody drags one past what they mean to take,
    /// because past the last character there is nothing to aim at.
    #[test]
    fn the_character_the_drag_ends_on_is_copied() {
        let rows = vec!["do_it(x)".to_string()];
        // Column 7 is the `)`.
        let d = Drag { from: (0, 0), to: (0, 7) };
        assert_eq!(pick(&rows, &d), "do_it(x)");
        // And backwards over the same cells.
        let back = Drag { from: (0, 7), to: (0, 0) };
        assert_eq!(pick(&rows, &back), "do_it(x)");
    }

    /// The same on the last line of a selection that runs over several.
    #[test]
    fn the_last_line_keeps_the_character_the_drag_stopped_on() {
        let rows = vec!["first".to_string(), "do_it(x)".to_string()];
        let d = Drag { from: (0, 0), to: (1, 7) };
        assert_eq!(pick(&rows, &d), "first\ndo_it(x)");
    }

    /// **What is highlighted is what is copied.** The two are read off different functions, so
    /// nothing but a test keeps them saying the same thing — and a highlight that stops one cell
    /// short of the clipboard is how the missing `)` looked on screen.
    #[test]
    fn the_highlight_covers_exactly_what_is_copied() {
        let rows = vec!["do_it(x)".to_string()];
        let d = Drag { from: (0, 2), to: (0, 7) };
        let spans = row_spans(&d, 80, 0..24, 0);
        assert_eq!(spans.len(), 1);
        let (_, from, to) = spans[0];
        assert_eq!(pick(&rows, &d), "_it(x)");
        assert_eq!((to - from) as usize, pick(&rows, &d).chars().count(), "colour and text differ");
    }

    /// **The margin is furniture, not text.** Dragging a code block came back with `  │ ` on the
    /// front of every line, and a tool row with its `●` — decoration nobody selected and nothing
    /// can paste. The code's own indentation is not margin and stays.
    #[test]
    fn the_margin_the_screen_draws_is_not_part_of_the_selection() {
        assert_eq!(body_start("  │     ret = pthread_create();"), 4, "the rule and one space");
        assert_eq!(body_start("● read  src/rows.rs"), 2, "just the marker's own margin");
        assert_eq!(body_start("  plain conversation text"), 2, "an unmarked row still has one");
        // The bottom bar and the status line start hard against the edge and have no margin.
        assert_eq!(body_start("job·Main Agent"), 0, "it ate the start of an unmargined row");
        assert_eq!(body_start(""), 0, "a blank row has nothing to skip");
        assert_eq!(body_start(" "), 1, "and neither has a short one");
    }

    /// Reaching left past the words — which is what selecting whole lines looks like — must not
    /// take the markers with it, on any line of the selection.
    #[test]
    fn dragging_across_a_code_block_copies_the_code_and_not_the_rule() {
        let rows = vec![
            "  │     ret = call();".to_string(),
            "  │     if (ret != 0) {".to_string(),
            "  │         return 1;".to_string(),
        ];
        let d = Drag { from: (0, 0), to: (2, 30) };
        let got = pick(&rows, &d);
        assert_eq!(got, "    ret = call();\n    if (ret != 0) {\n        return 1;");
        assert!(!got.contains('│'), "the rule came along:\n{got}");
    }

    /// Starting the drag inside the text keeps it there — the margin rule only ever pushes right.
    #[test]
    fn a_drag_that_starts_inside_the_text_starts_where_it_was_put() {
        let rows = vec!["  │     ret = call();".to_string()];
        // Two spaces, the rule, five more spaces, then `ret = call();` — so columns 10 to 12 are
        // the end of `ret` and the `=` after it.
        let d = Drag { from: (0, 10), to: (0, 12) };
        assert_eq!(pick(&rows, &d), "t =".to_string());
    }

    #[test]
    fn selecting_nothing_gives_an_empty_string() {
        assert_eq!(pick(&[], &Drag::new((0, 0))), "");
    }

    /// **The frame around a code block is not part of the code.** Dragging over a block came back
    /// with `┌─ powershell` and `└─` wrapped around it — drawn by the screen, written by nobody,
    /// and nothing a shell will take. They are dropped rather than blanked, so what is pasted is
    /// the code and not the code with an empty line at each end.
    #[test]
    fn the_frame_drawn_around_a_code_block_is_not_copied() {
        let rows = vec![
            "  ┌─ powershell ".to_string(),
            "  │ Get-Date".to_string(),
            "  │ exit 0".to_string(),
            "  └─".to_string(),
        ];
        let d = Drag { from: (0, 0), to: (3, 20) };
        assert_eq!(pick(&rows, &d), "Get-Date\nexit 0");
    }

    /// Landing entirely on a fence selects nothing, rather than a line of drawing.
    #[test]
    fn a_drag_that_covers_only_the_fence_takes_nothing() {
        let rows = vec!["  ┌─ sh ".to_string()];
        assert_eq!(pick(&rows, &Drag { from: (0, 0), to: (0, 7) }), "");
    }

    /// **A table keeps its border.** The corners are the same characters, but a table's border
    /// closes and divides — dropping those rows would paste a table with no top or bottom while
    /// every row between kept its dividers, which reads as damage rather than tidying.
    #[test]
    fn a_tables_border_is_left_where_it_is() {
        let rows = vec![
            "  ┌────┬────┐".to_string(),
            "  │ a  │ b  │".to_string(),
            "  └────┴────┘".to_string(),
        ];
        let d = Drag { from: (0, 0), to: (2, 20) };
        let got = pick(&rows, &d);
        assert!(got.contains('┌'), "the table lost its top:\n{got}");
        assert!(got.contains('┘'), "the table lost its bottom:\n{got}");
    }
}
