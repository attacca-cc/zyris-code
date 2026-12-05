//! Drawing. Widgets receive state like props and only draw — no logic is run here.
//!
//! ```text
//! │   (conversation)                    │
//! │ ● working… (2/5)           Esc stop │ what's happening now
//! │   ● 1. read the failing test        │ the plan — only while unfolded (Ctrl+T, or a click above)
//! ├─ ~/zyris-code · * main +2 ~1 ───────┤ where tools run, and what git says (`repo::spans`)
//! │ > input                             │ input box (grows with content)
//! ├─────────────────────────────────────┤
//! │ base·Main Agent  · 크레딧 5% · 컨텍스트 66% (132.8k/200k) · 총 토큰 11.4M │ bottom bar — usage on the right
//! ```
//!
//! **That upper divider carries standing context, and only in the ordinary input state.** The
//! same row belongs to `ask`, which paints it `ACCENT` to say "this is a question" — context
//! there would blunt a signal doing real work.
//!
//! **The input box is clamped between lines above and below.** If a blank line separated them, the
//! status line would read as the box's heading and the bottom bar as its footer — the drawn lines show at a glance how far the box extends.
//!
//! **No blank lines.** One line was left between the conversation and the activity line, but it
//! only showed as unused space at the bottom of the screen. That one line goes to the conversation.
//!
//! There is no header. The app name and directory only need to be seen once, so there was no
//! reason for them to keep taking space — that is one more line for the conversation.

/// Public because `parts` is the pure seam tests read the activity line through — asserting on
/// a screen dump instead would tie every one of them to the exact wording.
pub mod activity;
mod ask;
mod enroll;
mod githubform;
mod input;
mod newproject;
mod panel;
mod picker;
/// Public for the same reason as `todos` — `lines` is the pure seam the plan panel is read through.
pub mod plan;
mod sidebar;
/// The scheme of an artifact row's link in the sidebar.
pub use sidebar::SCHEME as ARTIFACT_LINK;
pub use sidebar::SUBAGENT_SCHEME as SUBAGENT_LINK;
/// Public for the same reason as `activity` — `left_spans` is the pure seam tests read the
/// bottom bar through.
pub mod status;
/// Public because `lines` is the pure seam the todo list is read through — the same reason
/// `activity` and `status` are.
pub mod todos;
/// Public because `breath_step` is the pure seam the frame loop reads the breath's tempo through
/// — the same reason `activity`, `status` and `todos` are.
pub mod transcript;

