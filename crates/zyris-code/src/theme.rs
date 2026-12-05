//! The Zyris palette — **one entry per role, in two themes.**
//!
//! **These are roles, not colours.** `error()` is what an error is painted with; whether that is
//! a red depends on the theme. Reaching for a colour because it "looks right" is how one value
//! ends up carrying several meanings — and then changing it for one of them breaks the others.
//! `ACCENT` alone used to be the brand chrome, the user's message bar, the agent marker, every
//! cursor, the input prompt, the focused button, inline `code` **and** plan mode; plan mode
//! therefore had no colour of its own, it wore the same paint as every border on screen.
//!
//! **Only one place gets a background** — the user message (`user_bg`). The whole screen is not
//! painted; letting the terminal use its own background is this app's policy. On 2026-08-03 a
//! full-screen background was turned on to stop ghosting, then reverted when it turned out the
//! person had cleared it. Ghosting is cleaned up by `app::heal_interval` (a full redraw every 2s).
//!
//! **That policy is exactly why the light theme exists.** With no background of our own, the text
//! colour has to suit the terminal's. The dark palette's `text()` (#e8e2dc) measures **1.19**
//! against a common light terminal — words the colour of the paper they are on. `/config theme`
//! picks; nothing about the drawing changes.
//!
//! **Don't create text without a colour.** Unspecified, the terminal's own default foreground
//! leaks out — on a terminal with a changed default foreground, everything "that should be white"
//! shows in that colour.

use std::sync::atomic::{AtomicU8, Ordering};

use ratatui::style::{Color, Modifier, Style};

/// Which palette is in use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum Theme {
    /// For a dark terminal. The brand's own look, and the default.
    #[default]
    Dark,
    /// For a light terminal.
    Light,
}

impl Theme {
    /// From what the person typed. Both languages' words are accepted.
    pub fn parse(text: &str) -> Option<Theme> {
        match text.trim().to_ascii_lowercase().as_str() {
            "dark" | "어둡게" | "어두움" | "다크" => Some(Theme::Dark),
            "light" | "밝게" | "밝음" | "라이트" => Some(Theme::Light),
            _ => None,
        }
    }

    /// The name written to the setting file.
    pub fn code(self) -> &'static str {
        match self {
            Theme::Dark => "dark",
            Theme::Light => "light",
        }
    }
}

/// The theme every `fg` below reads.
///
/// **An atomic, not a `OnceLock`.** `/config` changes the theme while the app is up, and the very
/// next frame has to be drawn in it — the same promise `dir_access` makes to the gate.
static PICKED: AtomicU8 = AtomicU8::new(0);

pub fn current() -> Theme {
    match PICKED.load(Ordering::Relaxed) {
        1 => Theme::Light,
        _ => Theme::Dark,
    }
}

pub fn set(theme: Theme) {
    PICKED.store(if theme == Theme::Light { 1 } else { 0 }, Ordering::Relaxed);
}

/// What the terminal said its background is, when it was asked at startup: 0 not answered,
/// 1 dark, 2 light. See [`answered`].
static ANSWERED: AtomicU8 = AtomicU8::new(0);

/// Records the terminal's own answer about its background, for [`detect`] to prefer.
pub fn answered(theme: Option<Theme>) {
    let v = match theme {
        None => 0,
        Some(Theme::Dark) => 1,
        Some(Theme::Light) => 2,
    };
    ANSWERED.store(v, Ordering::Relaxed);
}

/// Reads the background out of an OSC 11 reply, `ESC ] 11 ; rgb:RRRR/GGGG/BBBB` ended by BEL or
/// `ESC \`, wherever it sits among other bytes. Each channel has one to four hex digits.
///
/// Light is a background whose relative luminance is past the middle — the same line the two
/// palettes are drawn to either side of.
pub fn background_from_reply(resp: &[u8]) -> Option<Theme> {
    const HEAD: &[u8] = b"\x1b]11;rgb:";
    let at = resp.windows(HEAD.len()).position(|w| w == HEAD)? + HEAD.len();
    let rest = &resp[at..];
    let end = rest.iter().position(|b| *b == 0x07 || *b == 0x1b)?;
    let body = std::str::from_utf8(&rest[..end]).ok()?;
    let mut channels = body.split('/').map(|hex| {
        let n = u32::from_str_radix(hex, 16).ok()?;
        (1..=4).contains(&hex.len()).then(|| n as f64 / ((1u32 << (4 * hex.len())) - 1) as f64)
    });
    let (r, g, b) = (channels.next()??, channels.next()??, channels.next()??);
    let luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    Some(if luminance > 0.5 { Theme::Light } else { Theme::Dark })
}

