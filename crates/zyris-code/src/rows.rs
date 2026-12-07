//! Lays items out into screen lines. **The single source of truth for the conversation screen.**
//!
//! What the widget draws, the scroll-window math, and the folded-card heights all use the same
//! `Vec<Line>` produced here. If the drawing code and the measuring code diverge, scrolling quietly drifts.

use std::collections::HashMap;

use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

use crate::markdown;
use crate::theme;
use crate::timeline::{Item, Part, Step};
use crate::tool_view::one_line;

/// Horizontal padding of the conversation.
///
/// **The markers use this padding.** `▌`·`│`·`●`·`▸` stand in the padding and the text starts inside
/// it — so the text is tidy while the markers visibly stick out.
pub const PAD: u16 = 2;

fn pad() -> Span<'static> {
    Span::styled(" ".repeat(PAD as usize), Style::default().fg(theme::text()))
}

/// The width text can actually use.
///
/// Only the left padding is subtracted — **the right padding is given by `transcript` shrinking the drawing area
/// itself**. Subtracting again here would double the gap on the right only.
fn body_width(width: u16) -> u16 {
    width.saturating_sub(PAD)
}

/// One node's fold state.
///
/// **The default is folded.** Reasoning is for skimming, not reading, and a wall of thinking must not
/// push away the screen the person came to for answers. **Even folded, the tool rows show** — only the reasoning
/// body is hidden. Hiding what was done would leave the person not knowing what the agent is up to.
/// Opening is done by the person with Ctrl+O.
///
/// **Topics open and fold with the run.** A topic renders open while the turn is working and folds
/// itself when the turn ends — so the person watches the sections form live, then is left with a
/// folded summary. That auto behaviour stops the moment the person touches the node: once
/// `user_touched` is set, only the person decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Fold {
    pub open: bool,
    /// Set when the person explicitly opened/closed this node. Auto-open/auto-fold then leaves it alone.
    pub user_touched: bool,
}

/// The kind of a foldable node.
///
/// **Cards and chips follow the run; tool rows never do.** A tool's detail is something the person
/// went looking for, so opening every one of them mid-run would bury the card in output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeKind {
    Card,
    Chip,
    Tool,
}

/// The open state rendering should actually show for `kind`. **The one place this rule lives** —
/// the cache's change detection and the renderer must agree, or the cache would think nothing
/// changed when the run ends and the screen would keep the run's shape forever.
fn effective_open(kind: NodeKind, f: &Fold, running: bool) -> bool {
    match kind {
        // **A card is open while it is being worked on and folds itself when it is done.** The
        // answer is no longer inside it — the agent speaking is what ends the card — so what is
        // left once it finishes is the working out, and a finished turn should leave a line
        // saying "Done", not a screenful of thoughts already read.
        NodeKind::Card => {
            if f.user_touched {
                f.open
            } else {
                running
            }
        }
        // **A chip's body stays folded until it is asked for, running or not.** What is worth
        // watching live is the subject and the tools under it; the reasoning itself is the
        // model talking itself round — "actually", "but wait" — and left open it fills the
        // screen with second thoughts while saying nothing about what is being done.
        NodeKind::Chip => f.open,
        NodeKind::Tool => f.open,
    }
}

fn fold_of(folds: &Folds, seq: i64) -> Fold {
    folds.get(&seq).copied().unwrap_or_default()
}

/// How many lines of a finished subagent's answer show before it is opened.
const SUBAGENT_LINES: usize = 3;

/// What a reasoning chip is called.
///
/// **The server's title wins.** `agent_runtime.rs` labels each block with a small model and updates
/// the event in place, so an untitled chip re-titles itself when that lands. Until then the first
/// sentence stands in — clipped at a sentence end where one is near, so the heading doesn't read
/// as a fragment.
fn chip_title(t: &crate::timeline::Think, lang: crate::lang::Lang) -> String {
    if let Some(title) = t.title.as_ref().filter(|s| !s.trim().is_empty()) {
        return title.clone();
    }
    let first = t
        .text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or_default()
        .trim_start_matches(['#', '-', '*', '•', '>', ' '])
        .trim();
    if first.is_empty() {
        return lang.thinking().to_string();
    }
    // **Prefer a sentence end inside the budget over a hard cut.** A title cut mid-word reads as
    // broken; a whole first sentence reads as a heading. Fullwidth stops are listed too — the
    // model writes Korean and Japanese with those.
    //
    // The first stop is not always the right one: reasoning that opens with "Great!" would give a
    // one-word heading that says nothing. So a break is only taken once there is enough of a
    // sentence to be worth reading, and the last one inside the budget wins.
    let mut cut = 0usize;
    let mut used = 0usize;
    // Walked by cluster and measured as drawn, like every other width here.
    for (i, g) in unicode_segmentation::UnicodeSegmentation::grapheme_indices(first, true) {
        used += markdown::display_width(g);
        if used > CHIP_TITLE_WIDTH {
            break;
        }
        if used >= CHIP_TITLE_FLOOR && matches!(g, "." | "!" | "?" | "。" | "！" | "？") {
            cut = i + g.len();
        }
    }
    if cut > 0 {
        return first[..cut].to_string();
    }
    markdown::truncate_to(first, CHIP_TITLE_WIDTH)
}

/// How wide a fallback chip title may get before it is cut.
const CHIP_TITLE_WIDTH: usize = 56;
/// How much of a sentence there must be before a stop is worth breaking at. Below this the
/// "heading" is an interjection — "Great!" — which says nothing about what follows.
const CHIP_TITLE_FLOOR: usize = 20;

pub type Folds = HashMap<i64, Fold>;

/// Which span of a tool row carries the status dot: the indent comes first, the dot second.
const DOT_SPAN: usize = 1;

/// What the turn is doing right now, as far as drawing is concerned.
///
/// **The breath is not in here, and that is the point.** It used to carry a quantised `pulse` that
/// `make` baked into the head's colour — which meant the animation only moved when a card was
/// rebuilt, and a card is rebuilt only when its *content* changes. A silent wait on a tool
/// therefore froze the head completely, and a streaming answer sampled the breath at whatever
/// phase each delta happened to land on. What breathes is now marked here and coloured at draw
/// time (`Made::breathing`, `widgets::transcript`), so it costs no rebuild at all and lands on
/// real time whenever the frame is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Turn {
    pub running: bool,
}

/// The rendered result. Along with the lines it gives **which line is the head of which work card**.
///
/// Folding a card by click requires knowing what a given screen line is, and the only place that knows
/// is here, where the lines are made. If the widget counted separately, it would drift from what's drawn.
#[derive(Debug, Default)]
pub struct Rendered {
    pub lines: Vec<Line<'static>>,
    /// **Where each line's own text starts**, one entry per line of `lines`: the layout's margin
    /// plus markdown's gutter, counted as each was drawn. A drag may not cover them — only the text
    /// (`selection::extract`).
    pub body: Vec<u16>,
    /// Row index → the seq of the card that clicking that row folds and unfolds.
    pub cards: HashMap<usize, i64>,
    /// The links on each line, in that line's display columns.
    pub links: Vec<Vec<crate::markdown::Link>>,
    /// `(row, span)` of everything drawn breathing — see [`Made::breathing`].
    pub breathing: Vec<(usize, usize)>,
}

impl Rendered {
    /// Plain text of each line. Used by selection extraction.
    pub fn plain(&self) -> Vec<String> {
        self.lines.iter().map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect()).collect()
    }
}

/// The question currently being answered. Only that card gets the cursor and checkmark.
pub struct Active<'a> {
    pub seq: i64,
    pub answering: &'a crate::question::Answering,
}

pub fn rows(items: &[Item], width: u16, folds: &Folds, lang: crate::lang::Lang) -> Rendered {
    rows_with(items, width, folds, None, lang, Turn::default())
}

/// Lays out all items at once. Used by tests and small screens.
///
/// Real drawing goes through `Cache` — as the conversation grows, this function rebuilds everything
/// every time and blows the frame budget.
pub fn rows_with(
    items: &[Item],
    width: u16,
    folds: &Folds,
    active: Option<Active<'_>>,
    lang: crate::lang::Lang,
    turn: Turn,
) -> Rendered {
    let mut cache = Cache::new();
    cache.layout(items, width, folds, active.map(|a| a.seq), turn, lang);
    let total = cache.total();
    Rendered {
        lines: cache.window(0, total),
        body: cache.window_body(0, total),
        cards: cache.cards().clone(),
        links: cache.window_links(0, total),
        breathing: cache.breathing().to_vec(),
    }
}

/// The result of rendering one item.
#[derive(Debug, Clone)]
struct Made {
    lines: Vec<Line<'static>>,
    /// **Where each line's own text begins**, parallel to `lines` — see [`text_start`]. The
    /// layout and the markdown renderer are the only things that know what they drew in a line's
    /// margin, so the selection is told rather than left to read it back off the characters.
    body: Vec<u16>,
    /// The links on each line, in that line's display columns. Parallel to `lines`.
    links: Vec<Vec<crate::markdown::Link>>,
    /// The lines that fold/unfold when clicked. (which line within this item, which seq).
    ///
    /// There's one work-card head, plus one per tool row inside it —
    /// **each tool unfolds separately.**
    heads: Vec<(usize, i64)>,
    /// `(which line within this item, which span within that line)` for every span whose colour
    /// breathes — the head of the card being worked on, and the dot of a tool still waiting.
    ///
    /// **Marked rather than coloured.** The colour is applied to the copies the window hands out
    /// (`widgets::transcript`), so the cached line keeps its full colour and the breath needs no
    /// rebuild — which is what makes it move while nothing else does.
    breathing: Vec<(usize, usize)>,
}

/// Every fold state that affects how this item is drawn. The cache comparison looks at this.
///
/// Looking only at the item's own would make the cache think "nothing changed" when one node
/// unfolds, and the screen would stay put. It carries the **effective** open (after the running-flag
/// rule) of the card's head plus every topic, subtopic and tool node, so both a manual fold and the
/// run ending invalidate the cache.
type Affecting = Vec<(i64, bool)>;

fn affecting(item: &Item, folds: &Folds, running: bool) -> Affecting {
    let at = |seq: i64, k: NodeKind| (seq, effective_open(k, &fold_of(folds, seq), running));
    if let Item::Subagent { seq, .. } = item {
        return vec![(*seq, fold_of(folds, *seq).open)];
    }
    let Item::Work { seq, parts, .. } = item else {
        // Nothing else folds; its own seq stands in so the vector is never empty.
        return vec![(item.seq(), true)];
    };
    let mut out = vec![at(*seq, NodeKind::Card)];
    for part in parts {
        match part {
            Part::Think(t) => out.push(at(t.seq, NodeKind::Chip)),
            // **A saying has nothing to fold and nothing to hide.** It is written out whole, so
            // there is no fold state of its own for the cache to watch.
            Part::Said(_) => {}
            Part::Step(s) => out.push(at(s.seq, NodeKind::Tool)),
        }
    }
    out
}

/// The card that is being worked on right now, if any.
///
/// **It is the last item, not merely the last card.** Once the agent has spoken, its answer stands
/// after the card and the card is finished — reading "the last `Work` in the list" would keep the
/// card it just closed open until a new one started.
///
/// **What stands after it without ending it is looked past**: a subagent's row and a line this
/// app said itself (`/jobs`, a long error) land after the card while the agent is still working
/// in it, and the card then read "Done", folded and stopped breathing mid-turn.
fn live_card(items: &[Item], running: bool) -> Option<i64> {
    let last =
        // **The "sending" row is not a turn's last word**: drawn under the card, it made the card
        // read `완료` while it was still working (2026-12-06 user report).
        items.iter().rev().find(|i| {
            !matches!(i, Item::Subagent { .. } | Item::System { .. } | Item::Pending { .. })
        });
    match last {
        Some(Item::Work { seq, .. }) if running => Some(*seq),
        _ => None,
    }
}

/// The seqs of everything that folds *inside* the card with this seq — its reasoning chips and its
/// tool rows. Empty for anything that is not a card, because nothing else has children.
///
/// **Used to forget what was open inside a card the person just closed.** Every node lives in one
/// flat `Folds` map, so closing a card left its children's entries behind and reopening it brought
/// back a tool somebody had opened several minutes and one collapse ago (reported 2026-08-18).
/// Closing something is how a person says they are finished with it, and what is inside it goes
/// with it.
pub fn inside(items: &[Item], card: i64) -> Vec<i64> {
    items
        .iter()
        .find_map(|item| match item {
            Item::Work { seq, parts, .. } if *seq == card => Some(
                parts
                    .iter()
                    .filter_map(|part| match part {
                        Part::Think(t) => Some(t.seq),
                        // A saying is never folded open or shut, so it holds no state to forget.
                        Part::Said(_) => None,
                        Part::Step(s) => Some(s.seq),
                    })
                    .collect(),
            ),
            _ => None,
        })
        .unwrap_or_default()
}

/// Where an item sits. `begin` is the start **including the separator blank line before it**.
#[derive(Debug, Clone, Copy)]
struct Slot {
    seq: i64,
    begin: usize,
    /// Whether a separator blank line precedes it. Only the first item lacks one.
    lead_blank: bool,
    len: usize,
}

impl Slot {
    fn end(&self) -> usize {
        self.begin + self.lead_blank as usize + self.len
    }
    /// The item's first real line.
    fn first_line(&self) -> usize {
        self.begin + self.lead_blank as usize
    }
}

/// Holds made lines per item and remakes **only what changed**.
///
/// It used to re-parse every item's markdown each frame. As the conversation grew, the cost rose
/// linearly, and around 16 turns one frame hit 1.7× the 20fps budget — the next frame stamped on top
/// before drawing finished, garbling text. `tests/perf.rs` measures those numbers.
#[derive(Debug, Default)]
pub struct Cache {
    width: u16,
    /// **The palette and the language the made lines were built in.** Both are baked into every
    /// span as it is made, and `/config` changes them through atomics without touching an item, so
    /// a width-only key kept the whole conversation in the old colours (dark text on a light
    /// background, 1.2:1) and the old words until each item happened to change.
    look: Option<(theme::Theme, crate::lang::Lang)>,
    made: HashMap<i64, (Item, Affecting, bool, Made)>,
    slots: Vec<Slot>,
    total: usize,
    cards: HashMap<usize, i64>,
    /// `(row, span)` of every span drawn breathing, in absolute line numbers.
    breathing: Vec<(usize, usize)>,
    /// The **effective** open state of every node that has a head, as it was last drawn.
    ///
    /// A click toggles from what is on screen, not from what is stored. A card with no fold state
    /// draws open while its stored `Fold` is `open: false`; flipping the stored value there set
    /// `open: true` and the card did not move.
    open: HashMap<i64, bool>,
    /// How many items were actually redrawn. Tests use this to confirm the cache really works.
    renders: u64,
    /// Everything the last [`Cache::layout_keyed`] was laid out from, so a frame where none of it
    /// moved can skip the walk entirely.
    last: Option<Key>,
}

/// What a layout is a function of: the timeline's build (`Timeline::rebuilds`), the width, the
/// folds, the question left out, whether the turn runs, and the palette and language.
type Key = (u64, u16, Folds, Option<i64>, bool, (theme::Theme, crate::lang::Lang));