use ratatui::layout::{Constraint, Direction, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::Span;
use ratatui::widgets::{Block, Borders, Clear};
use ratatui::Frame;

use crate::app::State;
use crate::markdown::display_width;
use crate::selection;

pub fn draw(frame: &mut Frame, state: &mut State) {
    let full = frame.area();
    TOP_OVERLAY.with(|o| o.set(None));
    state.subagent_running = crate::sidebar::subagents(state.timeline.items())
        .iter()
        .any(|s| s.status == crate::event::SubagentStatus::Running);

    // The sidebar, when there is one, is carved out of the conversation's rows below.
    let area = full;
    // The input box grows with its content. It never exceeds half the screen.
    //
    // **There is only one input slot.** When a question is open the question takes it — the turn is
    // blocked on the answer, so that is the one thing to do right now. Nothing else takes it: a
    // report used to, and it no longer does (it is a row of the conversation now).
    let input_h = if let Some((_, a)) = &state.asking {
        ask::height(a, area.width, area.height.saturating_sub(3), state.lang).saturating_sub(1)
    } else {
        state.input.height(area.width.saturating_sub(2)).min((area.height / 2).max(1)).max(1)
    };
    // **The unfolded plan takes from the conversation, never from the input.** It sits directly
    // under the line whose count it explains, and is capped at a third of the screen — a plan of
    // twenty tasks must not push what is being read off the top.
    let todo_h = todos::height(state, (area.height / 3).max(1));
    // **The plan takes from the conversation too, and no more than half of it.** It is pages long
    // and the reply to it is typed, so it must never eat the input's rows — see `plan::height`.
    let plan_h = plan::height(state, (area.height / 2).saturating_sub(todo_h));
    let chunks = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Min(1),              // conversation
            Constraint::Length(1),           // what's happening now
            Constraint::Length(todo_h),      // the todo list, when it is unfolded
            Constraint::Length(plan_h),      // a plan waiting to be approved
            Constraint::Length(input_h + 1), // divider + input box
            Constraint::Length(1),           // divider
            Constraint::Length(1),           // bottom bar
        ])
        .split(area);

    // **Rebuilt every frame.** An overlay that closed must not leave a clickable cell behind, and
    // one that moved must not be clickable where it used to be.
    state.screen_links.clear();
    // **The sidebar takes its columns from the conversation, never from the input** — and only
    // when there is something in it and room for both (`widgets::sidebar`).
    let (talk, side) = if sidebar::shown(state, chunks[0].width) {
        let [talk, side] =
            Layout::horizontal([Constraint::Min(1), Constraint::Length(sidebar::WIDTH)])
                .areas(chunks[0]);
        sidebar::draw(frame, side, state);
        (talk, Some(side))
    } else {
        (chunks[0], None)
    };
    transcript::draw(frame, talk, state);
    mark_transcript_links(frame, state);
    // A click on this row opens the plan, and `apply` is pure — so where it landed is written
    // down here.
    state.activity_row = Some(chunks[1].y);
    activity::draw(frame, chunks[1], state);
    todos::draw(frame, chunks[2], state);
    plan::draw(frame, chunks[3], state);
    state.ask_area = None;
    let placed = match &state.asking {
        Some((_, a)) => {
            // Moving a click to a row requires knowing this area.
            state.ask_area = Some(chunks[4]);
            ask::draw(frame, chunks[4], a, state.lang)
        }
        None => input::draw(frame, chunks[4], state),
    };
    state.pull_link = pull_link(state, chunks[4]);
    // **Something always gets the cursor.** A frame that asks for no position makes ratatui hide
    // it, and it stays hidden until some later frame asks — so a surface with no field of its own
    // (a question card being chosen from rather than typed into) used to leave the cursor nowhere
    // at all, and that is also where the input method wants to compose. The input and the card
    // hand their own place back; this is the one place that puts it on the screen.
    if !placed {
        frame.set_cursor_position((area.x, chunks[4].y));
    }
    input::rule(frame, chunks[5]);
    status::draw(frame, chunks[6], state);

    // The picker overlaps at the very top — while it is open, that is the current task.
    //
    // **The blink is read before the picker is borrowed mutably.** `state.blink_ms()` takes the
    // whole state, and `&mut state.picker` is already holding a field of it, so the two cannot be
    // alive at once. It used to be `state.tick`, a `Copy` field, which is what hid this.
    let blink_ms = state.blink_ms();
    if let Some(p) = &mut state.picker {
        picker::draw(frame, full, p, state.lang, blink_ms);
    }

    // **The popup panel sits over the lists and under the forms and the enrolment window** — the
    // order `on_key` hands out the keys in, so what has them is what is on top. It used to be
    // drawn last, over an enrolment code that Esc then dismissed unseen.
    if let Some(p) = &mut state.panel {
        panel::draw(frame, full, p, state.lang);
    }

    // **The new-project form is laid on top of the picker.** The picker stays below, so pressing Esc
    // to close returns to the same spot.
    if let Some(form) = &state.new_project {
        newproject::draw(frame, full, form, state.lang);
    }

    // **The GitHub screen sits at the same level as the new-project form** — both are opened from
    // one place, and neither can be open while the other is.
    if let Some(form) = &state.github_form {
        let links = githubform::draw(frame, full, form, state.lang);
        state.screen_links.extend(links);
    }

    // **The enrollment code window overlaps on top of that.** Nothing else may be done while viewing
    // the code — key handling also gives it top priority (`on_key`).
    if let Some(view) = &state.enroll {
        // **The window is drawn from a borrow of `state`**, so the link it hands back is stored
        // after that borrow ends.
        let links = enroll::draw(frame, full, view, state.lang, state.connected);
        state.screen_links.extend(links);
    }

    // **By default no background is painted** — the terminal uses its own. If the app painted, only the area
    // outside the grid (window padding, leftover pixels) would differ in color, making a band at the edges. See `theme::page_bg`.
    //
    // For someone who turned it back on, it is laid over all remaining cells. Every cell must have a background
    // so the ratatui diff clears trailing cells when full-width characters narrow.
    if let Some(bg) = crate::theme::page_bg() {
        for cell in frame.buffer_mut().content.iter_mut() {
            if cell.bg == ratatui::style::Color::Reset {
                cell.bg = bg;
            }
        }
    }

    // **The cell behind a glyph that shrank is the one cell the diff cannot fix, and it is the
    // whole of the residue this app heals.** ratatui skips the cell after a wide character — it
    // trusts the terminal to paint the glyph across both — so when a wide glyph turns into a
    // narrow one that cell reads as unchanged on both buffers and is never written again,
    // leaving the right half of the old glyph on screen. Putting a space back into exactly those
    // cells, on the frame where it happens, touches the few cells it ever concerns — and it
    // replaces a timer that re-emitted the whole screen (or every blank on it) twice a second to
    // catch the same handful (`Heal` in `app.rs`, `$ZYRIS_CODE_HEAL`).
    //
    // **What was wide is remembered, not guessed.** The cell that needs a space put back is one
    // that *was* the trailing half and is not any more. Writing the placeholder of a glyph that
    // is still wide would blot out half of it, which is exactly why the blank pass had to keep
    // off the cells right after a wide character.
    {
        use ratatui::buffer::CellDiffOption;
        let width = frame.buffer_mut().area.width as usize;
        let cells = frame.buffer_mut().content.as_mut_slice();
        let mut now_wide = vec![false; cells.len()];
        for i in 1..cells.len() {
            if width > 1
                && i % width != 0
                && crate::markdown::display_width(cells[i - 1].symbol()) >= 2
            {
                now_wide[i] = true;
            }
        }
        for i in 1..cells.len() {
            let was = state.prev_wide.get(i).copied().unwrap_or(false);
            if was && !now_wide[i] && cells[i].symbol() == " " {
                cells[i].set_diff_option(CellDiffOption::AlwaysUpdate);
            }
        }
        state.prev_wide = now_wide;
    }

    // **Self-healing frame: force every cell out again.** Overwriting without clearing removes the ghost of
    // trailing cells behind full-width characters — there is no clear, so nothing flickers.
    // `AlwaysUpdate` bypasses the diff's equality comparison and puts every cell of this one frame on
    // the wire. The next draw returns to a fresh buffer (option `None`) and becomes a normal diff.
    if std::mem::take(&mut state.force_update) {
        use ratatui::buffer::CellDiffOption;
        for cell in frame.buffer_mut().content.iter_mut() {
            cell.set_diff_option(CellDiffOption::AlwaysUpdate);
        }
    }
    // **Blank-only heal while a turn runs.** Residue always hides on blank cells, and a
    // space is safe to overlap with anything — on a slow SSH link it can never show the
    // same word twice the way a full rewrite did. The diff skips the cell right after a
    // wide character, so the blank pass never writes under one.
    if std::mem::take(&mut state.force_update_blank) {
        use ratatui::buffer::CellDiffOption;
        for cell in frame.buffer_mut().content.iter_mut() {
            if cell.symbol() == " " {
                cell.set_diff_option(CellDiffOption::AlwaysUpdate);
            }
        }
    }

    // **Snapshot the visible text for mouse selection.** A drag extracts from this, so it
    // must always match the frame that is about to be shown. Cheap: a few thousand string
    // appends per frame against a full terminal redraw.
    //
    // **Taken before the highlight is painted**, because the highlight reads it: where a row's
    // text starts is a question about the row, and the answer decides which cells get colour.
    // Backgrounds do not reach this — `screen_rows` reads symbols — so nothing here sees the
    // colour that is about to be laid over it.
    // **A window laid over everything is where a drag stays** (user decision, 2026-12-05): what
    // is behind it cannot be read, so neither colour nor copy reaches past it.
    let over = TOP_OVERLAY.with(std::cell::Cell::get);
    state.screen = screen_rows(frame.buffer_mut(), side, over);

    // **While the button is down, the anchor follows its line and the far end stays under the
    // pointer.** Which line is at the top is only settled by drawing, so this is where the anchor
    // can be worked out; `apply` is pure and could not. Riding both ends together, right once the
    // button is up, slid the highlight away from the pointer as the conversation scrolled.
    state.reanchor_drag();
    // Then what the highlight covers is what gets copied. The text is normally built on the drag
    // itself, which is enough because a drag runs at hand speed — but a scroll moves the words
    // under a pointer that never moved, and there is no drag event to rebuild it. The screen it
    // reads was snapshotted a few lines up, so it is the one now under the highlight.
    if std::mem::take(&mut state.selection_stale) {
        if let Some(drag) = state.drag.filter(|d| !d.is_click()) {
            let text = state.selected_text(&drag);
            state.selection = (!text.trim().is_empty()).then_some(text);
        }
    }

    // **Mouse selection follows the text, not a box.** Every cell under the drag's per-line
    // spans is washed in a faint theme colour (`selection_bg`) so the highlight shows exactly
    // the text that will be copied — blank cells before the start stay untouched. This runs
    // after every widget drew and before the frame is flushed, so the highlight rides the
    // same diff as the content.
    if let Some(drag) = state.drag.filter(|d| !d.is_click()) {
        let bg = crate::theme::selection_bg();
        let area = frame.area();
        let width = area.width as usize;
        // **The highlight rides the conversation.** A drag inside the conversation is drawn
        // wherever its text has got to since — scrolling moves both the same distance, so the
        // colour stays on the words it was drawn around instead of being dropped at the first
        // notch of the wheel. Such a highlight is also clipped to the conversation: what is below
        // it does not scroll, and colour sliding down over the input line would sit on text that
        // never moved.
        //
        // A drag that reaches outside the conversation never gets here after a scroll — `apply`
        // lets go of it — so this arm is the fresh, unscrolled one, and it is drawn as made.
        let top = state.view_origin.1;
        let (band, moved) = if state.drag_can_scroll() {
            (top..top + state.view_height as u16, state.drag_top as isize - state.view_top as isize)
        } else {
            (0..area.height, 0)
        };
        // **Where each row's text starts, so the margin keeps its own colour.** `row_spans` is
        // geometry and knows nothing about what is drawn; the layout's own record does, and it is
        // the same answer `selection::extract` reads, so the colour and the clipboard agree.
        let body: Vec<u16> = state.screen_body();
        let cells = frame.buffer_mut().content.as_mut_slice();
        // **Where a background cannot be told apart, the wash is reversed as well** — with
        // `NO_COLOR` there is no background at all, and with sixteen colours the wash lands on the
        // same slot as the terminal's own, so the drag would highlight nothing.
        let reverse = state.caps.colours.reduced();
        for (y, from, to) in selection::row_spans(&drag, area.width, band, moved) {
            let Some((lo, hi)) = reach(side, over, area.width, y) else { continue };
            let from = from.max(selection::start_of(&body, y as usize) as u16).max(lo);
            let mut to = to.min(hi);
            // A box's right wall is not text, and the highlight says what a copy takes.
            if selection::boxed(&body, y as usize) {
                let row = state.screen.get(y as usize).map_or(0, |r| selection::text_end(r));
                to = to.min(row as u16);
            }
            for x in from..to {
                let idx = y as usize * width + x as usize;
                if let Some(cell) = cells.get_mut(idx) {
                    cell.bg = bg;
                    if reverse {
                        cell.modifier.insert(ratatui::style::Modifier::REVERSED);
                    }
                }
            }
        }
    }

    // **The palette goes out in the depth this terminal reads** (`term::Colours`). Last, so every
    // colour laid on above — the wash included — is mapped, and a 24-bit terminal pays nothing.
    let colours = state.caps.colours;
    if colours != crate::term::Colours::True {
        for cell in frame.buffer_mut().content.iter_mut() {
            cell.fg = colours.fit(cell.fg);
            cell.bg = colours.fit(cell.bg);
        }
    }

    // **On a terminal that draws Ambiguous characters wide, they are swapped for narrow ones** —
    // after the snapshot above, so a drag still copies the real text (`term::narrow_stand_in`).
    if state.caps.ambiguous_wide {
        for cell in frame.buffer_mut().content.iter_mut() {
            if let Some(narrow) = crate::term::narrow_stand_in(cell.symbol()) {
                cell.set_symbol(narrow);
            }
        }
    }
    // **And where the font has none of the app's marks, they are drawn in ASCII** — the same
    // swap, after the same snapshot (`term::ascii_stand_in`).
    if state.caps.ascii {
        for cell in frame.buffer_mut().content.iter_mut() {
            if let Some(plain) = crate::term::ascii_stand_in(cell.symbol()) {
                cell.set_symbol(plain);
            }
        }
    }

    // **Make links Ctrl+clickable.** The terminal opens an OSC 8 hyperlink on Ctrl+click, so
    // the cells under a link get the hyperlink escape sequence. Runs after the `screen`
    // snapshot — the snapshot must hold plain text, not escape sequences, for mouse selection.
    // The diff sees the escaped symbols, so a changed link rewrites its cells and a removed
    // one reverts to plain.
    let transcript_links = inject_links(frame, state);
    state.screen_links.extend(transcript_links);
}