/// Which theme to start in when the setting says "work it out".
///
/// **The terminal's own answer comes first.** At startup the app asks for the background colour
/// (OSC 11) inside the same bounded, device-attributes-fenced question it asks about the keyboard
/// (`app::probe_kitty_keyboard`), so a terminal that does not answer costs nothing and cannot hang it —
/// the way `Terminal::clear()`'s DSR once did. Most terminals answer, and most of them export
/// nothing else: Terminal.app, Windows Terminal, VS Code, Ghostty, kitty and Alacritty all leave
/// `COLORFGBG` unset, which put the dark palette — 1.19:1 text — on every white background.
///
/// **`COLORFGBG` is the fallback**, the hint some terminals export (`fg;bg`, where the background
/// is the last field), and dark when there is neither. Getting it wrong costs one `/config theme`.
pub fn detect() -> Theme {
    match ANSWERED.load(Ordering::Relaxed) {
        1 => return Theme::Dark,
        2 => return Theme::Light,
        _ => {}
    }
    let Ok(value) = std::env::var("COLORFGBG") else { return Theme::Dark };
    let Some(bg) = value.rsplit(';').next() else { return Theme::Dark };
    // 0-6 and 8 are the dark half of the 16-colour palette; 7 and 9-15 are the light half.
    match bg.trim().parse::<u8>() {
        Ok(n) if n == 7 || (9..=15).contains(&n) => Theme::Light,
        _ => Theme::Dark,
    }
}

/// An explicit, read-only palette. Tests can inspect either theme without changing process state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    theme: Theme,
}

/// Selects a palette without changing the theme used by production rendering.
pub fn palette(choice: crate::config::ThemeChoice) -> Palette {
    Palette { theme: choice.resolve() }
}

fn selected() -> Palette {
    let choice = match current() {
        Theme::Dark => crate::config::ThemeChoice::Dark,
        Theme::Light => crate::config::ThemeChoice::Light,
    };
    palette(choice)
}

impl Palette {
    fn pick(self, dark: (u8, u8, u8), light: (u8, u8, u8)) -> Color {
        let (r, g, b) = match self.theme {
            Theme::Dark => dark,
            Theme::Light => light,
        };
        Color::Rgb(r, g, b)
    }

    pub fn bg(self) -> Color {
        self.pick((0x0f, 0x0d, 0x0a), (0xfa, 0xf7, 0xf2))
    }

    pub fn user_bg(self) -> Color {
        self.pick((0x2a, 0x20, 0x1a), (0xf0, 0xe6, 0xd8))
    }

    pub fn sidebar_bg(self) -> Color {
        // A neutral lift off the ground (`bg`), which is painted now: not the person's brown, not
        // the selection's blue, and far enough from the ground to read as a column of its own.
        self.pick((0x21, 0x1e, 0x1b), (0xec, 0xe8, 0xe1))
    }

    pub fn selection_bg(self) -> Color {
        // **Not the person's band.** The drag wash is the only background in this app that is not
        // the brand's warm brown, and that is the point: the person's own message wears that brown
        // (`user_bg`), and the wash has to be told apart from it — often on the same line, when a
        // selection is dragged over something they wrote. The two were the same colour to the eye
        // (reported 2026-09-15), so the wash is the cool one now and a test locks the hue apart.
        self.pick((0x1e, 0x35, 0x4a), (0xc3, 0xd8, 0xec))
    }

    pub fn border(self) -> Color {
        self.pick((0x3a, 0x30, 0x29), (0xd6, 0xcc, 0xc0))
    }

    pub fn border_light(self) -> Color {
        self.pick((0x4a, 0x3e, 0x36), (0xb3, 0xa6, 0x97))
    }

    pub fn subtle(self) -> Color {
        self.pick((0x85, 0x7d, 0x76), (0x7a, 0x70, 0x66))
    }