impl Cache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn total(&self) -> usize {
        self.total
    }

    /// The effective open state of every node with a head, as last drawn.
    pub fn open_states(&self) -> &HashMap<i64, bool> {
        &self.open
    }

    pub fn cards(&self) -> &HashMap<usize, i64> {
        &self.cards
    }

    /// Every span whose colour breathes, in absolute `(row, span)`.
    ///
    /// **The one thing about the drawing that is not in the cached line.** The fade is applied to
    /// the copies `window` hands out, so a frame where only the breath moved rebuilds nothing —
    /// and, more to the point, the breath keeps moving on frames where nothing was rebuilt.
    pub fn breathing(&self) -> &[(usize, usize)] {
        &self.breathing
    }

    /// Where the item holding `line` stops — the line after its last.
    ///
    /// **What bounds a fold's reveal.** The head map only knows about things that fold, so a tool
    /// or a chip that is the last one in its card has no head after it, and a range that ran to
    /// "the next head" swallowed the agent's answer and everything under it. An item's own end is
    /// the real edge of what opening something inside it can have revealed.
    pub fn item_end(&self, line: usize) -> usize {
        self.slots.iter().find(|s| line < s.end()).map_or(self.total, |s| s.end())
    }

    pub fn renders(&self) -> u64 {
        self.renders
    }

    /// What the line at `line` belongs to: `(item seq, how far into that item)`.
    ///
    /// **This is what makes the viewport survive a relayout.** `Scroll.top` is an absolute index
    /// into a line list that `layout` rebuilds from scratch, so a width change (every wrap point
    /// moves) or a fold toggle above the viewport silently changes what that index points at —
    /// and always toward older text, since the clamp in `Scroll::on_content` can only move it
    /// down. Remembering the item instead means the same words stay under the eye.
    ///
    /// `None` when there is nothing laid out, or `line` is past the end.
    pub fn anchor_at(&self, line: usize) -> Option<(i64, usize)> {
        let slot = self.slots.iter().find(|s| line < s.end())?;
        // A line in the leading blank counts as the item's first line — the blank belongs to the
        // separation between items, not to either of them.
        Some((slot.seq, line.saturating_sub(slot.first_line())))
    }

    /// The stand-in anchor for `line`: `(the seq of the item before the one holding it, how far
    /// past that item's first line it is)`. `None` for the first item.
    ///
    /// **For when the item itself does not survive a relayout.** A streaming answer is given a
    /// fresh seq on every build, and an older saying is folded into the card before it, so the
    /// anchor's own seq can vanish — and the view then stayed on the old absolute line while the
    /// text moved. The item before it keeps its seq, and the same distance from its start lands on
    /// the same words in both cases.
    pub fn anchor_before(&self, line: usize) -> Option<(i64, usize)> {
        let at = self.slots.iter().position(|s| line < s.end())?;
        let before = self.slots.get(at.checked_sub(1)?)?;
        Some((before.seq, line.saturating_sub(before.first_line())))
    }

    /// Where [`Cache::anchor_before`]'s `(seq, offset)` sits now: the offset is taken as it is,
    /// past the item's end if need be, and only kept inside the whole layout.
    pub fn line_after(&self, seq: i64, offset: usize) -> Option<usize> {
        let slot = self.slots.iter().find(|s| s.seq == seq)?;
        Some((slot.first_line() + offset).min(self.total.saturating_sub(1)))
    }

    /// Where `(seq, offset)` sits now. The inverse of `anchor_at`, after a relayout.
    ///
    /// The offset is clamped to the item's current length: rewrapping narrower makes an item
    /// longer and wider makes it shorter, and an offset past the end would otherwise skip into
    /// the item below.
    pub fn line_of(&self, seq: i64, offset: usize) -> Option<usize> {
        let slot = self.slots.iter().find(|s| s.seq == seq)?;
        Some(slot.first_line() + offset.min(slot.len.saturating_sub(1)))
    }

    /// [`Cache::layout`], **skipped when nothing it reads has changed** since the last call. Says
    /// whether it laid anything out.
    ///
    /// Even with every item cached, a layout walks the whole conversation: an `Affecting` vector
    /// and a deep `Item` comparison per item, every frame — a breath step, a keystroke, a blink.
    /// `version` is the timeline's build count, which moves exactly when the items may have, so
    /// the rest of the key is cheap to compare. What is laid out is a function of the key, so a
    /// skipped frame draws exactly what the last one did.
    #[allow(clippy::too_many_arguments)]
    pub fn layout_keyed(
        &mut self,
        version: u64,
        items: &[Item],
        width: u16,
        folds: &Folds,
        skip: Option<i64>,
        turn: Turn,
        lang: crate::lang::Lang,
    ) -> bool {
        let look = (theme::current(), lang);
        if let Some((v, w, f, s, r, l)) = &self.last {
            if *v == version
                && *w == width
                && f == folds
                && *s == skip
                && *r == turn.running
                && *l == look
            {
                return false;
            }
        }
        self.layout(items, width, folds, skip, turn, lang);
        self.last = Some((version, width, folds.clone(), skip, turn.running, look));
        true
    }

    /// Decides which item lands on which line. Only redraws changed items.
    ///
    /// `skip` is the seq of the question currently being answered in the lower panel — drawing it again
    /// in the transcript would show the same question twice.
    pub fn layout(
        &mut self,
        items: &[Item],
        width: u16,
        folds: &Folds,
        skip: Option<i64>,
        turn: Turn,
        lang: crate::lang::Lang,
    ) {
        // Laid out from outside `layout_keyed`, so its key no longer says what is here.
        self.last = None;
        // A width change moves every wrap point, and a theme or language change repaints every
        // span. Throw it all away.
        let look = Some((theme::current(), lang));
        if self.width != width || self.look != look {
            self.width = width;
            self.look = look;
            self.made.clear();
        }
        self.slots.clear();
        self.cards.clear();
        self.breathing.clear();
        self.open.clear();

        // **Only one card is running: the one at the end.** Passing the turn's flag to every card
        // would re-open every card of the conversation the moment a new turn started.
        let live = live_card(items, turn.running);

        let mut pos = 0usize;
        for item in items {
            let seq = item.seq();
            if skip == Some(seq) {
                continue;
            }
            let turn = Turn { running: live == Some(seq) };
            // `affecting` is already exactly "(node, effective open)" for every node in this
            // item, so the click handler reads it from here rather than recomputing the rule.
            let now = affecting(item, folds, turn.running);
            self.open.extend(now.iter().copied());
            // **Whether it was running is part of what was drawn**: the head's words, its weight
            // and its breath all read it. A card whose fold a person had set kept its running
            // head — and went on breathing — after the turn ended, since nothing else changed.
            let fresh = match self.made.get(&seq) {
                Some((was, had, ran, _)) => was == item && *had == now && *ran == turn.running,
                None => false,
            };
            if !fresh {
                let made = make(item, width, folds, turn, lang);
                self.made.insert(seq, (item.clone(), now, turn.running, made));
                self.renders += 1;
            }
            let made = &self.made[&seq].3;
            let slot =
                Slot { seq, begin: pos, lead_blank: !self.slots.is_empty(), len: made.lines.len() };
            pos = slot.end();
            for (rel, at) in &made.heads {
                self.cards.insert(slot.first_line() + rel, *at);
            }
            for (rel, span) in &made.breathing {
                self.breathing.push((slot.first_line() + rel, *span));
            }
            self.slots.push(slot);
        }
        self.total = pos;

        // No reason to keep lines for items that have left the screen.
        if self.made.len() > self.slots.len() * 2 + 8 {
            let live: std::collections::HashSet<i64> = self.slots.iter().map(|s| s.seq).collect();
            self.made.retain(|seq, _| live.contains(seq));
        }
    }

    /// Produces only the lines in `[from, to)`. **Doing only what's visible is the point.**
    pub fn window(&self, from: usize, to: usize) -> Vec<Line<'static>> {
        let to = to.min(self.total);
        if from >= to {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(to - from);
        for slot in &self.slots {
            if slot.end() <= from {
                continue;
            }
            if slot.begin >= to {
                break;
            }
            let made = &self.made[&slot.seq].3;
            for i in slot.begin.max(from)..slot.end().min(to) {
                let inner = i - slot.begin;
                out.push(match (slot.lead_blank, inner) {
                    (true, 0) => blank(),
                    (true, n) => made.lines[n - 1].clone(),
                    (false, n) => made.lines[n].clone(),
                });
            }
        }
        out
    }

    /// The links on the lines `window` returns, in the same order. The blank separator
    /// line between items has no links — the drawing side wraps link cells in OSC 8
    /// (Ctrl+click) using these, so they must match `window` line for line.
    pub fn window_links(&self, from: usize, to: usize) -> Vec<Vec<crate::markdown::Link>> {
        let to = to.min(self.total);
        if from >= to {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(to - from);
        for slot in &self.slots {
            if slot.end() <= from {
                continue;
            }
            if slot.begin >= to {
                break;
            }
            let made = &self.made[&slot.seq].3;
            for i in slot.begin.max(from)..slot.end().min(to) {
                let inner = i - slot.begin;
                out.push(match (slot.lead_blank, inner) {
                    (true, 0) => Vec::new(),
                    (true, n) => made.links[n - 1].clone(),
                    (false, n) => made.links[n].clone(),
                });
            }
        }
        out
    }

    /// Where the text of each line `window` returns starts, in the same order.
    ///
    /// **Parallel to `window`**, and read by the selection: a highlight may not cover what the
    /// screen drew in a line's margin. The blank separator between items has no text at all, so it
    /// reports zero.
    pub fn window_body(&self, from: usize, to: usize) -> Vec<u16> {
        let to = to.min(self.total);
        if from >= to {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(to - from);
        for slot in &self.slots {
            if slot.end() <= from {
                continue;
            }
            if slot.begin >= to {
                break;
            }
            let made = &self.made[&slot.seq].3;
            for i in slot.begin.max(from)..slot.end().min(to) {
                let inner = i - slot.begin;
                out.push(match (slot.lead_blank, inner) {
                    (true, 0) => 0,
                    (true, n) => made.body[n - 1],
                    (false, n) => made.body[n],
                });
            }
        }
        out
    }

    /// Plain text of all lines. **Only called when copying a selection** — never per frame.
    pub fn plain(&self) -> Vec<String> {
        self.window(0, self.total)
            .iter()
            .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }
}

/// The margin the layout drew plus what the renderer drew at the head of a line: **where the
/// line's own text starts.** This is what a drag may not cover (`selection::extract`), and it is
/// counted rather than guessed — `own` is the width of the spans this file pushed before handing
/// the line to markdown, and `prefix` is markdown's own gutter (a code block's rule, the margin a
/// wrapped line hangs under). Reading the margin back out of the drawn characters cannot tell a
/// renderer's indent from text somebody indented by hand (2026-09-15 report).
fn text_start(own: usize, prefix: &[u16], line: usize) -> u16 {
    (own + prefix.get(line).copied().unwrap_or(0) as usize) as u16
}

/// The person's bar and the space after it, in columns.
const USER_BAR_W: usize = 2;

fn blank() -> Line<'static> {
    Line::from(Span::styled("", Style::default().fg(theme::text())))
}