/// The longest URL written into OSC 8, in bytes. See [`inject_links`].
const OSC8_URL_MAX: usize = 512;

/// Wraps the cells under each visible link in an OSC 8 hyperlink sequence, so the terminal
/// opens the URL on Ctrl+click.
///
/// The escape sequence becomes part of the cell symbol. `ForcedWidth` tells the diff how many
/// columns the cell really occupies — without it, the escape bytes would inflate the computed
/// width and the diff would misplace every following cell. A wide glyph advances the column by
/// its own width (2), so its empty placeholder cell is never visited and never written over.
fn inject_links(frame: &mut Frame, state: &State) -> Vec<crate::app::ScreenLink> {
    use ratatui::buffer::CellDiffOption;
    use std::num::NonZeroU16;

    let mut visible = Vec::new();
    // **A terminal that never learned OSC 8 prints the bytes.** Then a link is not merely
    // un-clickable — the escape sequence lands across the transcript as rubbish, and the diff
    // believes those cells are right, so it stays until a full repaint. Ctrl+click still opens
    // the URL without this, because the app opens it itself (`open_url`) rather than leaving it
    // to the emulator, so the cost of guessing "no" is the underline and nothing else.
    if state.view_links.is_empty() {
        return visible;
    }
    let (ox, oy) = state.view_origin;
    for (i, links) in state.view_links.iter().enumerate() {
        let y = oy + i as u16;
        for link in links {
            // **Every cell carries the whole URL**, since the diff writes cells one at a time and
            // each has to open its own link — so a very long one is not sent at all. A 2 KB signed
            // URL on a 40-cell link was 80 KB on every full repaint; left as underlined text, it
            // still opens on Ctrl+click through `open_url`.
            // Only a web address goes to the terminal; `doc:` is the app's to open.
            let open = (state.caps.hyperlinks
                && link.url.len() <= OSC8_URL_MAX
                && crate::markdown::safe_url(&link.url).is_some())
                .then(|| format!("\x1b]8;;{}\x1b\\", link.url));
            let mut col = link.start;
            let mut run_start = None;
            let mut run_end = 0;
            while col < link.end {
                let x = ox + col as u16;
                let Some(cell) = frame.buffer_mut().cell_mut((x, y)) else { break };
                let sym = cell.symbol().to_string();
                let w = crate::markdown::display_width(&sym).max(1) as u16;
                // An overlay replaces every modifier, including the private marker. Only a cell
                // still owned by the transcript may inherit its URL.
                if !cell.modifier.contains(ratatui::style::Modifier::RAPID_BLINK) {
                    if let Some(start) = run_start.take() {
                        visible.push(crate::app::ScreenLink {
                            row: y,
                            start,
                            end: run_end,
                            url: link.url.clone(),
                        });
                    }
                    col += w as usize;
                    continue;
                }
                cell.modifier.remove(ratatui::style::Modifier::RAPID_BLINK);
                run_start.get_or_insert(x);
                run_end = x.saturating_add(w);
                // **The terminal owns the decoration once it owns the link.** Emulators that read
                // OSC 8 draw their own hyperlink styling, and most of them underline it on hover ‒
                // so the underline the renderer put on (`markdown.rs`) sat under the terminal's,
                // permanently, and read as a doubled one that never went away. Taking ours off
                // here is what leaves the hover behaviour showing.
                //
                // It comes off **only** where the sequence goes on. A terminal we did not send
                // OSC 8 to has nothing to style the link with, so there the underline stays and is
                // the only sign that the text is a link at all.
                if let Some(open) = &open {
                    cell.modifier.remove(ratatui::style::Modifier::UNDERLINED);
                    // Wide glyphs occupy two buffer cells (the second is an empty placeholder).
                    // Advancing by the glyph's own width skips that placeholder, so it is never
                    // written over ‒ the wide char's trailing column stays intact.
                    cell.set_symbol(&format!("{open}{sym}\x1b]8;;\x1b\\"));
                    cell.set_diff_option(CellDiffOption::ForcedWidth(
                        NonZeroU16::new(w).expect("a glyph is at least one column wide"),
                    ));
                }
                col += w as usize;
            }
            if let Some(start) = run_start {
                visible.push(crate::app::ScreenLink {
                    row: y,
                    start,
                    end: run_end,
                    url: link.url.clone(),
                });
            }
        }
    }
    visible
}