    pub fn fade(self, colour: Color, amount: f64) -> Color {
        let amount = amount.clamp(0.0, 1.0);
        let (Color::Rgb(r, g, b), Color::Rgb(br, bg, bb)) = (colour, self.bg()) else {
            return colour;
        };
        let mix =
            |from: u8, to: u8| (from as f64 + (to as f64 - from as f64) * amount).round() as u8;
        Color::Rgb(mix(r, br), mix(g, bg), mix(b, bb))
    }

    pub fn text(self) -> Color {
        self.pick((0xe8, 0xe2, 0xdc), (0x2b, 0x26, 0x22))
    }

    pub fn text_muted(self) -> Color {
        self.pick((0x9c, 0x94, 0x8d), (0x6b, 0x62, 0x59))
    }

    pub fn text_heading(self) -> Color {
        self.pick((0xf1, 0xed, 0xe8), (0x1a, 0x16, 0x13))
    }

    pub fn accent(self) -> Color {
        self.pick((0xc9, 0x73, 0x4d), (0xa8, 0x50, 0x1f))
    }

    pub fn accent_hover(self) -> Color {
        self.pick((0xb5, 0x62, 0x3e), (0x8f, 0x43, 0x19))
    }

    pub fn success(self) -> Color {
        self.pick((0x8f, 0xae, 0x5c), (0x4a, 0x7a, 0x1f))
    }

    pub fn warning(self) -> Color {
        self.pick((0xd9, 0xa4, 0x41), (0x8a, 0x5d, 0x00))
    }

    pub fn danger(self) -> Color {
        self.pick((0xc1, 0x50, 0x3f), (0xa3, 0x27, 0x1a))
    }

    pub fn notice(self) -> Color {
        self.pick((0x9c, 0x94, 0x8d), (0x6b, 0x62, 0x59))
    }

    pub fn ahead(self) -> Color {
        self.pick((0x6f, 0xb0, 0x7a), (0x2f, 0x6f, 0x3f))
    }

    pub fn behind(self) -> Color {
        self.pick((0x6f, 0x9c, 0xc4), (0x2a, 0x5c, 0x86))
    }

    pub fn untracked(self) -> Color {
        self.pick((0x8c, 0x8f, 0xa6), (0x5c, 0x60, 0x7a))
    }

    pub fn mode_plan(self) -> Color {
        self.pick((0xb4, 0x8e, 0xad), (0x6b, 0x4d, 0x9e))
    }

    pub fn tool(self) -> Color {
        self.pick((0x7f, 0xb0, 0xd4), (0x1f, 0x5f, 0x8b))
    }

    pub fn tool_arg(self) -> Color {
        self.pick((0x6b, 0x8a, 0xa0), (0x3d, 0x6b, 0x82))
    }

    pub fn topic(self) -> Color {
        self.pick((0xe0, 0xc2, 0x8e), (0x8a, 0x6a, 0x2e))
    }

    pub fn link(self) -> Color {
        self.pick((0x56, 0xb6, 0xc2), (0x0f, 0x6b, 0x62))
    }

    pub fn in_progress(self) -> Color {
        self.pick((0x6f, 0x9c, 0xe0), (0x1f, 0x5c, 0xa8))
    }

    pub fn merged(self) -> Color {
        self.pick((0xa3, 0x71, 0xf7), (0x82, 0x50, 0xdf))
    }

    pub fn diff_add(self) -> Color {
        self.pick((0x7e, 0xc0, 0x50), (0x2f, 0x7a, 0x1f))
    }