/// Lays one item out into lines. This is the only place markdown is parsed.
///
/// Alongside the lines it records the links on each line (shifted by the marker prefix), so the
/// drawing side can wrap link cells in OSC 8 — Ctrl+click then opens them. `links` is kept in
/// lockstep with `out`: **every** line pushed must push a link entry, empty unless the line's
/// text came from a link.
fn make(item: &Item, width: u16, folds: &Folds, turn: Turn, lang: crate::lang::Lang) -> Made {
    let Turn { running } = turn;
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut links: Vec<Vec<crate::markdown::Link>> = Vec::new();
    // Where each line's own text starts, pushed in lockstep with `out` (see [`text_start`]).
    let mut body: Vec<u16> = Vec::new();
    let mut heads: Vec<(usize, i64)> = Vec::new();
    let mut breathing: Vec<(usize, usize)> = Vec::new();
    match item {
        Item::User { text, .. } => {
            // **The person's own words, and nothing read into them.** An answer to a question does
            // not reach here at all — the timeline lays it under the question that asked it
            // (`Item::Question::answer`), so what arrives as this item is something they typed.
            //
            // **Drawn as typed, not read as markdown.** Parsed line by line, a blank line vanished,
            // `# note` became a heading without its `#`, `*args` lost its star, `<T>` was dropped
            // as HTML and a fence alone drew an empty box — the echo no longer matched what was
            // sent. Each line is wrapped as it stands, hanging under its own indent (their
            // indentation is theirs, and stays inside what a drag copies); tabs become spaces
            // because the screen draws a tab as nothing.
            let words = Style::default().fg(theme::text());
            for raw in text.lines() {
                let raw = crate::wrap::expand_tabs(raw).into_owned();
                let parts = crate::wrap::line(
                    Line::from(Span::styled(raw, words)),
                    body_width(width) as usize,
                );
                for (li, line) in parts.into_iter().enumerate() {
                    // **The bar stands on every line.** Set only on the first line, the second line
                    // onward wouldn't be distinguishable from the message before it — the longer
                    // the message, the longer that stretch.
                    let mut spans = vec![Span::styled("▌ ", Style::default().fg(theme::accent()))];
                    // A wrapped line opens with the hang the wrap drew, which is margin, not text.
                    let hang = match li {
                        0 => 0,
                        _ => line
                            .spans
                            .iter()
                            .flat_map(|s| s.content.chars())
                            .take_while(|c| *c == ' ')
                            .count(),
                    };
                    spans.extend(line.spans);
                    // **The background rides on the line, not the spans.** Painted on a span it
                    // breaks at glyph widths into blotches, and padding with spaces to fill the
                    // width lets those spaces travel through `plain()` into the clipboard.
                    // Stretching to the screen width is done where it draws
                    // (`widgets::transcript::stretch`).
                    out.push(Line::from(spans).style(Style::default().bg(theme::user_bg())));
                    links.push(Vec::new());
                    body.push((USER_BAR_W + hang) as u16);
                }
            }
        }
        Item::Agent { text, .. } => {
            // The body starts inside the padding. The lines carrying markers and the text must stand in the same
            // column for the eye's comfort — only markers come out beyond the padding.
            //
            // **The marker goes on the first line only.** On every line it reads like a blockquote, and since an answer is
            // the longest chunk in the conversation, that effect would cover the screen. With no marker at all,
            // only the answer lacks a sign — not "clean by default" but simply undifferentiated.
            let rendered = markdown::render_rich(text, body_width(width));
            let md = rendered.prefix.clone();
            for (i, line) in rendered.lines.into_iter().enumerate() {
                let mut spans = match i {
                    0 => vec![Span::styled("◆ ", Style::default().fg(theme::accent()))],
                    _ => vec![pad()],
                };
                let prefix_w =
                    spans.iter().map(|s| markdown::display_width(&s.content)).sum::<usize>();
                spans.extend(line.spans);
                out.push(Line::from(spans));
                links.push(shift_links(&rendered.links[i], prefix_w));
                body.push(text_start(prefix_w, &md, i));
            }
        }
        // **An error wraps, line by line, under its dot.** It was one line holding the whole
        // message: a stack trace or a JSON error body was cut at the right edge, and its line
        // breaks — which the screen draws as nothing — fused the words either side. What explains
        // the failure is the part that was lost.
        Item::Error { message, .. } => {
            let red = Style::default().fg(theme::danger());
            let text = crate::wrap::expand_tabs(message);
            // An empty message still leaves its dot: something failed.
            let lines: Vec<&str> = if text.is_empty() { vec![""] } else { text.lines().collect() };
            for (i, raw) in lines.into_iter().enumerate() {
                let mark = if i == 0 { "● " } else { "  " };
                let line =
                    Line::from(vec![Span::styled(mark, red), Span::styled(raw.to_string(), red)]);
                for part in crate::wrap::line(line, width as usize) {
                    out.push(part);
                    links.push(Vec::new());
                    // The marker (or the hang under it) and the space after it.
                    body.push(2);
                }
            }
        }
        // The question being answered doesn't come here — `layout` filters it out.
        Item::Question { steps, answered, answer, .. } => {
            let (rows, bodies) = question_rows(steps, *answered, answer.as_deref(), width, lang);
            let n = rows.len();
            out.extend(rows);
            links.extend(std::iter::repeat_with(Vec::new).take(n));
            body.extend(bodies);
        }
        // **A message on its way**, until anything of its turn comes back: the dot breathes, the
        // way a running card's head does.
        Item::Pending { text, .. } => {
            breathing.push((out.len(), 0));
            out.push(Line::from(vec![
                Span::styled("● ", Style::default().fg(theme::accent())),
                Span::styled(text.clone(), theme::muted()),
            ]));
            links.push(Vec::new());
            body.push(2);
        }
        // The welcome banner: the mark in the accent colour, each line of `text` beside it.
        Item::Banner { text, .. } => {
            const MARK: [&str; 4] = ["       ▟▛▄ ", "       █   ", "▗▄▄▟████▘  ", "   ▘▘ ▝▝   "];
            let room = (width as usize).saturating_sub(markdown::display_width(MARK[0]));
            let mut said = text.lines();
            for (i, mark) in MARK.iter().enumerate() {
                let style = if i == 0 {
                    Style::default().add_modifier(Modifier::BOLD)
                } else {
                    theme::muted()
                };
                out.push(Line::from(vec![
                    Span::styled(*mark, Style::default().fg(theme::accent())),
                    Span::styled(markdown::truncate_to(said.next().unwrap_or(""), room), style),
                ]));
                links.push(Vec::new());
                body.push(0);
            }
        }
        // What the app said. It's a third voice that is neither person nor agent, so it gets its own marker.
        Item::System { text, .. } => {
            let rendered = markdown::render_rich(text, body_width(width));
            let md = rendered.prefix.clone();
            for (i, line) in rendered.lines.into_iter().enumerate() {
                let mut spans =
                    vec![Span::styled(if i == 0 { "◈ " } else { "  " }, theme::muted())];
                let prefix_w =
                    spans.iter().map(|s| markdown::display_width(&s.content)).sum::<usize>();
                spans.extend(line.spans);
                out.push(Line::from(spans));
                links.push(shift_links(&rendered.links[i], prefix_w));
                body.push(text_start(prefix_w, &md, i));
            }
        }
        // **A subagent's answer is a report, not a footnote.**
        //
        // The whole row used to be one grey line — marker, words and sentence all in
        // `text_muted` — and neither what had come back nor whether the thing was still going
        // could be read off it (2026-09-18, issue #32). It wears a head of its own now, in the
        // accent colour, and the sentence under it is ordinary text: the one thing on this row
        // worth reading.
        Item::Subagent { seq, status, summary, .. } => {
            // **The head says which of the three it is**, because the same event arrives when the
            // subagent starts and again, updated in place, when it ends: without the status the row
            // read the same while the subagent was still working as it did once it was done
            // (issue #32, 2026-09-18).
            let (colour, word) = match status {
                crate::event::SubagentStatus::Running => (theme::accent(), lang.subagent_running()),
                crate::event::SubagentStatus::Completed => (theme::success(), lang.subagent_done()),
                crate::event::SubagentStatus::Failed => (theme::danger(), lang.subagent_failed()),
            };
            // The sentence is markdown like every other sentence the agent writes: a subagent
            // that hands back a list or a code span must not show the raw `**` for it.
            let rendered = markdown::render_rich(summary, body_width(width).saturating_sub(2));
            // **A finished answer shows its first lines and opens on a click** (user decision,
            // 2026-12-05): a long report pushed the turn's own answer off the screen. One still
            // running is a line of progress and is shown as it is.
            let folds_away = *status != crate::event::SubagentStatus::Running
                && rendered.lines.len() > SUBAGENT_LINES;
            let open = fold_of(folds, *seq).open;
            let shown = if folds_away && !open { SUBAGENT_LINES } else { rendered.lines.len() };
            let first = out.len();
            // **While it works, its head breathes** (user decision, 2026-12-05: orange and
            // blinking), the way a running card's does.
            if *status == crate::event::SubagentStatus::Running {
                breathing.push((out.len(), 0));
                breathing.push((out.len(), 1));
            }
            out.push(Line::from(vec![
                Span::styled("└ ", Style::default().fg(colour)),
                Span::styled(
                    format!("{}  ∙  {word}", lang.subagent_head()),
                    Style::default().fg(colour).add_modifier(Modifier::BOLD),
                ),
                Span::styled(
                    match (folds_away, open) {
                        (false, _) => "",
                        (true, false) => "  ▸",
                        (true, true) => "  ▾",
                    },
                    theme::muted(),
                ),
            ]));
            links.push(Vec::new());
            body.push(2);
            let md = rendered.prefix.clone();
            for (li, line) in rendered.lines.into_iter().enumerate().take(shown) {
                let mut spans = vec![pad(), pad()];
                let prefix_w =
                    spans.iter().map(|s| markdown::display_width(&s.content)).sum::<usize>();
                spans.extend(line.spans);
                if li + 1 == shown && shown < rendered.links.len() {
                    spans.push(Span::styled(" …", theme::muted()));
                }
                out.push(Line::from(spans));
                links.push(shift_links(&rendered.links[li], prefix_w));
                body.push(text_start(prefix_w, &md, li));
            }
            // Every line of it is the fold's target, the cut-off text most of all.
            if folds_away {
                heads.extend((first..out.len()).map(|line| (line, *seq)));
            }
        }
        // **What a run came to, in the agent's own words.** A row of the conversation — the same
        // head the card used to draw, without taking the input's spot and without a key to press.
        // Nothing is cut: the timeline scrolls, and the sentence is the point.
        Item::Report { ok, summary, .. } => {
            let colour = if *ok { theme::success() } else { theme::danger() };
            out.push(Line::from(vec![
                Span::styled("◆ ", Style::default().fg(colour)),
                Span::styled(
                    lang.report_head(*ok),
                    Style::default().fg(colour).add_modifier(Modifier::BOLD),
                ),
            ]));
            links.push(Vec::new());
            body.push(2);
            let rendered = markdown::render_rich(summary, body_width(width).saturating_sub(2));
            let md = rendered.prefix.clone();
            for (li, line) in rendered.lines.into_iter().enumerate() {
                let mut spans = vec![pad(), pad()];
                let prefix_w =
                    spans.iter().map(|s| markdown::display_width(&s.content)).sum::<usize>();
                spans.extend(line.spans);
                out.push(Line::from(spans));
                links.push(shift_links(&rendered.links[li], prefix_w));
                body.push(text_start(prefix_w, &md, li));
            }
        }
        Item::Work { seq, title, parts, stopped } => {
            // ── Card head ────────────────────────────────────────────────────────────────────
            // The run's title, the whole card's tool count, and everything it changed. It folds
            // the card away entirely, so it carries a marker of its own.
            let card_open = effective_open(NodeKind::Card, &fold_of(folds, *seq), running);
            // **The head says where the work stands, not what it was called.** While the run goes
            // it carries the server's latest `work_summary` — the line that keeps rewriting itself
            // to say what is happening — and once the agent has spoken it is simply done. Holding
            // the last title there would leave a stale "writing the report" above a finished turn.
            //
            // **A run somebody stopped is not done** (`Item::Work::stopped`), and this head over
            // the reasoning it was cut in is the one line that would tell them it finished. It ends
            // the same way on the wire as a turn that ran its course, so the server is not the one
            // that can say so.
            let head = match (running, title.is_empty(), *stopped) {
                // Stopped first: a run a person cut is not one that finished, and it is the only
                // one of the four that is about what happened to the run rather than to the title.
                (false, _, true) => lang.run_stopped(),
                (false, _, false) => lang.run_done(),
                (true, true, _) => lang.thinking(),
                (true, false, _) => title.as_str(),
            };
            let steps = || {
                parts.iter().filter_map(|p| match p {
                    Part::Step(s) => Some(s),
                    _ => None,
                })
            };
            let total = steps().count();
            let (add, rem) = steps().fold((0, 0), |(a, r), s| (a + s.counts().0, r + s.counts().1));
            // **`✻`, not `◆`.** `◆` is what an answer wears, and the head is the opposite of an
            // answer — it is the working out gathered behind one line. A chevron won't do either:
            // it is exactly what the reasoning chips under it use, and the head stopped reading as
            // the thing they hang from. The fold marker goes on the end, where the tool rows put
            // theirs.
            let mut tail: Vec<Span<'static>> = Vec::new();
            if total > 0 {
                tail.push(Span::styled(format!("  ∙  {}", lang.tool_count(total)), theme::muted()));
            }
            if add + rem > 0 {
                tail.extend(counts(add, rem));
            }
            tail.push(Span::styled(
                if card_open { "  ▾" } else { "  ▸" },
                Style::default().fg(theme::subtle()),
            ));
            // **The title gives way, not the counts and the marker.** It is the server's latest
            // `work_summary`, of any length and possibly several lines; drawn whole it ran past
            // the edge and took the fold marker with it. Folded to one line and cut with `…` to
            // what the rest of the row leaves.
            let tail_w: usize = tail.iter().map(|s| markdown::display_width(&s.content)).sum();
            let head = markdown::truncate_to(
                &one_line(head),
                (width as usize).saturating_sub(2 + tail_w).max(1),
            );
            let mut card = vec![Span::styled("✻ ", Style::default().fg(theme::topic()))];
            // **The head breathes as one thing, and it is coloured elsewhere.** The whole title
            // fades toward the background and back — the page this is modelled on does the same
            // to its "Thinking…" (`zyris-pulse`), and a bright crest travelling through the
            // letters was rebuilt spans on every frame it moved. It is written here at full
            // colour and marked: the fade lands on the drawn copy, so it moves on a frame where
            // nothing else did. Only while the run goes — a finished card whose title kept
            // moving would say it still is.
            if running {
                card.push(Span::styled(head, Style::default().fg(theme::text_heading())));
                breathing.push((out.len(), card.len() - 1));
            } else {
                card.push(Span::styled(head, theme::heading()));
            }
            card.extend(tail);
            heads.push((out.len(), *seq));
            out.push(Line::from(card));
            links.push(Vec::new());
            body.push(2);
            if !card_open {
                return Made { lines: out, links, body, heads, breathing };
            }

            // ── Children, in arrival order ───────────────────────────────────────────────────
            // Reasoning chips and tool rows stand at **the same level**. The order they arrived in
            // is what says "thought this, then did that"; regrouping them would lose it.
            for part in parts {
                match part {
                    Part::Think(t) => {
                        let open = effective_open(NodeKind::Chip, &fold_of(folds, t.seq), running);
                        let title = chip_title(t, lang);
                        // **The title alone.** A chip used to carry the tools that ran under it
                        // and what they changed, but the tool rows are right there below it
                        // saying the same thing — and the card head already totals the run
                        // (decided with the user, 2026-08-11).
                        let mut spans = vec![
                            pad(),
                            Span::styled(
                                if open { "▾ " } else { "▸ " },
                                Style::default().fg(theme::topic()),
                            ),
                        ];
                        // The chip's own margin is the padding and the fold marker.
                        let own = spans
                            .iter()
                            .map(|s| markdown::display_width(&s.content))
                            .sum::<usize>();
                        // Not bold: the card head is the heading, and a chip is one step down.
                        // A server title is any length and may hold line breaks, so it is folded
                        // to one line and cut to the row with a mark rather than at the edge.
                        let shown = markdown::truncate_to(
                            &one_line(&title),
                            (width as usize).saturating_sub(own).max(1),
                        );
                        spans.push(Span::styled(shown, Style::default().fg(theme::topic())));
                        heads.push((out.len(), t.seq));
                        out.push(Line::from(spans));
                        links.push(Vec::new());
                        body.push(own as u16);
                        // **The body is only drawn when it says more than the title.** With no
                        // server title, one short sentence of reasoning becomes both, and the
                        // chip printed the same line twice.
                        let body_text = t.text.trim();
                        if !open || body_text.is_empty() || body_text == title {
                            continue;
                        }
                        // The reasoning body, dim so the answer beside it keeps the eye. Its margin
                        // is two pads and the rule — four columns past the body's own start.
                        let rendered =
                            markdown::render_rich(&t.text, body_width(width).saturating_sub(4));
                        let md = rendered.prefix.clone();
                        for (li, line) in rendered.lines.into_iter().enumerate() {
                            let mut spans = vec![
                                pad(),
                                pad(),
                                Span::styled("┊ ", Style::default().fg(theme::border_light())),
                            ];
                            let prefix_w = spans
                                .iter()
                                .map(|s| markdown::display_width(&s.content))
                                .sum::<usize>();
                            spans.extend(line.spans.into_iter().map(|s| {
                                Span::styled(s.content.to_string(), s.style.fg(theme::text_muted()))
                            }));
                            out.push(Line::from(spans));
                            links.push(shift_links(&rendered.links[li], prefix_w));
                            body.push(text_start(prefix_w, &md, li));
                        }
                    }
                    Part::Said(t) => {
                        // **Something the agent said, written out.** It sits inside the working,
                        // because that is where the work that produced it is — but it is not a chip
                        // and it is not dimmed like the reasoning: opening the card is enough to
                        // read the sentence, and it keeps the colour of words addressed to the
                        // person. `◆` is this app's mark for the agent's own words, so it is never
                        // taken for one more thought.
                        //
                        // **Nothing about it folds.** As a chip with a chevron of its own it was a
                        // heading the person had to open a second time to find the sentence under
                        // it (2026-09-13 user report).
                        let rendered =
                            markdown::render_rich(&t.text, body_width(width).saturating_sub(2));
                        let md = rendered.prefix.clone();
                        for (li, line) in rendered.lines.into_iter().enumerate() {
                            let mut spans = vec![
                                pad(),
                                Span::styled(
                                    if li == 0 { "◆ " } else { "  " },
                                    Style::default().fg(theme::accent()),
                                ),
                            ];
                            let prefix_w = spans
                                .iter()
                                .map(|s| markdown::display_width(&s.content))
                                .sum::<usize>();
                            spans.extend(line.spans);
                            out.push(Line::from(spans));
                            links.push(shift_links(&rendered.links[li], prefix_w));
                            body.push(text_start(prefix_w, &md, li));
                        }
                    }
                    Part::Step(step) => {
                        let open = effective_open(NodeKind::Tool, &fold_of(folds, step.seq), false);
                        let (rows, bodies, clickable, waiting) = tool_row(step, open, width, lang);
                        // The dot sits on the row's first line, right after the indent.
                        if waiting {
                            breathing.push((out.len(), DOT_SPAN));
                        }
                        if clickable {
                            heads.push((out.len(), step.seq));
                        }
                        links.extend(std::iter::repeat_with(Vec::new).take(rows.len()));
                        body.extend(bodies);
                        out.extend(rows);
                    }
                }
            }
        }
    }
    Made { lines: out, links, body, heads, breathing }
}

/// One tool row: the status dot, the short name, what it was run against, how much it changed,
/// and — when the person opened it — its detail.
///
/// **An opened row is a box under it** (user decision, 2026-12-05): the row stays the line it is
/// folded, and the box below names each section in a border — the first in the top edge
/// (`┌─ 인자 ─┐`), the next on a rule (`├─ 결과 ─┤`) — with a blank by each wall, and the bottom
/// edge closes it. Not the row in the top edge: then the first section's name sat inside, unlike
/// the second's.
/// The rows inside carry `selection::BOXED`, so a copy takes the words and not the walls.
///
/// Returns the row's lines and where their text starts, and whether the row is a fold target — a
/// tool with nothing to expand does nothing when pressed, so it must not look pressable.
fn tool_row(
    step: &Step,
    open: bool,
    width: u16,
    lang: crate::lang::Lang,
) -> (Vec<Line<'static>>, Vec<u16>, bool, bool) {
    use crate::selection::BOXED;
    use crate::tool_view::{Detail, ToolState};
    let mut out: Vec<Line<'static>> = Vec::new();
    let mut body: Vec<u16> = Vec::new();
    let can_open = !matches!(step.detail, Detail::None);
    let boxed = open && can_open;
    // **The dot reads the call, not the turn.** Waiting is yellow and breathes, a failure is red, a
    // return is green. Painting "the last tool of a running turn" yellow instead would call every
    // other in-flight call finished.
    let dot = match step.state {
        ToolState::Failed => Span::styled("● ", Style::default().fg(theme::danger())),
        ToolState::Ok => Span::styled("● ", Style::default().fg(theme::success())),
        // Written at full colour and reported as breathing; the fade is applied to the drawn copy.
        ToolState::Pending => Span::styled("● ", Style::default().fg(theme::warning())),
    };
    let waiting = matches!(step.state, ToolState::Pending);
    // The wall's colour: red when the call failed, so a failure shows without reading a word.
    let wall = Style::default().fg(match step.state {
        ToolState::Failed => theme::danger(),
        _ => theme::border_light(),
    });
    // **The row's own margin is the padding and the dot**, and it is the same on every tool row.
    let mut head = vec![pad(), dot];
    let own = head.iter().map(|s| markdown::display_width(&s.content)).sum::<usize>();
    head.push(Span::styled(
        step.name.clone(),
        Style::default().fg(theme::tool()).add_modifier(Modifier::BOLD),
    ));
    let mut tail = Vec::new();
    let (add, rem) = step.counts();
    if add + rem > 0 {
        tail.extend(counts(add, rem));
    }
    tail.push(Span::styled(
        match (can_open, open) {
            (false, _) => "",
            (true, false) => "  ▸",
            (true, true) => "  ▾",
        },
        Style::default().fg(theme::subtle()),
    ));
    // **The action gives way to the counts and the fold marker.** They stood after it, so a long
    // command or a deep path pushed them past the edge: the row stopped looking openable and what
    // it changed could not be read. The action is cut to what the row leaves, in columns.
    let used: usize =
        head.iter().chain(&tail).map(|s| markdown::display_width(&s.content)).sum::<usize>() + 2;
    let room = (width as usize).saturating_sub(used);
    if !step.action.is_empty() && room >= 2 {
        head.push(Span::styled(
            format!("  {}", markdown::truncate_to(&step.action, room)),
            Style::default().fg(theme::tool_arg()),
        ));
    }
    head.extend(tail);
    out.push(Line::from(head));
    body.push(own as u16);
    if !boxed {
        return (out, body, can_open, waiting);
    }

    // ── The box ──────────────────────────────────────────────────────────────────────────────
    let w = body_width(width) as usize;
    let inner = w.saturating_sub(4).max(1);
    let rule = |mut label: Vec<Span<'static>>, left: &'static str, right: &'static str| {
        // A name wider than the edge is cut with a mark, keeping its colour.
        let room = w.saturating_sub(markdown::display_width(left) + 3);
        let text: String = label.iter().map(|s| s.content.as_ref()).collect();
        if markdown::display_width(&text) > room {
            let style = label.first().map(|s| s.style).unwrap_or_default();
            label = vec![Span::styled(markdown::truncate_to(&text, room.max(1)), style)];
        }
        let used: usize = label.iter().map(|s| markdown::display_width(&s.content)).sum();
        let mut spans = vec![pad(), Span::styled(left, wall)];
        spans.extend(label);
        let fill = w.saturating_sub(used + markdown::display_width(left) + 2).max(1);
        spans.push(Span::styled(format!(" {}{right}", "─".repeat(fill)), wall));
        Line::from(spans)
    };
    let rows = detail_lines(&step.detail, inner, step.state, lang);
    // A detail with no section names (a diff) still gets its top edge, unnamed.
    if !matches!(rows.first(), Some(Row::Head(_))) {
        out.push(Line::from(vec![
            pad(),
            Span::styled(format!("┌{}┐", "─".repeat(w.saturating_sub(2))), wall),
        ]));
        body.push(PAD | BOXED);
    }
    for (i, row) in rows.into_iter().enumerate() {
        match row {
            Row::Head(label) => {
                let (left, right) = if i == 0 { ("┌─ ", "┐") } else { ("├─ ", "┤") };
                out.push(rule(label, left, right));
                body.push((PAD + 3) | BOXED);
            }
            Row::Text(spans) => {
                for line in crate::wrap::line(Line::from(spans), inner) {
                    let used: usize =
                        line.spans.iter().map(|s| markdown::display_width(&s.content)).sum();
                    let mut spans = vec![pad(), Span::styled("│ ", wall)];
                    spans.extend(line.spans);
                    spans.push(Span::raw(" ".repeat(inner.saturating_sub(used))));
                    spans.push(Span::styled(" │", wall));
                    out.push(Line::from(spans));
                    body.push((PAD + 2) | BOXED);
                }
            }
        }
    }
    out.push(Line::from(vec![
        pad(),
        Span::styled(format!("└{}┘", "─".repeat(w.saturating_sub(2))), wall),
    ]));
    body.push(PAD | BOXED);
    (out, body, can_open, waiting)
}