/// Marks transcript-owned link cells before overlays are composed. The marker never reaches the
/// terminal: overlays erase it, and `inject_links` consumes it from every surviving cell.
fn mark_transcript_links(frame: &mut Frame, state: &State) {
    let (ox, oy) = state.view_origin;
    for (i, links) in state.view_links.iter().enumerate() {
        let y = oy + i as u16;
        for link in links {
            let mut col = link.start;
            while col < link.end {
                let x = ox + col as u16;
                let Some(cell) = frame.buffer_mut().cell_mut((x, y)) else { break };
                let width = crate::markdown::display_width(cell.symbol()).max(1);
                cell.modifier.insert(ratatui::style::Modifier::RAPID_BLINK);
                col += width;
            }
        }
    }
}

/// The visible text of the frame, one row per screen line. Mouse selection reads from this —
/// dragging anywhere extracts what the cursor covers.
/// Where a drag stops on row `y`: the sidebar's first column on its rows, past the screen elsewhere.
/// **A selection is the conversation's text** ‒ the sidebar is neither washed nor copied with it.
/// Where the strip drew the pull request's number, so a click there can open it. The same spans
/// `input::draw` laid out, measured the same way.
fn pull_link(state: &State, area: Rect) -> Option<crate::app::ScreenLink> {
    let pull = state.pull.as_ref().filter(|_| state.asking.is_none())?;
    let number = format!("#{}", pull.number);
    let spans = crate::repo::spans(
        area.width,
        &state.cwd,
        state.home.as_deref(),
        state.repo.as_ref(),
        Some(pull),
    );
    let mut x = area.x;
    spans.iter().find_map(|s| {
        let start = x;
        x += display_width(&s.content) as u16;
        (s.content == number).then(|| crate::app::ScreenLink {
            row: area.y,
            start,
            end: x,
            url: pull.url.clone(),
        })
    })
}