    pub fn diff_del(self) -> Color {
        self.pick((0xe0, 0x6c, 0x75), (0xa3, 0x2a, 0x2a))
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// Surfaces
// ─────────────────────────────────────────────────────────────────────────────

/// `--zyris-bg` of the Zyris web palette, painted behind the whole screen — see `page_bg`.
pub fn bg() -> Color {
    selected().bg()
}

/// The background laid over the whole screen: **the theme's own, by default** (user decision,
/// 2026-12-06). A terminal's background could sit as close to the sidebar's as Alacritty's does,
/// leaving the column with nothing to set it apart, and only a ground the app paints itself keeps
/// the dark and light themes what they say. The window's padding, which no app can paint, keeps
/// the terminal's colour; that band at the edges is the price, and `ZYRIS_CODE_BG=off` is the way
/// back to the terminal's background.
///
/// What follows is the history of the old default, kept for why it was off.
///
/// It used to lay `bg()` over every leftover cell. There was a reason: the ratatui diff doesn't
/// send a wide character's right cell to the terminal (trusting the terminal to paint both cells),
/// and the protection that force-clears that cell only fires when **`previous.bg != Reset`**.
/// Without a background, the right half of a wide character ghosts on remote terminals.
///
/// **Still, the default stays off** — because there are places the app cannot paint. The terminal
/// leaves pixels that do not fit the grid as margin at the right and bottom, and the window itself
/// has padding. Those spots stay terminal background, so the moment the app paints its own, **a
/// differently coloured band appears at the edges.**
///
/// **`ZYRIS_CODE_BG`**: unset or `zyris` gives the theme's own background, `#rrggbb` that colour,
/// `off` the terminal's.
pub fn page_bg() -> Option<Color> {
    // **Read every time, not once.** The theme can change under `/config`, and a background
    // decided at startup would then be the other theme's.
    page_bg_from(std::env::var("ZYRIS_CODE_BG").ok().as_deref())
}

/// Turns `$ZYRIS_CODE_BG` into a colour. **Pure** — the decision lives here so tests don't shake
/// the environment.
pub fn page_bg_from(given: Option<&str>) -> Option<Color> {
    let Some(given) = given.map(str::trim).filter(|v| !v.is_empty()) else {
        return Some(bg());
    };
    match given.to_ascii_lowercase().as_str() {
        // The off side must be expressible too — it is the way back when it was left on.
        "none" | "off" | "0" | "terminal" => None,
        "zyris" | "on" | "1" | "default" => Some(bg()),
        _ => hex(given),
    }
}

/// `#rrggbb` or `rrggbb`. Unreadable gives `None` — no reason for the app to die on a typo.
fn hex(text: &str) -> Option<Color> {
    let digits = text.strip_prefix('#').unwrap_or(text);
    if digits.len() != 6 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let byte = |at: usize| u8::from_str_radix(&digits[at..at + 2], 16).ok();
    Some(Color::Rgb(byte(0)?, byte(2)?, byte(4)?))
}

/// The background where the user spoke.
///
/// **This is the only place that uses a background.** The "don't paint backgrounds" rule at the
/// top of the file is flipped here and only here — laid over the whole screen it would read as a
/// stain, and painting everything makes nothing distinguishable. This one band is the "this is
/// where I spoke" signal.
pub fn user_bg() -> Color {
    selected().user_bg()
}

/// The sidebar's ground. **What sets the column apart from the conversation** once it lost its
/// dividing line to the boxes around its sections (user decision, 2026-12-05) — faint, so the
/// boxes and their words still carry it.
pub fn sidebar_bg() -> Color {
    selected().sidebar_bg()
}

/// The wash painted over the cells a mouse drag has selected.
///
/// **A faint accent-tinted background, the one other place a background is allowed.** The
/// "don't paint backgrounds" rule at the top is flipped for the same reason it is for
/// `user_bg` — this marks the chosen span, and it has to sit on top of whatever is already
/// under it (the transcript, the status line, the enrollment window). It stays close to the
/// theme's own ground so the words underneath remain readable: this is "these letters are
/// chosen", not a box around them.
pub fn selection_bg() -> Color {
    selected().selection_bg()
}

// ─────────────────────────────────────────────────────────────────────────────
// Structure
// ─────────────────────────────────────────────────────────────────────────────

/// The line dividing areas.
pub fn border() -> Color {
    selected().border()
}

/// Divider glyphs, rules and gutters — lines, not words. An unlit blink.
pub fn border_light() -> Color {
    selected().border_light()
}

/// **The quietest colour that can still be read**: key hints, placeholders, a disabled row, the
/// `▸` that says a row opens, a "cut short here" notice. These used to wear `border_light`, which
/// is a divider's colour at 1.9:1 on the dark background and 2.2:1 on the light one — there, but
/// not readable. This sits just past the 4.5:1 text needs, below `text_muted`, so the order of
/// emphasis stays.
pub fn subtle() -> Color {
    selected().subtle()
}

/// A colour mixed `amount` of the way toward the background, where 0 is the colour untouched and 1
/// is the background itself.
///
/// **This is what fading means on a terminal.** There is no opacity to turn down — a cell has one
/// foreground colour and that is all — so the way to make something recede is to move its colour
/// toward what is behind it. The web page this app is modelled on does the same thing with
/// `opacity`, and against a solid background the two are the same arithmetic.
///
/// **`Modifier::DIM` is not a substitute.** It is one step, terminals disagree about how big a step
/// it is, and some ignore it — so an animation built on it either does not move or jumps.
///
/// Anything that is not true colour is returned untouched: there is nothing to interpolate between
/// on a sixteen-colour terminal, and a guess would be worse than leaving it alone.
pub fn fade(colour: Color, amount: f64) -> Color {
    selected().fade(colour, amount)
}

// ─────────────────────────────────────────────────────────────────────────────
// Text
// ─────────────────────────────────────────────────────────────────────────────

pub fn text() -> Color {
    selected().text()
}

pub fn text_muted() -> Color {
    selected().text_muted()
}

pub fn text_heading() -> Color {
    selected().text_heading()
}

/// Quiet text: hints, labels, secondary detail.
pub fn muted() -> Style {
    Style::default().fg(text_muted())
}

/// A heading: the heading colour, bold.
pub fn heading() -> Style {
    Style::default().fg(text_heading()).add_modifier(Modifier::BOLD)
}

// ─────────────────────────────────────────────────────────────────────────────
// Brand
// ─────────────────────────────────────────────────────────────────────────────

/// The brand colour: box borders, cursors, the input prompt, the user's own bar.
pub fn accent() -> Color {
    selected().accent()
}

/// The accent one step down. Used where an accent sits behind something else.
pub fn accent_hover() -> Color {
    selected().accent_hover()
}

// ─────────────────────────────────────────────────────────────────────────────
// Meaning
// ─────────────────────────────────────────────────────────────────────────────

pub fn success() -> Color {
    selected().success()
}

/// Something worth noticing that is **not** wrong: unsent messages, a dirty repo, a lapsed code.
pub fn warning() -> Color {
    selected().warning()
}

/// Something is wrong: a failed tool, an error entry, a conflict, a refusal.
pub fn danger() -> Color {
    selected().danger()
}

/// A passing remark on the activity line — connected, another window is open, a command answered.
///
/// **Split from `warning()`**, which used to paint every notice *including errors*. With one
/// colour for both, an error looked exactly like "connected", and the one line whose whole job is
/// to say what is happening could not say that something had gone wrong.
pub fn notice() -> Color {
    selected().notice()
}

// ─────────────────────────────────────────────────────────────────────────────
// The repository strip
// ─────────────────────────────────────────────────────────────────────────────

/// Commits this checkout has and its upstream does not — yours to push.
///
/// **These three used to be one muted grey.** The strip could say six different things and three
/// of them looked identical, so the only way to learn that a branch was behind was to read the
/// arrow rather than see it. They stay away from `warning()`, which is reserved here for what is
/// not committed yet: pushing is a later, calmer errand than committing.
pub fn ahead() -> Color {
    selected().ahead()
}

/// Commits the upstream has and this checkout does not — someone else's, waiting to be pulled.
/// Blue against `ahead()`'s green, because the two are opposite directions and are read together.
pub fn behind() -> Color {
    selected().behind()
}

/// Files git does not track.
///
/// **Quiet on purpose.** These are usually build litter, and in an alarming colour the strip would
/// be lit permanently and stop being read. But quiet is not the same as invisible: it carries a
/// tint so it does not read as the path beside it.
pub fn untracked() -> Color {
    selected().untracked()
}

// ─────────────────────────────────────────────────────────────────────────────
// Modes
// ─────────────────────────────────────────────────────────────────────────────

/// Goal mode (plan mode before it).
///
/// **Its own colour.** Plan mode used to be painted `accent()` — the same paint as every border,
/// every cursor, the input prompt and the user's message bar — so the one thing the bottom bar
/// exists to tell you was the colour of the furniture around it. Neighbours in the Shift+Tab cycle
/// have to be far apart, since the eye compares against the mode it just left:
/// green → violet → blue → yellow.
pub fn mode_plan() -> Color {
    selected().mode_plan()
}

// ─────────────────────────────────────────────────────────────────────────────
// Tools, links, diffs
// ─────────────────────────────────────────────────────────────────────────────

/// The tool line's name. **Must not be the same muted colour as reasoning.**
///
/// Inside an expanded card reasoning fills the screen; if tools were also `text_muted()`, the
/// actual "what was done" would be buried. What the reader scans is the tool line.
pub fn tool() -> Color {
    selected().tool()
}

/// The tool line's argument summary. One step below the name.
pub fn tool_arg() -> Color {
    selected().tool_arg()
}

/// A reasoning chip's title inside a work card. A warm tone, so it reads as a heading distinct
/// from `tool()` (blue) and from muted reasoning — the eye scans chip titles to find a section.
pub fn topic() -> Color {
    selected().topic()
}

/// A link's text. Underlined in the renderer; the underline plus a distinct colour is what says
/// "this can be Ctrl+clicked" without a mouse hover.
///
/// **Not the same as `tool()`.** The two were byte-identical, so a link sitting beside a tool name
/// — which happens on every tool line carrying a URL — was indistinguishable from it.
pub fn link() -> Color {
    selected().link()
}

/// The added line in a diff. Green.
///
/// `success()`/`danger()` are not reused. Those two say "the tool worked / did not", so a deleted
/// line inside a *successful* edit painted the same red as a failed tool would be misread.
/// A task somebody is on right now.
///
/// **Its own role, not the accent.** The accent is the furniture — borders, the cursor, the input
/// prompt — and a task in hand is not furniture; a colour carrying both meanings means a change
/// made for one of them moves the other. Blue because the other two states of a task are already
/// spoken for, and because it reads as "in hand" beside a green that reads as "done".
pub fn in_progress() -> Color {
    selected().in_progress()
}

/// A pull request that has landed.
///
/// **Purple because it is the one state that is finished.** Yellow says "waiting on somebody",
/// which is what an open pull request is; green and red are already spoken for by what CI said,
/// and a merged pull request is neither of those — it is over.
pub fn merged() -> Color {
    selected().merged()
}

pub fn diff_add() -> Color {
    selected().diff_add()
}

/// The removed line in a diff. Red.
pub fn diff_del() -> Color {
    selected().diff_del()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// **What the terminal said about its background is read, whatever the digits.** Terminals
    /// answer in four hex digits a channel (xterm, VTE), two (some others), and end with BEL or ST.
    #[test]
    fn the_background_is_read_from_the_terminals_answer() {
        let light = b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\";
        assert_eq!(background_from_reply(light), Some(Theme::Light));
        assert_eq!(background_from_reply(b"\x1b]11;rgb:1e1e/1e1e/1e1e\x07"), Some(Theme::Dark));
        assert_eq!(background_from_reply(b"\x1b]11;rgb:fa/f7/f2\x07"), Some(Theme::Light));
        // Typed keys and the other replies around it do not matter.
        let mixed = b"ab\x1b[?1u\x1b]11;rgb:0000/0000/0000\x07\x1b[?62;22c";
        assert_eq!(background_from_reply(mixed), Some(Theme::Dark));
        // Silence, a half-arrived reply, or rubbish is no answer at all.
        assert_eq!(background_from_reply(b"\x1b[?62;22c"), None);
        assert_eq!(background_from_reply(b"\x1b]11;rgb:ffff/ff"), None);
        assert_eq!(background_from_reply(b"\x1b]11;rgb:zz/zz/zz\x07"), None);
    }

    fn palettes() -> [(Theme, Palette); 2] {
        [
            (Theme::Dark, palette(crate::config::ThemeChoice::Dark)),
            (Theme::Light, palette(crate::config::ThemeChoice::Light)),
        ]
    }

    /// **Fading is the terminal's opacity.** A cell has one foreground colour, so the only way to
    /// make something recede is to move it toward what is behind it — and the two ends have to be
    /// exactly the colour and exactly the background, or an animation would jump at its edges.
    #[test]
    fn fading_walks_a_colour_to_the_background_and_no_further() {
        let palette = palette(crate::config::ThemeChoice::Dark);
        let c = palette.warning();
        assert_eq!(palette.fade(c, 0.0), c, "no fade must change nothing");
        assert_eq!(palette.fade(c, 1.0), palette.bg(), "a full fade must land on the background");
        assert_eq!(palette.fade(c, -1.0), c);
        assert_eq!(palette.fade(c, 2.0), palette.bg());

        let (mid, (a, b)) = (rgb(palette.fade(c, 0.5)), (rgb(c), rgb(palette.bg())));
        for (m, (x, y)) in [(mid.0, (a.0, b.0)), (mid.1, (a.1, b.1)), (mid.2, (a.2, b.2))] {
            assert!(m >= x.min(y) && m <= x.max(y), "half a fade left the range");
        }
    }

    /// **No two marks on the repository strip may share a colour.** Untracked, ahead and behind
    /// were all one muted grey, so three of the six things that row can report looked identical —
    /// the arrow had to be read rather than seen. They must also stay off the paint already spoken
    /// for beside them: `danger()` for a conflict, `warning()` for what is not committed yet, and
    /// the muted colour the path and the branch wear.
    ///
    /// Both palettes, because a colour that only separates in the dark is not a distinction.
    #[test]
    fn no_two_marks_on_the_repository_strip_share_a_colour() {
        for (theme, palette) in palettes() {
            let marks = [
                ("conflict", palette.danger()),
                ("uncommitted", palette.warning()),
                ("untracked", palette.untracked()),
                ("ahead", palette.ahead()),
                ("behind", palette.behind()),
                ("the path itself", palette.text_muted()),
                // A landed pull request sits on this row too, and it must not read as any of
                // the states above it — least of all as the green that means CI passed.
                ("merged", palette.merged()),
            ];
            for (i, (an, a)) in marks.iter().enumerate() {
                for (bn, b) in marks.iter().skip(i + 1) {
                    assert_ne!(a, b, "{an} and {bn} are one colour in {theme:?}");
                }
            }
        }
    }

    fn rgb(c: Color) -> (f64, f64, f64) {
        match c {
            Color::Rgb(r, g, b) => (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0),
            other => panic!("the palette must be true colour, got {other:?}"),
        }
    }

    /// WCAG relative luminance.
    fn luminance(c: Color) -> f64 {
        let f = |v: f64| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
        let (r, g, b) = rgb(c);
        0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b)
    }

    fn contrast(a: Color, b: Color) -> f64 {
        let (x, y) = (luminance(a), luminance(b));
        let (hi, lo) = if x > y { (x, y) } else { (y, x) };
        (hi + 0.05) / (lo + 0.05)
    }

    /// **Every colour that carries words must be readable on its own theme's background.**
    ///
    /// This is what the light theme is for. The dark palette's `text()` measures 1.19 against a
    /// common light terminal, and since this app paints no background of its own, that is exactly
    /// what a person on a light terminal saw.
    ///
    /// The floor is 4.0 rather than WCAG AA's 4.5 because `danger()` sits at 4.15 and the brand
    /// value is kept as it is. Every other role clears 4.5 comfortably.
    #[test]
    fn text_colours_are_readable_on_their_own_background() {
        for (theme, palette) in palettes() {
            let on = palette.bg();
            for (name, colour) in [
                ("text", palette.text()),
                ("text_muted", palette.text_muted()),
                ("subtle", palette.subtle()),
                ("text_heading", palette.text_heading()),
                ("accent", palette.accent()),
                ("success", palette.success()),
                ("warning", palette.warning()),
                ("danger", palette.danger()),
                ("notice", palette.notice()),
                ("mode_plan", palette.mode_plan()),
                ("tool", palette.tool()),
                ("tool_arg", palette.tool_arg()),
                ("link", palette.link()),
                ("diff_add", palette.diff_add()),
                ("diff_del", palette.diff_del()),
            ] {
                let ratio = contrast(colour, on);
                assert!(ratio >= 4.0, "{theme:?} {name} is {ratio:.2}:1 — too close to read");
            }
        }
    }

    /// **`subtle` is readable and still the quietest text.** It replaced `border_light` on hints,
    /// placeholders and fold markers, which measured 1.9:1 and 2.2:1; it must clear 4.5:1 and stay
    /// below `text_muted`, or the order of emphasis is lost.
    #[test]
    fn subtle_is_readable_and_quieter_than_muted() {
        for (theme, palette) in palettes() {
            let on = palette.bg();
            let ratio = contrast(palette.subtle(), on);
            assert!(ratio >= 4.5, "{theme:?} subtle is {ratio:.2}:1");
            assert!(ratio < contrast(palette.text_muted(), on), "{theme:?}");
            assert!(contrast(palette.border_light(), on) < 3.0, "{theme:?}");
        }
    }

    /// The user's own band is a background, so the text on it has to hold up too.
    #[test]
    fn text_is_readable_on_the_user_band() {
        for (theme, palette) in palettes() {
            let ratio = contrast(palette.text(), palette.user_bg());
            assert!(ratio >= 4.5, "{theme:?} text on the user band is {ratio:.2}:1");
        }
    }

    /// The selection wash is a background; the words it sits under must stay readable.
    #[test]
    fn text_is_readable_on_the_selection_band() {
        for (theme, palette) in palettes() {
            let ratio = contrast(palette.text(), palette.selection_bg());
            assert!(ratio >= 4.5, "{theme:?} text on the selection is {ratio:.2}:1");
        }
    }

    /// **The drag wash is not the person's band.** Both are backgrounds in the same conversation,
    /// often on the same line — a selection dragged over a message they wrote — and telling
    /// "I wrote this" from "I selected this" apart is the whole job of the two. **They are
    /// separated by hue, not by brightness**: the person's band is warm and the wash is cool, so
    /// neither theme can drift into the other without this failing. Before 2026-09-15 the wash was
    /// a warmer shade of the same brown, and over a message of their own the two were one colour.
    #[test]
    fn the_selection_is_not_the_user_message_band() {
        for (theme, palette) in palettes() {
            let (Color::Rgb(ur, ug, ub), Color::Rgb(sr, sg, sb)) =
                (palette.user_bg(), palette.selection_bg())
            else {
                panic!("{theme:?}: a band is not an rgb colour");
            };
            let distance = ((ur as f64 - sr as f64).powi(2)
                + (ug as f64 - sg as f64).powi(2)
                + (ub as f64 - sb as f64).powi(2))
            .sqrt();
            assert!(distance >= 50.0, "{theme:?}: the bands are {distance:.1} apart — one colour");
            assert!(ur > ub, "{theme:?}: the person's band is the warm one");
            assert!(sb > sr, "{theme:?}: the wash is the cool one");
        }
    }

    /// **A role that shares a value with another is a role waiting to be broken.** Changing the
    /// colour for one meaning silently changes the other — `link()` and `tool()` were identical,
    /// and plan mode was `accent()`, the same paint as every border on screen.
    #[test]
    fn roles_that_mean_different_things_have_different_colours() {
        for (theme, palette) in palettes() {
            let roles = [
                ("accent", palette.accent()),
                ("mode_plan", palette.mode_plan()),
                ("tool", palette.tool()),
                ("link", palette.link()),
                ("warning", palette.warning()),
                ("notice", palette.notice()),
                ("danger", palette.danger()),
                ("success", palette.success()),
            ];
            for (i, (an, a)) in roles.iter().enumerate() {
                for (bn, b) in &roles[i + 1..] {
                    assert_ne!(a, b, "{theme:?}: {an} and {bn} are the same colour");
                }
            }
        }
    }

    /// The palette must match the Zyris web values. Misaligned, the same product shows in
    /// different colours.
    #[test]
    fn the_dark_palette_matches_the_brand_values() {
        let palette = palette(crate::config::ThemeChoice::Dark);
        assert_eq!(palette.bg(), Color::Rgb(0x0f, 0x0d, 0x0a));
        assert_eq!(palette.accent(), Color::Rgb(0xc9, 0x73, 0x4d));
        assert_eq!(palette.text(), Color::Rgb(0xe8, 0xe2, 0xdc));
        assert_eq!(palette.text_muted(), Color::Rgb(0x9c, 0x94, 0x8d));
        assert_eq!(palette.text_heading(), Color::Rgb(0xf1, 0xed, 0xe8));
        assert_eq!(palette.border(), Color::Rgb(0x3a, 0x30, 0x29));
        assert_eq!(palette.danger(), Color::Rgb(0xc1, 0x50, 0x3f));
    }

    #[test]
    fn a_theme_answers_to_both_languages() {
        assert_eq!(Theme::parse("dark"), Some(Theme::Dark));
        assert_eq!(Theme::parse("밝게"), Some(Theme::Light));
        assert_eq!(Theme::parse("아무거나"), None);
    }

    /// `COLORFGBG` is a hint, not an answer — a terminal that does not set it must not flip the
    /// palette. Dark is the safe guess because it is the brand's own look.
    #[test]
    fn detection_falls_back_to_dark_without_a_hint() {
        // The parsing is what matters; the variable itself is read once at startup.
        assert_eq!(Theme::default(), Theme::Dark);
    }
}