/// One line inside an opened tool's box: a section's name, or its text.
#[derive(Debug)]
enum Row {
    /// Drawn in the border that opens a section: the top edge, or a rule (`├─ 결과 ─┤`).
    Head(Vec<Span<'static>>),
    Text(Vec<Span<'static>>),
}

/// An opened tool row's detail, `inner` columns wide. **Per shape, not one flat dump** — a shell
/// log, a diff and a match list are read three different ways, and a JSON dump of any of them is
/// read none.
fn detail_lines(
    detail: &crate::tool_view::Detail,
    inner: usize,
    state: crate::tool_view::ToolState,
    lang: crate::lang::Lang,
) -> Vec<Row> {
    use crate::tool_view::{Detail, ToolState};
    let failed = state == ToolState::Failed;
    let inner = inner.max(1);
    let mut out: Vec<Row> = Vec::new();
    let head = |text: String, colour: ratatui::style::Color| {
        Row::Head(vec![Span::styled(
            text,
            Style::default().fg(colour).add_modifier(Modifier::BOLD),
        )])
    };
    let plain = |text: &str, colour: ratatui::style::Color| {
        // By column only: tool output is raw text, never markdown.
        crate::wrap::columns(text, inner)
            .into_iter()
            .map(|l| Row::Text(vec![Span::styled(l, Style::default().fg(colour))]))
            .collect::<Vec<_>>()
    };
    let note = |text: &str| Row::Text(vec![Span::styled(text.to_string(), theme::muted())]);

    match detail {
        Detail::None => {}
        // Only the diff is shown. The same content as JSON beside it would double the height and
        // the diff is what gets read.
        Detail::Diff(d) => {
            for line in &d.lines {
                out.push(Row::Text(diff_line(line, inner, lang).spans));
            }
        }
        Detail::Exec { exit, unreported, timed_out, out: stdout, err } => {
            // The headline first: whether it finished, and how. A quiet success still says so —
            // an empty detail reads as a broken tool.
            let (label, colour) = if *timed_out {
                (lang.detail_timed_out().to_string(), theme::danger())
            } else if *unreported {
                (lang.detail_no_exit().to_string(), theme::danger())
            } else {
                match exit {
                    Some(0) | None => (lang.detail_ok().to_string(), theme::success()),
                    Some(c) => (lang.detail_exit_code(*c), theme::danger()),
                }
            };
            out.push(head(label, colour));
            if stdout.trim().is_empty() && err.trim().is_empty() {
                out.push(note(lang.detail_no_output()));
            }
            out.extend(plain(stdout.trim_end(), theme::text()));
            if !err.trim().is_empty() {
                out.push(head("stderr".to_string(), theme::danger()));
                out.extend(plain(err.trim_end(), theme::danger()));
            }
        }
        Detail::Hits { scanned, hits, truncated } => {
            out.push(head(lang.detail_hits(hits.len(), *scanned), theme::accent()));
            for h in hits {
                // `path:line` first, then the matched text — the eye scans down the left column.
                // Both are cut to the row: a deep path used to run past the edge whole. When the
                // path leaves too little beside it, the text takes a row of its own.
                let place = markdown::truncate_to(&format!("{}:{}", h.path, h.line), inner);
                let place_style = Style::default().fg(theme::tool_arg());
                let room = inner.saturating_sub(markdown::display_width(&place) + 2);
                if room >= 8 {
                    out.push(Row::Text(vec![
                        Span::styled(place, place_style),
                        Span::styled(
                            format!("  {}", markdown::truncate_to(&h.text, room)),
                            theme::muted(),
                        ),
                    ]));
                } else {
                    out.push(Row::Text(vec![Span::styled(place, place_style)]));
                    out.push(note(&markdown::truncate_to(&h.text, inner)));
                }
            }
            if *truncated {
                out.push(note(lang.detail_truncated()));
            }
        }
        Detail::Paths { paths, truncated } => {
            out.push(head(lang.detail_found(paths.len()), theme::accent()));
            for p in paths {
                out.push(Row::Text(vec![Span::styled(
                    markdown::truncate_to(p, inner),
                    Style::default().fg(theme::tool_arg()),
                )]));
            }
            if *truncated {
                out.push(note(lang.detail_truncated()));
            }
        }
        Detail::Body { label, text } => {
            if !label.is_empty() {
                out.push(head(label.clone(), theme::accent()));
            }
            out.extend(plain(text, theme::text()));
        }
        // **Laid out as fields, never as raw JSON** (user decision, 2026-12-05): a bold key, its
        // value beside it in a colour for its kind, nesting by indent. **Not parsed as markdown** —
        // `*` and `_` eaten as emphasis would break the original text.
        Detail::Json { args, result } => {
            if !args.trim().is_empty() {
                out.push(head(lang.detail_args().to_string(), theme::tool_arg()));
                out.extend(fields(args, inner, theme::text()).into_iter().map(Row::Text));
            }
            if !result.trim().is_empty() {
                let (label, colour) = match failed {
                    true => (lang.detail_error(), theme::danger()),
                    false => (lang.detail_result(), theme::accent()),
                };
                out.push(head(label.to_string(), colour));
                let base = if failed { theme::danger() } else { theme::text() };
                out.extend(fields(result, inner, base).into_iter().map(Row::Text));
            }
        }
    }
    out
}

/// The widest a key column is lined up to; a longer key stands on its own.
const KEY_COLUMN: usize = 18;

/// A tool's arguments or result laid out to read: `key  value` lined up, nesting indented, list
/// items bulleted, long text wrapped under its own column. What does not parse as JSON is text.
fn fields(raw: &str, room: usize, base: ratatui::style::Color) -> Vec<Vec<Span<'static>>> {
    let mut out = Vec::new();
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(v) => value_rows(&v, 0, room, base, &mut out),
        Err(_) => {
            for l in crate::wrap::columns(raw.trim_end(), room) {
                out.push(vec![Span::styled(l, Style::default().fg(base))]);
            }
        }
    }
    out
}

/// A value that fits beside its key, in the colour for its kind.
fn scalar(v: &serde_json::Value, base: ratatui::style::Color) -> Option<(String, Style)> {
    use serde_json::Value;
    Some(match v {
        Value::String(s) if !s.contains('\n') => (s.clone(), Style::default().fg(base)),
        Value::Number(n) => (n.to_string(), Style::default().fg(theme::accent())),
        Value::Bool(true) => ("true".into(), Style::default().fg(theme::success())),
        Value::Bool(false) => ("false".into(), Style::default().fg(theme::danger())),
        Value::Null => ("null".into(), Style::default().fg(theme::subtle())),
        Value::Array(a) if a.is_empty() => ("[]".into(), Style::default().fg(theme::subtle())),
        Value::Object(o) if o.is_empty() => ("{}".into(), Style::default().fg(theme::subtle())),
        _ => return None,
    })
}

/// Text that may run long, at column `col`: the first piece after whatever is already on `first`,
/// the rest on rows of their own under it.
fn wrapped(
    first: Vec<Span<'static>>,
    text: &str,
    style: Style,
    col: usize,
    room: usize,
    out: &mut Vec<Vec<Span<'static>>>,
) {
    let mut pieces = Vec::new();
    for line in text.lines() {
        let w = crate::wrap::words(line, room.saturating_sub(col).max(1));
        if w.is_empty() {
            pieces.push(String::new());
        }
        pieces.extend(w);
    }
    let mut pieces = pieces.into_iter();
    let mut lead = first;
    lead.push(Span::styled(pieces.next().unwrap_or_default(), style));
    out.push(lead);
    for p in pieces {
        out.push(vec![Span::raw(" ".repeat(col)), Span::styled(p, style)]);
    }
}

/// Whether a field holds markdown to be rendered: named for it (`submit_plan`'s `markdown`,
/// `docs_append`'s `entry`), or the `content` of a write to a markdown file (`docs_write`).
/// Not every `content`: code would lose its `#` lines and `*`s to the renderer.
fn is_markdown(key: &str, map: &serde_json::Map<String, serde_json::Value>) -> bool {
    match key {
        "markdown" | "entry" => true,
        "content" => map.get("path").and_then(|p| p.as_str()).is_some_and(|p| {
            let p = p.to_ascii_lowercase();
            p.ends_with(".md") || p.ends_with(".markdown")
        }),
        _ => false,
    }
}

fn value_rows(
    v: &serde_json::Value,
    indent: usize,
    room: usize,
    base: ratatui::style::Color,
    out: &mut Vec<Vec<Span<'static>>>,
) {
    use serde_json::Value;
    let lead = || Span::raw(" ".repeat(indent));
    match v {
        Value::Object(map) => {
            let key_w = map
                .keys()
                .map(|k| markdown::display_width(k))
                .filter(|w| *w <= KEY_COLUMN)
                .max()
                .unwrap_or(0);
            let key_style = Style::default().fg(theme::tool_arg()).add_modifier(Modifier::BOLD);
            for (k, val) in map {
                let kw = markdown::display_width(k);
                let col = indent + kw.max(key_w) + 2;
                let key = vec![
                    lead(),
                    Span::styled(k.clone(), key_style),
                    Span::raw(" ".repeat(kw.max(key_w) - kw + 2)),
                ];
                // **A markdown body reads as markdown** (user report, 2026-12-05: a
                // `docs_append` entry came out as raw `##` and `**`), under its key.
                if let Some(src) = val.as_str().filter(|_| is_markdown(k, map)) {
                    out.push(vec![lead(), Span::styled(k.clone(), key_style)]);
                    let inner = room.saturating_sub(indent + 2).max(1) as u16;
                    for line in markdown::render(src, inner) {
                        let mut row = vec![Span::raw(" ".repeat(indent + 2))];
                        row.extend(line.spans);
                        out.push(row);
                    }
                    continue;
                }
                match scalar(val, base) {
                    // Beside the key while that leaves a sensible column for it.
                    Some((text, style)) if col + 12 <= room => {
                        wrapped(key, &text, style, col, room, out)
                    }
                    _ => {
                        out.push(vec![lead(), Span::styled(k.clone(), key_style)]);
                        value_rows(val, indent + 2, room, base, out);
                    }
                }
            }
        }
        Value::Array(items) if !items.is_empty() => {
            for item in items {
                let at = out.len();
                value_rows(item, indent + 2, room, base, out);
                // The item's first row gets the bullet, in the indent it was laid out with.
                if let Some(row) = out.get_mut(at) {
                    if let Some(first) = row.first_mut() {
                        let w = markdown::display_width(&first.content);
                        if w >= indent + 2 && first.content.trim().is_empty() {
                            *first = Span::raw(" ".repeat(indent));
                            row.insert(1, Span::styled("• ", Style::default().fg(theme::accent())));
                        }
                    }
                }
            }
        }
        // **A string that holds JSON is read as what it holds**: results often come back encoded.
        Value::String(s)
            if matches!(s.trim_start().chars().next(), Some('{' | '['))
                && serde_json::from_str::<Value>(s)
                    .is_ok_and(|v| v.is_object() || v.is_array()) =>
        {
            let inner: Value = serde_json::from_str(s).unwrap_or_default();
            value_rows(&inner, indent, room, base, out)
        }
        Value::String(s) => wrapped(vec![lead()], s, Style::default().fg(base), indent, room, out),
        other => {
            let (text, style) = scalar(other, base).unwrap_or_default();
            wrapped(vec![lead()], &text, style, indent, room, out)
        }
    }
}

/// Shifts link columns by the marker prefix width so they land in the output line's columns.
fn shift_links(links: &[crate::markdown::Link], shift: usize) -> Vec<crate::markdown::Link> {
    links
        .iter()
        .map(|l| crate::markdown::Link {
            start: l.start + shift,
            end: l.end + shift,
            url: l.url.clone(),
        })
        .collect()
}

/// The `  +12 −3` attached to summary lines.
///
/// **The two numbers are painted separately.** Painted one colour, the eye has to read once more
/// which side grew. The minus is U+2212, not a hyphen, so it has the same width as the plus — the numbers line up.
fn counts(added: u32, removed: u32) -> Vec<Span<'static>> {
    vec![
        Span::styled(format!("  +{added}"), Style::default().fg(theme::diff_add())),
        Span::styled(format!(" −{removed}"), Style::default().fg(theme::diff_del())),
    ]
}

/// One diff line. **Only colour, no background** — a background would fight the selection.
/// `pub(crate)` because the preview and the record must draw the same way.
///
/// `width` is the width the text may use; the box around it is the indent.
pub(crate) fn diff_line(
    line: &crate::tools::diff::DiffLine,
    width: usize,
    lang: crate::lang::Lang,
) -> Line<'static> {
    use crate::tools::diff::DiffLine;
    let (text, colour) = match line {
        DiffLine::Add(s) => (format!("+{}", crate::wrap::expand_tabs(s)), theme::diff_add()),
        DiffLine::Del(s) => (format!("-{}", crate::wrap::expand_tabs(s)), theme::diff_del()),
        DiffLine::Keep(s) => (format!(" {}", crate::wrap::expand_tabs(s)), theme::text_muted()),
        DiffLine::Skip(n) => (lang.diff_skip(*n), theme::subtle()),
    };
    Line::from(Span::styled(
        markdown::truncate_to(&text, width.max(1)),
        Style::default().fg(colour),
    ))
}

/// The mark a question's answer line wears. **Four columns, and the width is taken from it** —
/// the answer is cut to what is left rather than drawn over the edge.
const ANSWER_MARK: &str = "  → ";