/// The columns a drag may reach on row `y`, `None` for a row it may not touch: inside the window
/// laid over everything when one is up, otherwise everything left of the sidebar.
fn reach(side: Option<Rect>, over: Option<Rect>, width: u16, y: u16) -> Option<(u16, u16)> {
    match over {
        Some(r) => (r.y..r.bottom()).contains(&y).then_some((r.x, r.right())),
        None => Some((0, width.min(sidebar_edge(side, y)))),
    }
}

thread_local! {
    /// The inside of the last window `overlay` drew this frame — the topmost one.
    static TOP_OVERLAY: std::cell::Cell<Option<Rect>> = const { std::cell::Cell::new(None) };
}

fn sidebar_edge(side: Option<Rect>, y: u16) -> u16 {
    match side {
        Some(r) if (r.y..r.bottom()).contains(&y) => r.x,
        _ => u16::MAX,
    }
}

fn screen_rows(
    buffer: &ratatui::buffer::Buffer,
    side: Option<Rect>,
    over: Option<Rect>,
) -> Vec<String> {
    let width = buffer.area.width as usize;
    let mut rows = vec![String::new(); buffer.area.height as usize];
    for (y, row) in rows.iter_mut().enumerate() {
        let Some((from, end)) = reach(side, over, buffer.area.width, y as u16) else { continue };
        let (from, end) = (from as usize, (end as usize).min(width));
        // Blanks up to where it may start, so the columns stay where they were drawn.
        row.push_str(&" ".repeat(from));
        let cells = &buffer.content[y * width + from..y * width + end.max(from)];
        let mut i = 0;
        while i < cells.len() {
            let sym = cells[i].symbol();
            row.push_str(sym);
            // A full-width glyph occupies two cells; the second is a placeholder with an
            // empty symbol, which `symbol()` reports as a space. Consuming it by position
            // keeps the glyph whole — extraction measures columns with `display_width` anyway.
            if display_width(sym) >= 2 {
                i += 2;
            } else {
                i += 1;
            }
        }
    }
    rows
}