/// Question card. While awaiting an answer it can be chosen; after the answer it's read-only.
///
/// Returns the card's lines and, per line, where its text starts: the mark the card wears (`? ` or
/// `✓ `, and the answer's `→ `), never the question itself.
fn question_rows(
    steps: &[crate::question::Step],
    answered: bool,
    answer: Option<&str>,
    width: u16,
    lang: crate::lang::Lang,
) -> (Vec<Line<'static>>, Vec<u16>) {
    let mut out = Vec::new();
    let mut body: Vec<u16> = Vec::new();
    let Some(step) = steps.first() else {
        return (out, body);
    };

    let mark = if answered { "✓" } else { "?" };
    let head_colour = if answered { theme::text_muted() } else { theme::accent() };
    let mut head = vec![Span::styled(format!("{mark} "), Style::default().fg(head_colour))];
    if let Some(h) = &step.header {
        head.push(Span::styled(format!("[{h}] "), theme::muted()));
    }
    head.push(Span::styled(step.question.clone(), theme::heading()));
    if steps.len() > 1 {
        head.push(Span::styled(format!("  ∙  {}", lang.step_count(steps.len())), theme::muted()));
    }
    // **The question wraps.** It is the whole reason this row is up, and a long one used to be cut
    // at the right edge in silence — `ratatui` drops whatever runs past it. The wrapped part hangs
    // under the marker, where the arrow of the answer below it also lines up.
    let head_lines = crate::wrap::line(Line::from(head), width as usize);
    // Every line the question wrapped to wears the mark and its space.
    body.extend(std::iter::repeat_n(2u16, head_lines.len()));
    out.extend(head_lines);

    // **What was answered, in one line, under the question.** One row picked off a list is not a
    // paragraph the person typed, so it does not wear their bar; the question is not repeated,
    // because the head above already asks it. A long answer is cut with an `…` — this is a note
    // saying where the turn went on from, and what it went on from is what the agent did next.
    if let Some(answer) = answer.filter(|a| !a.trim().is_empty()) {
        let room = (width as usize).saturating_sub(markdown::display_width(ANSWER_MARK));
        // **A pick the person typed keeps the mark it had.** `answer_text` writes the lang's
        // preamble (`직접 입력:`) for the model's sake; on screen one glyph says the same thing in
        // one column, and that it was not among the options is information worth that column.
        let shown = answer.replace(lang.free_mark(), "✎");
        out.push(Line::from(vec![
            Span::styled(ANSWER_MARK.to_string(), theme::muted()),
            Span::styled(markdown::truncate_to(&shown, room), Style::default().fg(theme::text())),
        ]));
        body.push(markdown::display_width(ANSWER_MARK) as u16);
    }

    (out, body)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The "sending" row under a card does not stop it being the live one.
    #[test]
    fn the_sending_row_leaves_the_card_above_it_live() {
        let card = Item::Work { seq: 3, title: String::new(), stopped: false, parts: vec![] };
        let items = [card, Item::Pending { seq: i64::MAX, text: "…".into() }];
        assert_eq!(live_card(&items, true), Some(3));
    }
    use crate::timeline::{Item, Step};

    fn plain(r: &Rendered) -> Vec<String> {
        r.plain()
    }

    /// **The answer sits under the question, in one line.** It is not the person's bar and it is not
    /// the question again — one row picked off a list read as a paragraph they had typed out.
    #[test]
    fn an_answered_question_carries_its_answer_under_it() {
        let steps = vec![crate::question::Step {
            header: Some("방식".into()),
            question: "어느 쪽으로 갈까요".into(),
            options: vec![],
            multi: false,
        }];
        let items = [Item::Question {
            seq: 1,
            steps,
            answered: true,
            answer: Some("계획을 먼저 (되돌리기 어렵습니다), 직접 입력: 그냥 바로".into()),
        }];
        let out = plain(&rows(&items, 80, &Folds::new(), crate::lang::Lang::Ko));
        assert!(out[0].starts_with('✓'), "the question is not marked: {out:?}");
        assert!(out[0].contains("어느 쪽으로 갈까요"), "{out:?}");
        assert!(out[1].starts_with("  → "), "no answer line: {out:?}");
        assert!(out[1].contains("계획을 먼저"), "{out:?}");
        assert!(out[1].contains("그냥 바로"), "{out:?}");
        assert!(!out[1].contains("어느 쪽으로"), "the question was repeated: {out:?}");
        // **Not a message.** The bar belongs to what the person typed, and they picked a row.
        assert!(!out.iter().any(|l| l.starts_with('▌')), "{out:?}");
    }

    /// **A long answer is cut with a mark, not wrapped.** One line is what says where the turn went
    /// on from; a wrapped answer would take back the height this change was for.
    #[test]
    fn a_long_answer_is_cut_with_a_mark() {
        let steps = vec![crate::question::Step {
            header: None,
            question: "고르세요".into(),
            options: vec![],
            multi: false,
        }];
        let items =
            [Item::Question { seq: 1, steps, answered: true, answer: Some("가".repeat(200)) }];
        let out = plain(&rows(&items, 60, &Folds::new(), crate::lang::Lang::Ko));
        assert_eq!(out.len(), 2, "an answer must be one line: {out:?}");
        assert!(crate::markdown::display_width(&out[1]) <= 60, "it ran past the width: {out:?}");
        assert!(out[1].ends_with('…'), "the cut is silent: {out:?}");
    }

    /// An unanswered question is one line and wears `?` — nothing is invented under it.
    #[test]
    fn an_unanswered_question_has_no_answer_line() {
        let steps = vec![crate::question::Step {
            header: None,
            question: "아직 안 물어본 것".into(),
            options: vec![],
            multi: false,
        }];
        let items = [Item::Question { seq: 1, steps, answered: false, answer: None }];
        let out = plain(&rows(&items, 80, &Folds::new(), crate::lang::Lang::Ko));
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].starts_with('?'), "{out:?}");
    }

    /// A person's own message is untouched: no check, no arrows, and its own list stays a list.
    #[test]
    fn an_ordinary_message_keeps_its_own_shape() {
        let text = "이것 좀 봐 주세요\n- 하나\n- 둘";
        let r = live(
            &[Item::User { seq: 1, text: text.into() }],
            80,
            &Folds::new(),
            crate::lang::Lang::Ko,
        );
        let rows = plain(&r);
        let joined = rows.join("\n");
        assert!(!joined.contains('✓'), "a plain message was dressed as an answer: {rows:?}");
        assert!(!joined.contains('→'), "{rows:?}");
        assert!(joined.contains("하나"), "{rows:?}");
    }

    /// One tool row. **Must not collide with the card's seq** — the cache key is the seq.
    fn step_at(seq: i64, label: &str) -> Step {
        Step {
            seq,
            name: label.into(),
            action: "viewport".into(),
            state: crate::tool_view::ToolState::Ok,
            detail: crate::tool_view::Detail::Json {
                args: "{\"pattern\": \"viewport\"}".into(),
                result: "{\"hits\": 1}".into(),
            },
        }
    }

    fn think_at(seq: i64, title: &str, text: &str) -> Part {
        Part::Think(crate::timeline::Think { seq, title: Some(title.into()), text: text.into() })
    }

    fn work_at(seq: i64) -> Item {
        Item::Work {
            seq,
            title: "스크롤 계산 위치를 찾는 중".into(),
            stopped: false,
            parts: vec![
                think_at(seq * 10, "먼저 구조를 본다", "rows.rs가 정본이므로 거기부터 본다"),
                Part::Step(step_at(seq * 100, "grep")),
            ],
        }
    }

    fn work() -> Item {
        work_at(1)
    }

    /// Folds that open the card and every chip in it — the way a person clicking them would — so
    /// the reasoning shows even when no turn is running.
    fn open_all(item: &Item) -> Folds {
        let Item::Work { seq, parts, .. } = item else {
            return Folds::new();
        };
        let mut f = Folds::new();
        f.insert(*seq, Fold { open: true, user_touched: true });
        for p in parts {
            if let Part::Think(t) = p {
                f.insert(t.seq, Fold { open: true, user_touched: true });
            }
        }
        f
    }

    /// Draws with the last card being worked on right now — the state most of these assertions are
    /// about, since a finished stretch folds itself away.
    fn live(items: &[Item], width: u16, folds: &Folds, lang: crate::lang::Lang) -> Rendered {
        rows_with(items, width, folds, None, lang, Turn { running: true })
    }

    /// **The margin is recorded, not guessed.** A card's head is drawn one margin in, a tool row
    /// two (its dot stands in a margin of its own), and an opened detail two more plus its `⎿` —
    /// characters a reader takes for layout and which are indistinguishable from text somebody
    /// indented by hand. `body` says where each line's own text starts, so a drag over any of them
    /// starts at the text (2026-09-15 user report).
    #[test]
    fn each_line_records_where_its_own_text_starts() {
        let item = work();
        let Item::Work { seq, parts, .. } = &item else {
            panic!("not a work item");
        };
        // The card, every tool in it — a detail is only drawn when its row is open.
        let mut folds = Folds::new();
        folds.insert(*seq, Fold { open: true, user_touched: true });
        for part in parts {
            if let Part::Step(s) = part {
                folds.insert(s.seq, Fold { open: true, user_touched: true });
            }
        }
        let r = live(&[item], 60, &folds, crate::lang::Lang::Ko);
        let rows = r.plain();
        let at = |needle: &str| {
            rows.iter()
                .position(|l| l.contains(needle))
                .unwrap_or_else(|| panic!("no {needle} in {rows:?}"))
        };

        // The card's head: the marker and the space after it.
        assert_eq!(r.body[0], 2, "{:?}", rows[0]);
        // A tool row: the padding and the dot that stands in the second margin.
        let boxed = crate::selection::BOXED;
        let tool = at("grep");
        assert_eq!(r.body[tool], 4, "{:?}", rows[tool]);
        // The box under it: the top edge names its first section, then the wall and its blank.
        assert_eq!(r.body[tool + 1], 5 | boxed, "{:?}", rows[tool + 1]);
        assert_eq!(r.body[tool + 2], 4 | boxed, "{:?}", rows[tool + 2]);
        assert_eq!(r.body.len(), rows.len(), "one body per line");
    }

    /// **What a tool printed keeps its own indentation.** A JSON block and a file's tab-indented
    /// code are indented *by their author*, and reading the margin back out of the drawn
    /// characters ate those spaces because they were drawn as a span of their own — so what came
    /// back could not be pasted anywhere that cares (2026-09-15 report). Only the renderer's own
    /// margin is counted now, so what is left is the text.
    #[test]
    fn a_details_own_indentation_is_kept_in_the_copy() {
        use crate::tool_view::{Detail, ToolState};
        let step = |seq, name: &str, detail| Step {
            seq,
            name: name.into(),
            action: String::new(),
            state: ToolState::Ok,
            detail,
        };
        let draggable = |rows: &[String], body: &[u16]| {
            let last = rows.len() - 1;
            crate::selection::extract(
                rows,
                body,
                &crate::selection::Drag { from: (0, 0), to: (last, 0) },
            )
        };

        let json = Item::Work {
            seq: 1,
            title: "working".into(),
            stopped: false,
            parts: vec![Part::Step(step(
                7,
                "code_edit",
                Detail::Json {
                    args: "{\n  \"env\": {\"CI\": \"1\"}\n}".into(),
                    result: String::new(),
                },
            ))],
        };
        let mut folds = Folds::new();
        folds.insert(1, Fold { open: true, user_touched: true });
        folds.insert(7, Fold { open: true, user_touched: true });
        let r = live(&[json], 60, &folds, crate::lang::Lang::En);
        let rows = r.plain();
        let out = draggable(&rows, &r.body);
        assert!(out.contains("\nenv\n  CI  1"), "the nesting indent went: {out:?}");
        assert!(!out.contains('│') && !out.contains('└'), "the box came along: {out:?}");

        let body = Item::Work {
            seq: 2,
            title: "working".into(),
            stopped: false,
            parts: vec![Part::Step(step(
                8,
                "read",
                Detail::Body {
                    label: "src/app.rs".into(),
                    text: "fn main() {\n\tif x {\n\t\tgo();\n\t}\n}".into(),
                },
            ))],
        };
        let mut folds = Folds::new();
        folds.insert(2, Fold { open: true, user_touched: true });
        folds.insert(8, Fold { open: true, user_touched: true });
        let r = live(&[body], 60, &folds, crate::lang::Lang::En);
        let rows = r.plain();
        let out = draggable(&rows, &r.body);
        // The screen draws a tab as nothing, so it is laid out as the spaces it stands for.
        assert!(out.contains("\n    if x {\n        go();"), "the indent went: {out:?}");
    }

    /// **A person's own indentation survives**, on screen and in a copy. Markdown reads four
    /// leading spaces, or a tab, as an indented code block — so a line of code typed into a message
    /// was drawn as `┌─`/`│ …`/`└─` with its indent swallowed, and dragging it back out could not
    /// put the indent anywhere (2026-09-15 report).
    #[test]
    fn a_persons_indentation_is_their_own() {
        let items = [Item::User { seq: 1, text: "look:\n\tif x {\n\t\tgo();\n\t}".into() }];
        let r = live(&items, 60, &Folds::new(), crate::lang::Lang::En);
        let rows = r.plain();
        assert!(!rows.iter().any(|l| l.contains('┌')), "their line became a code block: {rows:?}");
        assert!(rows.iter().any(|l| l.contains("    if x {")), "the tab is gone: {rows:?}");
        assert_eq!(r.body[1], 2, "the bar is what a drag may not cover: {rows:?}");

        let last = rows.len() - 1;
        let out = crate::selection::extract(
            &rows,
            &r.body,
            &crate::selection::Drag { from: (0, 0), to: (last, 200) },
        );
        assert_eq!(out, "look:\n    if x {\n        go();\n    }", "{rows:?}");
    }

    /// The first chip's fold key, so a test can open a single chip.
    fn chip_key(item: &Item) -> i64 {
        let Item::Work { parts, .. } = item else {
            panic!("not a work item");
        };
        parts
            .iter()
            .find_map(|p| match p {
                Part::Think(t) => Some(t.seq),
                _ => None,
            })
            .expect("the work item has no chip")
    }

    /// **The head breathes as one thing, and it is written at full colour.** The whole title
    /// fades together — a crest travelling through the letters was a handful of spans rebuilt
    /// every time it moved. What the layout does is name the span; the colour is applied to the
    /// drawn copy, which is what lets it move on a frame that rebuilt nothing.
    #[test]
    fn the_running_head_is_one_span_and_is_named_as_breathing() {
        let items =
            [Item::Work {
                seq: 1, title: "생각하는 중".into(), stopped: false, parts: vec![]
            }];
        let out = live(&items, 40, &Folds::new(), crate::lang::Lang::Ko);
        let line = &out.lines[0];
        assert_eq!(
            line.spans.iter().filter(|s| s.content.contains("생각")).count(),
            1,
            "the title must be one span, not a wave: {line:?}",
        );
        let title = line.spans.iter().position(|s| s.content.contains("생각")).expect("the title");
        assert_eq!(
            line.spans[title].style.fg,
            Some(crate::theme::text_heading()),
            "the cached line keeps its full colour ‒ the fade belongs to the drawn copy",
        );
        assert!(
            out.breathing.contains(&(0, title)),
            "the head is not named as breathing, so nothing will ever fade it: {:?}",
            out.breathing,
        );
    }

    /// **A tool still waiting breathes; one that has answered does not.** The dot is the only
    /// thing on that row saying whether the call has come back, and a dot that sat still through
    /// a four-second wait was the whole of the reported "it freezes" — the row had nothing new to
    /// say, so nothing redrew it, so the colour it was built with is the colour it kept.
    #[test]
    fn only_a_waiting_tool_has_a_dot_that_breathes() {
        let waiting = |state| {
            let mut step = step_at(100, "exec");
            step.state = state;
            let item = Item::Work {
                seq: 1,
                title: "빌드 중".into(),
                stopped: false,
                parts: vec![Part::Step(step)],
            };
            let out = live(&[item], 60, &Folds::new(), crate::lang::Lang::Ko);
            // Which row the tool landed on, so the assertion does not depend on the layout.
            let row = plain(&out).iter().position(|l| l.contains("exec")).expect("the tool row");
            (out.breathing.contains(&(row, DOT_SPAN)), out.breathing.clone())
        };
        use crate::tool_view::ToolState;
        let (breathes, all) = waiting(ToolState::Pending);
        assert!(breathes, "a waiting dot must breathe: {all:?}");
        for state in [ToolState::Ok, ToolState::Failed] {
            let (breathes, all) = waiting(state);
            assert!(!breathes, "{state:?} has come back and must sit still: {all:?}");
        }
    }

    /// **A folded chip hides thinking, not what was done.** Tool use is part of the flow; buried
    /// under a fold the person can't tell what the agent is doing.
    #[test]
    fn a_folded_chip_hides_thinking_but_shows_tools() {
        let shut = Folds::from([(chip_key(&work()), Fold { open: false, user_touched: true })]);
        let out = plain(&live(&[work()], 40, &shut, crate::lang::Lang::Ko));
        // At 40 columns the title is cut with a mark so the count and the marker stay.
        assert!(out[0].contains("스크롤 계산 위치를 찾…"), "no card head: {out:?}");
        assert!(out[0].ends_with('▾'), "{out:?}");
        assert!(out.iter().any(|l| l.contains("먼저 구조를 본다")), "no chip title: {out:?}");
        assert!(out.iter().any(|l| l.contains("grep")), "the tool row must show: {out:?}");
        assert!(
            !out.iter().any(|l| l.contains('┊')),
            "the reasoning body must stay folded: {out:?}"
        );
        assert!(out.iter().any(|l| l.contains("도구 1개")), "the head still counts tools: {out:?}");
    }

    /// Unfolded, thinking interleaves between tools — in the order it came.
    #[test]
    fn an_open_card_interleaves_thinking_with_tools() {
        let folds = open_all(&work());
        let out = plain(&rows(&[work()], 40, &folds, crate::lang::Lang::Ko));
        let think = out.iter().position(|l| l.contains("rows.rs가 정본")).expect("no thought");
        let tool = out.iter().position(|l| l.contains("grep")).expect("no tool");
        assert!(think < tool, "the thought must come before the tool: {out:?}");
    }

    #[test]
    fn an_open_card_shows_reasoning_and_steps() {
        let folds = open_all(&work());
        let out = plain(&rows(&[work()], 40, &folds, crate::lang::Lang::Ko));
        assert!(out.iter().any(|l| l.contains("rows.rs가 정본")), "{out:?}");
        assert!(out.iter().any(|l| l.contains("grep")), "{out:?}");
    }

    /// **The head line says how many times tools were used.** What's counted is `Part::Step`, i.e. tool calls,
    /// so the "steps" suffix doesn't point at them.
    #[test]
    fn a_card_head_counts_tools_not_steps() {
        let out = plain(&live(&[work()], 60, &Folds::new(), crate::lang::Lang::Ko));
        assert!(out[0].contains("도구 1개"), "{out:?}");
        assert!(!out[0].contains("단계"), "{out:?}");
    }

    /// **A finished stretch of working folds itself into one line.** What the agent said now
    /// stands outside the card, so nothing is taken away by folding it — and a turn that left its
    /// whole working out on screen buried the answer the person came back to read.
    #[test]
    fn a_row_landing_after_the_card_does_not_end_it() {
        let after = |item: Item| live_card(&[work(), item], true);
        assert_eq!(after(Item::System { seq: -5, text: "jobs".into() }), Some(1));
        assert_eq!(
            after(Item::Subagent {
                seq: 9,
                status: crate::event::SubagentStatus::Running,
                summary: "looking".into(),
                title: String::new(),
                child: String::new(),
            }),
            Some(1)
        );
        // The agent's own words do end it, and so does the turn.
        assert_eq!(after(Item::Agent { seq: 9, text: "done".into() }), None);
        assert_eq!(live_card(&[work()], false), None);
    }

    /// **A card somebody clicked still stops running when the turn does.** Its fold is theirs and
    /// does not change, so nothing told the cache the head it had drawn was a running one.
    #[test]
    fn a_touched_card_is_redrawn_when_its_turn_ends() {
        let item = work();
        let folds = open_all(&item);
        let mut cache = Cache::default();
        let lang = crate::lang::Lang::Ko;
        cache.layout(std::slice::from_ref(&item), 40, &folds, None, Turn { running: true }, lang);
        assert!(!cache.breathing().is_empty(), "a running card breathes");
        cache.layout(std::slice::from_ref(&item), 40, &folds, None, Turn { running: false }, lang);
        assert!(cache.breathing().is_empty(), "it went on breathing after the turn ended");
    }

    /// The card stays the running one with a subagent's row or the app's own line after it.
    #[test]
    fn a_finished_run_folds_its_working_away() {
        let out = plain(&rows(&[work()], 40, &Folds::new(), crate::lang::Lang::Ko));
        assert_eq!(out.len(), 1, "a finished card must be one line: {out:?}");
        assert!(out[0].contains(crate::lang::Lang::Ko.run_done()), "{out:?}");
        assert!(out[0].contains("도구 1개"), "the head still says what it did: {out:?}");
    }

    /// **A report is a row**, in this app's mark for what the agent said, and it has no fold key —
    /// nothing about it is hidden, so there is nothing to press. It is not cut, either: the
    /// timeline scrolls, and the sentence is the point.
    #[test]
    fn a_report_is_a_row_with_a_head_and_its_whole_sentence() {
        let items = [Item::Report {
            seq: 4,
            ok: true,
            summary: "빌드가 통과했습니다. 남은 것은 커밋입니다.".into(),
        }];
        let r = rows(&items, 60, &Folds::new(), crate::lang::Lang::Ko);
        let out = plain(&r);
        assert!(out[0].starts_with("◆ "), "{out:?}");
        assert!(out[0].contains("작업 결과"), "{out:?}");
        assert!(out[0].contains("완료"), "{out:?}");
        assert!(
            out.iter().any(|l| l.contains("남은 것은 커밋입니다")),
            "the sentence was cut: {out:?}"
        );
        assert!(r.cards.is_empty(), "a report has nothing to fold: {:?}", r.cards);
    }

    /// **A failure wears the other colour and says so in words.** Colour alone is not a message.
    #[test]
    fn a_failed_report_says_failed_in_words_and_in_colour() {
        let items =
            [Item::Report { seq: 5, ok: false, summary: "테스트가 깨졌습니다.".into() }];
        let r = rows(&items, 60, &Folds::new(), crate::lang::Lang::Ko);
        let text: String = r.lines[0].spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("실패"), "{text:?}");
        let colour =
            r.lines[0].spans.iter().find(|s| s.content.contains("작업 결과")).unwrap().style.fg;
        assert_eq!(colour, Some(theme::danger()));
    }

    /// **A saying laid in the working is written out, whole, in the colour of what the agent says.**
    /// Opening the card is enough to read it — no second click, and no dimming like the reasoning.
    #[test]
    fn a_saying_in_the_working_is_written_out_and_not_dimmed() {
        let item = Item::Work {
            seq: 1,
            title: "빌드하는 중".into(),
            stopped: false,
            parts: vec![Part::Said(crate::timeline::Think {
                seq: 7,
                title: None,
                text: "먼저 빌드부터 돌립니다\n그 뒤에 테스트를 돌립니다".into(),
            })],
        };
        let opened = Folds::from([(1, Fold { open: true, user_touched: true })]);
        let r = rows(std::slice::from_ref(&item), 60, &opened, crate::lang::Lang::Ko);
        let out = plain(&r);
        let said = out.iter().find(|l| l.contains("빌드부터")).expect("no saying");
        assert!(said.starts_with("  ◆ "), "the saying is not marked as the agent's own: {said:?}");
        assert!(
            out.iter().any(|l| l.contains("그 뒤에 테스트를")),
            "the sentence was not written out whole: {out:?}"
        );
        // **It folds nothing.** As a chip with a chevron of its own it was a heading the person had
        // to open a second time to find the sentence under it (2026-09-13 user report).
        assert!(!r.cards.values().any(|s| *s == 7), "a saying must not fold: {:?}", r.cards);
        assert!(
            !out.iter().any(|l| l.contains('┊')),
            "the saying wore the reasoning gutter: {out:?}"
        );
        let body =
            out.iter().position(|l| l.contains("그 뒤에 테스트를")).expect("the second line");
        assert!(
            r.lines[body].spans.iter().all(|s| s.style.fg != Some(theme::text_muted())),
            "the sentence was dimmed like reasoning: {:?}",
            r.lines[body].spans.iter().map(|s| (s.content.clone(), s.style.fg)).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_user_message_is_marked_with_the_accent_bar() {
        let out = plain(&rows(
            &[Item::User { seq: 1, text: "안녕".into() }],
            40,
            &Folds::new(),
            crate::lang::Lang::Ko,
        ));
        assert!(out[0].starts_with('▌'), "{out:?}");
    }

    /// **Tool rows don't use the wire name as is.** Left as `zyris__arch__terminal__exec`, it alone
    /// eats a whole line, and every row starting with the same prefix hides the part that differs.
    #[test]
    fn a_tool_row_shows_the_short_name() {
        let items = [work_at(1)];
        let folds = open_all(&items[0]);
        let out = plain(&rows(&items, 60, &folds, crate::lang::Lang::Ko));
        let row = out.iter().find(|l| l.contains("grep")).expect("{out:?}");
        assert!(!row.contains("zyris__"), "the raw wire name is shown: {row:?}");
    }

    /// **Tools must be a different colour from reasoning.** In an open card, reasoning fills the screen;
    /// if tools are also dim, "what was done" gets buried in the thinking pile.
    #[test]
    fn a_tool_row_stands_out_from_the_reasoning_around_it() {
        let items = [work_at(1)];
        let folds = open_all(&items[0]);
        let r = rows(&items, 60, &folds, crate::lang::Lang::Ko);
        let row = r
            .lines
            .iter()
            .find(|l| l.spans.iter().any(|s| s.content.contains("grep")))
            .expect("no tool row");
        let name = row.spans.iter().find(|s| s.content.contains("grep")).unwrap();
        assert_eq!(name.style.fg, Some(theme::tool()));
        assert_ne!(
            name.style.fg,
            Some(theme::text_muted()),
            "it must not share the reasoning colour"
        );
    }

    /// The name and its summary are **coloured separately** — one span can't split colours.
    #[test]
    fn the_name_and_its_summary_are_coloured_apart() {
        let items = [work_at(1)];
        let folds = open_all(&items[0]);
        let r = rows(&items, 60, &folds, crate::lang::Lang::Ko);
        let row = r
            .lines
            .iter()
            .find(|l| l.spans.iter().any(|s| s.content.contains("grep")))
            .expect("no tool row");
        let note = row.spans.iter().find(|s| s.content.contains("viewport")).expect("no summary");
        assert_eq!(note.style.fg, Some(theme::tool_arg()));
    }

    /// **Even folded, how much changed is visible.** Both the head line and tool rows carry the numbers.
    #[test]
    fn a_card_head_shows_how_much_changed() {
        let d = crate::tools::diff::Diff::parse("-a\n+b\n", "src/app.rs", 12, 3).unwrap();
        let items = [Item::Work {
            seq: 1,
            title: "고치는 중".into(),
            stopped: false,
            parts: vec![Part::Step(Step {
                seq: 100,
                name: "edit".into(),
                action: "src/app.rs".into(),
                state: crate::tool_view::ToolState::Ok,
                detail: crate::tool_view::Detail::Diff(d),
            })],
        }];
        let out = plain(&live(&items, 60, &Folds::new(), crate::lang::Lang::Ko));
        assert!(out[0].contains("+12"), "the header row carries no counts: {out:?}");
        assert!(out[0].contains("−3"), "the header row carries no counts: {out:?}");
        assert!(
            out.iter().any(|l| l.contains("src/app.rs")),
            "the tool row must show what it changed: {out:?}"
        );
    }

    /// Sticking `+0 −0` on a card that changed nothing is its own kind of noise.
    #[test]
    fn a_card_that_changed_nothing_gets_no_counts() {
        let out = plain(&rows(&[work()], 60, &Folds::new(), crate::lang::Lang::Ko));
        assert!(!out[0].contains('+'), "{out:?}");
    }

    /// **Trailing spaces must not leak into the copy.** If the padding used to paint the background seeps
    /// into the clipboard, pasted code breaks. Padding is only done when `transcript` draws.
    #[test]
    fn the_band_never_leaks_trailing_spaces_into_the_copy() {
        let items = [Item::User { seq: 1, text: "안녕".into() }];
        for line in plain(&rows(&items, 60, &Folds::new(), crate::lang::Lang::Ko)) {
            assert_eq!(line, line.trim_end(), "trailing spaces were added: {line:?}");
        }
    }

    /// The background must ride on the line, not the spans — painted on a span, it breaks at glyph widths.
    #[test]
    fn the_user_band_rides_on_the_line_not_the_spans() {
        let items = [Item::User { seq: 1, text: "안녕".into() }];
        let r = rows(&items, 60, &Folds::new(), crate::lang::Lang::Ko);
        assert_eq!(r.lines[0].style.bg, Some(theme::user_bg()));
        assert!(r.lines[0].spans.iter().all(|s| s.style.bg.is_none()), "a span got a background");
    }

    /// **The bar runs down every line.** Only on the first line, the second line onward wouldn't be distinguishable from an answer.
    #[test]
    fn the_user_bar_runs_down_every_line() {
        let items = [Item::User { seq: 1, text: "첫 줄\n둘째 줄".into() }];
        let out = plain(&rows(&items, 40, &Folds::new(), crate::lang::Lang::Ko));
        assert!(out.len() >= 2, "{out:?}");
        assert!(out.iter().all(|l| l.starts_with('▌')), "{out:?}");
    }

    /// The bar must also stand on wrapped continuation lines — when one long sentence becomes several lines.
    #[test]
    fn the_user_bar_also_runs_down_wrapped_lines() {
        let long = "아주 긴 문장을 하나 적어서 좁은 폭에서 반드시 여러 줄로 접히게 만든다";
        let items = [Item::User { seq: 1, text: long.into() }];
        let out = plain(&rows(&items, 24, &Folds::new(), crate::lang::Lang::Ko));
        assert!(out.len() >= 2, "it did not fold: {out:?}");
        assert!(out.iter().all(|l| l.starts_with('▌')), "{out:?}");
    }

    /// **Answers need a marker too.** Everything else has one; an answer without one isn't "clean by default"
    /// — it's just not differentiated.
    #[test]
    fn an_agent_answer_is_marked_too() {
        let items = [Item::Agent { seq: 1, text: "그건 rows.rs가 정합니다.".into() }];
        let out = plain(&rows(&items, 40, &Folds::new(), crate::lang::Lang::Ko));
        assert!(out[0].starts_with('◆'), "{out:?}");
        assert!(out[0].contains("rows.rs가 정합니다"), "{out:?}");
    }

    /// The marker only on the first line. On every line it reads like a blockquote.
    #[test]
    fn only_the_first_line_of_an_answer_is_marked() {
        let items = [Item::Agent { seq: 1, text: "첫 줄\n\n둘째 문단".into() }];
        let out = plain(&rows(&items, 40, &Folds::new(), crate::lang::Lang::Ko));
        assert_eq!(out.iter().filter(|l| l.starts_with('◆')).count(), 1, "{out:?}");
    }

    /// **Reasoning uses a different gutter from code blocks.** If both used `│ `, they'd read as the same —
    /// code blocks inside answers use `│ ` in `markdown.rs`.
    #[test]
    fn reasoning_does_not_use_the_code_block_gutter() {
        let folds = open_all(&work());
        let out = plain(&rows(&[work()], 40, &folds, crate::lang::Lang::Ko));
        let think = out
            .iter()
            .find(|l| l.contains("rows.rs가 정본") && l.contains('┊'))
            .expect("no reasoning body row");
        assert!(
            think.starts_with("    ┊"),
            "reasoning must use its own gutter, not the code block's: {think:?}"
        );
    }

    /// Reasoning must be dimmer than the answer. At the same brightness, the conclusion isn't visible.
    #[test]
    fn reasoning_is_dimmer_than_the_answer() {
        let folds = open_all(&work());
        let r = rows(&[work()], 40, &folds, crate::lang::Lang::Ko);
        let joined =
            |l: &Line<'static>| -> String { l.spans.iter().map(|s| s.content.as_ref()).collect() };
        let line = r
            .lines
            .iter()
            .find(|l| joined(l).contains("rows.rs가 정본") && joined(l).contains('┊'))
            .expect("no reasoning body row");
        assert!(
            line.spans
                .iter()
                .skip(3)
                .filter(|s| !s.content.trim().is_empty())
                .all(|s| s.style.fg == Some(theme::text_muted())),
            "the reasoning body is not dimmed: {:?}",
            line.spans.iter().map(|s| (s.content.clone(), s.style.fg)).collect::<Vec<_>>()
        );
    }

    /// A finished subagent's long answer shows three lines and `…`, every line of it opens it,
    /// and opened it shows all of it. One still running is never cut.
    #[test]
    fn a_long_subagent_answer_folds_to_three_lines() {
        let summary = (1..=6).map(|i| format!("line {i}\n\n")).collect::<String>();
        let item = |status| Item::Subagent {
            seq: 9,
            status,
            summary: summary.clone(),
            title: String::new(),
            child: String::new(),
        };
        let done = [item(crate::event::SubagentStatus::Completed)];

        let shut = rows(&done, 60, &Folds::new(), crate::lang::Lang::En);
        let text = plain(&shut).join("\n");
        assert!(text.contains("line 3") && !text.contains("line 4"), "{text}");
        assert!(text.contains('…') && text.contains('▸'), "{text}");
        assert!(
            shut.cards.values().all(|seq| *seq == 9) && shut.cards.len() >= 4,
            "{:?}",
            shut.cards
        );

        let mut folds = Folds::new();
        folds.insert(9, Fold { open: true, user_touched: true });
        let open = plain(&rows(&done, 60, &folds, crate::lang::Lang::En)).join("\n");
        assert!(open.contains("line 6") && !open.contains('…') && open.contains('▾'), "{open}");

        let running = [item(crate::event::SubagentStatus::Running)];
        let live = rows(&running, 60, &Folds::new(), crate::lang::Lang::En);
        assert!(plain(&live).join("\n").contains("line 6"));
        assert!(live.cards.is_empty(), "a running subagent became clickable");
    }

    /// An error must never pass quietly.
    #[test]
    fn an_error_is_always_visible_and_red() {
        let items = [Item::Error { seq: 1, message: "크레딧이 부족합니다".into() }];
        let r = rows(&items, 40, &Folds::new(), crate::lang::Lang::Ko);
        assert!(plain(&r).iter().any(|l| l.contains("크레딧이 부족합니다")));
        assert!(
            r.lines
                .iter()
                .flat_map(|l| &l.spans)
                .any(|s| s.style.fg == Some(crate::theme::danger())),
            "오류는 빨간색이어야 한다"
        );
    }

    /// A conversation mixing what actually stands on screen. **`seq`s must differ** —
    /// a property `Timeline` guarantees via its BTreeMap keys; overlapping ones would make the cache evict each other.
    fn mixed() -> Vec<Item> {
        vec![
            Item::User { seq: 1, text: "표 좀 그려 줘".into() },
            work_at(2),
            Item::Agent {
                seq: 3,
                text: "| 경로 | 크기 |\n|---|---|\n| a | 1 |\n| b | 2 |\n\n끝입니다.".into(),
            },
            Item::Error { seq: 4, message: "크레딧이 부족합니다".into() },
            Item::Subagent {
                seq: 5,
                status: crate::event::SubagentStatus::Completed,
                summary: "하위 에이전트가 끝났다".into(),
                title: String::new(),
                child: String::new(),
            },
        ]
    }

    /// **An error wraps, a line of the message to a line on screen.** It was one line: the tail was
    /// cut at the edge and the message's own line breaks, drawn as nothing, fused its words.
    #[test]
    fn an_error_wraps_line_by_line_under_its_dot() {
        let message = format!("request failed\ncaused by: {}", "connection reset ".repeat(6));
        let r = rows(&[Item::Error { seq: 1, message }], 40, &Folds::new(), crate::lang::Lang::En);
        let out = plain(&r);
        assert_eq!(out[0], "● request failed", "{out:?}");
        assert!(out[1].starts_with("  caused by:"), "{out:?}");
        assert!(out.len() > 3, "{out:?}");
        assert!(out.iter().all(|l| crate::markdown::display_width(l) <= 40), "{out:?}");
        assert_eq!(out.join(" ").matches("reset").count(), 6, "{out:?}");
    }

    /// **The banner keeps the mark's spacing** and cuts what is beside it at the edge.
    #[test]
    fn the_banner_draws_its_lines_beside_the_mark() {
        let text = "Zyris-Code v1.0.1\nMain Agent ∙ a@b.c\n~/zyris-code".to_string();
        let r = rows(&[Item::Banner { seq: -1, text }], 30, &Folds::new(), crate::lang::Lang::En);
        let out = plain(&r);
        assert_eq!(out[0], "       ▟▛▄ Zyris-Code v1.0.1", "{out:?}");
        assert_eq!(out[2], "▗▄▄▟████▘  ~/zyris-code", "{out:?}");
        assert!(out[3].starts_with("   ▘▘ ▝▝"), "{out:?}");
        assert!(out.iter().all(|l| crate::markdown::display_width(l) <= 30), "{out:?}");
    }

    /// **The counts and the fold marker survive a long action.** They came after it, so an `exec`
    /// of a long command lost `▸` and `+N −M` at 80 columns and stopped looking openable.
    #[test]
    fn a_tool_row_keeps_its_marker_when_the_action_is_long() {
        let mut step = step_at(100, "exec");
        step.action = format!("cargo test {}", "--features x ".repeat(12));
        let item =
            Item::Work { seq: 1, title: "t".into(), stopped: false, parts: vec![Part::Step(step)] };
        let out = plain(&live(&[item], 80, &Folds::new(), crate::lang::Lang::En));
        let row = out.iter().find(|l| l.contains("exec")).expect("{out:?}");
        assert!(row.ends_with('▸'), "{out:?}");
        assert!(row.contains('…'), "the cut is silent: {out:?}");
        assert!(crate::markdown::display_width(row) <= 80, "{out:?}");
    }

    /// **A person's message is drawn as they typed it.** Parsed as markdown line by line, a blank
    /// line vanished, `# note` lost its `#`, `*args` its star and `<T>` the whole word.
    #[test]
    fn a_users_message_is_drawn_as_typed() {
        let text = "# note\n\ncall f(*args) with Vec<T>\n**not bold**";
        let out = plain(&rows(
            &[Item::User { seq: 1, text: text.into() }],
            60,
            &Folds::new(),
            crate::lang::Lang::En,
        ));
        assert_eq!(out, ["▌ # note", "▌ ", "▌ call f(*args) with Vec<T>", "▌ **not bold**"]);
    }

    /// **Nothing is drawn past the right edge, at any width.** Every kind of row — with an opened
    /// tool, a table, a code block, a long URL — laid out at every width from nothing up. Floors
    /// above the real width (`max(8)`, `max(20)`) used to push text past narrow screens.
    #[test]
    fn every_row_fits_every_width() {
        let url = format!("https://example.com/{}", "segment/".repeat(12));
        let mut items = mixed();
        items.push(Item::Agent {
            seq: 10,
            text: format!("see {url}\n\n```sh\n\techo {}\n```\n\n- item {url}\n\n| a | b | c |\n|---|---|---|\n| 1 | two words | {url} |", "x".repeat(90)),
        });
        items.push(Item::Error { seq: 11, message: format!("failed\n{url}") });
        items
            .push(Item::User { seq: 12, text: format!("\tlook at {url}\n\n{}", "가".repeat(70)) });
        let mut step = step_at(1300, "grep");
        step.action = url.clone();
        step.detail = crate::tool_view::Detail::Hits {
            scanned: 3,
            hits: vec![crate::tool_view::Hit { path: url.clone(), line: 9, text: url.clone() }],
            truncated: true,
        };
        items.push(Item::Work {
            seq: 13,
            title: url.clone(),
            stopped: false,
            parts: vec![Part::Step(step)],
        });
        let mut folds = open_all(&items[1]);
        folds.insert(13, Fold { open: true, user_touched: true });
        folds.insert(1300, Fold { open: true, user_touched: true });

        for width in 0..=120u16 {
            let out = plain(&live(&items, width, &folds, crate::lang::Lang::En));
            // Below this a row's fixed furniture (a dot, a fold marker, a tool count) is itself
            // wider than the screen; it is still laid out without a panic.
            if width < 24 {
                continue;
            }
            for line in &out {
                assert!(
                    crate::markdown::display_width(line) <= width as usize,
                    "{line:?} is wider than {width}: {out:#?}",
                );
            }
        }
    }

    /// **A subagent's answer says what it is and how it is getting on** (issue #32, 2026-09-18).
    ///
    /// It was one muted line, so a subagent looked like a footnote to the work card and its
    /// sentence was the same colour as the furniture. Worse, the same event arrives when the
    /// subagent starts and when it ends: with nothing read off `status`, a subagent that was still
    /// working wore the same row as one that had finished, and the person had no way to tell.
    #[test]
    fn a_subagent_row_says_what_it_is_and_how_it_is_doing() {
        use crate::event::SubagentStatus;
        let row = |status| {
            let items = [Item::Subagent {
                seq: 1,
                status,
                summary: "**세 파일**을 고쳤습니다.".into(),
                title: String::new(),
                child: String::new(),
            }];
            rows(&items, 60, &Folds::new(), crate::lang::Lang::Ko)
        };

        // Running, done and failed do not look alike, in word or in colour.
        let running = row(SubagentStatus::Running);
        assert!(running.plain()[0].contains("실행 중"), "{:?}", running.plain());
        assert_eq!(running.lines[0].spans[1].style.fg, Some(crate::theme::accent()));

        let done = row(SubagentStatus::Completed);
        assert!(done.plain()[0].contains("완료"), "{:?}", done.plain());
        assert_eq!(done.lines[0].spans[1].style.fg, Some(crate::theme::success()));

        let failed = row(SubagentStatus::Failed);
        assert!(failed.plain()[0].contains("실패"), "{:?}", failed.plain());
        assert_eq!(failed.lines[0].spans[1].style.fg, Some(crate::theme::danger()));

        // The sentence is a body of its own, and its markdown is drawn rather than shown raw.
        let out = done.plain();
        assert!(out[0].starts_with("└ 하위 에이전트"), "{out:?}");
        let line = out.iter().find(|l| l.contains("세 파일")).expect("the sentence is missing");
        assert!(!line.contains("**"), "markdown was not rendered: {line:?}");
        assert!(line.contains("을 고쳤습니다"), "{line:?}");
    }

    /// **The cache must draw exactly like the plain path.** Faster but different is useless.
    #[test]
    fn the_cache_draws_exactly_what_the_plain_path_draws() {
        let items = mixed();
        for folds in [Folds::new(), Folds::from([(2, Fold { open: true, user_touched: true })])] {
            let want = rows(&items, 40, &folds, crate::lang::Lang::Ko);
            let mut cache = Cache::new();
            cache.layout(&items, 40, &folds, None, Turn { running: false }, crate::lang::Lang::Ko);

            assert_eq!(cache.total(), want.lines.len(), "the row counts must match");
            assert_eq!(cache.plain(), want.plain(), "the contents must match");
            assert_eq!(cache.cards(), &want.cards, "the card head must sit at the same place");
        }
    }

    /// A window gives back only that slice. Building past the screen gets heavier with conversation length.
    #[test]
    fn a_window_gives_back_only_that_slice() {
        let items = mixed();
        let folds = Folds::new();
        let all = rows(&items, 40, &folds, crate::lang::Lang::Ko).plain();

        let mut cache = Cache::new();
        cache.layout(&items, 40, &folds, None, Turn { running: false }, crate::lang::Lang::Ko);
        for (from, to) in [(0usize, 3usize), (2, 5), (1, cache.total()), (0, cache.total())] {
            let got: Vec<String> = cache
                .window(from, to)
                .iter()
                .map(|l| l.spans.iter().map(|s| s.content.as_ref()).collect())
                .collect();
            assert_eq!(got, all[from..to], "the {from}..{to} range is off");
        }
        assert!(cache.window(3, 3).is_empty(), "an empty range gives an empty result");
        assert_eq!(cache.window(0, 9999).len(), cache.total(), "past the end it must still clamp");
    }

    /// **Only the changed item is drawn again.** If this breaks, it's slow again proportional to conversation length.
    #[test]
    fn only_the_changed_item_is_drawn_again() {
        let mut items = mixed();
        let folds = Folds::new();
        let mut cache = Cache::new();

        cache.layout(&items, 40, &folds, None, Turn { running: false }, crate::lang::Lang::Ko);
        let first = cache.renders();
        assert_eq!(first, items.len() as u64, "everything is drawn the first time");

        cache.layout(&items, 40, &folds, None, Turn { running: false }, crate::lang::Lang::Ko);
        assert_eq!(cache.renders(), first, "unchanged, not a single row is drawn again");

        // A delta was appended to the answer — only that item should be redrawn.
        if let Item::Agent { text, .. } = &mut items[2] {
            text.push_str("| c | 3 |\n");
        }
        cache.layout(&items, 40, &folds, None, Turn { running: false }, crate::lang::Lang::Ko);
        assert_eq!(cache.renders(), first + 1, "only the changed one is drawn again");
    }

    /// Opening one chip redraws only the card it is in.
    ///
    /// **The cache compares every fold that affects an item, not just the item's own.** Looking
    /// only at the item's own would make it think nothing changed, and the screen would stay put.
    #[test]
    fn opening_a_chip_redraws_only_that_card() {
        let items = mixed();
        let mut cache = Cache::new();
        cache.layout(
            &items,
            40,
            &Folds::new(),
            None,
            Turn { running: false },
            crate::lang::Lang::Ko,
        );
        let before = cache.renders();

        let chip = chip_key(&items[1]);
        let open = Fold { open: true, user_touched: true };
        let opened = Folds::from([(chip, open), (items[1].seq(), open)]);
        cache.layout(&items, 40, &opened, None, Turn { running: false }, crate::lang::Lang::Ko);
        assert_eq!(cache.renders(), before + 1, "only the card holding that chip is drawn again");
        assert!(
            cache.plain().iter().any(|l| l.contains("rows.rs가 정본")),
            "once opened, the reasoning must show"
        );
    }

    /// A width change moves every wrap point — everything must be redrawn.
    #[test]
    fn a_width_change_redraws_everything() {
        let items = mixed();
        let folds = Folds::new();
        let mut cache = Cache::new();
        cache.layout(&items, 40, &folds, None, Turn { running: false }, crate::lang::Lang::Ko);
        let before = cache.renders();

        cache.layout(&items, 80, &folds, None, Turn { running: false }, crate::lang::Lang::Ko);
        assert_eq!(cache.renders(), before + items.len() as u64);
        assert_eq!(cache.plain(), rows(&items, 80, &folds, crate::lang::Lang::Ko).plain());
    }

    /// **A frame where nothing moved skips the walk, and draws exactly what a full layout would.**
    /// Every frame used to walk the whole conversation, deep-comparing each item, even for a
    /// breath step or a keystroke.
    #[test]
    fn an_unchanged_frame_is_not_laid_out_again_and_draws_the_same() {
        let items = mixed();
        let folds = Folds::new();
        let turn = Turn { running: false };
        let ko = crate::lang::Lang::Ko;
        let mut cache = Cache::new();
        assert!(cache.layout_keyed(7, &items, 40, &folds, None, turn, ko));
        let before = (cache.plain(), cache.cards().clone(), cache.total());
        assert!(!cache.layout_keyed(7, &items, 40, &folds, None, turn, ko), "laid out again");
        assert_eq!((cache.plain(), cache.cards().clone(), cache.total()), before);
        let fresh = rows(&items, 40, &folds, ko);
        assert_eq!(cache.plain(), fresh.plain());

        // Anything in the key moving lays it out again.
        assert!(cache.layout_keyed(8, &items, 40, &folds, None, turn, ko), "a new build");
        assert!(cache.layout_keyed(8, &items, 41, &folds, None, turn, ko), "a new width");
        let opened = Folds::from([(2, Fold { open: true, user_touched: true })]);
        assert!(cache.layout_keyed(8, &items, 41, &opened, None, turn, ko), "a fold");
        assert_eq!(cache.plain(), rows(&items, 41, &opened, ko).plain());
        assert!(cache.layout_keyed(8, &items, 41, &opened, None, turn, crate::lang::Lang::En));
    }

    /// **An anchor whose item is gone falls back to the item before it**, at the same distance
    /// from that item's start — where a saying folded into the card before it now stands.
    #[test]
    fn a_vanished_anchor_falls_back_to_the_item_before_it() {
        let items = mixed();
        let mut cache = Cache::new();
        let folds = Folds::new();
        let ko = crate::lang::Lang::Ko;
        cache.layout(&items, 40, &folds, None, Turn { running: false }, ko);
        let line = cache.total() - 1;
        let (seq, offset) = cache.anchor_before(line).expect("an item before the last");
        assert_eq!(seq, items[items.len() - 2].seq());
        assert_eq!(cache.line_after(seq, offset), Some(line));
        assert_eq!(cache.anchor_before(0), None, "the first item has nothing before it");
    }

    /// **A language switch redraws what is already on screen.** The words are baked in as each item
    /// is made, so keying the cache on width alone left old rows in the old language (and, the same
    /// way, in the old theme's colours) until each one happened to change.
    #[test]
    fn a_language_change_redraws_everything() {
        let items = mixed();
        let folds = Folds::new();
        let mut cache = Cache::new();
        cache.layout(&items, 40, &folds, None, Turn { running: false }, crate::lang::Lang::Ko);
        let before = cache.renders();

        cache.layout(&items, 40, &folds, None, Turn { running: false }, crate::lang::Lang::En);
        assert_eq!(cache.renders(), before + items.len() as u64);
        assert_eq!(cache.plain(), rows(&items, 40, &folds, crate::lang::Lang::En).plain());
    }

    /// The question being answered isn't drawn in the transcript — it's in the lower panel.
    #[test]
    fn the_question_being_answered_is_left_out_of_the_transcript() {
        let steps = vec![crate::question::Step {
            header: None,
            question: "어느 쪽으로 갈까요".into(),
            options: vec![],
            multi: false,
        }];
        let items = vec![
            Item::User { seq: 1, text: "골라 줘".into() },
            Item::Question { seq: 2, steps, answered: false, answer: None },
        ];
        let mut cache = Cache::new();
        cache.layout(
            &items,
            40,
            &Folds::new(),
            Some(2),
            Turn { running: false },
            crate::lang::Lang::Ko,
        );
        assert!(
            !cache.plain().iter().any(|l| l.contains("어느 쪽으로 갈까요")),
            "the question being answered must not appear twice: {:?}",
            cache.plain()
        );

        cache.layout(
            &items,
            40,
            &Folds::new(),
            None,
            Turn { running: false },
            crate::lang::Lang::Ko,
        );
        assert!(
            cache.plain().iter().any(|l| l.contains("어느 쪽으로 갈까요")),
            "답이 끝나면 대화에 남아야 한다"
        );
    }

    /// A tool starts as one line; unfolded, its args and result come out.
    #[test]
    fn a_tool_row_starts_as_one_line_and_opens_into_its_detail() {
        let items = [work_at(1)];
        let card_open = open_all(&items[0]);

        let shut = plain(&rows(&items, 60, &card_open, crate::lang::Lang::Ko));
        assert!(shut.iter().any(|l| l.contains("grep")), "{shut:?}");
        assert!(
            !shut.iter().any(|l| l.contains("viewport\"}")),
            "the detail shows while folded: {shut:?}"
        );
        assert!(
            shut.iter().any(|l| l.contains("grep") && l.contains('▸')),
            "nothing says the row can be opened: {shut:?}"
        );

        let mut both = card_open.clone();
        both.insert(100, Fold { open: true, user_touched: true });
        let open = plain(&rows(&items, 60, &both, crate::lang::Lang::Ko));
        assert!(open.iter().any(|l| l.contains("인자")), "the detail is not shown: {open:?}");
        assert!(open.iter().any(|l| l.contains("viewport")), "{open:?}");
    }

    /// A tool row must be openable by click — `cards` tells where to click.
    #[test]
    fn a_tool_row_is_clickable_on_its_own() {
        let items = [work_at(1)];
        let folds = open_all(&items[0]);
        let r = rows(&items, 60, &folds, crate::lang::Lang::Ko);

        // The tool row must itself be a fold target.
        assert_eq!(
            r.cards.values().filter(|s| **s == 100).count(),
            1,
            "the tool row must be clickable"
        );

        // The tool row's index must actually be that tool row — off by one and the wrong thing unfolds.
        let lines = r.plain();
        let row = r.cards.iter().find(|(_, s)| **s == 100).map(|(r, _)| *r).unwrap();
        assert!(lines[row].contains("grep"), "{:?}", lines[row]);
    }

    /// **Nothing inside a folded card is clickable** — its rows aren't on screen, so a click
    /// target there would point at whatever happens to be drawn at that row instead.
    #[test]
    fn a_folded_card_has_nothing_clickable_inside_it() {
        let items = [work_at(1)];
        let folds = Folds::from([(1, Fold { open: false, user_touched: true })]);
        let r = rows(&items, 60, &folds, crate::lang::Lang::Ko);
        let by_seq: Vec<i64> = r.cards.values().copied().collect();
        assert_eq!(by_seq, vec![1], "only the card head is clickable when it is folded");
    }

    /// **A folded card hides open tool details too** — folding the card means folding everything
    /// under it. (The symptom was that folding a card left the tool details below fully expanded.)
    #[test]
    fn a_folded_card_hides_open_tool_details() {
        let items = [work_at(1)];
        let folds = Folds::from([
            (1, Fold { open: false, user_touched: true }),
            (100, Fold { open: true, user_touched: true }),
        ]);
        let out = plain(&rows(&items, 60, &folds, crate::lang::Lang::Ko));
        assert!(!out.iter().any(|l| l.contains("grep")), "a folded card hides its rows: {out:?}");
        assert!(!out.iter().any(|l| l.contains("인자")), "tool details are visible: {out:?}");
    }

    /// **What the agent said survives the card folding away.** It is a message of its own, not one
    /// of the card's parts, so folding the working out never takes the answer with it.
    #[test]
    fn folding_a_card_never_hides_what_was_said() {
        let items = [
            Item::Work {
                seq: 1,
                title: "커밋하는 중".into(),
                stopped: false,
                parts: vec![Part::Step(step_at(100, "exec"))],
            },
            Item::Agent { seq: 2, text: "이제 커밋합니다".into() },
        ];
        let folds = Folds::new();
        let out = plain(&rows(&items, 60, &folds, crate::lang::Lang::Ko));
        assert!(!out.iter().any(|l| l.contains("exec")), "a finished card must fold: {out:?}");
        assert!(out.iter().any(|l| l.contains("이제 커밋합니다")), "{out:?}");
    }

    /// **Thinking lines must be clickable too** — clicking folds and unfolds the card (the same
    /// action as Ctrl+O). It doesn't open tool detail.
    #[test]
    fn a_thinking_line_maps_to_the_card_fold() {
        let items = [work_at(1)];
        let folds = open_all(&items[0]);
        let r = rows(&items, 60, &folds, crate::lang::Lang::Ko);
        let lines = r.plain();
        // The reasoning body is content, not a handle — no reasoning line is a fold target.
        for (i, l) in lines.iter().enumerate() {
            if l.contains("rows.rs가 정본") && l.contains("┊") {
                assert!(!r.cards.contains_key(&i), "reasoning content is clickable: {l:?}");
            }
        }
    }

    /// **A detail is drawn per shape, not as one flat dump.** A shell log, a diff and a match list
    /// are read three different ways, and a JSON dump of any of them is read none.
    #[test]
    fn an_exec_detail_leads_with_how_it_finished_then_its_output() {
        use crate::tool_view::{Detail, ToolState};
        let d = Detail::Exec {
            exit: Some(0),
            unreported: false,
            timed_out: false,
            out: "Up to date".into(),
            err: String::new(),
        };
        let out = detail_lines(&d, 60, ToolState::Ok, crate::lang::Lang::Ko);
        let plain: Vec<String> = out.iter().map(row_text).collect();
        assert!(plain[0].contains("완료"), "no headline saying it finished: {plain:?}");
        assert!(plain.iter().any(|l| l.contains("Up to date")), "no output body: {plain:?}");
        assert!(!plain.iter().any(|l| l.contains("exit_code")), "raw JSON keys show: {plain:?}");
    }

    /// A failing exit code is the one thing that must not be lost — 0 and 3 read the same otherwise.
    #[test]
    fn a_failed_exec_detail_says_its_exit_code_in_the_danger_colour() {
        use crate::tool_view::{Detail, ToolState};
        let d = Detail::Exec {
            exit: Some(3),
            unreported: false,
            timed_out: false,
            out: String::new(),
            err: "error[E0308]".into(),
        };
        let out = detail_lines(&d, 60, ToolState::Failed, crate::lang::Lang::Ko);
        let plain: Vec<String> = out.iter().map(row_text).collect();
        assert!(plain.iter().any(|l| l.contains("종료 코드 3")), "{plain:?}");
        assert!(plain.iter().any(|l| l.contains("E0308")), "{plain:?}");
        assert!(
            out.iter().flat_map(row_spans).any(|s| s.style.fg == Some(theme::danger())),
            "a failure must be visible without reading it"
        );
    }

    /// A quiet success still has to say something. An empty detail reads as a broken tool.
    #[test]
    fn a_silent_command_still_says_something() {
        use crate::tool_view::{Detail, ToolState};
        let d = Detail::Exec {
            exit: Some(0),
            unreported: false,
            timed_out: false,
            out: String::new(),
            err: String::new(),
        };
        let out = detail_lines(&d, 60, ToolState::Ok, crate::lang::Lang::Ko);
        let plain: Vec<String> = out.iter().map(row_text).collect();
        assert!(plain.iter().any(|l| l.contains("출력 없음")), "{plain:?}");
    }

    /// Matches are drawn `path:line` first, so the eye scans down the left column.
    #[test]
    fn a_grep_detail_puts_the_place_before_the_matched_text() {
        use crate::tool_view::{Detail, Hit, ToolState};
        let d = Detail::Hits {
            scanned: 42,
            hits: vec![Hit {
                path: "src/rows.rs".into(),
                line: 88,
                text: "fn row_line() {".into(),
            }],
            truncated: false,
        };
        let out = detail_lines(&d, 60, ToolState::Ok, crate::lang::Lang::Ko);
        let plain: Vec<String> = out.iter().map(row_text).collect();
        assert!(plain[0].contains("42"), "no scanned count: {plain:?}");
        let row = plain.iter().find(|l| l.contains("fn row_line")).expect("no match row");
        assert!(
            row.find("src/rows.rs:88").unwrap() < row.find("fn row_line").unwrap(),
            "the place must come first: {row:?}"
        );
    }

    /// **"nothing more matched" and "we stopped looking" must not read the same.**
    #[test]
    fn a_cut_short_result_says_so() {
        use crate::tool_view::{Detail, ToolState};
        let d = Detail::Paths { paths: vec!["a.rs".into()], truncated: true };
        let out = detail_lines(&d, 60, ToolState::Ok, crate::lang::Lang::Ko);
        let plain: Vec<String> = out.iter().map(row_text).collect();
        assert!(plain.iter().any(|l| l == "…"), "{plain:?}");
    }

    fn row_spans(r: &Row) -> &Vec<Span<'static>> {
        match r {
            Row::Head(s) | Row::Text(s) => s,
        }
    }

    /// A row as text, a section's name marked `# `.
    fn row_text(r: &Row) -> String {
        let text: String = row_spans(r).iter().map(|s| s.content.as_ref()).collect();
        match r {
            Row::Head(_) => format!("# {text}"),
            Row::Text(_) => text,
        }
    }

    /// **A markdown body is rendered, not shown raw** (user report, 2026-12-05): a journal entry's
    /// `##` and `**` are a heading and bold under the key; a code file's `content` stays as it is.
    #[test]
    fn a_markdown_body_in_the_arguments_is_rendered() {
        use crate::tool_view::{Detail, ToolState};
        let lines = |args: &str| {
            let d = Detail::Json { args: args.into(), result: String::new() };
            detail_lines(&d, 60, ToolState::Ok, crate::lang::Lang::Ko)
                .iter()
                .map(row_text)
                .collect::<Vec<_>>()
        };
        let plain = lines(
            r###"{"path": "docs/journal/2026-12-05.md", "entry": "## 14:05 — fixed it\n\n**Why** it broke"}"###,
        );
        assert!(plain.iter().any(|l| l.trim() == "entry"), "{plain:?}");
        assert!(!plain.iter().any(|l| l.contains("**") || l.contains("## ")), "{plain:?}");
        assert!(plain.iter().any(|l| l.contains("Why it broke")), "{plain:?}");

        let code = lines(r###"{"path": "src/main.py", "content": "# a comment\nx = 1"}"###);
        assert!(code.iter().any(|l| l.contains("# a comment")), "{code:?}");
    }

    /// **Arguments and results are fields, not raw JSON** (user decision, 2026-12-05): a bold key
    /// with its value lined up beside it, nesting indented, list items bulleted, an encoded JSON
    /// string read as what it holds.
    #[test]
    fn json_is_laid_out_as_fields() {
        use crate::tool_view::{Detail, ToolState};
        let d = Detail::Json {
            args: r#"{"command": "git push", "timeout": 30, "env": {"CI": true}, "paths": ["a.rs", "b.rs"]}"#
                .into(),
            result: r#""{\"ok\": false, \"note\": null}""#.into(),
        };
        let out = detail_lines(&d, 60, ToolState::Ok, crate::lang::Lang::Ko);
        let plain: Vec<String> = out.iter().map(row_text).collect();
        // Keys come in serde_json's order (sorted: no `preserve_order` here).
        let want = [
            "command  git push",
            "env",
            "  CI  true",
            "paths",
            "  • a.rs",
            "  • b.rs",
            "timeout  30",
            "# 결과",
            "note  null",
            "ok    false",
        ];
        assert_eq!(
            plain,
            ["# 인자"].iter().chain(&want).map(|s| s.to_string()).collect::<Vec<_>>()
        );
        assert!(!plain.iter().any(|l| l.contains('"') || l.contains('{')), "{plain:?}");
        let key = out.iter().flat_map(row_spans).find(|s| s.content == "command").unwrap();
        assert!(key.style.add_modifier.contains(Modifier::BOLD), "a key is bold");
        let n = out.iter().flat_map(row_spans).find(|s| s.content == "30").unwrap();
        assert_eq!(n.style.fg, Some(theme::accent()), "a number has its own colour");
    }

    /// **An opened tool row is a box**: the row in the top border, a blank by each wall, the second
    /// section behind a rule that names it, the bottom edge closing it (user decision, 2026-12-05).
    #[test]
    fn an_opened_tool_row_is_a_box() {
        let step = Step {
            seq: 100,
            name: "run".into(),
            action: "ls".into(),
            state: crate::tool_view::ToolState::Ok,
            detail: crate::tool_view::Detail::Json {
                args: r#"{"cmd": "ls"}"#.into(),
                result: "a.txt".into(),
            },
        };
        let (lines, body, _, _) = tool_row(&step, true, 40, crate::lang::Lang::Ko);
        let plain: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        let w = |l: &String| markdown::display_width(l);
        assert!(plain[0].starts_with("  ● run  ls  ▾"), "the row stays the row: {plain:#?}");
        assert!(plain[1].starts_with("  ┌─ 인자 ─") && plain[1].ends_with('┐'), "{plain:#?}");
        assert!(plain[1..].iter().all(|l| w(l) == 40), "every edge lines up: {plain:#?}");
        assert!(plain.iter().any(|l| l.starts_with("  │ cmd  ls ")), "{plain:#?}");
        assert!(
            plain.iter().any(|l| l.starts_with("  ├─ 결과 ─") && l.ends_with('┤')),
            "{plain:#?}"
        );
        assert!(plain.iter().any(|l| l.starts_with("  │ a.txt ")), "{plain:#?}");
        assert!(plain.last().unwrap().starts_with("  └") && plain.last().unwrap().ends_with('┘'));
        assert_eq!(body[0] & crate::selection::BOXED, 0, "the row is not in the box");
        assert!(body[1..].iter().all(|b| b & crate::selection::BOXED != 0), "{body:?}");
        // Folded, it is the one line it always was.
        let (lines, body, _, _) = tool_row(&step, false, 40, crate::lang::Lang::Ko);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].to_string().starts_with("  ● run  ls"), "{:?}", lines[0].to_string());
        assert_eq!(body[0] & crate::selection::BOXED, 0);
    }

    /// The fallback still labels its two halves — the eye must tell an argument from a result.
    #[test]
    fn a_json_detail_labels_its_sections() {
        use crate::tool_view::{Detail, ToolState};
        let d = Detail::Json {
            args: "{\n  \"cmd\": \"git push\"\n}".into(),
            result: "{\n  \"ok\": true\n}".into(),
        };
        let out = detail_lines(&d, 60, ToolState::Ok, crate::lang::Lang::Ko);
        let plain: Vec<String> = out.iter().map(row_text).collect();
        assert!(plain.iter().any(|l| l == "# 인자"), "no arguments heading: {plain:?}");
        assert!(plain.iter().any(|l| l == "# 결과"), "no result heading: {plain:?}");
        assert!(plain.iter().any(|l| l.contains("git push")), "no arguments body: {plain:?}");
    }

    /// A tool with nothing to unfold should do nothing when pressed, so it doesn't pretend to be clickable.
    #[test]
    fn a_tool_with_nothing_to_show_is_not_clickable() {
        let item = Item::Work {
            seq: 1,
            title: "런".into(),
            stopped: false,
            parts: vec![Part::Step(Step {
                seq: 100,
                name: "todo".into(),
                action: "정리".into(),
                state: crate::tool_view::ToolState::Ok,
                detail: crate::tool_view::Detail::None,
            })],
        };
        let folds = open_all(&item);
        let r = rows(&[item], 60, &folds, crate::lang::Lang::Ko);
        assert!(
            !r.cards.values().any(|s| *s == 100),
            "a tool with no detail was taken as clickable"
        );
        assert!(
            !r.plain().iter().any(|l| l.contains('▸') && l.contains("todo")),
            "{:?}",
            r.plain()
        );
    }

    /// **Unfolding one tool must redraw that item.**
    /// Looking only at the item's own fold would make the cache think "nothing changed" and the screen stays put.
    #[test]
    fn opening_a_tool_row_redraws_the_card() {
        let items = [work_at(1)];
        let card_open = open_all(&items[0]);
        let mut cache = Cache::new();
        cache.layout(&items, 60, &card_open, None, Turn { running: false }, crate::lang::Lang::Ko);
        let before = cache.renders();

        let mut both = card_open.clone();
        both.insert(100, Fold { open: true, user_touched: true });
        cache.layout(&items, 60, &both, None, Turn { running: false }, crate::lang::Lang::Ko);
        assert_eq!(cache.renders(), before + 1, "a tool was unfolded but nothing was redrawn");
        assert!(cache.plain().iter().any(|l| l.contains("인자")), "{:?}", cache.plain());
    }

    /// A stretch whose title hasn't arrived yet must still hold its place — the server writes the
    /// first `work_summary` a moment after the run starts.
    #[test]
    fn a_work_card_without_a_title_yet_says_it_is_thinking() {
        let items = [Item::Work { seq: 1, title: String::new(), stopped: false, parts: vec![] }];
        let out = plain(&live(&items, 40, &Folds::new(), crate::lang::Lang::Ko));
        assert!(out[0].contains(crate::lang::Lang::Ko.thinking()), "{out:?}");
    }

    /// Found against a real session: reasoning that opened with "Great!" became the whole heading.
    /// **A stop only breaks a title once there is a sentence worth reading.**
    #[test]
    fn an_interjection_is_not_taken_as_the_whole_title() {
        let t = crate::timeline::Think {
            seq: 1,
            title: None,
            text: "Great! Zyris Agent has three boards. I will fetch all of them.".into(),
        };
        let got = chip_title(&t, crate::lang::Lang::En);
        assert_ne!(got, "Great!", "a one-word interjection says nothing about what follows");
        assert!(got.starts_with("Great!"), "{got:?}");
        assert!(got.len() > "Great!".len(), "{got:?}");
    }

    /// The server's title always wins — it is what the small model wrote for this block.
    #[test]
    fn a_server_title_wins_over_the_first_sentence() {
        let t = crate::timeline::Think {
            seq: 1,
            title: Some("파일을 훑는 중".into()),
            text: "먼저 rows.rs를 본다.".into(),
        };
        assert_eq!(chip_title(&t, crate::lang::Lang::Ko), "파일을 훑는 중");
    }

    /// Found against a real session: with no server title, one short sentence of reasoning became
    /// both the title and the body, and the chip printed the same line twice.
    #[test]
    fn a_chip_does_not_repeat_a_body_its_title_already_says() {
        let item = Item::Work {
            seq: 1,
            title: "런".into(),
            stopped: false,
            parts: vec![Part::Think(crate::timeline::Think {
                seq: 2,
                title: None,
                text: "All done. Let me summarize the result for the user.".into(),
            })],
        };
        let folds = open_all(&item);
        let out = plain(&rows(&[item], 78, &folds, crate::lang::Lang::En));
        let said = out.iter().filter(|l| l.contains("All done.")).count();
        assert_eq!(said, 1, "the title and the body said the same thing twice: {out:?}");
    }

    /// A body that says more than its title is still drawn.
    #[test]
    fn a_chip_still_shows_a_body_that_says_more() {
        let item = Item::Work {
            seq: 1,
            title: "런".into(),
            stopped: false,
            parts: vec![Part::Think(crate::timeline::Think {
                seq: 2,
                title: Some("파일을 훑는 중".into()),
                text: "rows.rs가 정본이므로 거기부터 본다.".into(),
            })],
        };
        let folds = open_all(&item);
        let out = plain(&rows(&[item], 78, &folds, crate::lang::Lang::Ko));
        assert!(out.iter().any(|l| l.contains('┊') && l.contains("rows.rs가 정본")), "{out:?}");
    }

    /// **The four things on screen must not look alike.** The stretch of working, the reasoning
    /// under it, the tools it ran and the agent's own words were all chevrons-or-nothing at two
    /// indents, so the one line that keeps changing to say what is happening read as just another
    /// chip — and what was said to the person read as one more thought.
    #[test]
    fn the_head_a_chip_a_tool_and_what_was_said_each_get_their_own_marker() {
        let items = [
            Item::Work {
                seq: 1,
                title: "카반 데이터를 모으는 중".into(),
                stopped: false,
                parts: vec![
                    think_at(2, "먼저 보드를 센다", "보드가 셋이다"),
                    Part::Step(step_at(3, "exec")),
                ],
            },
            Item::Agent {
                seq: 4, text: "다 됐습니다! 셋을 하나로 묶었습니다.".into()
            },
        ];
        // The card is open, so its own children are on screen to be told apart from.
        let out = plain(&rows(&items, 78, &open_all(&items[0]), crate::lang::Lang::Ko));
        let find = |needle: &str| {
            out.iter().find(|l| l.contains(needle)).unwrap_or_else(|| panic!("{needle}: {out:?}"))
        };
        assert!(out[0].starts_with("✻ "), "{:?}", out[0]);
        // The chip is open here, so its chevron points down; folded it is `▸`. Either way the
        // chevron is the chip's own mark, and it is indented under the head.
        assert!(find("먼저 보드를 센다").starts_with("  ▾ "), "{:?}", find("먼저 보드를 센다"));
        assert!(find("exec").starts_with("  ● "), "{:?}", find("exec"));
        assert!(find("다 됐습니다").starts_with("◆ "), "{:?}", find("다 됐습니다"));
    }

    /// The card head still folds — the marker moved to the end, it did not go away.
    #[test]
    fn the_card_head_still_says_whether_it_is_folded() {
        let items = [work_at(1)];
        let open = Folds::from([(1, Fold { open: true, user_touched: true })]);
        assert!(plain(&rows(&items, 78, &open, crate::lang::Lang::Ko))[0].ends_with('▾'));
        let shut = Folds::from([(1, Fold { open: false, user_touched: true })]);
        assert!(plain(&rows(&items, 78, &shut, crate::lang::Lang::Ko))[0].ends_with('▸'));
    }

    /// **A stretch that is over says so.** Holding the last `work_summary` there would leave a
    /// stale "writing the report" standing above a turn that finished minutes ago.
    #[test]
    fn a_finished_stretch_of_working_reads_as_done_not_as_its_last_title() {
        let items =
            [Item::Work {
                seq: 1, title: "보고서 작성 중".into(), stopped: false, parts: vec![]
            }];
        let head = plain(&rows(&items, 78, &Folds::new(), crate::lang::Lang::Ko)).remove(0);
        assert!(head.contains(crate::lang::Lang::Ko.run_done()), "{head:?}");
        assert!(!head.contains("보고서"), "the head kept a title from the middle of it: {head:?}");

        let running = plain(&rows_with(
            &items,
            78,
            &Folds::new(),
            None,
            crate::lang::Lang::Ko,
            Turn { running: true },
        ))
        .remove(0);
        assert!(running.contains("보고서 작성 중"), "{running:?}");
    }

    /// **A run a person stopped did not finish.** The head over the reasoning they just cut has to
    /// say so — `완료`/`Done` there is the one line on screen telling them the opposite of what
    /// they did (2026-09-15 user report).
    #[test]
    fn a_card_that_was_stopped_says_so_instead_of_done() {
        let mut item = work();
        let Item::Work { stopped, .. } = &mut item else { panic!("not a work item") };
        *stopped = true;
        let head = plain(&rows(&[item], 78, &Folds::new(), crate::lang::Lang::Ko)).remove(0);
        assert!(head.contains(crate::lang::Lang::Ko.run_stopped()), "{head:?}");
        assert!(!head.contains(crate::lang::Lang::Ko.run_done()), "{head:?}");
    }

    /// **Every `work_summary` of a turn is one card, not one each.** The server writes one whenever
    /// the subject changes, and a card apiece chopped a single turn into a column of near-empty
    /// heads that made the conversation read as far longer than it was.
    #[test]
    fn a_turn_that_changed_its_subject_three_times_is_still_one_card() {
        let mut t = crate::timeline::Timeline::new();
        let at = |seq, kind| crate::event::Entry { id: None, seq, kind };
        t.upsert(at(1, crate::event::EntryKind::WorkStart("노드 재시도".into())));
        t.upsert(at(2, crate::event::EntryKind::WorkStart("보고서 작성 중".into())));
        t.upsert(at(3, crate::event::EntryKind::WorkStart("결과를 보고 중".into())));
        let items = t.items().to_vec();
        assert_eq!(items.len(), 1, "{items:?}");
        let out = plain(&rows_with(
            &items,
            78,
            &Folds::new(),
            None,
            crate::lang::Lang::Ko,
            Turn { running: true },
        ));
        assert_eq!(out[0].trim_end_matches([' ', '▾']), "✻ 결과를 보고 중", "{out:?}");
    }

    /// **The card follows the run; the chips inside it never do.** A running card shows what is
    /// being done — the subject and the tools — and the reasoning behind each step stays folded
    /// until it is asked for (decided with the user, 2026-08-11). Watching the model talk itself
    /// noise, and it pushes the tool rows off the screen.
    #[test]
    fn a_run_opens_the_card_but_never_the_reasoning_inside_it() {
        let items = [work_at(1)];
        let mut cache = Cache::new();
        let draw = |cache: &mut Cache, running: bool| {
            cache.layout(&items, 60, &Folds::new(), None, Turn { running }, crate::lang::Lang::Ko);
            cache.plain()
        };
        let running = draw(&mut cache, true);
        assert!(running.iter().any(|l| l.contains("먼저 구조를 본다")), "{running:?}");
        assert!(running.iter().any(|l| l.contains("grep")), "{running:?}");
        assert!(!running.iter().any(|l| l.contains('┊')), "the reasoning body shows: {running:?}");
        // Idle: the whole card folds itself.
        let idle = draw(&mut cache, false);
        assert_eq!(idle.len(), 1, "{idle:?}");
    }

    /// **A chip is its title and nothing else.** It used to carry the tools that ran under it
    /// and what they changed, but the tool rows are right below it saying the same thing, and
    /// the card head already totals the run.
    #[test]
    fn a_chip_carries_no_counts_of_its_own() {
        let items = [work_at(1)];
        let out = plain(&live(&items, 60, &Folds::new(), crate::lang::Lang::Ko));
        let chip = out.iter().find(|l| l.contains("먼저 구조를 본다")).expect("{out:?}");
        assert_eq!(chip.trim_end(), "  ▸ 먼저 구조를 본다", "{chip:?}");
        assert!(out[0].contains("도구 1개"), "the head still totals the run: {out:?}");
    }

    /// A chip the person opened by hand stays open — running or not, it is their choice.
    #[test]
    fn a_user_opened_chip_stays_open() {
        let items = [work_at(1)];
        let mut folds = Folds::from([(1, Fold { open: true, user_touched: true })]);
        folds.insert(chip_key(&items[0]), Fold { open: true, user_touched: true });
        let mut cache = Cache::new();
        cache.layout(&items, 60, &folds, None, Turn::default(), crate::lang::Lang::Ko);
        assert!(cache.plain().iter().any(|l| l.contains('┊')), "{:?}", cache.plain());
    }
}