/// What appears on the activity line. It takes a time so tests can pin the elapsed time and inspect.
pub fn activity_parts_at(
    state: &State,
    now: std::time::Instant,
) -> (ratatui::style::Color, String, &'static str) {
    activity::parts_at(state, now)
}

/// Which row this y coordinate is on in the question screen. Used by click handling.
///
/// The card has to be laid out at the same width and with the same language it was drawn with —
/// a wrapped question changes how many lines each row takes.
pub fn ask_row_at(
    a: &crate::question::Answering,
    area: ratatui::layout::Rect,
    y: u16,
    lang: crate::lang::Lang,
) -> Option<usize> {
    ask::row_at(a, area, y, lang)
}

/// Lays a bordered box of `w`×`h` in the middle of `area`, over whatever is drawn there, and gives
/// back the inside.
///
/// **Every overlay — the lists, the panel, the forms, the enrolment window — is framed here**, so
/// they cannot drift apart: it was five pasted copies, and only the list's cut its title to fit.
/// Each window still decides its own size; this only places and frames it.
///
/// - **Never larger than `area`.** A floor under a window's height used to push it past the
///   bottom of a very short terminal, where the border was lost and the last row drawn over it.
/// - **What is under it is cleared**, or the conversation shows through, and so is the leading
///   half of a wide character straddling the left edge (`scrub_left_edge`).
/// - **The title is cut to fit, with a `…`.** ratatui draws an over-long title straight over its
///   own border — the box loses its top-right corner and the title ends mid-word with nothing
///   saying it was cut. Four columns go to the two corners and the space either side of it.
pub(crate) fn overlay(frame: &mut Frame, area: Rect, w: u16, h: u16, title: &str) -> Rect {
    let (w, h) = (w.min(area.width), h.min(area.height));
    let box_area = Rect {
        x: area.x + (area.width - w) / 2,
        y: area.y + (area.height - h) / 2,
        width: w,
        height: h,
    };
    frame.render_widget(Clear, box_area);
    scrub_left_edge(frame, box_area);
    let title = crate::markdown::truncate_to(title, w.saturating_sub(4) as usize);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_style(Style::default().fg(crate::theme::accent()))
        .title(Span::styled(format!(" {title} "), crate::theme::heading()));
    let inner = block.inner(box_area);
    frame.render_widget(block, box_area);
    TOP_OVERLAY.with(|o| o.set(Some(inner)));
    inner
}

/// Replaces the leading half of a wide character straddling the box's left edge with a space.
///
/// If the leading half of a wide character remains just outside the box's left edge, it bleeds
/// into the box and breaks the border. `Clear` only clears inside the box, so this half has to be
/// removed separately.
fn scrub_left_edge(frame: &mut Frame, box_area: Rect) {
    if box_area.x == 0 {
        return;
    }
    let x = box_area.x - 1;
    let buf = frame.buffer_mut();
    for y in box_area.y..box_area.y.saturating_add(box_area.height) {
        if !buf.area.contains((x, y).into()) {
            continue;
        }
        if display_width(buf[(x, y)].symbol()) > 1 {
            buf[(x, y)].set_symbol(" ");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    /// **An overlay stays inside the screen with its whole border, and its title fits.** The
    /// windows asked for heights with a floor above a very short terminal's, and four of the five
    /// let a long title run over the corner.
    #[test]
    fn an_overlay_fits_the_screen_and_its_title_fits_the_box() {
        let mut term = Terminal::new(TestBackend::new(20, 3)).unwrap();
        let mut inner = Rect::default();
        term.draw(|f| inner = overlay(f, f.area(), 60, 9, &"긴 제목".repeat(10))).unwrap();
        assert_eq!(inner, Rect { x: 1, y: 1, width: 18, height: 1 });
        let buf = term.backend().buffer().clone();
        let row = |y: u16| (0..20).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>();
        assert!(row(0).starts_with('┌') && row(0).ends_with('┐'), "{:?}", row(0));
        assert!(row(0).contains('…'), "{:?}", row(0));
        assert!(row(2).starts_with('└') && row(2).ends_with('┘'), "{:?}", row(2));
    }

    /// **A drag over a window laid on top stays inside it** (user decision, 2026-12-05): neither
    /// the colour nor the copy reaches the conversation behind it.
    #[test]
    fn a_drag_over_a_window_stays_inside_it() {
        let mut s = State::new();
        for seq in 1..30 {
            s.timeline.upsert(crate::event::Entry {
                id: None,
                seq,
                kind: crate::event::EntryKind::Agent("behind ".repeat(20)),
            });
        }
        s.panel = Some(crate::panel::document(
            "doc",
            "https://example.com/doc",
            vec![ratatui::text::Line::from("inside the window")],
        ));
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| draw(f, &mut s)).unwrap();
        assert!(s.screen.iter().any(|r| r.contains("inside the window")), "{:#?}", s.screen);
        assert!(s.screen.iter().all(|r| !r.contains("behind")), "{:#?}", s.screen);

        crate::app::apply(&mut s, &crate::app::Action::Press(0, 0));
        crate::app::apply(&mut s, &crate::app::Action::DragTo(99, 29));
        term.draw(|f| draw(f, &mut s)).unwrap();
        let buf = term.backend().buffer().clone();
        let washed = crate::theme::selection_bg();
        assert_ne!(buf[(0, 15)].bg, washed, "the colour reached behind the window");
        let copied = s.selection.clone().unwrap_or_default();
        assert!(copied.contains("inside the window") && !copied.contains("behind"), "{copied:?}");
    }

    /// **A window's text has one blank inside each wall** (user decision, 2026-12-05).
    #[test]
    fn a_window_keeps_one_blank_inside_each_wall() {
        let mut s = State::new();
        let long = "x".repeat(60);
        s.panel = Some(crate::panel::document(
            "doc",
            "https://e.com/d",
            vec![ratatui::text::Line::from(long.clone())],
        ));
        let mut term = Terminal::new(TestBackend::new(100, 30)).unwrap();
        term.draw(|f| draw(f, &mut s)).unwrap();
        let buf = term.backend().buffer().clone();
        let row = (0..30)
            .map(|y| (0..100).map(|x| buf[(x, y)].symbol().to_string()).collect::<String>())
            .find(|r| r.contains(&long))
            .expect("the line is drawn");
        assert!(row.contains(&format!("│ {long} │")), "{row:?}");

        // A drag reaches the text and not the blanks either side of it.
        let y = (0..30).find(|&y| s.screen[y].contains(&long)).unwrap() as u16;
        let x = row.find(&long).map(|b| row[..b].chars().count()).unwrap() as u16;
        crate::app::apply(&mut s, &crate::app::Action::Press(0, y));
        crate::app::apply(&mut s, &crate::app::Action::DragTo(99, y));
        term.draw(|f| draw(f, &mut s)).unwrap();
        let buf = term.backend().buffer().clone();
        let washed = crate::theme::selection_bg();
        assert_eq!(buf[(x, y)].bg, washed, "the text is not highlighted");
        assert_ne!(buf[(x - 1, y)].bg, washed, "the left blank is highlighted");
        assert_ne!(buf[(x + 60, y)].bg, washed, "the right blank is highlighted");
    }

    /// **The pull request's number is where a click opens it**, cell for cell as drawn.
    #[test]
    fn the_pull_requests_number_is_a_link_where_it_is_drawn() {
        let mut s = State::new();
        s.cwd = "/w".into();
        s.pull = Some(crate::repo::Pull {
            number: 53,
            url: "https://github.com/o/r/pull/53".into(),
            ..Default::default()
        });
        let mut term = Terminal::new(TestBackend::new(80, 20)).unwrap();
        term.draw(|f| draw(f, &mut s)).unwrap();
        let link = s.pull_link.clone().expect("the number is on the strip");
        let buf = term.backend().buffer().clone();
        let cells: String =
            (link.start..link.end).map(|x| buf[(x, link.row)].symbol().to_string()).collect();
        assert_eq!(cells, "#53");
        assert_eq!(link.url, "https://github.com/o/r/pull/53");
    }
}
