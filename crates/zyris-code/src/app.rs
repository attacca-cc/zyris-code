//! App state and key handling.
//!
//! `on_key` and `apply` are pure — that property is what lets the whole key binding
//! surface be tested like a table. I/O lives in exactly one place, `run()` (Task 10).

use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use zyris_attacca::ZDeltaKind;

use crate::event::{Entry, EntryKind};
use crate::input::Input;
use crate::mode::Mode;
use crate::rows::Folds;
use crate::scroll::Scroll;
use crate::timeline::Timeline;

#[derive(Debug, Clone, PartialEq)]
pub enum Frame {
    /// An `entry` of `None` is an event we do not render. The cursor still advances.
    Event {
        cursor: i64,
        entry: Option<Entry>,
        /// What this event did to the session's todo list, if anything. It rides along with the
        /// entry rather than arriving on its own so that **one place feeds the list** — history
        /// replay goes back through here, so it is fed exactly like the live stream.
        todo: Option<crate::todos::Change>,
        /// The plan this event handed back for approval, if it did. **Rides along for the same
        /// reason the todo change does**: a plan submitted while nobody was watching has to be
        /// approvable when the thread is opened again, and history replays through here.
        ///
        /// **Boxed.** A plan is pages of markdown and almost every event carries none; unboxed it
        /// widens every `Action` that goes down the channel by the size of the largest plan-shaped
        /// hole, which is what clippy's `large_enum_variant` is about.
        plan: Option<Box<crate::plan::Submitted>>,
    },
    Delta {
        kind: ZDeltaKind,
        text: String,
    },
    Status {
        running: bool,
    },
    /// The turn was cancelled at a delivery point — another client asked it to stop. It ends the
    /// turn exactly as `Frame::Status { running: false }` marks the card, but nothing in that
    /// frame says which of the two happened, so this is said instead.
    Cancelled,
    /// A newer release was found. Carried as a frame rather than acted on where it was found,
    /// because the check runs off the loop and `apply` is the one place that changes state.
    UpdateFound(String),
    /// The answer to a `/update` that had to go and ask. `Some` is the release to install, `None`
    /// that this is already it.
    ///
    /// **Asked before the screen closes, not after.** Installing needs the plain terminal, so the
    /// screen has to go — but it used to go before anyone had checked, and a `/update` on a current
    /// copy threw the session away to print "already the newest" at a shell prompt (reported
    /// 2026-08-18). Nothing is worth closing a conversation for until there is something to install.
    UpdateChecked(Option<String>),
    /// The agent opened a shell. **Not saying so leaves a ghost shell running.**
    ShellOpened {
        id: String,
        name: String,
    },
    ShellClosed {
        id: String,
    },
    /// A command started running. **`exec` only reports once, on completion** — saying nothing
    /// in the meantime leaves the user waiting blind for however long the command takes, which
    /// since it stopped being cut at a minute (`guard::exec_ceiling`) can be a long while.
    ExecStart {
        id: u64,
        /// **The tool's name — `exec` — not the command it was given.**
        ///
        /// The activity line does not print the command any more: it is as long as the agent
        /// wrote it, and one heredoc filled the line end to end and pushed the `Esc 중단` hint
        /// off it (2026-09-15). What the line shows is this name and the run's own subtitle, so
        /// the command is not carried here at all — a string nobody draws goes stale and reads
        /// as if something used it.
        tool: String,
        /// **Which conversation asked for it**, when the server said. This node runs one account's
        /// tools for every session on it at once, so without this the activity line narrates work
        /// another window asked for as though it were this one's.
        ///
        /// `None` means the server did not say — an older attacca, which sends the node nothing
        /// but the arguments. Then the guess in `apply` stands in for it.
        session: Option<String>,
    },
    ExecDone {
        id: u64,
    },
    /// A background job started. **If it is invisible the user quits the app unaware and
    /// the build dies with it** — what cannot be seen is as dangerous as what is not there.
    ///
    /// `session` is **which conversation asked for it**, when the server said so (`guard.rs`
    /// reads it off the call's `meta`). A job outlives the conversation that started it — that
    /// is what putting it in the background means — so without this a build started in one
    /// thread is drawn as the work of whichever thread happens to be on screen, and the person
    /// who switched threads reads it as something they did not ask for.
    ///
    /// **Deliberately not the frame's `Origin`.** As a tag it would make `frame_is_current`
    /// drop the frame when it arrives for a conversation this window is not showing, and a job
    /// that is dropped is a job nobody knows is running.
    JobStart {
        id: String,
        label: String,
        session: Option<String>,
    },
    /// It finished. `ok` is whether the exit code was 0.
    JobEnded {
        id: String,
        ok: bool,
        secs: u64,
    },
    /// **The result of background polling.** Usage and title need the network, and having
    /// the draw loop wait on that traps the loop on a dead connection — so polling runs in
    /// a task outside the loop and only the result comes back in as a frame. It carries the
    /// session id as a tag so stale results from before a switch get dropped
    /// (`frame_is_current`).
    Poll {
        usage: Option<crate::usage::Usage>,
        title: Option<String>,
    },
    /// An artifact the person opened, fetched and made ready to read (`open_artifact`).
    Document(Box<(String, String, String)>),
    /// The goal and the artifacts for the sidebar, polled with the usage and tagged the same way.
    /// Boxed: it is rare, and every key press pays for the widest variant.
    Sidebar(Box<crate::sidebar::Fetched>),
    /// A project or thread list that finished loading — the first fill and every later
    /// refresh both arrive this way.
    ///
    /// **Every list is fetched off the loop.** Awaiting one here holds keys and drawing for as
    /// long as the server takes, and on a big account that is seconds of a frozen window.
    /// The map rides along only when this frame knows better than the state does; `None`
    /// leaves it alone, so a project list cannot wipe the thread cache.
    Picker {
        picker: crate::picker::Picker,
        thread_was_running: Option<std::collections::HashMap<String, bool>>,
    },
    /// One thread's outcome dot, as it lands. **The dots stream in one by one** — deriving
    /// each from that thread's history is a request apiece, and waiting for all of them
    /// before showing anything is what made opening a busy project look like a hang.
    ThreadStatus {
        id: String,
        status: crate::picker::ThreadStatus,
    },
    /// A list could not be fetched — `for_list` names which one, `None` for a thread's history.
    ///
    /// **Named, because it lands whenever it lands.** It used to close whatever list was up and
    /// say so in red, so a refresh failing a second after the person moved on shut the history
    /// search or the file list they had moved on to.
    PickerFailed {
        why: String,
        for_list: Option<crate::picker::Level>,
    },
    /// News from the GitHub sign-in, which runs **off the loop**.
    ///
    /// Device flow is a wait: ask for a code, then poll until somebody approves it in a browser,
    /// for up to fifteen minutes. Doing that on the draw loop froze the whole app — no keys, no
    /// redraw, not even the code it was waiting on. That is the trap `CLAUDE.md` records for the
    /// lists, and this fell straight into it.
    Github(GithubNews),
    /// A session's history, replayed into the screen. Sent by the task that fetched it, so
    /// switching threads never blocks the loop. Tagged with the session id, so a switch made
    /// while an older one was still loading drops the loser (`frame_is_current`).
    History {
        /// What `Frame::Event` carries, converted off the loop and replayed back through it.
        entries: Vec<Past>,
    },
    /// **Every file under the working directory**, walked off the loop for the `@` list.
    Files(Vec<String>),
    /// **What git says about the working directory.** Same reason as `Poll`: reading it needs
    /// a process, and awaiting that on the draw loop would stall keys and drawing. The
    /// background arm sends the answer in and the strip above the input picks it up. `None`
    /// means there is nothing to say — no repository, no git, or it timed out.
    Git(Option<crate::repo::Repo>),
    /// **The pull request this branch is on**, if there is one. Read from GitHub, so it costs
    /// network and is polled far more slowly than git — see `repo::pull_interval`.
    Pull(Option<crate::repo::Pull>),
    /// Time is up on a pull request that landed. **A number, not a flag**: by the time this
    /// arrives the poll may have moved on to a different one, and clearing that would take a live
    /// pull request off the strip.
    PullGone(u64),
    /// **The socket dropped.** The zyris `Runner` reconnects on its own, but meanwhile the
    /// screen looks like nothing happened — silent failure is the worst kind. Carries the
    /// reason verbatim.
    Disconnected(String),
    /// Tells the user once about something that happened off-screen (an MCP server that did
    /// not come up, authentication dropping and re-enrollment starting, and the like).
    /// Fades on its own after `STATUS_WINDOW`.
    Notice(String),
    /// Something went wrong that nobody's keystroke caused — an MCP server that did not start.
    /// **Painted as an error**, where `Notice` would read like "connected".
    Problem(String),
    /// The stop Esc asked for did not reach the server, and why. **The turn is still running**, so
    /// the line stops saying it is stopping.
    StopFailed(String),
    /// An enrollment code was issued. **From this moment the screen owns showing the code** —
    /// the upstream stdout box goes quiet (`enroll::ScreenEnroll`).
    Enroll(EnrollView),
    /// The code lapsed (`Lapsed`) or was denied in the browser (`Denied`). The window stays;
    /// only what it says changes.
    EnrollPhase(EnrollPhase),
    /// Approved, and the credential was stored. Close the window.
    EnrollDone,
}

impl Frame {
    /// Which conversation this frame is about, when it is about one at all.
    ///
    /// **Almost every frame the bridge sends belongs to the window rather than to a conversation**
    /// — enrollment, git, a shell running in this process — and answers `None` so it always
    /// reaches the screen. Only work the server attributed to a session answers otherwise, and
    /// `Bridge::send` turns that into the `Origin` that `frame_is_current` filters on.
    pub fn session(&self) -> Option<String> {
        match self {
            Frame::ExecStart { session, .. } => session.clone(),
            _ => None,
        }
    }
}

/// What to draw in the enrollment code window.
#[derive(Debug, Clone, PartialEq)]
pub struct EnrollView {
    pub code: String,
    pub uri: String,
    /// When the code lapses. The drawing side measures the time left from this.
    pub expires_at: std::time::Instant,
    pub phase: EnrollPhase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnrollPhase {
    /// Waiting for approval.
    Waiting,
    /// The code lapsed. A new one is being requested, and `Frame::Enroll` comes again
    /// when it arrives.
    Lapsed,
    /// Denied in the browser.
    Denied,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    Insert(char),
    /// One paste, as a single chunk. Newlines inside go in verbatim.
    Paste(String),
    Backspace,
    Delete,
    DeleteWord,
    /// The narrower word, stopping at punctuation (`Alt+Backspace`·`Alt+D`). `DeleteWord`
    /// (`Ctrl+W`) takes a whole path; these take it a segment at a time. readline binds both.
    DeleteWordBefore,
    DeleteWordAfter,
    /// From the cursor to the end (`Ctrl+K`). Its backward half is `KillToStart`.
    KillToEnd,
    /// Opens the search over what has been sent (`Ctrl+R`).
    OpenHistory,
    /// A character typed into a list that carries its own query (the history search).
    ///
    /// **Separate from `Insert`** precisely because it must not reach the draft: the `/` and `@`
    /// lists narrow from what is being written, and this one narrows without disturbing it.
    PickType(char),
    /// Erases one character of that query.
    PickErase,
    /// Puts back what the last kill took (`Ctrl+Y`). **The only way back from a kill** — this
    /// input has no undo, so a kill with nowhere to put the text loses a long draft outright.
    Yank,
    Left,
    Right,
    /// One line up or down inside a draft that has lines in it. **Not history** — that is
    /// `RecallOlder`, which these fall through to at the top and bottom of the draft.
    CursorUp,
    CursorDown,
    WordLeft,
    WordRight,
    Home,
    End,
    Submit(String),
    /// Ctrl+C with something typed: the draft goes, whole.
    ClearDraft,
    /// A picture into the draft: its marker at the cursor, its bytes into `State::images`.
    AttachImage(crate::pasted::Image),
    Wheel(i32),
    /// Keyboard page scroll. Same sign as `Wheel` — positive goes up. The wheel is
    /// the only other way to scroll, and not every terminal delivers wheel events
    /// (mobile SSH, tmux without mouse) — history must be reachable by keyboard alone.
    Page(i32),
    ToggleFold,
    /// Unfolds the plan waiting to be approved, or folds it again.
    TogglePlan,
    /// Where the mouse was pressed. Screen coordinates.
    Press(u16, u16),
    /// Where the mouse was pressed **by the click that gave this window focus.**
    ///
    /// Same coordinates, same drag — the whole of the difference is that letting go without
    /// moving is **not** a click. That is the accident the old swallow existed to prevent (an
    /// incidental click folding a card nobody aimed at), and swallowing the press outright also
    /// threw away the gesture: on a setup where focus follows the pointer — Hyprland's
    /// `follow_mouse = 1` is one — the *first* press after the pointer arrives in the window
    /// falls inside the grace, and reaching for the mouse is exactly what brings the pointer in.
    ActivatingPress(u16, u16),
    /// A Ctrl+click landed on a link. The URL is opened by the OS (I/O side).
    OpenLink(String),
    /// Where it moved to while held.
    DragTo(u16, u16),
    /// The moment it was released. If it never moved, count it as a click.
    Release,
    ClearSelection,
    /// Put the selection on the clipboard (`Ctrl+C` over a selection, `Ctrl+Shift+C` always).
    /// I/O only, like `Repaint` — the generic rule in `apply` then drops the highlight.
    Copy,
    /// Put the enrollment code on the clipboard (`c` in its window). I/O only.
    CopyCode,
    /// Read the system clipboard and paste it (`Ctrl+V`). I/O only; it comes back as a `Paste`.
    PasteClipboard,
    /// Redraw the whole screen. Changes no state at all — only the I/O side handles it.
    Repaint,
    /// Stop the process for the shell's job control (Ctrl+Z). I/O only, like `Repaint`.
    Suspend,
    /// Operating the question screen.
    AskUp,
    AskDown,
    AskToggle,
    AskConfirm,
    AskCancel,
    /// Any key but Enter while Reject waits for its confirmation: Reject is dropped.
    AskDisarm,
    /// Opening/operating the list.
    OpenPicker,
    PickUp,
    PickDown,
    /// Choose the current row. What that becomes is the I/O side's job.
    PickConfirm,
    /// Put the current row up for deletion. **Asks first** — nothing reaches the server until the
    /// question in the footer is answered.
    PickDelete,
    /// Take the question back down, having deleted nothing.
    PickDeleteCancel,
    /// Back. From the session level to the project list; at the project level, close.
    PickBack,
    /// **Open the note under the list, or hold it back to a line again.** A shape rather than a
    /// choice: the cursor does not move, and nothing here reaches the server.
    PickExpand,
    /// The new-project form. Next field / previous field / create / close.
    FormNext,
    FormPrev,
    FormConfirm,
    FormCancel,
    /// Close the popup panel (Esc or Enter).
    PanelClose,
    /// Scroll the popup panel. Positive scrolls toward the top.
    PanelScroll(i32),
    /// Move a panel's own cursor (`/mode`). Positive is down.
    ///
    /// **A panel that draws a cursor beside a row has to answer to the arrows.** `/mode` used to
    /// take `↑↓` as a scroll over a list that already fitted, so the keys did nothing at all — in
    /// every terminal, not only in kitty.
    PanelMove(i32),
    /// Apply the row a panel's cursor is on (Enter/Space on `/mode`).
    PanelChoose,
    /// Move focus between the panel body and its button (Tab). No-op without one.
    PanelFocus,
    /// Activate the focused panel button (Enter/Space while it is focused).
    /// `apply` turns it into the same path as the matching slash command.
    PanelActivate,
    /// Move the settings form's cursor between rows (↑↓). Positive is up.
    ConfigMove(i32),
    /// Walk the value under the settings form's cursor (←→). Positive is right.
    ConfigShift(i32),
    /// Take the settings form's draft and close it (Enter).
    ///
    /// **Esc is `PanelClose`, which throws the draft away** — that is the whole reason the
    /// form edits a draft instead of the live settings.
    ConfigSave,
    /// Move the manager's cursor (`/mcp`·`/plugin`). Positive is down.
    ManagerMove(i32),
    /// Switch what the manager's cursor is on (Enter/Space) — on or off, whichever it is not.
    ManagerAct,
    /// Take the row under the manager's cursor away. **Asks first**: the second press is the
    /// answer.
    ManagerRemove,
    /// Fetch the newest version of the fetched plugin under the cursor.
    ManagerUpdate,
    /// Read the disk again — another window or another client may have changed it.
    ManagerReload,
    /// Open the add form (`a`).
    ManagerAdd,
    /// Put the form away without adding anything (Esc while it is open).
    ManagerFormClose,
    /// Move between the form's fields. Positive is down.
    ManagerFormMove(i32),
    /// Walk the value in the form's field. Positive is right — a choice cycles, text moves its
    /// caret.
    ManagerFormShift(i32),
    /// Enter: the next field, and on the last one it adds.
    ManagerFormNext,
    CycleMode,
    /// From the start of the draft up to the cursor (`Ctrl+U`). With the cursor at the end —
    /// where it nearly always is — that is the whole draft, which is what this used to be.
    KillToStart,
    /// Walk one step back through what was sent and bring it back.
    RecallOlder,
    /// Walk one step forward out of the recall. Past the bottom the input clears.
    RecallNewer,
    /// The answer to an approval window. **There is no limit on how long it waits** —
    /// the user may come back to it minutes later, so the window must not vanish on its own.
    /// One Ctrl+C. It only arms the quit; the second press is what actually quits.
    ArmQuit,
    Cancel,
    Quit,
    /// Close the enrollment code window. **Esc is the only key that closes it** — if any
    /// other key clears it away, the approval step goes by without the code ever being seen.
    EnrollClose,
    Frame(Frame),
}

pub struct State {
    pub timeline: Timeline,
    /// This session's todo list, rebuilt from its todo tool calls (`todos.rs`).
    pub todos: crate::todos::Todos,
    /// Whether a subagent in this conversation is still working, worked out each frame
    /// (`widgets::draw`). Its dot blinks and its row breathes even after the turn that started it
    /// has ended, so the frames for that are owed while this is set.
    pub subagent_running: bool,
    /// Whether the sidebar's todo list is open whole (`widgets::sidebar::TODOS_LINK`).
    pub todos_open: bool,
    pub folds: Folds,
    pub input: Input,
    pub scroll: Scroll,
    pub running: bool,
    pub connected: bool,
    /// What this terminal was found to be able to do (`term.rs`). Read once at startup — the
    /// answer cannot change while the process runs, and looking it up per frame would put an
    /// environment read inside the draw loop.
    pub caps: crate::term::Caps,
    /// Whether the "your copy stayed in here" word has been said. **Once per run** — it is the
    /// same sentence every time, and a notice that repeats on every drag is one that gets in the
    /// way of the thing being copied.
    pub said_clipboard_note: bool,
    /// Whether anything has attached **at any point in this run**. Distinct from `connected`: what
    /// the screen can offer depends on there having been a session at all, not on there being one
    /// right now, so a brief drop must not take the whole screen away.
    pub ever_connected: bool,
    /// What to say and when it was said. **It fades on its own once time passes.**
    ///
    /// Holding on to a past circumstance ("Zyris로는 아직 만들 수 없습니다") means that
    /// spot can no longer say what is happening now. Keep it long enough to read, then clear.
    status: Option<(String, Instant, Severity)>,
    /// Permission mode. Not sent to the server yet — only shown and cycled.
    pub mode: Mode,
    /// Name of the currently attached agent, for the bottom bar.
    pub agent: String,
    /// When Ctrl+C was pressed once. Pressing again within this window quits.
    pub quit_armed_at: Option<Instant>,
    /// Set by `/quit`. The I/O side sees it and breaks out of the loop.
    ///
    /// `apply` is pure, so it cannot quit here — same trick as `outbox`/`flush_queue`.
    pub quitting: bool,
    /// The newest release, once the check has answered. `/update` uses it rather than asking
    /// again — the answer does not change between one keystroke and the next.
    pub update_tag: Option<String>,
    /// Set when an update should be installed. The I/O side picks it up, hands over to the
    /// helper and ends this process; `apply` cannot do any of that.
    pub update_wanted: bool,
    /// Have we already asked for this turn to stop?
    ///
    /// **What says the turn is on its way out.** Esc asks for it (`Action::Cancel`), and until
    /// the server answers, the activity line says so rather than looking frozen. **Ctrl+C never
    /// sets this** — ending the window and ending the turn are two different things, and only one
    /// of them can be taken back (2026-09-15).
    pub stopping: bool,
    /// Text selected in the transcript area. **It goes to the system clipboard on release.**
    pub selection: Option<String>,
    /// What was sent in this session. ↑ brings it back. Newest is last.
    pub sent: Vec<String>,
    /// Typed while a turn was running. **It has not gone to the server yet.** Sent in order
    /// once the turn ends.
    ///
    /// Sending mid-work can make the agent lose track of what it was doing, and above all
    /// **once sent it cannot be edited.** Held here, ↑ pulls it back out to fix.
    pub queued: Vec<String>,
    /// Should the queue be flushed now? The I/O side sees it and takes it.
    pub flush_queue: bool,
    /// Where the recall currently sits (index into `sent`). Editing the text releases it.
    recall: Option<usize>,
    /// The position to hand to `turn_events(after:)` on reconnect.
    pub last_cursor: Option<i64>,
    /// Line count and height of the transcript area as last drawn.
    ///
    /// `apply` has to stay pure, so it cannot know the viewport size by itself. The widget
    /// writes it here every frame and wheel handling reads that value. 0 means nothing has
    /// been drawn yet, so the wheel does nothing — before the first frame there is nothing
    /// to scroll either.
    pub view_total: usize,
    pub view_height: usize,
    /// Top-left screen coordinate of the transcript area. Used to map mouse coordinates to
    /// row/column.
    pub view_origin: (u16, u16),
    /// Index of the line currently at the top of the screen.
    pub view_top: usize,
    /// The transcript lines we built. **Only changed items are drawn again.**
    ///
    /// This used to be rebuilt in full every frame, which got linearly heavier as the
    /// conversation grew and blew the frame budget — that is what made glyphs overprint
    /// each other and the app lag.
    pub rows_cache: crate::rows::Cache,
    /// Row index → seq of the card that pressing that row folds and unfolds.
    pub view_cards: std::collections::HashMap<usize, i64>,
    /// The **effective** open state of each foldable node, as the last frame drew it.
    ///
    /// A click toggles from what is on screen, not from what is stored: a card with no fold state
    /// draws open while its stored `Fold` is `open: false`, so flipping the stored value there set
    /// `open: true` and the card did not move.
    pub view_open: std::collections::HashMap<i64, bool>,
    /// The links on the visible transcript lines, in screen coordinates' line order.
    /// `transcript::draw` fills it from the rows cache; `widgets::draw` wraps those cells
    /// in OSC 8 so the terminal makes them Ctrl+clickable.
    pub view_links: Vec<Vec<crate::markdown::Link>>,
    /// **Where each drawn conversation line's own text starts**, parallel to the lines the
    /// transcript last drew. `transcript::draw` fills it from the rows cache; the selection starts
    /// where the text does, so a drag never picks the margin up (`rows::furniture_width`).
    pub view_body: Vec<u16>,
    /// Links visible in the final composed frame, in absolute screen cells. Rebuilt every frame
    /// so an overlay can replace both the drawing and the hit target underneath it.
    pub screen_links: Vec<ScreenLink>,
    /// The pull request's number on the git strip, as drawn last frame. **A plain click opens it**
    /// (user decision, 2026-12-05): that row starts no selection, so the click means nothing else.
    pub pull_link: Option<ScreenLink>,
    /// Pictures put into a draft, each by the marker that stands for it in the text. One goes out
    /// with the message whose text still holds its marker (`pasted`).
    pub images: Vec<(String, crate::pasted::Image)>,
    /// How many pictures this window has numbered, so a marker is never used twice.
    pub images_made: usize,
    /// The selected range, in **screen** coordinates. **It survives releasing the mouse** — if
    /// it vanished on release there would be no moment to press Ctrl+C.
    ///
    /// **It survives scrolling too**, by riding along with the conversation: the drawing side
    /// moves it by however far the text under it has travelled since `drag_top`. It used to be
    /// dropped instead, and one notch of the wheel looked like the selection had been lost, copied
    /// text and all (reported 2026-08-17). A highlight that reaches past the conversation — onto
    /// the input line or the bars, which do not scroll — is still dropped, because half of it
    /// sliding out from under the other half is worse than none.
    pub drag: Option<crate::selection::Drag>,
    /// Which line of the conversation was at the top when the highlight was made, so the drawing
    /// side can work out how far its text has moved since.
    pub drag_top: usize,
    /// The conversation line the drag was started on, while the button is still down.
    ///
    /// **The end held under the mouse and the end left behind move differently.** Scrolling moves
    /// the text, so the anchor has to travel with it to stay on the word it was put on — but the
    /// mouse has not moved, so its end must stay exactly where it is. Riding both ends along
    /// together, which is right once the button is up, made a scroll slide the whole highlight
    /// away from the pointer instead of extending it (reported 2026-08-18). Keeping the anchor's
    /// line here is what lets it be worked out afresh at any scroll position — and worked out
    /// again correctly when scrolled back, which clamping it to the edge alone could not do.
    ///
    /// `None` when the press did not land in the conversation, where there is nothing to scroll.
    pub drag_anchor: Option<usize>,
    /// When each open fold was opened, for as long as its body is still arriving. Entries are
    /// dropped as they finish, so this is empty on an idle screen.
    pub opened_at: std::collections::HashMap<i64, Fade>,
    /// How long one frame is meant to take, so the drawing side can turn `tick` into a duration
    /// without reading a clock. Set once from `frame_interval`.
    pub frame_ms: u64,
    /// The highlight moved without the mouse moving, so the text under it is no longer what was
    /// copied. Recomputed once the next frame has been drawn — that is when the screen it reads
    /// from is the screen it now covers.
    pub selection_stale: bool,
    /// Is the button held down right now? The range only grows while it is.
    pub dragging: bool,
    /// **The press now in flight is the one that focused this window**, so letting go without
    /// moving must not count as a click. Overwritten by the next press, read when the button
    /// comes up (`Release`).
    pub press_cannot_click: bool,
    /// A link a plain click landed on, for the I/O side to open (`open_link`).
    pub link_out: Option<String>,
    /// When the last press landed and where — a second one on the same row within [`DOUBLE_CLICK`]
    /// is a double click, and it takes that row.
    pub last_press: Option<(Instant, u16, u16)>,
    /// **The fold a single click just toggled**, if it toggled one, so the double click that may
    /// follow can put it back. A double click asks for the line, not for a card to open.
    pub click_flipped: Option<i64>,
    /// The visible text of the last drawn frame, one `String` per screen row. Mouse selection
    /// reads from this — a drag anywhere on the screen extracts what it covers.
    pub screen: Vec<String>,
    /// The question being answered right now (its seq and state).
    ///
    /// A question lands here on its own when it arrives — the turn is blocked waiting for
    /// the answer, so the user should not have to open it separately.
    pub asking: Option<(i64, crate::question::Answering)>,
    /// The question last put away with Esc, so its own frame coming round again does not put it
    /// back up. An answer can just as well be a plain message.
    pub dismissed_question: Option<i64>,
    /// The plan waiting to be approved, if one is. **Not in `asking`** — a question replaces the
    /// input because answering it *is* the message, while a plan is decided by an ordinary message
    /// and the draft has to stay reachable to say what to change.
    pub plan: Option<crate::plan::Plan>,
    /// The area the question screen occupies. Used to map a click to a row.
    pub ask_area: Option<ratatui::layout::Rect>,
    /// Where the sidebar was drawn, so a click on it is not taken for a click on the conversation
    /// row beside it. `apply` is pure — the drawing side writes it down, the way `view_total` is.
    pub sidebar_area: Option<ratatui::layout::Rect>,
    /// A message `apply` has decided goes out now. The I/O side takes it right after `apply` and
    /// sends it.
    ///
    /// **Every way a message leaves ends here** — Enter in the input, a question card's answer, a
    /// plugin command's prompt. The I/O side used to decide for itself whether a `Submit` went out,
    /// by rules of its own, and when `apply` stopped holding messages typed mid-turn the loop kept
    /// skipping them: the line was echoed as sent and never reached the server. One field that
    /// `apply` fills is one decision, made once.
    pub outbox: Option<String>,
    /// The slash commands the plugins add (`plugin::commands`). **Read once at startup** — they
    /// are files on disk, and re-reading them per keystroke would put disk access in the draw loop.
    pub plugin_commands: Vec<crate::plugin::PluginCommand>,
    /// The open project/session list.
    pub picker: Option<crate::picker::Picker>,
    /// Cached last-turn outcome per session id, so the picker's real-time refresh does not
    /// refetch every thread's history on each poll. `Unknown` = nothing to cache yet, so the
    /// next refresh derives it again.
    pub thread_status: std::collections::HashMap<String, crate::picker::ThreadStatus>,
    /// Whether a session was running on the last refresh. A running→idle transition means a
    /// turn just finished, so its cached outcome must be re-derived.
    pub thread_was_running: std::collections::HashMap<String, bool>,
    /// What the project we are in is called. `Session` carries only its id, and an id on the
    /// bottom bar says nothing — so the name is kept here, taken wherever one is entered.
    /// `None` until a project has been chosen.
    pub project_name: Option<String>,
    /// A thread's history is on its way. **The old thread stays on screen until it lands** —
    /// blanking the transcript first would leave an empty window for however long the fetch
    /// takes, and the activity line says what is going on instead.
    pub loading_history: bool,
    /// The new-project form. Opens when "＋ 새 프로젝트" is chosen from the ← list.
    /// **The list stays underneath**, so closing with Esc returns right to that spot.
    pub new_project: Option<crate::newproject::Form>,
    /// The `/github` screen. **Where a reviewer token gets pasted** — device flow cannot produce a
    /// fine-grained token, and a fine-grained one is the only kind that can be narrowed to pull
    /// requests on one repository.
    pub github_form: Option<crate::githubform::Form>,
    /// What that screen asked the I/O side to do. Cleared once taken, the way `project_out` is.
    pub github_out: Option<crate::githubform::Ask>,
    /// The popup panel `/mode`·`/mcp`·`/skills`·`/plugin`·`/account`·`/status` open.
    /// `None` is the ordinary state; Esc or Enter closes it.
    pub panel: Option<crate::panel::Panel>,
    /// Filled when the form takes Enter — (name, description). The I/O side does the
    /// creating.
    pub project_out: Option<(String, String)>,
    /// What the `/mcp`·`/plugin` manager asked for.
    ///
    /// **`apply` is pure, so every act lands here** — switching a server on, taking an entry out
    /// of a config file, deleting a fetched plugin — and the loop below carries it out, the same
    /// way `command_out` and `project_out` are carried. The panel stays up across it: it is the
    /// thing being used, and closing on every toggle would mean reopening it for the second one.
    pub manager_out: Option<ManagerAsk>,
    /// Session usage — credits, context, tokens. Polled off the draw loop (`Frame::Poll`) and
    /// shown on the bottom bar's right edge.
    pub usage: crate::usage::Usage,
    /// The goal and artifacts the right-hand column shows (`sidebar.rs`).
    pub sidebar: crate::sidebar::Sidebar,
    /// What to use as the terminal window title. Changes once the session gets a title.
    pub title: String,
    /// Where the breath is measured from.
    ///
    /// **A clock, because a frame count is not one.** A timer fire is not a draw: the streaming
    /// gate drops some of them without drawing, a keystroke and the healing repaint draw extra
    /// frames between two of them, and a stalled loop fires several back to back. An animation
    /// stepped by the fire count runs at a tempo that has nothing to do with time, which is what a
    /// person sees as it stalling and then rushing.
    ///
    /// A test picks a phase by moving this back rather than by sleeping.
    pub breath_origin: Instant,
    /// Where the blink is measured from. **Its own clock, for the same reason as
    /// [`State::breath_origin`]** — a tempo stepped by a frame count runs at whatever rate the
    /// frame timer happens to be set to, which is how the working dot came to blink three times
    /// faster the day the local default went from 20fps to 60fps (2026-09-14).
    ///
    /// A test picks a phase by moving this back rather than by sleeping.
    pub blink_origin: Instant,
    /// What the tools resolve relative paths against. The screen has to show it, or there is
    /// no telling which repo the `src/app.rs` on a tool line belongs to.
    pub cwd: std::path::PathBuf,
    /// What git says about `cwd` right now. `None` is the ordinary case on a machine without
    /// git, and the strip then shows the path with nothing after it.
    pub repo: Option<crate::repo::Repo>,
    /// The pull request this branch is on. **Held apart from `repo`** — the git poll runs every
    /// few seconds and would wipe this one every time it landed.
    pub pull: Option<crate::repo::Pull>,
    /// A pull request that landed, was shown, and has had its moment. **Never drawn again** —
    /// otherwise the next poll puts it straight back and it never goes away.
    pub pull_let_go: Option<u64>,
    /// The home directory, for shortening the path to `~/…`. Read once — the strip is drawn
    /// every frame and must not touch the environment.
    pub home: Option<std::path::PathBuf>,
    /// PTYs currently open. **If they are invisible a ghost shell runs** — a shell the agent
    /// opened stays there without the user knowing.
    pub shells: Vec<Shell>,
    /// Jobs running in the background right now. They drop out when they end — what the user
    /// wants to know is **what is running now**, and the agent reads finished output with
    /// `wait.logs`.
    /// **Which conversation is on screen.** A job row carries the conversation that asked for
    /// it (`JobRow::session`), and the only way to say whether that is *this* one is to know
    /// which one this is — the screen side cannot ask `Session`. Kept level by the loop, in one
    /// place; `None` before anything has attached.
    pub session_id: Option<String>,
    pub jobs: Vec<JobRow>,
    /// A slash command the user typed. `run()` picks it up and runs it — same trick as
    /// `outbox`.
    pub command_out: Option<String>,
    /// The enrollment code window. **It lands here on its own when re-enrollment starts.**
    ///
    /// `None` is the normal state. If the credential is revoked or refresh fails for good,
    /// upstream calls `EnrollmentUi::show` and that fills this slot (`enroll::ScreenEnroll`).
    /// Closing with Esc puts it back to `None` — enrollment itself keeps running in the
    /// background, and `EnrollDone` closes it once approved.
    pub enroll: Option<EnrollView>,
    /// The tool call running right now — (id, the tool's name, when it started).
    ///
    /// The activity line reads **one** fact off this: a call is running, which is what `working`
    /// means on that line (issue #34, 2026-09-18). The name and the start time are kept because a
    /// later `ExecDone` has to clear the right one when calls overlap.
    pub running_tool: Option<(u64, String, Instant)>,
    /// **The newest reasoning title of the run on screen** — the very words the reasoning chip
    /// under the work card is wearing.
    ///
    /// The activity line wears it while the agent is thinking and nothing is running (user
    /// decision, 2026-09-18, issue #34). Kept off the entry stream rather than read out of the
    /// timeline: `Timeline::items` needs `&mut` and rebuilds lazily, while the activity line is
    /// drawn from `&State` (`widgets::activity::parts`). `None` until the server titles a block —
    /// the side model may be off, and the title lands a moment after the block opens.
    pub reasoning_title: Option<String>,
    /// Set by the self-healing tick. The next draw **forces every cell out again** —
    /// the `AlwaysUpdate` flag bypasses the diff and overwrites. It does not clear, so it
    /// does not flicker.
    pub force_update: bool,
    /// Self-heal while a turn is running. **Only blank cells are forced out again** —
    /// residue only ever hides on blank cells, and a space is safe to overlap with
    /// anything, so on a slow SSH link it can never show the same word twice.
    ///
    /// Reachable only by asking for it (`$ZYRIS_CODE_HEAL=blank`); the default heal is the
    /// trailing-cell pass in `widgets::draw`, which is what the residue actually is.
    pub force_update_blank: bool,
    /// **The cells that were the trailing half of a wide glyph**, as the last frame drew them.
    ///
    /// One flag per buffer cell, in buffer order. ratatui skips the cell after a wide character
    /// — it trusts the terminal to paint the glyph across both — so when a wide glyph turns into
    /// a narrow one, that cell reads as unchanged on both buffers and is never written again,
    /// leaving the right half of the old glyph on screen. Knowing which cells those were is what
    /// lets that be fixed where it happens, instead of re-emitting the screen on a timer.
    pub prev_wide: Vec<bool>,
    /// The screen language. `/config lang` changes it and it moves together with `lang::current()`.
    pub lang: crate::lang::Lang,
    /// The settings `/config` shows and changes. The gate reads `dir_access` through the
    /// bridge; `default_mode` decides the mode the next launch opens in.
    pub config: crate::config::Config,
    /// Set while a `/reconnect` is on its way. **The drop that follows is not a failure.**
    ///
    /// Without it the deliberate reconnect reports itself in red as "the connection was lost" —
    /// true, but it reads as something having gone wrong when it is the thing that was asked for.
    pub reconnecting: bool,
    /// Why the connection last dropped, while it is still down.
    ///
    /// **"Connecting…" with no reason, for minutes, is the whole of what a person used to see.**
    /// The reason went by once as a six-second notice and then lived only in the log; kept here,
    /// the activity line goes on saying it until the connection is back.
    pub dropped_because: Option<String>,
    /// Raised when the settings changed and the disk and the gate have yet to hear about it.
    ///
    /// **`apply` is pure, so it cannot save.** The I/O loop takes this down the same way it
    /// takes `command_out` — and forgetting to carry a setting to `bridge.sync` is exactly
    /// how `/mode` once left the gate on the old mode.
    pub config_out: bool,
    /// Every file under the working directory, walked once and kept for the rest of the run.
    ///
    /// **Empty means "not walked yet", which is why the walk is asked for at most once.** A
    /// directory with no files at all would ask again on each `@`, which costs a spawn and shows
    /// the same empty box — a fair trade for not carrying a second flag to say the same thing.
    pub files: Vec<String>,
    /// Set when the file list is wanted and has not been walked. **`apply` is pure, so it cannot
    /// walk** — the I/O loop takes this down, the same way it takes `command_out`.
    pub files_wanted: bool,
}

/// One row for a job running in the background.
#[derive(Debug, Clone)]
pub struct JobRow {
    pub id: String,
    pub label: String,
    /// The time is not carried in the frame but **stamped where it is received** — same way
    /// as `running_tool`.
    pub since: Instant,
    /// **The conversation that asked for it**, when the server said. `None` for an older
    /// attacca, and then the row is treated as this conversation's — an unattributed job is
    /// better read as ours than hidden.
    pub session: Option<String>,
}

/// One shell the agent left open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shell {
    /// The PTY identifier `terminal.open` returned. Used to find it when closing.
    pub id: String,
    /// The human-readable name. Usually the shell executable's name.
    pub name: String,
}

impl Default for State {
    fn default() -> Self {
        Self {
            timeline: Timeline::new(),
            todos: crate::todos::Todos::new(),
            subagent_running: false,
            todos_open: false,
            folds: Folds::new(),
            input: Input::new(),
            scroll: Scroll::new(),
            running: false,
            connected: false,
            ever_connected: false,
            // **Not the environment's.** A test's frame must not change colour with the terminal
            // the tests happen to run in; `run_inner` reads the real one.
            caps: crate::term::Caps { mouse: true, ..Default::default() },
            said_clipboard_note: false,
            status: None,
            mode: Mode::default(),
            agent: String::new(),
            quit_armed_at: None,
            quitting: false,
            update_tag: None,
            update_wanted: false,
            stopping: false,
            selection: None,
            sent: Vec::new(),
            queued: Vec::new(),
            flush_queue: false,
            recall: None,
            last_cursor: None,
            view_total: 0,
            view_height: 0,
            view_origin: (0, 0),
            view_top: 0,
            rows_cache: crate::rows::Cache::new(),
            view_cards: std::collections::HashMap::new(),
            view_open: std::collections::HashMap::new(),
            view_links: Vec::new(),
            view_body: Vec::new(),
            screen_links: Vec::new(),
            pull_link: None,
            images: Vec::new(),
            images_made: 0,
            drag: None,
            drag_top: 0,
            drag_anchor: None,
            opened_at: std::collections::HashMap::new(),
            frame_ms: 50,
            selection_stale: false,
            dragging: false,
            press_cannot_click: false,
            link_out: None,
            last_press: None,
            click_flipped: None,
            screen: Vec::new(),
            asking: None,
            dismissed_question: None,
            plan: None,
            ask_area: None,
            sidebar_area: None,
            outbox: None,
            plugin_commands: Vec::new(),
            picker: None,
            thread_status: std::collections::HashMap::new(),
            thread_was_running: std::collections::HashMap::new(),
            project_name: None,
            loading_history: false,
            new_project: None,
            github_form: None,
            github_out: None,
            panel: None,
            project_out: None,
            manager_out: None,
            usage: crate::usage::Usage::default(),
            sidebar: crate::sidebar::Sidebar::default(),
            title: "Zyris Code".into(),
            breath_origin: Instant::now(),
            blink_origin: Instant::now(),
            // Must be **the same place** the tools use. `tools::working_dir` is the one
            // definition.
            cwd: crate::tools::working_dir(),
            repo: None,
            pull: None,
            pull_let_go: None,
            home: crate::conn::user_home(),
            shells: Vec::new(),
            jobs: Vec::new(),
            command_out: None,
            enroll: None,
            running_tool: None,
            reasoning_title: None,
            force_update: false,
            force_update_blank: false,
            prev_wide: Vec::new(),
            session_id: None,
            lang: crate::lang::current(),
            config: crate::config::Config::default(),
            reconnecting: false,
            dropped_because: None,
            config_out: false,
            files: Vec::new(),
            files_wanted: false,
        }
    }
}

/// After one Ctrl+C, pressing again within this window quits.
pub const QUIT_WINDOW: Duration = Duration::from_millis(1500);

/// Two presses on the same row within this window are a double click, and the row is selected.
pub const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// A fold on the move, on its way in.
#[derive(Debug, Clone, Copy)]
pub struct Fade {
    pub at: Instant,
}

/// How long the body of a fold takes to arrive.
///
/// **Short enough to be over before it is waited on.** This is feedback that something opened, not
/// a thing to watch; the web page this app is modelled on lands its rows in 320ms and this is the
/// same order. It also bounds the extra drawing — the frame loop keeps redrawing for exactly this
/// long after a fold and then goes quiet again.
pub const FADE_IN: Duration = Duration::from_millis(260);

/// A column past the right of any terminal, for the end of a selection that carries on below what
/// can be seen. Both the highlight and the extraction clamp a column to the width they are given,
/// so this reads as "to the end of the line" without either having to be told about the other.
///
/// **Not `usize::MAX`**: the end column has one added to it before it is clamped, and that would
/// wrap.
const PAST_THE_RIGHT_EDGE: usize = u16::MAX as usize;

/// The gap that marks a paste burst. Terminals without bracketed paste let a paste through
/// as keys arriving a few ms apart — a speed no human can type at.
const PASTE_BURST: Duration = Duration::from_millis(25);

/// How many keys have to arrive at that speed, one after another, before an Enter among them is
/// read as a paste's newline rather than as a person's Enter.
///
/// **One key is not a paste, and taking it for one cost every message.** The rule used to be "the
/// key before this Enter was less than `PASTE_BURST` ago", which an input method satisfies on its
/// own: fcitx commits the syllable still being composed **as Enter is pressed**, so the app is
/// handed the committed character and the Enter in one read, microseconds apart — and the first
/// Enter after any Korean word became a newline, with the message going out only on the second
/// (reported 2026-09-15). A paste is not one key beside an Enter, it is a run of them: a word's
/// end commits one or two characters, a pasted line is many.
const PASTE_RUN: usize = 3;

/// Keys arriving at paste speed, and how many of them have done so in a row.
///
/// **A press only.** Windows sends a press and a release for every key, and a release is not
/// something anyone typed — counted, it would make a burst out of half as many presses.
#[derive(Debug, Default)]
struct PasteBurst {
    last: Option<Instant>,
    run: usize,
}

impl PasteBurst {
    /// Records one key press and answers whether it landed inside a **sustained** run of
    /// paste-speed keys — itself included.
    fn press(&mut self, at: Instant) -> bool {
        let rapid = self.last.is_some_and(|prev| at.duration_since(prev) < PASTE_BURST);
        let before = self.run;
        self.run = if rapid { before + 1 } else { 0 };
        self.last = Some(at);
        rapid && before >= PASTE_RUN
    }

    /// The same for a whole key event. A release is never part of a burst — and never breaks one
    /// either, because it is not a key.
    fn key(&mut self, key: &KeyEvent, at: Instant) -> bool {
        if key.kind == KeyEventKind::Release {
            return false;
        }
        self.press(at)
    }
}

/// How long a notice stays on screen. Plenty to read one sentence.
/// **`ZYRIS_CODE_REDUCE_MOTION` stops the blink and the breath.** Both are clocks read through
/// `blink_ms` and `breath_ms`; frozen at zero the dot stays lit and the text stays at full colour,
/// and the tick has nothing to redraw for them. Read once, like the rest of the environment.
fn reduce_motion() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var("ZYRIS_CODE_REDUCE_MOTION").is_ok_and(|v| !v.is_empty() && v != "0")
    })
}

pub const STATUS_WINDOW: Duration = Duration::from_secs(6);
/// How long an error keeps the notice line against a neutral notice (`State::set_status`).
const ERROR_HOLD: Duration = Duration::from_secs(3);

/// The longest error the activity line is trusted to show whole (`State::set_error`): what is left
/// of an 80-column line after its dot and a little room.
const ERROR_LINE: usize = 60;

/// If the app has not ended this long after a shutdown signal, restore the screen and force
/// the exit. A safety net for the case where the loop is stuck and never sees the signal.
///
/// **Unix only, because the signals are.** Off unix nothing arms it, and a Windows build was
/// reporting it as dead code — six warnings on a contributor's first build of a public repo.
#[cfg(unix)]
const SHUTDOWN_FORCE: Duration = Duration::from_secs(5);

impl State {
    pub fn new() -> Self {
        Self::default()
    }

    /// Set what to say. Visible only for `STATUS_WINDOW` from this moment.
    ///
    /// **A notice does not push an error off the line before it could be read.** "Connected" after
    /// a blip replaced an MCP server's failure a moment after it arrived, and the person never
    /// learned the tool was missing. The error keeps the line for `ERROR_HOLD`; what was said
    /// meanwhile is dropped, not queued — it is news the line can do without.
    pub fn set_status(&mut self, message: impl Into<String>) {
        if let Some((_, at, Severity::Error)) = &self.status {
            if at.elapsed() < ERROR_HOLD {
                return;
            }
        }
        self.status = Some((message.into(), Instant::now(), Severity::Notice));
    }

    /// Say that something went wrong. **The activity line paints this differently.**
    ///
    /// Every notice used to be the same colour, errors included — so a failure looked exactly
    /// like "connected", on the one line whose whole job is to say what is happening.
    ///
    /// **An error too long for that one line is also said in the conversation.** The activity
    /// line is a single row that fades after `STATUS_WINDOW`: a connection error with its cause,
    /// or a server's error body, was cut at the right edge and gone six seconds later with nothing
    /// to scroll back to. A short one stays where it was, so the conversation is not filled with
    /// notices the line already said whole.
    pub fn set_error(&mut self, message: impl Into<String>) {
        let message = message.into();
        if message.contains('\n') || crate::markdown::display_width(&message) > ERROR_LINE {
            self.timeline.say(message.clone());
        }
        self.status = Some((message, Instant::now(), Severity::Error));
    }

    /// Take the notice down now rather than waiting for it to fade. Used when leaving a
    /// conversation — what it had to say stops being true the moment another is on screen.
    pub fn clear_status(&mut self) {
        self.status = None;
    }

    /// The notice to show right now. `None` once the time has passed.
    pub fn status(&self) -> Option<&str> {
        self.status_at(Instant::now())
    }

    /// How bad the current notice is. `Notice` when there is none.
    pub fn status_severity(&self) -> Severity {
        self.status_severity_at(Instant::now())
    }

    pub fn status_severity_at(&self, now: Instant) -> Severity {
        self.status
            .as_ref()
            .filter(|(_, at, _)| now.duration_since(*at) < STATUS_WINDOW)
            .map(|(_, _, s)| *s)
            .unwrap_or(Severity::Notice)
    }

    /// The variant that takes the clock. Split out so tests can fake time.
    pub fn status_at(&self, now: Instant) -> Option<&str> {
        self.status
            .as_ref()
            .filter(|(_, at, _)| now.duration_since(*at) < STATUS_WINDOW)
            .map(|(s, _, _)| s.as_str())
    }

    /// Remember it as something sent. The same message twice in a row is kept once —
    /// walking past the same line twice makes recall look broken.
    pub fn remember_sent(&mut self, text: &str) {
        if self.sent.last().map(String::as_str) != Some(text) {
            self.sent.push(text.to_string());
        }
    }

    /// Sends `text`: on screen now and into `outbox` for the I/O side — or, with nowhere to send
    /// it, held in `queued` until there is.
    ///
    /// **Held too while a thread's history is on its way.** The session has already moved, but
    /// the screen and `last_cursor` are still the old thread's: sent now, the echo is wiped when
    /// the history lands and the stream opens at the wrong place. It goes out as the history
    /// lands (`Frame::History`).
    fn post(&mut self, text: String) {
        if !self.connected || self.loading_history {
            self.queued.push(text);
            return;
        }
        self.timeline.echo(text.as_str());
        self.start_sending();
        self.outbox = Some(text);
    }

    /// **A message is out and nothing of its turn has come back**: say so under it (user decision,
    /// 2026-12-05). Taken down by the first thing of the turn that is not the message itself
    /// (`Frame::Event`), a send that failed (`unsend`), or leaving the conversation.
    ///
    /// **A new conversation says it is being set up**, an open one that the message is on its way
    /// (user decision, 2026-12-06): the first message of a conversation also waits for it to be
    /// made.
    pub fn start_sending(&mut self) {
        let text =
            if self.session_id.is_none() { self.lang.preparing() } else { self.lang.sending() };
        self.timeline.set_pending(Some(text.to_string()));
    }

    /// A message that did not go out. **It comes back into the draft and its echo comes off the
    /// conversation**, so nothing on screen reads as delivered and nothing has to be retyped.
    ///
    /// The draft may have been started again while the send was out; it is kept, after the text
    /// that came back, rather than overwritten.
    pub fn unsend(&mut self, text: &str, why: String) {
        self.timeline.set_pending(None);
        self.timeline.take_back(text);
        self.give_back(text);
        self.set_error(why);
    }

    /// Puts text that did not go out back at the front of the draft, keeping what is already there.
    fn give_back(&mut self, text: &str) {
        let draft = self.input.take();
        self.input.insert_str(text);
        if !draft.is_empty() {
            self.input.insert_str("\n");
            self.input.insert_str(&draft);
        }
    }

    /// Are we sitting on a recalled message right now? The ↑↓ arms look at this.
    pub fn recalling(&self) -> bool {
        self.recall.is_some()
    }

    /// Is a quit armed? It releases on its own once time passes.
    pub fn quit_pending(&self) -> bool {
        self.quit_pending_at(Instant::now())
    }

    /// The variant that takes the clock. Split out so tests can fake time.
    pub fn quit_pending_at(&self, now: Instant) -> bool {
        self.quit_armed_at.is_some_and(|t| now.duration_since(t) < QUIT_WINDOW)
    }

    /// The input a character goes into right now.
    ///
    /// While typing a question's free-text answer it is that one; otherwise the input at the
    /// bottom. Without this arm, characters typed as a direct answer land in the bottom
    /// input instead.
    pub fn editor(&mut self) -> &mut Input {
        match &mut self.asking {
            Some((_, a)) if a.typing => &mut a.input,
            _ => &mut self.input,
        }
    }

    /// Maps a screen coordinate to (row, column) in the transcript content. `None` outside
    /// the transcript area.
    ///
    /// The scroll offset has to be added — the first line on screen is not the first line of
    /// the content.
    pub fn content_at(&self, x: u16, y: u16) -> Option<(usize, usize)> {
        let (ox, oy) = self.view_origin;
        if x < ox || y < oy {
            return None;
        }
        let row = (y - oy) as usize;
        if row >= self.view_height {
            return None;
        }
        Some((self.view_top + row, (x - ox) as usize))
    }

    /// The conversation line under a cell, `None` off it **or under something laid over it** — a
    /// drag begun on a window must not be anchored to the text scrolling behind the window.
    fn conversation_row(&self, x: u16, y: u16) -> Option<usize> {
        self.content_at(x, y).filter(|_| !covered(self)).map(|(row, _)| row)
    }

    /// Whether the highlight lies entirely inside the conversation.
    ///
    /// **Only the conversation scrolls.** Below it sit the activity line, the input and the bars,
    /// and those stay where they are — so a highlight that reaches them cannot be moved as one
    /// piece, and half of it sliding out from under the other half reads as a rendering fault.
    pub fn drag_can_scroll(&self) -> bool {
        let top = self.view_origin.1 as usize;
        // A highlight on something laid over the conversation does not ride what is under it.
        !covered(self)
            && self.drag.is_some_and(|drag| {
                let ((r0, _), (r1, _)) = drag.ordered();
                r0 >= top && r1 < top + self.view_height
            })
    }

    /// **What the highlight covers, as text.** One place, because the colour on the cells and the
    /// words on the clipboard have to agree — reading the margins off the screen twice is how they
    /// drift apart.
    /// **Whether anything is highlighted or held to copy — what Ctrl+C asks before it wipes a
    /// draft.** The highlight on screen is `drag`; the words under it are `selection`, rebuilt from
    /// whatever frame was last drawn, and a rebuild that finds only blanks (the text moved, the
    /// drag ran over empty cells) sets it to `None` while the highlight stays. Asked of
    /// `selection` alone, Ctrl+C over a visible highlight wiped the draft (reported 2026-12-05):
    /// a highlight a person can see means copy, and nothing else.
    pub fn highlighted(&self) -> bool {
        self.selection.is_some() || self.drag.is_some_and(|d| !d.is_click())
    }

    pub fn selected_text(&self, drag: &crate::selection::Drag) -> String {
        crate::selection::extract(&self.screen, &self.screen_body(), drag)
    }

    /// **Where each row of the screen's own text starts**, one entry per drawn row.
    ///
    /// The conversation's rows are the layout's answer (`view_body`) — the layout is the only thing
    /// that knows what it drew in a line's margin. Everything else (the bars, the input, an overlay,
    /// a screen drawn before the first layout) has no such record, and there the text heuristic
    /// stands in.
    pub fn screen_body(&self) -> Vec<u16> {
        (0..self.screen.len()).map(|row| self.body_of(row)).collect()
    }

    /// Where row `row` of the screen's own text starts — the conversation's record where it has one.
    pub fn body_of(&self, row: usize) -> u16 {
        let top = self.view_origin.1 as usize;
        // **Not under an overlay.** The rows a window covers still have the hidden conversation's
        // record, and reading the window's text by it dropped line breaks and clipped its start.
        if !covered(self) && row >= top && row - top < self.view_body.len() {
            return self.view_body[row - top];
        }
        self.screen.get(row).map_or(0, |line| crate::selection::body_start(line) as u16)
    }

    /// Lets go of a highlight the conversation cannot carry. Called wherever it scrolls.
    pub fn drop_drag_that_cannot_scroll(&mut self) {
        if !self.drag_can_scroll() {
            self.drag = None;
        }
    }

    /// Opens a foldable node if it is shut, shuts it if it is open — and remembers that a person
    /// decided, so the run stops deciding for them.
    ///
    /// **Flips what is drawn, not what is stored.** A running card draws open while its stored fold
    /// still says `open: false`; flipping the stored one there does nothing visible at all. Written
    /// back at once rather than left to the next frame, so two clicks arriving before a repaint do
    /// not both read the same stale state and fold twice.
    ///
    /// **Closing a card forgets what was open inside it.** Every node lives in one flat map keyed by
    /// seq, so a chip or a tool row opened inside a card kept its entry when the card shut — and
    /// opening the card again brought all of it back, spilling out reasoning and tool output nobody
    /// had asked for since (reported 2026-08-18). Closing something is how a person says they are
    /// done with it.
    ///
    /// **One place, because there are two ways in** — a click and Ctrl+O. Written twice, one of them
    /// would eventually be the one that did not get the fix.
    pub fn flip_fold(&mut self, seq: i64) {
        let shown = self.view_open.get(&seq).copied();
        let fold = self.folds.entry(seq).or_default();
        fold.open = !shown.unwrap_or(fold.open);
        fold.user_touched = true;
        let now = fold.open;
        self.view_open.insert(seq, now);
        // **Opening grows downward** (user decision, 2026-12-05). A view stuck to the bottom
        // followed the new lines and slid everything above, the line just clicked included, up
        // the screen; let go of the bottom where it is and the rows above stay put.
        if now {
            self.scroll.stick = false;
        }
        // **Opening fades in; closing snaps shut.** An arrival is lines already laid out, so they
        // only have to be drawn washed out and brought up. A departure was given a fade of its own
        // once, and it was the thing that smeared a fade across the whole screen: it meant keeping
        // lines laid out that were on their way to not existing, and splicing them back into a
        // layout that had dropped them was where the smear came from (2026-08-18). Closing the
        // same way opening goes the other way is not worth that cost — the body is gone the moment
        // the fold flips, and the children it held are forgotten here too.
        if now && !self.still() {
            self.opened_at.insert(seq, Fade { at: Instant::now() });
        } else {
            self.opened_at.remove(&seq);
            for child in crate::rows::inside(self.timeline.items(), seq) {
                self.folds.remove(&child);
                self.view_open.remove(&child);
                self.opened_at.remove(&child);
            }
        }
    }

    /// Whether the fades are left out: asked for (`ZYRIS_CODE_REDUCE_MOTION`), or the terminal
    /// has too few colours to draw one.
    ///
    /// **A fade through sixteen colours is not a fade.** Every step lands on the nearest of them,
    /// so the breath was a title flipping between white and dark grey — invisible for half of
    /// each period on a theme whose bright black is its background — and under `NO_COLOR` it was
    /// cells re-sent twelve times a second for a change nobody could see.
    pub fn still(&self) -> bool {
        reduce_motion() || self.caps.colours.reduced()
    }

    /// How far into the breath the drawing side is, in milliseconds.
    ///
    /// **Read at draw time, from a clock.** Where the breath is depends on nothing but how long it
    /// has been going; which frames were drawn along the way is the drawing side's business and
    /// must not change the tempo.
    pub fn breath_ms(&self) -> u64 {
        if self.still() {
            return 0;
        }
        self.breath_origin.elapsed().as_millis() as u64
    }

    /// How far into the blink the drawing side is, in milliseconds.
    ///
    /// **Read at draw time, from a clock**, for the same reason as [`State::breath_ms`]: the tempo
    /// belongs to time, not to how many frames happened to be drawn along the way.
    pub fn blink_ms(&self) -> u64 {
        if reduce_motion() {
            return 0;
        }
        self.blink_origin.elapsed().as_millis() as u64
    }

    /// Ends the fades that have run their course, and collapses what was waiting on one.
    ///
    /// **The children are forgotten here rather than at the click.** Dropping them while the
    /// parent is still laid out open would change the shape of the very body being faded — the
    /// thing the person is watching would rearrange itself on the way out.
    ///
    /// Answers whether anything changed, so the frame loop knows to draw.
    pub fn settle_folds(&mut self) -> bool {
        let done: Vec<i64> = self
            .opened_at
            .iter()
            .filter(|(_, fade)| fade.at.elapsed() >= FADE_IN)
            .map(|(seq, _)| *seq)
            .collect();
        if done.is_empty() {
            return false;
        }
        for seq in done {
            self.opened_at.remove(&seq);
        }
        true
    }

    /// Is anything still fading in? The frame loop keeps drawing while this is true and stops on
    /// its own when it goes false, so an idle screen is idle again a moment after the last fold.
    pub fn opening(&self) -> bool {
        self.opened_at.values().any(|fade| fade.at.elapsed() < FADE_IN)
    }

    /// How far the body of each node has yet to come, as the fraction of the way to the background
    /// it is still drawn at — 1 is invisible, 0 is arrived. Nodes that have finished are left out.
    ///
    /// **Read while drawing rather than stored per line.** The lines a fold reveals are already
    /// built and cached; only their colour changes over these few frames, so this stays out of the
    /// cache entirely and is applied to the copies `Cache::window` hands back each frame.
    pub fn fading_in(&self) -> std::collections::HashMap<i64, f64> {
        self.opened_at
            .iter()
            .filter_map(|(seq, fade)| {
                let left = FADE_IN.checked_sub(fade.at.elapsed())?;
                let part = left.as_secs_f64() / FADE_IN.as_secs_f64();
                Some((*seq, part))
            })
            .collect()
    }

    /// What a scroll does to the selection.
    ///
    /// **A drag still being made is never let go of.** Scrolling out past the edge is how a
    /// selection longer than the screen gets made at all, and the far end is pinned to a pointer
    /// rather than to the text, so it cannot slide out from under the anchor — which is the whole
    /// reason a finished highlight spanning the bars is dropped instead. The anchor is put back on
    /// its line while drawing (`reanchor_drag`), where the new top is known.
    pub fn hold_or_drop_drag(&mut self) {
        if self.dragging && self.drag_anchor.is_some() {
            return;
        }
        self.drop_drag_that_cannot_scroll();
    }

    /// Puts the anchor of a drag still being made back on the line it was started on.
    ///
    /// **This is the one case where the two ends do not move together.** The anchor is on a word,
    /// so it goes wherever that word went; the far end is under a pointer that did not move, so it
    /// stays on its cell. Carrying both — right for a finished highlight, which rides the text as
    /// one piece — slid the whole thing away from the pointer, so scrolling to reach further
    /// selected no more than before it (reported 2026-08-18).
    ///
    /// **Called from the drawing side, every frame the button is down.** Which line is at the top
    /// is worked out while drawing (`view_top`), so `apply` cannot know where the anchor has got
    /// to — the same reason the viewport size is left here for it to read. Doing it every frame
    /// rather than on scrolls alone also covers the text moving underneath on its own, which is
    /// what a conversation stuck to the bottom does while an answer streams in.
    ///
    /// Afterwards the drag reads in current screen coordinates, so `drag_top` comes level: the
    /// travel it stood for has just been paid into the anchor.
    pub fn reanchor_drag(&mut self) {
        if !self.dragging {
            return;
        }
        let (Some(anchor), Some(drag)) = (self.drag_anchor, self.drag.as_mut()) else { return };
        let (oy, height) = (self.view_origin.1 as isize, self.view_height as isize);
        let row = oy + anchor as isize - self.view_top as isize;
        // Off either end, the anchor is held at the edge **and taken to the far side of the line**,
        // so the row still visible there is covered the whole way rather than stopping at whichever
        // column the drag happened to begin on. The line it truly sits on is kept in `drag_anchor`,
        // so scrolling back puts it exactly where it was rather than where it was clamped.
        let was = drag.from;
        drag.from = if row < oy {
            (oy as usize, 0)
        } else if row >= oy + height {
            ((oy + height - 1).max(oy) as usize, PAST_THE_RIGHT_EDGE)
        } else {
            (row as usize, drag.from.1)
        };
        self.drag_top = self.view_top;
        // The pointer did not move but what it covers did, so the words under the highlight are no
        // longer the ones that were copied.
        if drag.from != was {
            self.selection_stale = true;
        }
    }

    /// The URL visible under the given screen coordinate, if any.
    pub fn link_at(&self, x: u16, y: u16) -> Option<String> {
        self.screen_links
            .iter()
            .find(|l| l.row == y && x >= l.start && x < l.end)
            .map(|l| l.url.clone())
    }
}

/// What the background GitHub work has to say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GithubNews {
    /// A code to approve, and where. **Shown the moment it arrives** — it is the only thing the
    /// person can act on, and it is worthless after it expires.
    ///
    /// **Which account it is for travels with it**, because the reviewer's code comes with a
    /// warning the person's does not: approve it in a logged-out window.
    Code { code: String, uri: String, role: crate::github::auth::Role },
    /// It finished, one way or the other. The screen says so and re-reads who is connected.
    Settled { note: String, worked: bool },
    /// Where a long set-up has got to. **Not `Settled`** — the screen must stay busy, because the
    /// step after this one is still coming.
    Step(String),
}

/// One event out of a thread's history, in the shape the live stream delivers.
///
/// **Named rather than a tuple.** It is everything `Frame::Event` carries, and every field added to
/// one has to be added to the other — a positional list of four makes that a diff nobody can read.
#[derive(Debug, Clone, PartialEq)]
pub struct Past {
    pub cursor: i64,
    pub entry: Option<Entry>,
    pub todo: Option<crate::todos::Change>,
    pub plan: Option<Box<crate::plan::Submitted>>,
}

/// A clickable URL somewhere on the screen, in absolute cells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenLink {
    pub row: u16,
    /// First column, inclusive.
    pub start: u16,
    /// One past the last column.
    pub end: u16,
    pub url: String,
}

/// **`Ctrl+H` is Backspace**, as it is to every readline program.
///
/// A terminal whose Backspace key sends `^H` rather than `DEL` — serial consoles, PuTTY and
/// MobaXterm profiles set that way, Terminal.app with "Delete sends Ctrl-H" — reaches crossterm as
/// the byte `0x08`, which it reports as `Ctrl+h`. Nothing here was bound to that, so on those
/// terminals nothing could be deleted at all. Mapped once, here, so the input, the forms and every
/// list's query all get it.
/// **A Ctrl chord is one key whatever case its letter arrived in.**
///
/// The Windows console reports the letter in the case Shift and Caps Lock give it, so with Caps
/// Lock on `Ctrl+C` came as `Ctrl+'C'` and matched none of the arms below — the way out was dead.
/// Whether Shift was held is the modifier's to say, not the letter's.
fn ctrl_chord_as_sent(key: KeyEvent) -> KeyEvent {
    match key.code {
        KeyCode::Char(c) if key.modifiers.contains(KeyModifiers::CONTROL) && c.is_uppercase() => {
            KeyEvent { code: KeyCode::Char(c.to_ascii_lowercase()), ..key }
        }
        _ => key,
    }
}

fn backspace_as_sent(key: KeyEvent) -> KeyEvent {
    if key.code == KeyCode::Char('h') && key.modifiers == KeyModifiers::CONTROL {
        KeyEvent { code: KeyCode::Backspace, modifiers: KeyModifiers::NONE, ..key }
    } else {
        key
    }
}

/// What a pasted text becomes before it reaches a field.
///
/// **Only what a field can show goes in.** Line endings come as `\r\n` from Windows clipboards and
/// as `\r` from terminals that turn LF into CR inside a bracketed paste; both become `\n`, the one
/// line break the fields know. A tab is spaces, because the screen draws a tab as nothing while
/// the width count took it for a column, which put the cursor off by one per tab. Any other
/// control character is dropped for the same reason.
pub fn paste_text(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .flat_map(|c| match c {
            '\t' => TAB.chars().collect::<Vec<_>>(),
            '\n' => vec!['\n'],
            c if c.is_control() => vec![],
            c => vec![c],
        })
        .collect()
}

/// What a terminal paste becomes: the pictures, when it is nothing but image file paths — a file
/// dropped on the window arrives as its path — and otherwise the text.
fn pasted(text: &str) -> Vec<Action> {
    match crate::pasted::files_in(text) {
        Some(images) => images.into_iter().map(Action::AttachImage).collect(),
        None => vec![Action::Paste(paste_text(text))],
    }
}

/// What `Tab` puts into a draft, and what a pasted tab becomes (`paste_text`).
const TAB: &str = "    ";

/// How long an `Esc` that would stop a turn waits for a key behind it — see `esc_follower`.
#[cfg(unix)]
const ESC_WAIT: Duration = Duration::from_millis(50);

/// The key that arrives within `ESC_WAIT` of an `Esc`, if one does.
///
/// **An Alt chord can arrive in two reads.** Without the kitty protocol, Alt+B is `ESC b`, and
/// crossterm reports a lone `ESC` as `Esc` whenever nothing else is waiting behind it in the same
/// read. Over a congested SSH link or a slow tmux pane the `b` can land in the next read, and Esc
/// is the key that stops a running turn — so a word jump cancelled the agent's work and typed a
/// stray letter. Terminals have waited out this ambiguity for ever (vim's `ttimeout`, tmux's
/// `escape-time`); this does the same, only for the one `Esc` that does something that cannot be
/// taken back. A person pressing Esc alone waits fifty milliseconds for the stop.
#[cfg(unix)]
async fn esc_follower(
    keys: &mut futures_util::stream::Peekable<EventStream>,
) -> Option<crossterm::event::KeyEvent> {
    let next = tokio::time::timeout(ESC_WAIT, std::pin::Pin::new(&mut *keys).peek()).await;
    if !matches!(next, Ok(Some(Ok(TermEvent::Key(_))))) {
        return None;
    }
    match keys.next().await {
        Some(Ok(TermEvent::Key(k))) => {
            Some(KeyEvent { modifiers: k.modifiers | KeyModifiers::ALT, ..k })
        }
        _ => None,
    }
}

/// `actions` for `key`, unless the key is an `Esc` that would stop the turn and turns out to be the
/// first half of an Alt chord (`esc_follower`) — then the chord's actions.
///
/// Only on unix without the kitty protocol: with the protocol an Alt chord is one sequence, and
/// the Windows console reads keys as records, so neither can split.
async fn esc_or_chord(
    actions: Vec<Action>,
    state: &State,
    key: KeyEvent,
    kitty: bool,
    keys: &mut futures_util::stream::Peekable<EventStream>,
) -> Vec<Action> {
    #[cfg(unix)]
    if !kitty && key.code == KeyCode::Esc && matches!(actions.as_slice(), [Action::Cancel]) {
        if let Some(chord) = esc_follower(keys).await {
            return on_key(state, chord);
        }
    }
    #[cfg(not(unix))]
    let _ = (state, key, kitty, keys);
    actions
}

/// Whether keys arriving at paste speed can be a paste at all — see `PasteBurst`.
///
/// **Only where bracketed paste may be missing.** The burst rule reads an Enter inside a fast run
/// of keys as a newline, and the clock it reads is when the loop got to each key, not when it was
/// pressed — so a stall on the link or a slow frame delivers a person's `fix it` and Enter
/// microseconds apart, and the message did not send. A terminal that has already delivered a
/// bracketed paste delivers every paste that way, and one that speaks the kitty keyboard protocol
/// has bracketed paste too, so neither needs the guess. Windows has no bracketed paste at all
/// (crossterm cannot switch it on there), and its kitty answer is assumed rather than asked, so
/// there the rule always stands.
fn keys_can_be_a_paste(kitty: bool, seen_paste: bool) -> bool {
    !(seen_paste || cfg!(unix) && kitty)
}

pub fn on_key(state: &State, key: KeyEvent) -> Vec<Action> {
    // **Windows sends a KeyEvent for both press and release.** Without filtering on kind,
    // one press types twice — the bug where `/exit` comes out as `//eexxitit` (ratatui
    // issue #347). macOS/Linux have no release event, so this only shows up on Windows.
    // Repeat from holding a key stays — that is not a duplicate.
    if key.kind == KeyEventKind::Release {
        return vec![];
    }
    let key = backspace_as_sent(ctrl_chord_as_sent(key));
    let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
    let alt = key.modifiers.contains(KeyModifiers::ALT);
    let shift = key.modifiers.contains(KeyModifiers::SHIFT);
    // **Copy and paste come before every surface, as quitting does.** `Ctrl+Shift+C` is the
    // terminal's copy key and must never count towards a quit (issue #55). A terminal without the
    // kitty protocol sends it as the very byte `Ctrl+C` is, so `Ctrl+C` over a selection copies
    // too — and keeps the highlight (`apply`), so pressing it again copies again rather than
    // wiping the draft; Esc or any other key lets the highlight go.
    if ctrl && key.code == KeyCode::Char('c') && (shift || state.highlighted()) {
        return vec![Action::Copy];
    }
    if ctrl && key.code == KeyCode::Char('v') {
        return vec![Action::PasteClipboard];
    }
    // **Ctrl+C passes every surface below.** Stopping or quitting must never be trapped behind a
    // window, a form or a list — each of them is skipped for this key, and it reaches the arm at
    // the bottom.
    let quits = ctrl && matches!(key.code, KeyCode::Char('c'));

    // **The enrollment code window is topmost.** No other key may do something unexpected
    // while the code is up — Esc closes it, and only Ctrl+C (quit) passes through.
    // Enrollment itself keeps running in the background, so closing with Esc does not
    // interrupt it.
    if state.enroll.is_some() && !quits {
        return match key.code {
            // **With nothing attached, this window is the whole app.** Putting it away then left a
            // dead shell — nothing to type into, no list that would open, and no way back to the
            // code but restarting. Being attached is what makes there be something behind it.
            KeyCode::Esc if !state.connected => vec![Action::Quit],
            KeyCode::Esc => vec![Action::EnrollClose],
            // **The code, without the mouse.** Dragging across it depends on the terminal handing
            // the mouse over; a key does not. Copying is the one thing safe to bind here — the
            // window can come up under somebody mid-sentence, and a stray letter must not open a
            // browser.
            KeyCode::Char('c') if !ctrl => vec![Action::CopyCode],
            _ => vec![],
        };
    }

    // With a question open, keys go there. The turn is blocked waiting for the answer, so
    // that is the one thing to do right now. Only quitting always works.
    if let Some((_, a)) = state.asking.as_ref().filter(|_| !quits) {
        return ask_key(a, key, ctrl, Instant::now());
    }

    // **The GitHub screen and the new-project form take the keys the same way.** The new-project
    // form sits on top of the list, which stays open underneath, so closing with Esc returns right
    // to that spot. Characters go to the form's active field.
    if (state.github_form.is_some() || state.new_project.is_some()) && !quits {
        return match key.code {
            KeyCode::Enter => vec![Action::FormConfirm],
            KeyCode::Esc => vec![Action::FormCancel],
            KeyCode::Tab | KeyCode::Down => vec![Action::FormNext],
            KeyCode::BackTab | KeyCode::Up => vec![Action::FormPrev],
            _ => field_key(key, ctrl),
        };
    }

    // **The popup panel is modal.** While it is up, keys only scroll, focus its
    // button (Tab) or close it — typing must not leak into the input behind it.
    // Esc closes; Enter activates the button when it is focused, otherwise closes.
    // ↑↓ · j·k scroll by one row, PageUp·PageDown by a page. Only quitting always works.
    if state.panel.is_some() && !quits {
        let has_button = state.panel.as_ref().is_some_and(|p| p.button.is_some());
        let button_focused = state.panel.as_ref().is_some_and(|p| p.button_focused);
        // **A form is edited, not scrolled.** ↑↓ pick the row, ←→ pick the value, Enter
        // saves and closes, Esc closes and throws the draft away. It never scrolls, because
        // it is built to always fit (`panel::form_lines`).
        if state.panel.as_ref().is_some_and(|p| p.form.is_some()) {
            return match key.code {
                KeyCode::Esc => vec![Action::PanelClose],
                KeyCode::Enter => vec![Action::ConfigSave],
                KeyCode::Up | KeyCode::Char('k') => vec![Action::ConfigMove(1)],
                KeyCode::Down | KeyCode::Char('j') => vec![Action::ConfigMove(-1)],
                KeyCode::Left | KeyCode::Char('h') => vec![Action::ConfigShift(-1)],
                KeyCode::Right | KeyCode::Char('l') => vec![Action::ConfigShift(1)],
                _ => vec![],
            };
        }
        // **An open form takes the characters.** Typing is what it is for, so the editing keys go
        // into the field under the caret — the same actions the draft at the bottom uses, with a
        // different destination. ↑↓·Tab move between fields, ←→ walk a value or the caret, Enter
        // goes on (and adds, on the last field), Esc puts the form away.
        if state
            .panel
            .as_ref()
            .is_some_and(|p| p.manager.as_ref().is_some_and(|m| m.form.is_some()))
        {
            return match key.code {
                KeyCode::Esc => vec![Action::ManagerFormClose],
                KeyCode::Enter => vec![Action::ManagerFormNext],
                KeyCode::Up | KeyCode::BackTab => vec![Action::ManagerFormMove(-1)],
                KeyCode::Down | KeyCode::Tab => vec![Action::ManagerFormMove(1)],
                KeyCode::Left => vec![Action::ManagerFormShift(-1)],
                KeyCode::Right => vec![Action::ManagerFormShift(1)],
                _ => field_key(key, ctrl),
            };
        }
        // **A manager acts on the row under its cursor.** ↑↓ walk it, Enter/Space switches it,
        // `a` adds one, `d` takes it away (asking first), `u` fetches a fetched plugin's update,
        // `r` reads the disk again. Nothing here scrolls: a list built to fit is not scrolled with ↓.
        if state.panel.as_ref().is_some_and(|p| p.manager.is_some()) {
            return match key.code {
                KeyCode::Esc => vec![Action::PanelClose],
                KeyCode::Up | KeyCode::Char('k') => vec![Action::ManagerMove(-1)],
                KeyCode::Down | KeyCode::Char('j') => vec![Action::ManagerMove(1)],
                KeyCode::Enter | KeyCode::Char(' ') => vec![Action::ManagerAct],
                KeyCode::Char('a') => vec![Action::ManagerAdd],
                KeyCode::Char('d') | KeyCode::Delete => vec![Action::ManagerRemove],
                KeyCode::Char('u') => vec![Action::ManagerUpdate],
                KeyCode::Char('r') => vec![Action::ManagerReload],
                _ => vec![],
            };
        }
        // **A panel that offers a choice takes the arrows.** `/mode` lists four modes with a
        // cursor beside one of them; scrolling a list that fits is not what ↓ means.
        if state.panel.as_ref().is_some_and(|p| p.mode_pick.is_some()) {
            return match key.code {
                KeyCode::Esc => vec![Action::PanelClose],
                KeyCode::Up | KeyCode::Char('k') => vec![Action::PanelMove(-1)],
                KeyCode::Down | KeyCode::Char('j') => vec![Action::PanelMove(1)],
                KeyCode::Enter | KeyCode::Char(' ') => vec![Action::PanelChoose],
                // **`Shift+Tab` still cycles**, and the panel closes with it: it draws the mode
                // that was current when it opened, so leaving it up would show a stale one.
                KeyCode::BackTab => vec![Action::CycleMode, Action::PanelClose],
                _ => vec![],
            };
        }
        return match key.code {
            KeyCode::Esc => vec![Action::PanelClose],
            KeyCode::Tab | KeyCode::BackTab if has_button => vec![Action::PanelFocus],
            KeyCode::Enter if button_focused => vec![Action::PanelActivate],
            KeyCode::Char(' ') if button_focused => vec![Action::PanelActivate],
            KeyCode::Enter => vec![Action::PanelClose],
            KeyCode::Up | KeyCode::Char('k') => vec![Action::PanelScroll(1)],
            KeyCode::Down | KeyCode::Char('j') => vec![Action::PanelScroll(-1)],
            KeyCode::PageUp => vec![Action::PanelScroll(10)],
            KeyCode::PageDown => vec![Action::PanelScroll(-10)],
            _ => vec![],
        };
    }

    if state.picker.is_some() && !quits {
        // **A pending deletion takes every key, and only Enter says yes.** Anything else backs
        // out. Leaving the other keys to do their usual work would mean the question stays up
        // while the cursor walks away from the row it names, and then Enter deletes something
        // nobody was looking at.
        if state.picker.as_ref().is_some_and(|p| p.confirm.is_some()) {
            return match key.code {
                KeyCode::Enter => vec![Action::PickConfirm],
                _ => vec![Action::PickDeleteCancel],
            };
        }
        // **The command list is chosen by typing.** If characters were taken as movement
        // keys (k/j), `/skills` could not be typed — here a character is plain input and the
        // list narrows.
        // **The file list is chosen by typing too.** Both lists narrow from the draft rather than
        // from a search box of their own, so a character has to reach the draft — taken as `k`/`j`
        // movement, neither `/skills` nor `@picker` could be typed at all.
        let typing = matches!(
            state.picker.as_ref().map(|p| &p.level),
            Some(crate::picker::Level::Commands | crate::picker::Level::Files { .. })
        );
        // **The history search types into itself, not into the draft.** It is opened over
        // whatever is being written — often a half-finished message — and a search that ate those
        // keystrokes would destroy the very draft someone opened it to help finish.
        let searching = matches!(
            state.picker.as_ref().map(|p| &p.level),
            Some(crate::picker::Level::History { .. })
        );
        if searching {
            return match key.code {
                KeyCode::Up => vec![Action::PickUp],
                KeyCode::Down => vec![Action::PickDown],
                KeyCode::Enter => vec![Action::PickConfirm],
                KeyCode::Backspace => vec![Action::PickErase],
                KeyCode::Esc => vec![Action::PickBack],
                KeyCode::Char(c) if !ctrl => vec![Action::PickType(c)],
                _ => vec![],
            };
        }
        // **A list that is typed into keeps only the list's keys.** ↑↓ walk it, Enter takes a row,
        // Esc puts it away and Tab opens the note; every other key is the draft's, exactly as
        // with no list up — it used to be that only characters, Backspace and ←→ got through, so
        // Delete, Home, End and the Ctrl editing keys did nothing on a line that began with `/` or
        // held an open `@`.
        if typing {
            let plain_enter = key.code == KeyCode::Enter && !alt && !shift;
            match key.code {
                KeyCode::Up => return vec![Action::PickUp],
                KeyCode::Down => return vec![Action::PickDown],
                // **A fully typed command must run on the first Enter.** If Enter only ever
                // meant "pick" because the list is up, typing `/rules` to the end and pressing
                // it would just rewrite the same text into the input and do nothing — this
                // actually happened.
                KeyCode::Enter if plain_enter && typed_a_whole_command(state) => {
                    return vec![Action::Submit(state.input.text.trim().to_string())];
                }
                KeyCode::Enter if plain_enter => return vec![Action::PickConfirm],
                KeyCode::Esc => return vec![Action::PickBack],
                // **`Tab` opens the note under the list** — see the arm below.
                KeyCode::Tab => return vec![Action::PickExpand],
                _ => {}
            }
        } else {
            return match key.code {
                KeyCode::Up | KeyCode::Char('k') => vec![Action::PickUp],
                KeyCode::Down | KeyCode::Char('j') => vec![Action::PickDown],
                // **Del asks; it does not delete.**
                KeyCode::Delete => vec![Action::PickDelete],
                KeyCode::Enter => vec![Action::PickConfirm],
                // ← is back. At the project level there is nothing behind, so it closes.
                KeyCode::Left | KeyCode::Esc => vec![Action::PickBack],
                // **`Tab` opens the note under the list.** It is held to one line, so an ordinary
                // list does not pay — on every row — for the longest description it happens to
                // carry; the key shows that description whole (`Action::PickExpand`). **Nothing
                // else claims `Tab` while a list is up**: the forms and the question card are
                // handled above this and never reach here.
                KeyCode::Tab => vec![Action::PickExpand],
                // → does nothing. Enter is the only way to confirm.
                _ => vec![],
            };
        }
    }

    match key.code {
        // **Ctrl+C quits and nothing else.** It used to stop the running turn first and quit on
        // the second press, which made one key mean two things — and the one a person did not
        // intend is the one that cannot be taken back. **Esc is the key that stops a turn, and it
        // is the only one** (2026-09-15). Copy was decided at the top: this arm is only reached
        // with nothing selected.
        // **Ctrl+C over a typed draft wipes the draft** (user decision, 2026-12-05), the shell's own
        // habit; with nothing typed it is the quit below. Not under a list or a window: what is
        // typed there is not the draft.
        KeyCode::Char('c') if ctrl && !state.input.text.is_empty() && !covered(state) => {
            vec![Action::ClearDraft]
        }
        KeyCode::Char('c') if ctrl => {
            // **Two presses, so one accident does not close the window.** A turn running, or a
            // stop that never took because the server hung, no longer stands between the press
            // and the quit — this is the way out whatever the session is doing.
            if state.quit_pending() {
                vec![Action::Quit]
            } else {
                vec![Action::ArmQuit]
            }
        }
        // Ctrl+L means "redraw the screen" in shells, vim and less alike. It is the key
        // people press reflexively when the screen breaks, so it gets no other meaning.
        KeyCode::Char('l') if ctrl => vec![Action::Repaint],
        // **Ctrl+Z is the shell's, as in vim and less** — see `suspend`. Unix only: nothing else
        // has job control to hand the terminal to.
        KeyCode::Char('z') if ctrl && cfg!(unix) => vec![Action::Suspend],
        KeyCode::Char('o') if ctrl => vec![Action::ToggleFold],
        // **p for plan.** Nothing else claims Ctrl+P here — `Ctrl+P` is history-back only while
        // there is something to recall, and this arm sits after that one.
        KeyCode::Char('p') if ctrl && state.plan.is_some() => vec![Action::TogglePlan],
        KeyCode::BackTab => vec![Action::CycleMode],
        // **The line-editing keys every terminal already teaches.** People arrive here with
        // twenty years of `readline` in their fingers; a text field that ignores them feels
        // broken in a way that is hard to name. Measured against `bash -ic 'bind -p'` and
        // `zsh -c bindkey` on this machine rather than recalled, because the two shells do not
        // agree everywhere — see `Ctrl+U` below.
        KeyCode::Char('w') if ctrl => vec![Action::DeleteWord],
        // **`Ctrl+U` keeps what is ahead of the cursor** — `bash`'s `unix-line-discard`, not
        // `zsh`'s `kill-whole-line`. The shells really differ, and they agree exactly where the
        // cursor usually is, at the end, so the everyday press still wipes the draft. Mid-draft
        // `zsh` would also throw away the text *ahead*, which nobody asked it to.
        //
        // Whatever it takes is recoverable with `Ctrl+Y`. That matters more here than in a shell:
        // there is no undo for this field.
        KeyCode::Char('u') if ctrl => vec![Action::KillToStart],
        KeyCode::Char('k') if ctrl => vec![Action::KillToEnd],
        KeyCode::Char('y') if ctrl => vec![Action::Yank],
        // **`Ctrl+Backspace` deletes a word, it does not wipe the draft.** It used to wipe it,
        // which is what no other program does — every GUI editor and browser deletes one word.
        // The wipe still lives on `Ctrl+U`, where a terminal person looks for it.
        //
        // It only arrives when the terminal distinguishes it; many send plain Backspace's byte
        // and there is no telling them apart. A bonus, never the only way to do this.
        KeyCode::Backspace if ctrl => vec![Action::DeleteWord],
        KeyCode::Backspace if alt => vec![Action::DeleteWordBefore],
        // readline convention. Moving has to work where there are no arrow keys.
        KeyCode::Char('a') if ctrl => vec![Action::Home],
        KeyCode::Char('e') if ctrl => vec![Action::End],
        KeyCode::Char('b') if ctrl => vec![Action::Left],
        KeyCode::Char('f') if ctrl => vec![Action::Right],
        // **`Ctrl+B` is not `←`.** The arrow opens the list when the draft is empty; this one
        // only ever moves. A key that sometimes moves and sometimes changes the screen is worse
        // than one that does less.
        KeyCode::Char('b') if alt => vec![Action::WordLeft],
        KeyCode::Char('f') if alt => vec![Action::WordRight],
        KeyCode::Char('d') if alt => vec![Action::DeleteWordAfter],
        // **Esc is the only key that stops a turn.** In a shell `Ctrl+D` ends the session on an
        // empty line; here a second way out — reachable by one keystroke on an empty draft — is
        // exactly the accident that rule exists to prevent.
        KeyCode::Char('d') if ctrl => vec![Action::Delete],
        // History, same rules as the arrows. In a shell these always reach for history, but
        // here that would throw away a draft in progress, so they follow `↑`/`↓` exactly rather
        // than inventing a second set of conditions.
        // **`Ctrl+R` searches everything sent, where `↑` only walks back.** Walking is fine for
        // the last message and useless by the tenth, which is exactly when someone wants the one
        // they wrote twenty turns ago.
        KeyCode::Char('r') if ctrl => vec![Action::OpenHistory],
        KeyCode::Char('p') if ctrl && (state.input.text.is_empty() || state.recalling()) => {
            vec![Action::RecallOlder]
        }
        KeyCode::Char('n') if ctrl && state.recalling() => vec![Action::RecallNewer],
        // **The one key that stops a turn.** Ctrl+C is the way out of the app (2026-09-15),
        // so there is no second key here to be pressed by mistake.
        //
        // **Before the highlight.** A selection outlives the mouse button, so one made while
        // reading the answer turned the stop key into two presses, the first of them silent.
        // Stopping drops the highlight as any other key does (`apply`).
        KeyCode::Esc if state.running => vec![Action::Cancel],
        // With a highlight up and nothing to stop, Esc clears it. **The highlight, not the copied
        // text:** a drag over blank cells copies nothing (`selection` stays `None`) and is still
        // drawn, and asking only about the text left Esc doing nothing to it.
        KeyCode::Esc if state.drag.is_some() || state.selection.is_some() => {
            vec![Action::ClearSelection]
        }
        // **Shift+Enter and Alt+Enter are newlines.** With the kitty keyboard protocol on
        // (`PushKeyboardEnhancementFlags` in `run()` below) Shift+Enter arrives separately as
        // Enter+SHIFT. Alt+Enter (ESC+\r) is the fallback for terminals without the
        // protocol — it has to come before the submit arm.
        KeyCode::Enter if alt || shift => vec![Action::Insert('\n')],
        // **`Ctrl+J` is the newline every terminal delivers.** It is the line-feed byte itself, so
        // it needs no protocol and no Meta key: Terminal.app sends Option+Enter as a plain `\r`,
        // and Windows Terminal and mintty keep Alt+Enter for full screen.
        KeyCode::Char('j') if ctrl => vec![Action::Insert('\n')],
        // **Enter on an empty draft approves the plan.** With a plan up, Enter with nothing typed
        // had no meaning at all, and approval is the one thing that must be a single key — typing
        // is how changes are asked for, so the two cannot both be "press Enter with words".
        //
        // **Only once it has been opened.** A plan is folded by default, so approving on the first
        // Enter meant approving something unread: while folded,
        // Enter opens it instead.
        KeyCode::Enter if state.plan.is_some() && state.input.text.trim().is_empty() => {
            if state.plan.as_ref().is_some_and(|p| p.open) {
                vec![Action::Submit(state.lang.plan_approved().to_string())]
            } else {
                vec![Action::TogglePlan]
            }
        }
        // **Blank is empty.** A space or a stray Shift+Enter sent a message of nothing — a turn
        // spent on it — while the arm above already read the same draft as empty.
        KeyCode::Enter if !state.input.text.trim().is_empty() => {
            vec![Action::Submit(state.input.text.clone())]
        }
        KeyCode::Backspace => vec![Action::Backspace],
        KeyCode::Delete => vec![Action::Delete],
        // **A draft with lines in it is walked line by line first.** Until now Up and Down were
        // history whatever the draft held, so a message written with Shift+Enter could only be
        // moved through one character at a time (asked for on a Windows check, 2026-08-17).
        //
        // **History is reached from the edge**, which is what every shell with a multi-line buffer
        // does: at the top line ↑ goes back into what was sent, at the bottom ↓ comes forward out
        // of it. Putting these arms above the recall ones is what makes that order true.
        KeyCode::Up if state.input.above().is_some() => vec![Action::CursorUp],
        KeyCode::Down if state.input.below().is_some() => vec![Action::CursorDown],
        // **↑ brings back what was sent.** It starts when the input is empty, and once
        // inside it keeps walking further back — stopping at the second ↑ makes recall
        // useless.
        KeyCode::Up if state.input.text.is_empty() || state.recalling() => {
            vec![Action::RecallOlder]
        }
        KeyCode::Down if state.recalling() => vec![Action::RecallNewer],
        // **This arm has to come before the Left below.** match picks from the top, so with
        // the order reversed the list would never open.
        //
        // It only opens when the input is empty. With text there, moving the cursor comes
        // first.
        // **Modified arrows move by word.** `Ctrl+←` is what terminals and editors have taught,
        // `Alt+←` is the same thing on macOS — both are bound because which one a terminal
        // actually delivers is not something the person pressing it can be expected to know.
        //
        // These come **before** the empty-input arm below: a modified arrow is a movement, never
        // a request to open the list, and opening it on `Ctrl+←` would be startling.
        KeyCode::Left if ctrl || alt => vec![Action::WordLeft],
        KeyCode::Right if ctrl || alt => vec![Action::WordRight],
        KeyCode::Left if state.input.text.is_empty() => vec![Action::OpenPicker],
        KeyCode::Left => vec![Action::Left],
        KeyCode::Right => vec![Action::Right],
        KeyCode::Home => vec![Action::Home],
        KeyCode::End => vec![Action::End],
        // **PageUp/PageDown scroll the conversation by a page.** The wheel is the only
        // other way and not every terminal delivers wheel events (mobile SSH, tmux
        // without mouse) — history must be reachable by keyboard alone.
        KeyCode::PageUp => vec![Action::Page(1)],
        KeyCode::PageDown => vec![Action::Page(-1)],
        KeyCode::Char(c) if !ctrl => vec![Action::Insert(c)],
        // **A tab is text here.** No list or form is up (they return above), so nothing else
        // claims it — and on Windows, where a paste arrives as keys, dropping it took the
        // indentation out of pasted code.
        KeyCode::Tab => vec![Action::Paste(TAB.to_string())],
        _ => vec![],
    }
}

/// Keys for the question screen. While typing free text, characters go to the input.
fn ask_key(a: &crate::question::Answering, key: KeyEvent, ctrl: bool, now: Instant) -> Vec<Action> {
    if a.typing {
        // **The same editing keys as every other field.** Delete, Home, End and the Ctrl keys
        // were dead here, in the one field whose text is sent the moment it is confirmed.
        return match key.code {
            KeyCode::Enter => vec![Action::AskConfirm],
            KeyCode::Esc => vec![Action::AskCancel],
            _ => field_key(key, ctrl),
        };
    }
    // **Reject needs a second Enter; every other key (Space included) takes it back.**
    if a.reject_armed && key.code != KeyCode::Enter {
        return vec![Action::AskDisarm];
    }
    match key.code {
        KeyCode::Up => vec![Action::AskUp],
        KeyCode::Down => vec![Action::AskDown],
        // Held off just after the card opened over a draft (`Answering::guarded`).
        KeyCode::Enter | KeyCode::Char(' ') if a.guarded(now) => vec![],
        // Enter alone both chooses and acts. On an action row (back/next/submit) it does
        // that instead.
        KeyCode::Enter | KeyCode::Char(' ') => vec![Action::AskConfirm],
        KeyCode::Esc => vec![Action::AskCancel],
        _ => vec![],
    }
}

/// The editing keys of a one-line field — a form's, the manager's add form's, a question's free
/// text. Each of them maps its own Enter, Esc and moves first and hands the rest here.
///
/// **One table, so a field cannot drift from the others.** It was pasted four times, and the
/// copies had already come apart from what `apply` did with them (`edit`).
fn field_key(key: KeyEvent, ctrl: bool) -> Vec<Action> {
    match key.code {
        KeyCode::Backspace => vec![Action::Backspace],
        KeyCode::Delete => vec![Action::Delete],
        KeyCode::Left => vec![Action::Left],
        KeyCode::Right => vec![Action::Right],
        KeyCode::Home => vec![Action::Home],
        KeyCode::End => vec![Action::End],
        // The readline keys the draft answers to, where a one-line field has a use for them.
        KeyCode::Char('u') if ctrl => vec![Action::KillToStart],
        KeyCode::Char('k') if ctrl => vec![Action::KillToEnd],
        KeyCode::Char('w') if ctrl => vec![Action::DeleteWord],
        KeyCode::Char('y') if ctrl => vec![Action::Yank],
        KeyCode::Char('a') if ctrl => vec![Action::Home],
        KeyCode::Char('e') if ctrl => vec![Action::End],
        KeyCode::Char(c) if !ctrl => vec![Action::Insert(c)],
        _ => vec![],
    }
}

/// Whether an Enter that arrived mid-burst may be turned into a newline.
///
/// **Only when Enter really means "send" at that spot.** Looking only at the burst
/// check would swallow the confirm key of a list, form or question and drop a
/// newline into the invisible input behind it — the case where a quick
/// ↓→Enter on the command list inserted a newline into "/m" instead of picking.
///
/// While typing free text in a question, that input is the send target — pasting
/// several lines in a burst must not submit on the first line, so the newline stands.
fn enter_becomes_newline(state: &State, key: &KeyEvent, in_burst: bool) -> bool {
    // Windows sends a press and a release separately. Turning the release into a
    // newline would double it on a plain Enter — the same filtering `on_key` does.
    if key.kind == KeyEventKind::Release {
        return false;
    }
    if !(in_burst && key.code == KeyCode::Enter && key.modifiers.is_empty()) {
        return false;
    }
    if let Some((_, a)) = &state.asking {
        return a.typing && !a.input.text.is_empty();
    }
    state.enroll.is_none()
        && state.new_project.is_none()
        && state.github_form.is_none()
        && state.panel.is_none()
        && state.picker.is_none()
        && !state.input.text.is_empty()
}

/// Applies one editing action to a text field. `false` when `action` is not an editing one.
///
/// **Every field edits through this**, the draft included — the forms each had their own
/// `match` and had come apart: `Ctrl+K` and `Ctrl+Y` were mapped in two forms and did nothing
/// there, and `Ctrl+U` wiped the whole GitHub token where everywhere else it keeps what is ahead
/// of the cursor. `field` is `None` when the form's cursor is on a row that takes no text; the
/// action is still one of these, and still that form's to swallow.
fn edit(field: Option<&mut Input>, action: &Action) -> bool {
    let Some(field) = field else {
        return is_editing(action);
    };
    match action {
        Action::Insert(c) => field.insert(*c),
        Action::Paste(text) => field.insert_str(text),
        Action::Backspace => field.backspace(),
        Action::Delete => field.delete(),
        Action::DeleteWord => field.delete_word(),
        Action::DeleteWordBefore => field.delete_word_before(),
        Action::DeleteWordAfter => field.delete_word_after(),
        Action::KillToStart => field.kill_to_start(),
        Action::KillToEnd => field.kill_to_end(),
        Action::Yank => field.yank(),
        Action::Left => field.left(),
        Action::Right => field.right(),
        Action::WordLeft => field.word_left(),
        Action::WordRight => field.word_right(),
        Action::Home => field.home(),
        Action::End => field.end(),
        _ => return false,
    }
    true
}

/// Whether `action` is one [`edit`] applies.
fn is_editing(action: &Action) -> bool {
    matches!(
        action,
        Action::Insert(_)
            | Action::Paste(_)
            | Action::Backspace
            | Action::Delete
            | Action::DeleteWord
            | Action::DeleteWordBefore
            | Action::DeleteWordAfter
            | Action::KillToStart
            | Action::KillToEnd
            | Action::Yank
            | Action::Left
            | Action::Right
            | Action::WordLeft
            | Action::WordRight
            | Action::Home
            | Action::End
    )
}

pub fn apply(state: &mut State, action: &Action) {
    // **Nothing reaches outward before the first connection.** Sending, the project and thread
    // lists, the slash commands — all of it goes through a session that does not exist yet, so
    // offering them answers with an empty window or with silence, and that reads as the app being
    // broken rather than as it waiting for somebody to approve it.
    //
    // **Only what reaches outward.** Typing, the editing keys and Shift+Tab are this screen's own
    // and stay — first enrolment sits here for as long as it takes to walk to a browser, and a
    // mode picked in that time is the one the first message opens.
    //
    // **The first connection, not the current one.** Judging by `connected` would take the screen
    // away on every brief drop, and by then there is a conversation to read and scroll.
    if !state.ever_connected
        && matches!(action, Action::Submit(_) | Action::OpenPicker | Action::OpenHistory)
    {
        return;
    }

    // **An armed quit is for the very next key.** Ctrl+C, a few keystrokes, Ctrl+C inside the
    // window used to quit — the shell habit of Ctrl+C to drop a half-typed line, twice, is exactly
    // that. Only a key disarms it: frames and the pointer moving are not somebody changing their
    // mind.
    if !matches!(
        action,
        Action::ArmQuit
            | Action::Quit
            | Action::Frame(_)
            | Action::Wheel(_)
            | Action::DragTo(..)
            | Action::Release
            | Action::Repaint
    ) {
        state.quit_armed_at = None;
    }

    // Editing a character leaves the recall right away. Otherwise one ↓ loses the edit —
    // and editing a recalled message before sending it is the whole point of the feature.
    if matches!(
        action,
        Action::Insert(_)
            | Action::Paste(_)
            | Action::Backspace
            | Action::Delete
            | Action::DeleteWord
            | Action::DeleteWordBefore
            | Action::DeleteWordAfter
            | Action::KillToStart
            | Action::KillToEnd
            | Action::Yank
    ) {
        state.recall = None;
    }

    // **Any other input drops the mouse selection.** The highlight is anchored to the screen,
    // so once the person types, moves the cursor, sends a line, opens a list or does anything
    // else, it points at stale text and has served its purpose. Only the mouse's own gestures
    // (press, drag, release), a plain redraw and clearing itself keep it alive — so it never
    // outlives the moment it was made. The wheel and page scroll are left to their own arms,
    // which already drop the highlight while keeping the copied text.
    //
    // **News from the server is not input, and a gesture in flight is not to be taken away.**
    // `Action::Frame` used to end a selection like a keystroke did, and frames arrive
    // constantly: the usage and title poll lands every few seconds even on an idle screen, and
    // while a turn runs an answer streams in at the frame rate. So a drag made over exactly the
    // output somebody wants to copy was wiped by the next frame — nothing highlighted and
    // nothing reached the clipboard (measured on a pty: no frames, the drag works; one frame
    // during it, the drag and the copy are gone). A highlight that rides text which has moved
    // is what `reanchor_drag` is for; leaving the conversation is the one thing that does throw
    // it away, and that is `clear_conversation`'s business.
    if !matches!(
        action,
        Action::Press(..)
            | Action::ActivatingPress(..)
            | Action::DragTo(..)
            | Action::Release
            | Action::OpenLink(_)
            | Action::Wheel(_)
            | Action::Page(_)
            | Action::Repaint
            | Action::ClearSelection
            | Action::Frame(_)
            // **A copy keeps the highlight** (2026-12-05): Ctrl+C pressed again over it copies
            // again, rather than wiping the draft the way Ctrl+C with nothing selected does.
            | Action::Copy
    ) && (state.drag.is_some() || state.selection.is_some())
    {
        state.drag = None;
        state.selection = None;
    }

    // **A form applies only what was routed to it.** `on_key` gives the enrolment window and the
    // question card the keys before any form, and every form branch below ends in `return` — so
    // without this the card's keys and the window's Esc were swallowed by a form nobody was typing
    // into, and a question arriving over one wedged the screen. Ctrl+C is let through everywhere
    // (`on_key`), so its arming is too; a frame is the server's news, never a keystroke.
    let forms_have_it = state.enroll.is_none()
        && state.asking.is_none()
        // Nor is the pointer: swallowed here, nothing on a form could be dragged across — and the
        // GitHub screen shows a device code that has to be copied.
        && !matches!(
            action,
            Action::Frame(_)
                | Action::ArmQuit
                | Action::Quit
                | Action::Press(..)
                | Action::ActivatingPress(..)
                | Action::DragTo(..)
                | Action::Release
                | Action::Wheel(_)
        );

    // **With the GitHub screen open, keys belong to it.** Only the reviewer row takes text — the
    // person's row is a button, so a keystroke there is not swallowed into an invisible field.
    if let Some(form) = state.github_form.as_mut().filter(|_| forms_have_it) {
        match action {
            // **A pasted token arrives whole** (`EnableBracketedPaste`), so a token with a newline
            // on the end does not submit halfway through. The one field that trims a paste: a
            // token has no meaningful whitespace, and a stray newline would make it wrong.
            Action::Paste(text) => {
                if let Some(field) = form.typing() {
                    field.insert_str(text.trim());
                }
            }
            Action::FormNext => form.next(),
            Action::FormPrev => form.prev(),
            Action::FormConfirm => {
                if let Some(ask) = form.submit() {
                    form.busy = true;
                    form.note = None;
                    state.github_out = Some(ask);
                }
            }
            Action::FormCancel => state.github_form = None,
            _ => {
                edit(form.typing(), action);
            }
        }
        return;
    }

    // **With the new-project form open, character keys go to the form's active field.**
    // They must not leak into the input below — the form is a different place. Creating does
    // not call the server here; it only fills `project_out` — the I/O side actually creates.
    // **A frame is not a keystroke and must never be swallowed here.** A form takes the keys, not
    // the server's news: dropping frames while one is open loses timeline events and stops
    // `last_cursor` advancing, so resuming picks up from the wrong place. It is also how the
    // GitHub screen's own device code failed to reach it — sent as a frame, eaten by the screen
    // it was meant for.
    // **An open form takes the editing keys.** The same actions the draft at the bottom answers to,
    // with a different destination — the field under the caret. `Frame` is left out for the reason
    // below: a form is a place for keys, not for the server's news, and swallowing frames while one
    // is open would lose timeline events.
    if state.panel.as_ref().is_some_and(|p| p.manager.as_ref().is_some_and(|m| m.form.is_some()))
        && forms_have_it
        && edit(manager_form(state).and_then(|f| f.editor()), action)
    {
        refresh_the_manager_body(state);
        return;
    }

    if state.new_project.is_some() && forms_have_it {
        match action {
            Action::FormNext => state.new_project.as_mut().expect("just checked it").next(),
            Action::FormPrev => state.new_project.as_mut().expect("just checked it").prev(),
            Action::FormConfirm => {
                let done = state.new_project.as_mut().and_then(|form| form.submit(state.lang));
                if let Some((name, description)) = done {
                    state.project_out = Some((name, description));
                }
            }
            Action::FormCancel => state.new_project = None,
            _ => {
                edit(state.new_project.as_mut().map(|f| f.active()), action);
            }
        }
        return;
    }
    match action {
        Action::Paste(text) => {
            // **A paste goes where a key would have gone.** It does not pass through `on_key`, so
            // it used to land in the draft whatever was up — behind a history search it was meant
            // for, invisible, and sent with the next Enter.
            let typing_answer = state.asking.as_ref().is_some_and(|(_, a)| a.typing);
            let level = state.picker.as_ref().map(|p| &p.level);
            if let Some(crate::picker::Level::History { query }) = level {
                let query = format!("{query}{}", text.replace('\n', " "));
                state.picker = Some(crate::picker::Picker::history(&state.sent, &query));
                return;
            }
            let list_of_its_own = level.is_some_and(|l| {
                !matches!(l, crate::picker::Level::Commands | crate::picker::Level::Files { .. })
            });
            if !typing_answer
                && (state.enroll.is_some()
                    || state.asking.is_some()
                    || state.panel.is_some()
                    || list_of_its_own)
            {
                return;
            }
            // Newlines inside go in verbatim. The slash command list does not open — a
            // paste must not change the mode. The matches! above releases the recall.
            state.editor().insert_str(text);
        }
        // Every other editing key, into the draft or the question's free text. Spelled out
        // rather than `_` so that this match stays exhaustive over `Action`.
        Action::Insert(_)
        | Action::Backspace
        | Action::Delete
        | Action::DeleteWord
        | Action::DeleteWordBefore
        | Action::DeleteWordAfter
        | Action::KillToStart
        | Action::KillToEnd
        | Action::Yank
        | Action::Left
        | Action::Right
        | Action::WordLeft
        | Action::WordRight
        | Action::Home
        | Action::End => {
            edit(Some(state.editor()), action);
        }
        // **Nothing sent yet means nothing to search.** An empty box reads as broken, and there
        // is no wrong guess to make here — the key simply has nothing to do.
        Action::OpenHistory => {
            if !state.sent.is_empty() {
                state.picker = Some(crate::picker::Picker::history(&state.sent, ""));
            }
        }
        Action::PickType(c) => {
            if let Some(crate::picker::Level::History { query }) =
                state.picker.as_ref().map(|p| &p.level)
            {
                let query = format!("{query}{c}");
                state.picker = Some(crate::picker::Picker::history(&state.sent, &query));
            }
        }
        Action::PickErase => {
            if let Some(crate::picker::Level::History { query }) =
                state.picker.as_ref().map(|p| &p.level)
            {
                let mut query = query.clone();
                query.pop();
                state.picker = Some(crate::picker::Picker::history(&state.sent, &query));
            }
        }
        Action::CursorUp => {
            if let Some(at) = state.input.above() {
                state.input.cursor = at;
            }
        }
        Action::CursorDown => {
            if let Some(at) = state.input.below() {
                state.input.cursor = at;
            }
        }
        Action::Submit(text) => {
            state.input.take();
            state.recall = None;
            // Once sent, the list has done its job. Left open it keeps covering the screen.
            state.picker = None;
            // **`//` is the way to send a line that starts with a slash word** — `//tmp is full`
            // goes out as `/tmp is full`. Without it such a message could not be sent at all.
            let literal = crate::command::literal(text).map(str::to_string);
            let text = literal.as_ref().unwrap_or(text);
            // **Slash commands never reach the server.** One typo must not spend credits,
            // and there is no reason to queue them just because a turn is running —
            // changing the mode or looking at a list is not something to wait a turn for.
            if literal.is_none() && crate::command::is_command(text) {
                state.remember_sent(text);
                state.command_out = Some(text.clone());
                return;
            }
            // **Held only when there is nowhere to send it.** A message typed while a turn is
            // running goes out at once: attacca takes it and carries it to the next turn, so
            // holding it here only meant the server never saw it, it died with the app, and it
            // never appeared in the session's history. What is left for the hold is a window with
            // no live connection — sending then would lose the message outright — and a thread
            // still loading (`State::post`).
            if !state.connected || state.loading_history {
                state.queued.push(text.clone());
                return;
            }
            // **Sending is deciding.** There is no approve call in the protocol and there does not
            // need to be one: attacca reads the message that follows an open `submit_plan` as the
            // decision. So the panel closes here; a revised plan arriving puts it back up
            // (`apply_frame`).
            state.plan = None;
            // **The words go up the moment they are submitted.** The only other source of
            // `Item::User` is the server's `chat_user`, so without this a person's own line is
            // missing for the whole round trip — and in 일/작업 mode the first message never
            // goes through `send_message` at all (it rides inside `ZNewJob::message`), so it
            // may never appear. `Timeline::upsert` retires the echo when the server's copy lands.
            //
            // **One arm covers all four modes** — the mode is consulted later, in
            // `Session::open_for`. It sits below both early returns on purpose: slash commands
            // never reach the conversation, and a held message is echoed when it really goes out.
            state.post(text.clone());
            state.remember_sent(text);
        }
        Action::Wheel(notches) => {
            // **With a panel open, the wheel scrolls the panel.** The transcript is
            // hidden behind it, so scrolling that instead would move text the user
            // cannot see.
            if let Some(p) = &mut state.panel {
                if *notches > 0 {
                    p.scroll_up(*notches as usize);
                } else {
                    p.scroll_down((-(*notches)) as usize);
                }
                return;
            }
            // **Nor under anything else laid over it.** The conversation moving behind a list or
            // a window is a place lost for nothing anyone could see.
            if covered(state) {
                return;
            }
            let (total, height) = (state.view_total, state.view_height);
            state.scroll.wheel(*notches, total, height);
            state.hold_or_drop_drag();
        }
        Action::Page(dir) => {
            // PageUp/PageDown with a panel open never reach here — `on_key` routes them
            // to the panel's own scroll first. So this is always the transcript.
            let (total, height) = (state.view_total, state.view_height);
            state.scroll.page(*dir, total, height);
            state.hold_or_drop_drag();
        }
        Action::ToggleFold => {
            // **The key only ever reaches the last work card's head** — the whole stretch of
            // working, opened or folded in one press. Reasoning chips and tool rows are opened by
            // clicking them: there is no way to say *which* one from the keyboard, and walking a
            // cursor through them would be a second selection to keep in mind.
            //
            // The person's choice is remembered from here on, so the run no longer opens or folds
            // it. Like a click, it flips **what is on screen** — a running card draws open while
            // its stored fold says `open: false`, and flipping the stored one there does nothing.
            let key = state.timeline.items().iter().rev().find_map(|item| match item {
                crate::timeline::Item::Work { seq, .. } => Some(*seq),
                _ => None,
            });
            if let Some(key) = key {
                state.flip_fold(key);
            }
        }
        Action::ClearDraft => {
            state.input.take();
            state.recall = None;
        }
        Action::AttachImage(image) => {
            if !image.fits() {
                state.set_error(state.lang.image_too_big(&image.name, image.bytes.len()));
                return;
            }
            state.images_made += 1;
            let marker = state.lang.image_marker(state.images_made);
            state.input.insert_str(&marker);
            state.images.push((marker, image.clone()));
            state.recall = None;
        }
        Action::TogglePlan => {
            if let Some(plan) = &mut state.plan {
                plan.open = !plan.open;
            }
        }
        Action::Press(x, y) | Action::ActivatingPress(x, y) => {
            // Pressing on the question screen picks that row. **Not the press that focused the
            // window** — nobody aimed it, and a row here can be Submit or Reject.
            let aimed = matches!(action, Action::Press(..));
            if let (Some(area), Some((_, a)), true) = (state.ask_area, state.asking.as_ref(), aimed)
            {
                if *y >= area.y && *y < area.y + area.height {
                    if let Some(i) = crate::widgets::ask_row_at(a, area, *y, state.lang) {
                        if let Some((_, a)) = &mut state.asking {
                            // A click elsewhere takes a pending Reject back.
                            a.reject_armed &= a.cursor == i;
                            a.cursor = i;
                        }
                        apply(state, &Action::AskConfirm);
                    }
                    return;
                }
            }
            // **A second press on the same row is a double click, and the row is taken.** Nothing
            // moves the pointer between the two, so the row is the one under it. The first press
            // went through `Release`, where a click folds whatever it landed on — and that has to
            // be put back: the person asked for the line, not for a card to open.
            let now = Instant::now();
            let double = matches!(action, Action::Press(..))
                && state.last_press.is_some_and(|(at, px, py)| {
                    now.duration_since(at) < DOUBLE_CLICK && py == *y && px.abs_diff(*x) <= 1
                });
            // **Only a press that could become a click opens the sequence.** The press that
            // brought the window its focus is not one (it never folds, never selects) — counting
            // it would make the next ordinary click look like the second half of a double click.
            if matches!(action, Action::Press(..)) {
                state.last_press = Some((now, *x, *y));
            }
            if double {
                if let Some(seq) = state.click_flipped.take() {
                    state.flip_fold(seq);
                }
                // **The whole row, in screen columns.** Past the last character there is nothing
                // to aim at, so an end off the right of the terminal is exactly "to the end of the
                // line" — `extract` clamps it to the row.
                let drag = crate::selection::Drag {
                    from: (*y as usize, 0),
                    to: (*y as usize, u16::MAX as usize),
                };
                state.drag = Some(drag);
                state.drag_top = state.view_top;
                state.drag_anchor = state.conversation_row(*x, *y);
                // **Not a drag.** The row itself is what was asked for, so a pointer moving
                // afterwards does not stretch the selection over the lines below.
                state.dragging = false;
                state.press_cannot_click = true;
                // The row and nothing around it: a window's border is not part of its line, and
                // that is what came with the enrollment code.
                let text = state.selected_text(&drag);
                let text = text.trim().trim_matches('│').trim();
                state.selection = (!text.is_empty()).then(|| text.to_string());
                return;
            }
            state.click_flipped = None;
            // A new press discards the previous selection.
            state.selection = None;
            // **The whole screen is selectable — blank space included.** A drag that starts
            // on empty cells still works; it just selects nothing until it covers text.
            state.drag = Some(crate::selection::Drag::new((*y as usize, *x as usize)));
            // Where the conversation stood when this began. Everything after it is measured
            // against this, so the highlight can be drawn wherever its text has got to.
            state.drag_top = state.view_top;
            // **And which line of the conversation it was put on**, so that while the button is
            // down the anchor can follow that line and leave the pointer's end where the pointer
            // is. `None` off the conversation — the bars and the input do not scroll, so there is
            // nothing for an anchor there to follow.
            state.drag_anchor = state.conversation_row(*x, *y);
            state.dragging = true;
            // **Whether this press may still turn out to be a click.** Read when the button comes
            // up; the next press overwrites it. See `Action::ActivatingPress`.
            state.press_cannot_click = matches!(action, Action::ActivatingPress(..));
        }
        Action::DragTo(x, y) => {
            if !state.dragging {
                return;
            }
            if let Some(drag) = state.drag.as_mut() {
                drag.to = (*y as usize, *x as usize);
            }
            // **The words are not built per sample.** A mouse reports hundreds of times a second
            // and the text is only read when the button comes up (`Release`) or a key asks for it
            // — the next frame rebuilds it from the screen it draws (`selection_stale`).
            state.selection_stale = true;
        }
        Action::Release => {
            state.dragging = false;
            // **The range stays.** It has to be possible to see how far the selection went.
            // Exporting to the clipboard is I/O and does not happen here — `run` does it.
            let Some(drag) = state.drag else { return };
            // The words under the highlight, from the last drawn frame — so any visible text,
            // even the enrollment code, is copyable.
            if !drag.is_click() {
                let text = state.selected_text(&drag);
                state.selection = (!text.trim().is_empty()).then_some(text);
            }
            // **Not every press is allowed to become a click.** The one that came with the click
            // that focused this window is a drag and nothing else (see `Action::ActivatingPress`).
            // **A click on something laid over the conversation is not a click on it.** The rows
            // and the activity line underneath are hidden, and folding one of them is a change
            // nobody could see being made. The drag itself still stands: everything on screen,
            // the enrolment code included, is there to be copied.
            // **A click on a link opens it**, on a window laid over the conversation too — the
            // enrollment address is one. Ctrl+click still does; a plain click is what people try
            // first, and Terminal.app keeps Ctrl+click for its own menu.
            if drag.is_click() && !state.press_cannot_click {
                if let Some(url) = state.link_at(drag.from.1 as u16, drag.from.0 as u16) {
                    state.drag = None;
                    state.link_out = Some(url);
                    return;
                }
            }
            if drag.is_click() && !state.press_cannot_click && !covered(state) {
                // **A click on the sidebar is not a click on the conversation** (reported
                // 2026-12-05): the row beside it was folded by a click on the sidebar's blank
                // space. Its links were answered above; the rest of it does nothing.
                let (x, y) = (drag.from.1 as u16, drag.from.0 as u16);
                if state.sidebar_area.is_some_and(|r| {
                    (r.x..r.right()).contains(&x) && (r.y..r.bottom()).contains(&y)
                }) {
                    state.drag = None;
                    return;
                }
                // No movement means a click — if that row is a foldable node head (a topic,
                // subtopic or tool), fold or unfold it. The drag holds screen coordinates, so the
                // row is mapped back to a transcript content row first. The person's choice is
                // remembered: from now on auto-open/auto-fold leaves this node alone.
                state.drag = None;
                let content = state.content_at(drag.from.1 as u16, drag.from.0 as u16);
                if let Some(&seq) = content.and_then(|(r, _)| state.view_cards.get(&r)) {
                    state.flip_fold(seq);
                    // **Remembered for one double-click window.** The press that may arrive right
                    // after is the second half of a double click, and it puts this back — taking a
                    // line is not opening a card.
                    state.click_flipped = Some(seq);
                }
            }
        }
        // **Opening a link is I/O — `run` does it.** The drag never started, so there is
        // no selection to clear and no fold to toggle.
        Action::OpenLink(_) => {}
        Action::AskUp => {
            if let Some((_, a)) = &mut state.asking {
                a.up();
            }
        }
        Action::AskDown => {
            if let Some((_, a)) = &mut state.asking {
                a.down();
            }
        }
        Action::AskToggle => {
            if let Some((_, a)) = &mut state.asking {
                a.toggle();
            }
        }
        Action::AskConfirm => {
            use crate::question::{Act, RowKind};

            let Some((_, a)) = &mut state.asking else {
                return;
            };
            if a.typing {
                // Finishing the typing comes first.
                a.confirm();
                return;
            }
            match a.row_at(a.cursor) {
                Some(RowKind::Option(_)) | Some(RowKind::Free) => a.toggle(),
                Some(RowKind::Action(Act::Back)) => a.back(),
                Some(RowKind::Action(Act::Next)) | Some(RowKind::Action(Act::Skip)) => a.advance(),
                Some(RowKind::Action(Act::Edit)) => a.to_edit(),
                // Say we will not answer. Closing quietly leaves the other side waiting.
                //
                // **The answer goes out on its own; the draft is left alone.** It used to be put
                // into the input and sent from there, which replaced whatever the person had been
                // typing when the question arrived — and sent nothing of it.
                Some(RowKind::Action(Act::Reject)) if !a.reject_armed => a.reject_armed = true,
                Some(RowKind::Action(Act::Reject)) => {
                    state.asking = None;
                    state.post(state.lang.question_refused().to_string());
                }
                // Submitting is immediate.
                Some(RowKind::Action(Act::Submit)) => {
                    if let Some((_, a)) = state.asking.take() {
                        let text = a.answer_text(state.lang);
                        state.post(if text.is_empty() {
                            state.lang.all_skipped().to_string()
                        } else {
                            text
                        });
                    }
                }
                None => {}
            }
        }
        Action::AskDisarm => {
            if let Some((_, a)) = &mut state.asking {
                a.reject_armed = false;
            }
        }
        Action::AskCancel => {
            // While typing, only stop the typing. Otherwise put the question away — an
            // answer can just be a plain message too.
            //
            // **Past the first question, Esc goes back one.** It used to put the card away from
            // any step, and every answer given on the steps before went with it.
            let typing = state.asking.as_ref().is_some_and(|(_, a)| a.typing);
            let deeper = state.asking.as_ref().is_some_and(|(_, a)| a.step > 0 || a.in_review());
            if typing {
                if let Some((_, a)) = &mut state.asking {
                    a.typing = false;
                    a.input = Input::new();
                }
            } else if deeper {
                if let Some((_, a)) = &mut state.asking {
                    a.back();
                }
            } else if let Some((seq, _)) = state.asking.take() {
                state.dismissed_question = Some(seq);
            }
        }
        Action::ClearSelection => {
            state.selection = None;
            state.drag = None;
        }
        // Repainting is the screen's business alone. No state changes, so there is nothing
        // to do here.
        Action::Repaint
        | Action::Suspend
        | Action::Copy
        | Action::CopyCode
        | Action::PasteClipboard => {}
        // **The box goes up empty and the rows arrive later.** The I/O side only starts the
        // fetch; it no longer waits for it, so putting the placeholder here is safe (`apply`
        // runs after that arm) and it is what makes ← respond the instant it is pressed.
        Action::OpenPicker => state.picker = Some(crate::picker::Picker::loading_projects()),
        Action::PickUp => {
            if let Some(p) = &mut state.picker {
                p.up();
            }
        }
        Action::PickDown => {
            if let Some(p) = &mut state.picker {
                p.down();
            }
        }
        // **A shape, not a selection.** Both states leave the box one height for the whole list;
        // what the key changes is how much of the note that height holds.
        Action::PickExpand => {
            if let Some(p) = &mut state.picker {
                p.expanded = !p.expanded;
            }
        }
        Action::PanelClose => state.panel = None,
        // **The cursor is the panel's own state**, so moving it is a rebuild of the one thing the
        // widget draws — the same rule `ConfigMove` follows.
        Action::ManagerMove(by) => {
            if let Some(manager) = state.panel.as_mut().and_then(|p| p.manager.as_mut()) {
                manager.move_cursor(*by);
                manager.note = None;
            }
            refresh_the_manager_body(state);
        }
        // **The act is I/O and belongs to the loop below.** What happens here is only noting it
        // down — or saying why this row will not take that key.
        Action::ManagerAct => {
            let lang = state.lang;
            let ask = {
                let Some(manager) = state.panel.as_mut().and_then(|p| p.manager.as_mut()) else {
                    return;
                };
                let Some(row) = manager.row().cloned() else { return };
                match ask_from(manager.kind, &row, Verb::Switch) {
                    Some(ask) => {
                        manager.note = None;
                        Some(ask)
                    }
                    None => {
                        manager.note = Some(lang.manager_cannot(&row.id));
                        None
                    }
                }
            };
            if ask.is_some() {
                state.manager_out = ask;
            }
            refresh_the_manager_body(state);
        }
        Action::ManagerRemove => {
            let lang = state.lang;
            let ask = {
                let Some(manager) = state.panel.as_mut().and_then(|p| p.manager.as_mut()) else {
                    return;
                };
                let Some(row) = manager.row().cloned() else { return };
                match ask_from(manager.kind, &row, Verb::Remove) {
                    None => {
                        manager.note = Some(lang.manager_cannot(&row.id));
                        None
                    }
                    Some(ask) => {
                        // **Two presses, and the question names the row.** A deleted directory
                        // cannot be put back, and `d` sits one key from the row above it.
                        if manager.confirm.as_deref() == Some(row.id.as_str()) {
                            manager.confirm = None;
                            manager.note = None;
                            Some(ask)
                        } else {
                            manager.confirm = Some(row.id.clone());
                            manager.note = Some(lang.manager_confirm(&row.id));
                            None
                        }
                    }
                }
            };
            if ask.is_some() {
                state.manager_out = ask;
            }
            refresh_the_manager_body(state);
        }
        Action::ManagerUpdate => {
            let lang = state.lang;
            let ask = {
                let Some(manager) = state.panel.as_mut().and_then(|p| p.manager.as_mut()) else {
                    return;
                };
                let Some(row) = manager.row().cloned() else { return };
                match ask_from(manager.kind, &row, Verb::Update) {
                    Some(ask) => Some(ask),
                    None => {
                        manager.note = Some(lang.manager_cannot(&row.id));
                        None
                    }
                }
            };
            if ask.is_some() {
                state.manager_out = ask;
            }
            refresh_the_manager_body(state);
        }
        Action::ManagerReload => {
            if let Some(manager) = state.panel.as_mut().and_then(|p| p.manager.as_mut()) {
                manager.note = None;
                manager.confirm = None;
            }
            state.manager_out = Some(ManagerAsk::Reload);
        }
        // **`a` opens the form**, and the list is left exactly as it was: the form is a place on
        // top of it, not a different screen.
        Action::ManagerAdd => {
            let lang = state.lang;
            if let Some(manager) = state.panel.as_mut().and_then(|p| p.manager.as_mut()) {
                manager.note = None;
                manager.confirm = None;
                manager.form = Some(match manager.kind {
                    crate::panel::ManagerKind::Mcp => crate::panel::ManagerForm::mcp(lang),
                    crate::panel::ManagerKind::Plugins => crate::panel::ManagerForm::plugin(lang),
                });
            }
            refresh_the_manager_body(state);
        }
        Action::ManagerFormClose => {
            if let Some(manager) = state.panel.as_mut().and_then(|p| p.manager.as_mut()) {
                manager.form = None;
            }
            refresh_the_manager_body(state);
        }
        Action::ManagerFormMove(by) => {
            if let Some(form) = manager_form(state) {
                form.move_cursor(*by);
            }
            refresh_the_manager_body(state);
        }
        Action::ManagerFormShift(by) => {
            let lang = state.lang;
            if let Some(form) = manager_form(state) {
                let was_remote = form.chosen("kind") == Some(1);
                form.shift(*by);
                // **The third row is a different question depending on the second.** A remote
                // server has an address where a local one has a command, and the label has to say
                // which — the field keeps its key either way, so the form's shape never changes.
                let remote = form.chosen("kind") == Some(1);
                if remote != was_remote {
                    if let Some(field) = form.fields.iter_mut().find(|f| f.key == "command") {
                        field.label = if remote {
                            lang.f_url().to_string()
                        } else {
                            lang.f_command().to_string()
                        };
                    }
                }
            }
            refresh_the_manager_body(state);
        }
        // **Enter goes on, and on the last field it adds.** The form is filled in from the top, so
        // refusing to move until a field is complete would make going back to fix one impossible;
        // what is missing is said when the last field is reached.
        Action::ManagerFormNext => {
            let lang = state.lang;
            let at_end =
                manager_form(state).is_some_and(|form| form.cursor + 1 >= form.fields.len());
            if !at_end {
                if let Some(form) = manager_form(state) {
                    form.move_cursor(1);
                }
                refresh_the_manager_body(state);
                return;
            }
            let outcome = {
                let lang = state.lang;
                let Some(manager) = state.panel.as_ref().and_then(|p| p.manager.as_ref()) else {
                    return;
                };
                let Some(form) = manager.form.as_ref() else { return };
                ask_from_form(form, lang)
            };
            let _ = lang;
            match outcome {
                Ok(ask) => {
                    state.manager_out = Some(ask);
                    if let Some(manager) = state.panel.as_mut().and_then(|p| p.manager.as_mut()) {
                        manager.form = None;
                    }
                }
                Err(FormProblem::Missing(key)) => {
                    let said = state.lang.f_needs(key);
                    if let Some(form) = manager_form(state) {
                        form.focus(key);
                        form.complaint = Some(said);
                    }
                }
                Err(FormProblem::Said(why)) => {
                    if let Some(form) = manager_form(state) {
                        form.complaint = Some(why);
                    }
                }
            }
            refresh_the_manager_body(state);
        }
        // **Rebuilt, not nudged.** The body is plain lines with no idea which one is the cursor,
        // so moving it is a rebuild with the new `pick` — which keeps the whole panel a pure
        // function of (current mode, cursor).
        Action::PanelMove(dir) => {
            if let Some(on) = state.panel.as_ref().and_then(|p| p.mode_pick) {
                let pick = step_mode(on, *dir);
                state.panel = Some(crate::panel::mode(state.lang, state.mode, Some(pick)));
            }
        }
        Action::PanelChoose => {
            if let Some(m) = state.panel.as_ref().and_then(|p| p.mode_pick) {
                // The same words `/mode <name>` uses — one mode change, one way to say it.
                if change_mode(state, m) {
                    let said = state.lang.mode_changed(m.label());
                    state.timeline.say(said);
                }
            }
            state.panel = None;
        }
        Action::PanelFocus => {
            if let Some(p) = &mut state.panel {
                if p.button.is_some() {
                    p.button_focused = !p.button_focused;
                }
            }
        }
        // **The button's work is I/O, so `apply` only notes it down.** It closes the
        // panel and queues the same command the button stands for — the loop below
        // runs `finish_command`, which is where the credentials actually drop.
        Action::PanelActivate => {
            let logout = state
                .panel
                .as_ref()
                .is_some_and(|p| p.button == Some(crate::panel::PanelButton::Logout));
            state.panel = None;
            if logout {
                state.command_out = Some("/account logout".to_string());
            }
        }
        Action::PanelScroll(by) => {
            if let Some(p) = &mut state.panel {
                if *by > 0 {
                    p.scroll_up(*by as usize);
                } else {
                    p.scroll_down((-(*by)) as usize);
                }
            }
        }
        // **The form redraws itself after every key.** The lines are what the widget draws,
        // so a moved cursor that did not refresh would leave the mark on the old row.
        Action::ConfigMove(by) => {
            if let Some(p) = &mut state.panel {
                if let Some(form) = &mut p.form {
                    form.move_cursor(*by);
                }
                p.refresh();
            }
        }
        Action::ConfigShift(by) => {
            if let Some(p) = &mut state.panel {
                if let Some(form) = &mut p.form {
                    form.shift(*by);
                }
                p.refresh();
            }
        }
        // **Only the draft crosses over here.** Writing the file, telling the global language
        // and carrying the policy to the gate are all I/O, so they happen where `config_out`
        // is picked up — the same split `command_out` uses.
        Action::ConfigSave => {
            if let Some(form) = state.panel.as_ref().and_then(|p| p.form) {
                state.config = form.draft;
                state.lang = form.lang;
                state.config_out = true;
            }
            state.panel = None;
        }
        // Acting on the choice (moving in the list, switching sessions, creating) is the
        // I/O side's job.
        Action::PickConfirm => {}
        // **Pure, and it only arms.** The removal itself is a request, so it belongs to the I/O
        // side; what happens here is the question going up — or the reason it cannot.
        Action::PickDelete => {
            let lang = state.lang;
            if let Some(picker) = state.picker.as_mut() {
                if let Err(why) = picker.arm_delete(lang) {
                    state.set_status(why.to_string());
                }
            }
        }
        Action::PickDeleteCancel => {
            if let Some(picker) = state.picker.as_mut() {
                picker.confirm = None;
            }
        }
        // **Do not touch the picker here.** `apply` runs after the I/O handling, so looking
        // again at what I/O just moved back from sessions to projects turns this into "we
        // are at the project level, close it" — and back becomes plain close. This actually
        // happened.
        Action::PickBack => {}
        Action::CycleMode => {
            change_mode(state, state.mode.next());
        }
        // Recall. **A queued message comes first** — it is the only one still editable.
        Action::RecallOlder => {
            if let Some(text) = state.queued.pop() {
                state.input.text = text;
                state.input.end();
                // Pulling it out took it off the queue. Walking further back would lose
                // what is being edited, so stop here — that is what not setting `recall`
                // means.
                state.recall = None;
                return;
            }
            if state.sent.is_empty() {
                return;
            }
            let next = match state.recall {
                Some(i) => i.saturating_sub(1),
                None => state.sent.len() - 1,
            };
            state.recall = Some(next);
            let text = state.sent[next].clone();
            state.input.text = text;
            state.input.end();
        }
        Action::RecallNewer => {
            let Some(i) = state.recall else { return };
            match state.sent.get(i + 1) {
                Some(text) => {
                    state.recall = Some(i + 1);
                    state.input.text = text.clone();
                    state.input.end();
                }
                // Past the bottom the recall ends and the draft is empty again — which is where
                // the typing was, since recall only starts on an empty draft.
                None => {
                    state.recall = None;
                    state.input.take();
                }
            }
        }
        Action::ArmQuit => state.quit_armed_at = Some(Instant::now()),
        // Sending is the I/O side's job. Here we only note that we asked — the activity
        // line shows it, and whether the next Ctrl+C goes to quitting is decided by it too.
        Action::Cancel => state.stopping = true,
        Action::Quit => {}
        // **Enrollment itself is not cut off here.** Only the window closes; the upstream
        // polling keeps running in the background — `EnrollDone` closes it again once
        // approved, and on lapse the window comes back with a new code.
        Action::EnrollClose => state.enroll = None,
        // **With the form closed no Form* reaches this far** — while open, the guard above
        // intercepts them. They still have to be listed to be exhaustive.
        Action::FormNext | Action::FormPrev | Action::FormConfirm | Action::FormCancel => {}
        Action::Frame(frame) => apply_frame(state, frame),
    }

    // **Every edit re-decides the lists, from one place.**
    //
    // These used to hang off `Insert` and `Backspace` alone, which was true only while those were
    // the only ways to change a draft. They are not: `Ctrl+U` over `@app` left a file list up
    // with nothing to pick for, `Ctrl+W` back over `/rules` left the command list, and moving the
    // cursor never re-decided anything — so walking back into a reference did not bring its list
    // back. Hanging the rule off each new editing key is how the next one gets forgotten.
    //
    // **`Paste` is left out on purpose.** A paste must not change the mode: text arriving from
    // the clipboard that happens to start with `/` or hold an `@` is not somebody reaching for a
    // list.
    //
    // Neither list opens before the first connection, for the reason at the top of this function —
    // the commands behind one of them have no session to act on.
    if state.ever_connected && is_editing(action) && !matches!(action, Action::Paste(_)) {
        follow_the_slash(state);
        follow_the_at(state);
    }
}

fn apply_frame(state: &mut State, frame: &Frame) {
    match frame {
        Frame::Event { cursor, entry, todo, plan } => {
            // The cursor advances even for an event we do not render — the resume position
            // must not be lost.
            state.last_cursor = Some(*cursor);
            // **Keyed by the event's `seq`, so an in-place update replaces.** The seq comes off
            // the entry, which is always there for a todo change: every one of them is a
            // `tool_call`, and those always draw.
            if let (Some(change), Some(entry)) = (todo, entry) {
                state.todos.note(entry.seq, change.clone());
            }
            // **The turn has answered**: anything but the message itself coming back means the
            // agent has it.
            if entry.as_ref().is_some_and(|e| !matches!(e.kind, crate::event::EntryKind::User(_))) {
                state.timeline.set_pending(None);
            }
            // **The plan panel opens the same way the question panel does, and closes the same way.**
            // History comes through here too, so opening a thread reopens the plan it is waiting on —
            // a plan submitted while nobody was watching is otherwise unapprovable, there being no
            // other way to reach it. Where several are open the **last** holds the screen, judged by
            // `seq` rather than arrival: a `submit_plan` event is updated in place when its wait runs
            // out, so an older one's frame can land after a newer one's.
            if let Some(plan) = plan {
                if plan.decided {
                    if state.plan.as_ref().is_some_and(|p| p.seq == plan.seq) {
                        state.plan = None;
                    }
                } else if state.plan.as_ref().is_none_or(|p| p.seq < plan.seq) {
                    state.plan = Some(crate::plan::Plan::new(plan));
                }
            }
            let Some(entry) = entry else { return };
            if let EntryKind::WorkStart(_) = &entry.kind {
                state.folds.entry(entry.seq).or_default();
                // **A new subject takes the last title off the activity line.** What the previous
                // stretch was about is not what this one is thinking about. The run's own summary
                // is the timeline's business: it is the work card's head, and it is read from
                // there (`Item::Work`), so it is not kept in `State` as well.
                state.reasoning_title = None;
            }
            // **The thought being written rides the activity line** (issue #34, 2026-09-18).
            //
            // Only the server's title. The fallback a chip uses is the first *sentence of the
            // body*, which is a whole sentence and does not belong on a one-line status.
            if let EntryKind::Thinking { title: Some(title), .. } = &entry.kind {
                if !title.trim().is_empty() {
                    state.reasoning_title = Some(title.clone());
                }
            }
            // A question awaiting an answer puts us straight into answering mode. The turn
            // is blocked, so there is no reason to make the user open it. A question that
            // was already answered does not reopen.
            //
            // **History comes through here too**, so reopening a thread reopens whatever it is
            // waiting on — a question asked while nobody was watching is otherwise unanswerable,
            // there being no other way to reach it.
            //
            // Where several went unanswered the **last** one holds the screen, and that is judged
            // by `seq` rather than by arrival: a question's event is updated in place when its
            // wait runs out, so an older one's frame can land after a newer one's. Comparing seq
            // also leaves the question being typed into alone when its own frame comes round again.
            if let EntryKind::Question { steps, answered } = &entry.kind {
                if *answered {
                    if state.asking.as_ref().is_some_and(|(q, _)| *q == entry.seq) {
                        state.asking = None;
                    }
                } else if state.asking.as_ref().is_none_or(|(q, _)| *q < entry.seq)
                    // **Put away stays away.** The server updates a question in place when its
                    // wait runs out, and that frame reopened the card the person had just
                    // dismissed — taking the keys aimed at the draft. Reopening the thread
                    // brings it back (`clear_conversation`).
                    && state.dismissed_question != Some(entry.seq)
                {
                    let mut card = crate::question::Answering::new(steps.clone());
                    // **A card over a draft in progress holds Space and Enter off briefly.** The
                    // person is mid-sentence, and the key that was headed for the draft would
                    // otherwise answer the question.
                    if !state.input.text.trim().is_empty() {
                        card.guard_from(Instant::now());
                    }
                    state.asking = Some((entry.seq, card));
                }
            }
            state.timeline.upsert(entry.clone());
        }
        // **A card never folds or unfolds by itself.**
        //
        // This used to keep it open while reasoning streamed and fold it once the answer
        // started. But then the screen being read moves on its own, and exceptions like
        // "late reasoning must not reopen it" keep piling on. Folding is left as the one
        // thing the user decides — Ctrl+O.
        Frame::Delta { kind, text } => {
            // The agent is answering: the message got there.
            state.timeline.set_pending(None);
            state.timeline.push_delta(*kind, text)
        }
        Frame::Status { running } => {
            // **The end of a turn is when the queue gets flushed.** Sending is I/O and
            // cannot happen here — only raise the flag and `run` picks it up. Same trick as
            // `outbox`.
            if state.running && !*running && !state.queued.is_empty() {
                state.flush_queue = true;
            }
            // **A turn that ends because somebody asked it to is not one that finished.** `Esc`
            // asks (`Action::Cancel`) and the server ends the turn exactly as it ends one that ran
            // its course, so nothing in the stream tells the two apart — and the card over the
            // reasoning that was just cut would read `완료`/`Done` like every other. Read here,
            // **before `stopping` is released just below**: that clearing is what loses the fact.
            if state.running && !*running && state.stopping {
                state.timeline.mark_stopped();
            }
            // The request to stop lasts only for that turn. **Release it only on a change** —
            // the same state arrives many times while running, and releasing every time would
            // make Esc repeat the cancel forever.
            if state.running != *running {
                state.stopping = false;
            }
            // **A finished run's subtitle goes with the run.** Nothing reads it while no command
            // is running, but the next turn's first command can beat its own `work_summary`, and
            // the words of the run before would then sit beside it describing work nobody is
            // doing.
            if !*running {
                // The line belongs to the run that just ended; the next turn writes its own.
                state.reasoning_title = None;
            }
            // **A turn that ended leaves nothing streaming behind**: reasoning that never went
            // durable sat under the finished turn as a card reading `완료` until the thread was
            // opened again (2026-12-06 user report), and a turn that ended without a word back
            // must not leave "sending" up.
            if state.running && !*running {
                state.timeline.end_turn();
            }
            state.running = *running;
        }
        // Another client asked the turn to stop. Marks the card the same way `Esc` would,
        // rather than leaving it reading as a turn that finished on its own.
        Frame::Cancelled => state.timeline.mark_stopped(),
        Frame::ShellOpened { id, name } => {
            // The same PTY arriving twice would put two copies in the list.
            if !state.shells.iter().any(|s| s.id == *id) {
                state.shells.push(Shell { id: id.clone(), name: name.clone() });
            }
        }
        Frame::ShellClosed { id } => state.shells.retain(|s| s.id != *id),
        // The background polling result. No value means the server did not answer — pass
        // over it quietly.
        Frame::Sidebar(fetched) => state.sidebar.take((**fetched).clone()),
        Frame::Document(doc) => {
            let (title, link, markdown) = &**doc;
            let body = crate::markdown::render_spaced(markdown, DOCUMENT_WIDTH);
            state.panel = Some(crate::panel::document(title, link, body));
        }
        Frame::Poll { usage, title } => {
            if let Some(u) = usage {
                if u != &state.usage {
                    state.usage = u.clone();
                }
            }
            if let Some(t) = title {
                if !t.trim().is_empty() {
                    state.title = t.clone();
                }
            }
        }
        // Replace, never merge. Leaving a repository behind has to clear the strip, and the
        // background arm only sends this when the value actually changed.
        Frame::Git(got) => state.repo = got.clone(),
        Frame::Pull(got) => {
            // A pull request already seen out does not come back. The poll knows nothing about
            // what the screen has finished with, so the filtering has to happen here.
            let stale = got.as_ref().is_some_and(|p| Some(p.number) == state.pull_let_go);
            state.pull = match stale {
                true => None,
                false => got.clone(),
            };
        }
        Frame::PullGone(number) => {
            state.pull_let_go = Some(*number);
            if state.pull.as_ref().is_some_and(|p| p.number == *number) {
                state.pull = None;
            }
        }
        Frame::Files(paths) => {
            state.files = paths.clone();
            // **A walk that found nothing closes the box it was loading into.** Empty is also how
            // "not walked yet" reads, so passing it on put "loading" straight back up, for ever.
            if paths.is_empty() {
                if matches!(
                    state.picker.as_ref().map(|p| &p.level),
                    Some(crate::picker::Level::Files { .. })
                ) {
                    state.picker = None;
                }
                return;
            }
            // **Only fill in the list if it is still the one waiting.** The walk takes as long as
            // it takes, and by the time it lands the person may have dismissed it with `Esc` —
            // which leaves the `@…` sitting in the draft, so the reference alone cannot say
            // whether the list is still wanted. Only the list still being up can.
            if matches!(
                state.picker.as_ref().map(|p| &p.level),
                Some(crate::picker::Level::Files { .. })
            ) {
                follow_the_at(state);
            }
        }
        // A list that finished loading. **The cursor is preserved** — a refresh landing while
        // someone is choosing must not yank their selection out from under them.
        //
        // **It is dropped if the list has moved on.** A slow project list arriving after the
        // person already went into a project would throw them back out.
        //
        // **The same list means the same project**, not merely a thread list: another project's
        // slow answer landing on this one put its threads under this project's name.
        Frame::Picker { picker, thread_was_running } => {
            let same =
                state.picker.as_ref().is_some_and(|cur| same_list(&cur.level, &picker.level));
            if same {
                let (cursor, top, on) = state
                    .picker
                    .as_ref()
                    .map(|cur| {
                        (cur.cursor, cur.top, cur.rows.get(cur.cursor).and_then(|r| r.id.clone()))
                    })
                    .unwrap_or((0, 0, None));
                let mut p = picker.clone();
                // **The cursor stays on the row, not on the number.** A refresh that reorders
                // the threads moved an index-kept cursor onto a different one, and Enter then
                // opened a thread nobody had picked. The index is the fallback for a row gone.
                let again =
                    on.and_then(|id| p.rows.iter().position(|r| r.id.as_ref() == Some(&id)));
                p.cursor = again.unwrap_or(cursor).min(p.rows.len().saturating_sub(1));
                // The scroll position too — a refresh that snapped the list back to the top
                // would be the same yank as losing the cursor.
                p.top = top.min(p.rows.len().saturating_sub(1));
                // **A dot already on screen is kept.** A refresh only knows the outcomes it
                // had cached when it started, so a rebuild landing while the rest are still
                // streaming would blank them — and with a refresh every few seconds they
                // would blink out and back for as long as the derivation took.
                if let Some(old) = &state.picker {
                    let unknown = Some(crate::picker::ThreadStatus::Unknown);
                    for row in p.rows.iter_mut().filter(|r| r.status == unknown) {
                        let was = old.rows.iter().find(|o| o.id.is_some() && o.id == row.id);
                        // Only a dot that says something replaces this one; the old row may be
                        // waiting on its own derivation too.
                        if let Some(was) = was.filter(|o| o.status != unknown) {
                            row.status = was.status;
                        }
                    }
                }
                state.picker = Some(p);
            }
            if let Some(map) = thread_was_running {
                state.thread_was_running = map.clone();
            }
        }
        // One thread's dot. **A running dot is not overwritten** — running is what is
        // happening now, and this is only the last outcome. Neither is a settled dot replaced
        // by `Unknown`: a derivation that came back empty knows less than the row already does.
        Frame::ThreadStatus { id, status } => {
            state.thread_status.insert(id.clone(), *status);
            if let Some(row) = state
                .picker
                .as_mut()
                .and_then(|p| p.rows.iter_mut().find(|r| r.id.as_deref() == Some(id.as_str())))
            {
                use crate::picker::ThreadStatus;
                if row.status != Some(ThreadStatus::Running) && *status != ThreadStatus::Unknown {
                    row.status = Some(*status);
                }
            }
        }
        // **Say it and close.** A list left open and forever empty reads as a hang, and so
        // does an activity line stuck on "loading…".
        //
        // **Only about the list it was for.** A thread's history failing ends the loading; a list
        // failing closes that list if it is the one up and still empty. One already showing rows
        // keeps them — a refresh that failed knows less than what is on screen — and a list the
        // person has left is nobody's news.
        Frame::PickerFailed { why, for_list: None } => {
            // **The session has already moved, so the screen moves with it.** Leaving the old
            // thread on screen under the new thread's id sent messages into one while the other
            // was read. What is shown is now the thread's own, empty, and the stream opened for
            // it (`run_inner`) fills it from the start.
            if state.loading_history {
                clear_conversation(state);
            }
            state.loading_history = false;
            state.set_error(why.clone());
        }
        Frame::PickerFailed { why, for_list: Some(level) } => {
            let up = state.picker.as_ref().filter(|p| same_list(&p.level, level));
            match up.map(|p| p.loading) {
                Some(true) => {
                    state.picker = None;
                    state.set_error(why.clone());
                }
                Some(false) => tracing::warn!(error = %why, "a list refresh failed"),
                None => {}
            }
        }
        // **The screen may have been closed while this was in flight.** Esc closes it and the
        // sign-in carries on in the background — so the code goes to the transcript as well, and
        // that is where it is read from if the window is gone.
        Frame::Github(news) => {
            match news {
                GithubNews::Code { code, uri, role } => {
                    let shown = match state.github_form.as_mut() {
                        Some(form) => {
                            form.pending = Some((code.clone(), uri.clone()));
                            true
                        }
                        None => false,
                    };
                    // **The transcript holds it where the screen cannot**: the screen was closed
                    // while the sign-in went on, or the code is the reviewer's, whose warning
                    // (approve it in a logged-out window) the screen has no room for.
                    if !shown || *role == crate::github::auth::Role::Reviewer {
                        state.timeline.say(state.lang.github_code(code, uri, *role));
                    }
                }
                // **A step keeps the screen busy.** Making a key can take seconds; saying nothing
                // there reads as a hang, and saying "done" would be a lie with work still to do.
                GithubNews::Step(step) => {
                    if let Some(form) = state.github_form.as_mut() {
                        form.pending = None;
                        form.note = Some(step.clone());
                    }
                }
                GithubNews::Settled { note, worked } => {
                    let accounts = crate::github::auth::Accounts::load();
                    if let Some(form) = state.github_form.as_mut() {
                        form.pending = None;
                        form.user = accounts
                            .exactly(crate::github::auth::Role::User)
                            .map(|a| a.login.clone());
                        form.reviewer = accounts
                            .exactly(crate::github::auth::Role::Reviewer)
                            .map(|a| a.login.clone());
                        form.settled(note.clone(), *worked);
                    } else {
                        // Nowhere to put it, so it goes where everything else that has no window
                        // goes rather than being dropped.
                        state.timeline.say(note.clone());
                    }
                }
            }
        }
        // A session's history. It arrives whole, so the screen it replaces is torn down here
        // rather than at the moment of the click — until this lands, the previous thread is
        // still what is on screen and still what the person can read.
        Frame::History { entries } => {
            // **What was typed while this loaded is this thread's**, and goes out now that the
            // screen and the cursor are this thread's too (`State::post`). `switch` already gave
            // back what was held for the thread before.
            let held = std::mem::take(&mut state.queued);
            clear_conversation(state);
            // **Up and Ctrl+R recall this thread's own messages**, not the last thread's, and not
            // only what was typed in this run.
            for past in entries {
                if let Some(Entry { kind: EntryKind::User(text), .. }) = &past.entry {
                    state.remember_sent(text);
                }
                let frame = Frame::Event {
                    cursor: past.cursor,
                    entry: past.entry.clone(),
                    todo: past.todo.clone(),
                    plan: past.plan.clone(),
                };
                apply(state, &Action::Frame(frame));
            }
            state.loading_history = false;
            state.flush_queue = !held.is_empty();
            state.queued = held;
        }
        // **The screen says when it dropped.** The activity line turns to "connecting…" and
        // the reason goes by once as a notice. Reconnecting is the Runner's job, and
        // `api_rx` tells us once it is back.
        // **Only mentioned here, never installed.** Installing happens on the plain terminal
        // before this screen exists (`update::at_launch`), so what reaches this frame is the
        // `notify` case: a release that exists and is waiting to be asked for. Under `auto` this
        // process is already the new version and there is nothing to report.
        Frame::UpdateFound(tag) => {
            // **Into the conversation, not onto the status line.** This lands right after connect,
            // and "connected" comes in behind it and takes the status line within the moment — so
            // the one time there is something new to say, it was gone before it could be read. The
            // transcript holds it where the prompt is, so it stays until it is scrolled past.
            state.timeline.say(state.lang.update_available(tag));
            state.update_tag = Some(tag.clone());
        }
        // The answer to a `/update` that had to ask. **Only a release closes the screen**; being
        // current is said here and the conversation carries on.
        Frame::UpdateChecked(found) => {
            // Only the "looking…" this answers — anything else on the line has its own reason.
            if state.status() == Some(state.lang.update_checking()) {
                state.clear_status();
            }
            match found {
                // **Leaving is only right if nothing was started meanwhile.** The check takes
                // seconds and hands the keys back while it runs, so the screen closed mid-sentence
                // and the draft went with it. With something being written the release is said
                // instead, and the next `/update` goes straight out (the tag is known now).
                Some(tag) if !state.input.text.trim().is_empty() => {
                    state.update_tag = Some(tag.clone());
                    state.timeline.say(state.lang.update_available(tag));
                }
                Some(tag) => {
                    state.update_tag = Some(tag.clone());
                    state.update_wanted = true;
                }
                None => state.timeline.say(state.lang.update_current().to_string()),
            }
        }
        Frame::Disconnected(why) => {
            state.connected = false;
            // **A call cut off with the connection never reports its end** — its `ExecDone` comes
            // from the serving future the drop just took away — so "working" would stay up.
            state.running_tool = None;
            // **Losing the connection is a failure, not news** — silent failure is the worst
            // kind, and this is the one line that gets to say it. Unless we asked for it.
            if std::mem::take(&mut state.reconnecting) {
                state.set_status(state.lang.reconnecting());
            } else {
                state.set_error(state.lang.disconnected(why));
                state.dropped_because = Some(why.clone());
            }
        }
        // The time is not carried in the frame but stamped where it is received — same way
        // as `status_at`.
        Frame::ExecStart { id, tool, session } => {
            // **Only what this conversation asked for.** This window runs commands for every
            // session on the account, including ones open in another window, so drawn without
            // asking the activity line narrates somebody else's work as this conversation's.
            //
            // **When the server says who asked, that is already settled before here.** The frame
            // carries an `Origin` built from `session`, and `frame_is_current` drops a foreign one
            // exactly the way it drops a foreign turn-stream frame — so a `session` that survived
            // to this point is ours, whatever the turn state happens to be.
            //
            // Only an older attacca leaves it `None`, and then the guess stands in: a turn of ours
            // running is what makes a call ours, because while this window is idle every call
            // arriving is by definition another session's. Not exact — our turn and another
            // session's call can overlap — but right in the case that actually happens.
            //
            // **Shells and background jobs are not filtered either way** (`ShellOpened`,
            // `JobStart`). Those are not a narration, they are processes living in *this*
            // process: hiding one leaves the person quitting the app unaware and taking a build
            // down with it.
            if session.is_some() || state.running {
                state.running_tool = Some((*id, tool.clone(), Instant::now()));
            }
        }
        // **Only clear the one that finished.** With overlapping runs, a later one clearing
        // an earlier one makes the screen lie.
        Frame::ExecDone { id } => {
            if state.running_tool.as_ref().is_some_and(|(at, _, _)| at == id) {
                state.running_tool = None;
            }
        }
        Frame::JobStart { id, label, session } => {
            // The same id arriving twice would put two rows in the list.
            if !state.jobs.iter().any(|j| j.id == *id) {
                state.jobs.push(JobRow {
                    id: id.clone(),
                    label: label.clone(),
                    since: Instant::now(),
                    session: session.clone(),
                });
            }
        }
        // A finished job leaves the list and **is announced once, then gone.** Success is
        // announced too — not knowing it finished leaves the user waiting.
        //
        // **The row goes from every conversation; the word goes to the one that asked.** The
        // process really is gone, so leaving the row up anywhere would be a lie. But "배경 b1
        // 완료" landing in a thread that never started it is news about somebody else's work, on
        // the one line that exists to say what is happening *here*.
        Frame::JobEnded { id, ok, secs } => {
            let owner = state.jobs.iter().find(|j| j.id == *id).and_then(|j| j.session.clone());
            state.jobs.retain(|j| j.id != *id);
            // An unattributed job (an older attacca) is announced: saying nothing about work
            // that has just finished leaves a person waiting for it.
            let ours = owner.as_deref().is_none_or(|s| Some(s) == state.session_id.as_deref());
            if !ours {
                return;
            }
            // A job that finished is news; a job that failed is not.
            let said = state.lang.job_ended(id, *ok, *secs);
            if *ok {
                state.set_status(said);
            } else {
                state.set_error(said);
            }
        }
        // The enrollment code window. It comes up on its own when re-enrollment starts. When
        // a new code arrives after a lapse only the contents are swapped — the window stays
        // unless the user closes it with Esc.
        Frame::Enroll(view) => state.enroll = Some(view.clone()),
        Frame::EnrollPhase(phase) => {
            if let Some(view) = &mut state.enroll {
                view.phase = *phase;
            }
        }
        // Approved, and the credential was stored. Close the window.
        Frame::EnrollDone => state.enroll = None,
        Frame::Notice(text) => state.set_status(text.clone()),
        Frame::Problem(text) => state.set_error(text.clone()),
        Frame::StopFailed(why) => {
            state.stopping = false;
            state.set_error(state.lang.stop_failed(why));
        }
    }
}

/// Whether something is laid over the conversation — a list, a form, a panel or the enrolment
/// window — so the wheel and a click must not reach the rows hidden under it.
fn covered(state: &State) -> bool {
    state.picker.is_some()
        || state.panel.is_some()
        || state.new_project.is_some()
        || state.github_form.is_some()
        || state.enroll.is_some()
}

/// Whether two list levels are the same list — the same kind, and for threads the same project.
fn same_list(a: &crate::picker::Level, b: &crate::picker::Level) -> bool {
    use crate::picker::Level;
    match (a, b) {
        (Level::Sessions { project_id: x, .. }, Level::Sessions { project_id: y, .. }) => x == y,
        _ => std::mem::discriminant(a) == std::mem::discriminant(b),
    }
}

/// Is what was typed already a whole command name? If so there is no reason to pick from
/// the list again.
fn typed_a_whole_command(state: &State) -> bool {
    let typed = state.input.text.trim();
    state.picker.as_ref().is_some_and(|p| p.rows.iter().any(|r| r.label == typed))
}

/// When the input starts with `/`, put up the command list and narrow it as typing goes on.
///
/// **If the list does not come up nobody uses it.** With no way to know what commands exist,
/// slash commands become a feature only their author uses.
///
/// With a question or an approval open, leave it alone — something else already owns that
/// spot.
/// The `@…` being typed at the cursor, as `(where the `@` is, what follows it)`.
///
/// **A pure function, and the only place that decides what counts as an `@`.** Three conditions,
/// each earning its place:
///
/// - the `@` starts a word — otherwise `you@example.com` would open a file list mid-address;
/// - nothing between it and the cursor is whitespace — the reference ends where the word does,
///   so going back to type more of the sentence closes the list rather than reopening it;
/// - the cursor is at or after the `@` — a cursor moved back in front of one is not typing it.
fn at_token(text: &str, cursor: usize) -> Option<(usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    let cursor = cursor.min(chars.len());
    let mut i = cursor;
    while i > 0 {
        let c = chars[i - 1];
        if c == '@' {
            let starts_a_word = i == 1 || chars[i - 2].is_whitespace();
            return starts_a_word.then(|| (i - 1, chars[i..cursor].iter().collect()));
        }
        if c.is_whitespace() {
            return None;
        }
        i -= 1;
    }
    None
}

/// Opens, narrows or closes the file list as the `@` is typed.
///
/// **The walk is not repeated per keystroke.** It happens once, off the loop, and lands in
/// `state.files`; narrowing after that is local. Walking a checkout on every character would put
/// the disk back on the draw loop, which is the thing `### 목록과 히스토리는 루프 밖에서 읽는다`
/// exists to prevent.
fn follow_the_at(state: &mut State) {
    if state.asking.is_some() {
        return;
    }
    let showing =
        matches!(state.picker.as_ref().map(|p| &p.level), Some(crate::picker::Level::Files { .. }));
    let Some((at, query)) = at_token(&state.input.text, state.input.cursor) else {
        if showing {
            state.picker = None;
        }
        return;
    };
    // Nothing walked yet: put the box up, say it is loading, and ask for the walk once. The ask
    // is a flag rather than a call because `apply` is pure — the I/O side picks it up, the same
    // way `command_out` and `config_out` are carried across.
    if state.files.is_empty() {
        state.files_wanted = !showing;
        state.picker = Some(crate::picker::Picker::loading_files(at));
        return;
    }
    // **No match, no list.** An empty box took Enter and did nothing with it, so `ping @bob`
    // could not be sent without Esc first — the command list already closes the same way.
    let list = crate::picker::Picker::files(&state.files, &query, at);
    state.picker = (!list.rows.is_empty()).then_some(list);
}

/// Puts a chosen path where the `@…` was.
///
/// **Replaces that span, and only that span.** The draft is a sentence being written, so what
/// comes after the reference is still wanted — appending would leave the `@app` sitting in front
/// of the path it stands for.
///
/// Pure, so it lives here rather than in `pick`: it is string handling, and nothing about it
/// needs the network or the disk.
fn insert_path(state: &mut State, at: usize, path: &str) {
    state.picker = None;
    let chars: Vec<char> = state.input.text.chars().collect();
    let cut = at.min(chars.len());
    let head: String = chars[..cut].iter().collect();
    let tail: String = chars[state.input.cursor.min(chars.len())..].iter().collect();
    state.input.text = format!("{head}{path}{tail}");
    // No trailing space: the path may well be mid-sentence, and a space that is not wanted is
    // harder to notice than one that is missing.
    state.input.cursor = cut + path.chars().count();
}

/// Puts a message picked out of the history search back into the draft.
///
/// **Replaces the draft outright.** It was chosen from a search over whole messages, so that
/// message is what is wanted — spliced into a half-written line it would be a sentence nobody
/// wrote. The cursor lands at the end, ready to edit before sending.
///
/// Pure, so it lives here rather than in `pick`, and the test drives the real thing rather than a
/// copy of it.
fn use_history(state: &mut State, text: String) {
    state.picker = None;
    state.input.text = text;
    state.input.end();
    // Leaving the recall pointing somewhere else would make the next ↓ jump to an unrelated
    // message — picking here *is* the choice of where in the history to be.
    state.recall = None;
}

fn follow_the_slash(state: &mut State) {
    if state.asking.is_some() {
        return;
    }
    let typed = state.input.text.clone();
    let opening = typed.starts_with('/') && !typed.contains(char::is_whitespace);
    let showing =
        matches!(state.picker.as_ref().map(|p| &p.level), Some(crate::picker::Level::Commands));
    match (opening, showing) {
        (true, _) => {
            let mut p = crate::picker::Picker::commands(state.lang, &state.plugin_commands);
            p.narrow(&typed, state.lang, &state.plugin_commands);
            // If narrowing leaves nothing, close the list — an empty window looks broken,
            // and it only covers the screen while typing a non-command like `/home/...`.
            state.picker = (!p.rows.is_empty()).then_some(p);
        }
        // Either erased or an argument started. The list has done its job.
        (false, true) => state.picker = None,
        (false, false) => {}
    }
}

/// Runs the slash commands **that only need to touch state**.
///
/// The ones that need the server or the disk (`/agent`, `/mcp`, `/plugin`, `/undo`, …) are
/// left untouched and handed back — the I/O side takes them and finishes. This function has
/// to stay pure for tests to attach to it.
pub fn run_command(state: &mut State, text: &str) -> Option<crate::command::Command> {
    use crate::command::Command;
    let cmd = crate::command::parse(text)?;
    match &cmd {
        Command::Help => state.timeline.say(crate::command::help_text(state.lang)),
        Command::Mode(None) => {
            // **The panel is the answer now** — a wall of text in the conversation was
            // the whole complaint. The four modes with the current one marked read
            // better than one sentence.
            state.panel = Some(crate::panel::mode(state.lang, state.mode, None));
        }
        Command::Mode(Some(mode)) => {
            if change_mode(state, *mode) {
                let said = state.lang.mode_changed(mode.label());
                state.timeline.say(said);
            }
        }
        Command::Cwd => {
            // **Say where this node is.** Its path is what the agent passes as `node_path`, and
            // with two machines sharing a hostname it is the only way to tell them apart.
            // **No leading spaces on a line.** Markdown reads a four-space-indented line as
            // a code block — folding the string for readability turns it into a box on
            // screen.
            let node = crate::conn::address()
                .map(|address| address.path())
                .unwrap_or_else(|| format!("…/{}", crate::conn::node_name()));
            state.timeline.say(state.lang.cwd_text(
                &state.cwd,
                &node,
                &crate::conn::credential_home(),
            ));
        }
        Command::Clear => {
            state.timeline.clear();
            // **The server's record is untouched.** Clearing must not read as the session
            // being gone.
            state.timeline.say(state.lang.clear_done());
        }
        // **Logs are not dumped on screen** — those are for the agent to read, and covering the
        // transcript hides the conversation itself. Here we only give what is running and how to
        // stop it.
        Command::Jobs(None) => state.timeline.say(jobs_text(
            &state.jobs,
            state.lang,
            state.session_id.as_deref(),
        )),
        Command::Jobs(Some(_)) => {}
        // Shutting the screen down is I/O. Only raise the flag.
        Command::Quit => state.quitting = true,
        // **The settings panel** — every value marked with the current one, changed by
        // `option value` below or by the matching slash command (`/config dir …` etc.).
        Command::Config(None) => {
            state.panel = Some(crate::panel::config(state.lang, state.config));
        }
        // **Purely I/O** — dropping the socket happens in `finish_command`.
        Command::Reconnect => {}
        // The work is the I/O side's; this only asks for it.
        //
        // **Leaving is only right once there is something to install.** Closing the screen is what
        // gives the installer the terminal, so it used to happen first and the check came after —
        // which meant a `/update` on an up-to-date copy tore the conversation down to say "already
        // the newest" at a shell prompt. With the release already known this can go straight out;
        // without it, `finish_command` asks, and `Frame::UpdateChecked` decides.
        Command::Update => {
            if state.update_tag.is_some() {
                state.update_wanted = true;
            } else {
                state.set_status(state.lang.update_checking());
            }
        }
        Command::Config(Some(action)) => match action {
            crate::command::ConfigAction::Dir(access) => {
                state.config.dir_access = *access;
                state.timeline.say(state.lang.config_dir_changed(*access));
            }
            crate::command::ConfigAction::Lang(lang) => {
                state.lang = *lang;
                state.timeline.say(lang.lang_changed().to_string());
            }
            crate::command::ConfigAction::Theme(theme) => {
                state.config.theme = *theme;
                state.timeline.say(state.lang.config_theme_changed(*theme));
            }
            crate::command::ConfigAction::Mode(mode) => {
                state.config.default_mode = *mode;
                state.timeline.say(state.lang.config_mode_changed(*mode));
            }
        },
        // Letting an unknown one pass quietly means getting it wrong again next time. Say
        // what does exist alongside.
        Command::Unknown(what) => {
            // **A plugin's command is looked for before it is called unknown.** The parser knows
            // only the built-in table — anything a plugin adds arrives here, and this is where it
            // stops being a typo and starts being a command.
            //
            // What it does is send its prompt. A command is a prompt (`plugin::PluginCommand`), so
            // running one is typing what the plugin author wrote and pressing Enter — reusing the
            // ordinary send path rather than inventing a second way for text to reach the server.
            //
            // **What follows the name goes with the prompt.** `/review 123` ran the prompt with the
            // `123` dropped, and nothing said so.
            let found = state.plugin_commands.iter().find(|c| c.name.eq_ignore_ascii_case(what));
            if let Some(found) = found {
                let prompt = found.prompt.clone();
                if prompt.is_empty() {
                    state.timeline.say(state.lang.plugin_command_empty(what));
                    return Some(cmd);
                }
                let args = text.trim().split_once(char::is_whitespace).map_or("", |(_, a)| a.trim());
                state.post(if args.is_empty() { prompt } else { format!("{prompt}\n\n{args}") });
                return Some(cmd);
            }
            state
                .timeline
                .say(state.lang.unknown_command(what, &crate::command::help_text(state.lang)));
            // **A line that was not a command is not thrown away.** It may have been a sentence
            // (`/tmp is full`) or a typo; either way the words come back to be fixed, or sent
            // with `//` in front.
            state.give_back(text);
        }
        // The ones that cannot be done here. The I/O side takes them.
        Command::Mcp(_)
        | Command::Skills
        | Command::Rules
        | Command::Agent(_)
        // Needs the server — `finish_command` finishes it.
        | Command::Plugin(_)
        | Command::Account(_)
        | Command::Github(_)
        | Command::Changes
        | Command::Undo
        // `/status` only touches the session, which lives on the I/O side (`finish_command`).
        | Command::Status => {}
    }
    Some(cmd)
}

/// What `/jobs` shows.
///
/// **A job that belongs to another conversation says so.** This window runs commands for every
/// session on the account, so a job started in a thread that is no longer on screen is perfectly
/// ordinary — and reading `b1 verify-panels` as this conversation's work is what makes a person
/// think the screen in front of them started something they did not ask for.
fn jobs_text(jobs: &[JobRow], lang: crate::lang::Lang, current: Option<&str>) -> String {
    if jobs.is_empty() {
        return lang.jobs_none().to_string();
    }
    let now = Instant::now();
    let mut out = String::from(lang.jobs_header());
    for job in jobs {
        let secs = now.saturating_duration_since(job.since).as_secs();
        let row = lang.jobs_row(&job.id, &job.label, secs);
        match job.session.as_deref() {
            Some(s) if Some(s) != current => out.push_str(&lang.jobs_row_elsewhere(&row)),
            _ => out.push_str(&row),
        }
    }
    out.push_str(lang.jobs_hint());
    out
}

/// How bad a notice is. **The activity line paints the two differently.**
///
/// Without it, every notice was one colour — including errors — so a failure looked exactly like
/// "connected" on the one line whose whole job is to say what is happening.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Severity {
    /// Something worth mentioning that is not wrong.
    #[default]
    Notice,
    /// Something went wrong.
    Error,
}

/// The pieces `/status` shows, gathered once so the text and the panel tell the
/// same story.
fn status_info<'a>(state: &'a State, session: &'a Session) -> crate::lang::StatusInfo<'a> {
    crate::lang::StatusInfo {
        session_id: session.id(),
        project: session.project(),
        agent: &state.agent,
        mode: state.mode.label(),
        cwd: &state.cwd,
        usage: &state.usage,
    }
}

// ---------------------------------------------------------------------------
// From here on is the one and only I/O place. Everything above is pure.
// ---------------------------------------------------------------------------

use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use crossterm::event::{Event as TermEvent, EventStream, MouseButton, MouseEventKind};
use crossterm::execute;
use futures_util::StreamExt;
use tokio::sync::mpsc;
// The trait has to be in scope to call its methods.
use zyris_attacca::{AttaccaApi, AttaccaApiClient};

use crate::conn::{frame_from, Session};

/// Minimum interval between draws. Even with deltas pouring in character by character, they
/// are merged and drawn per frame.
///
/// **On a slow link like SSH this value is exactly what breaks the screen.** Drawing at 16ms
/// (60fps) means the link cannot carry every streaming frame, and the next frame can overprint a
/// half-arrived one. SSH therefore keeps 20fps and batches streamed content to 10fps; a local
/// terminal uses 60fps and batches streamed content to roughly 30fps.
///
/// Local terminals can afford smooth motion; SSH keeps the conservative wire budget. An explicit
/// `ZYRIS_CODE_FPS` value wins in either place.
fn render_cadence_from(given: Option<&str>, ssh: bool) -> (Duration, Duration) {
    let fps: u64 = given
        .and_then(|v| v.parse().ok())
        .filter(|f| (1..=120).contains(f))
        .unwrap_or(if ssh { 20 } else { 60 });
    let frame = Duration::from_millis(1000 / fps);
    (frame, frame.saturating_mul(2))
}

fn render_cadence() -> (Duration, Duration) {
    let ssh = std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some();
    render_cadence_from(std::env::var("ZYRIS_CODE_FPS").ok().as_deref(), ssh)
}

fn frame_interval() -> Duration {
    render_cadence().0
}

/// Whether these actions should bypass the frame timer.
///
/// **A burst that moves the same thing again and again waits for the next tick.** Wheel notches and
/// pointer motion are that: many events move the state once each, and what a person sees is one
/// picture either way. Drawn once per event instead, a drag costs a full frame per sample the hand
/// makes — measured under a pty on a 58x211 screen in a debug build, 11 motion events answered in
/// 7-12ms each, while a mouse reports hundreds of times a second. The events then arrive faster than
/// they can be drawn and pile up in the terminal's input queue, so the highlight runs seconds behind
/// the hand and stops short of the pointer. Waiting for the tick leaves one state update per event
/// and one frame per tick, so nothing piles up.
///
/// Discrete input — a press, a release, a key — stays immediate.
fn draws_immediately(actions: &[Action]) -> bool {
    actions.iter().any(|action| !matches!(action, Action::Wheel(_) | Action::DragTo(..)))
}

/// Whether this tick owes a frame for the breath — the one thing a running turn puts on the
/// screen by itself.
///
/// **A tempo, not a frame count.** The breath is a 1.6s fade, so every frame carries a slightly
/// different colour and every frame is a different picture — which is why a running turn used to
/// ask for one on every tick, sixty a second for as long as the turn lasted. A frame is not free,
/// though: measured at 211×58 in a debug build it is 12-20ms against a tick of 16ms, so the loop
/// was saturated for the whole of a turn, on a four-thread box that is also rendering the
/// terminal. That is what "it flickers while I type with the agent working" was (2026-09-15). The
/// frame is asked for when the breath steps instead — see `transcript::BREATH_STEPS`.
fn tick_draws_for_the_breath(state: &State, last_step: u64) -> bool {
    (state.running || state.subagent_running || state.timeline.is_pending())
        && crate::widgets::transcript::breath_step(state.breath_ms()) != last_step
}

/// The second the enrolment window's countdown shows, `None` with no window up.
///
/// **The countdown moves once a second, so it is drawn once a second.** It used to mark every tick
/// dirty — sixty frames a second, twenty over SSH, for a number that changes once — which is
/// bytes over the link for nothing and a screen reader fed the same window without end.
fn enroll_second(state: &State) -> Option<u64> {
    let view = state.enroll.as_ref()?;
    Some(view.expires_at.saturating_duration_since(Instant::now()).as_secs())
}

/// Whether the picker's dot has moved — the only animated thing left when no turn is running.
///
/// It is a tempo as well: it changes twice an 800ms (`activity::BLINK_HALF_MS`), so it is drawn
/// then and not on the fifty-nine ticks in between.
fn picker_dot_moved(state: &State, last_blink: bool) -> bool {
    crate::widgets::activity::blink_on(state.blink_ms()) != last_blink
        && (state.subagent_running
            || state.picker.as_ref().is_some_and(|p| {
                p.rows.iter().any(|r| r.status == Some(crate::picker::ThreadStatus::Running))
            }))
}

/// How often usage and title are asked for again. Asking every frame would hammer the server.
const POLL_INTERVAL: Duration = Duration::from_secs(3);

/// How long after focus returns a left-press is taken to be the window-activating click
/// rather than a click meant for the transcript.
///
/// The activating click arrives in the same input batch as the focus event, so this only has
/// to cover that gap — nobody focuses a window and deliberately hits a fold inside a quarter
/// of a second.
const FOCUS_CLICK_GRACE: Duration = Duration::from_millis(250);

/// App loop watchdog. The loop bumps a progress counter at this interval, and if nothing
/// comes up this long after the last progress the screen is restored and the process ends —
/// structurally removing the "uncontrollable" state where the loop is stuck on a block and
/// cannot even receive a signal.
const LOOP_WATCHDOG_INTERVAL: Duration = Duration::from_secs(10);
const LOOP_WATCHDOG_STALL: Duration = Duration::from_secs(60);

/// How often (in milliseconds) the screen is redrawn whole to **heal itself**. 0 turns it
/// off; the default is 2 seconds.
///
/// ratatui **writes nothing into the cell behind a wide character.** Measured, this is what
/// goes on the wire (`tests/perf.rs::measure_what_goes_out_behind_a_wide_character`):
///
/// ```text
/// ESC[1;1H한  ESC[1;3H글  ESC[1;5H……
///          └ It skips to column 2. Column 1 never gets anything at all.
/// ```
///
/// It is an optimization resting on the belief that the terminal **paints a wide character
/// across two cells.** On a terminal that does not honour that belief — the kind that
/// reserves two cells but draws the glyph in only one — the old character in the trailing
/// cell shows through. That is the structural reason for the leftover glyph crumbs on an SSH
/// screen. Worse, that cell counts as "unchanged" in our buffer, so **it is never drawn
/// again.**
///
/// Within this model the only fix is **to clear and draw from scratch.** So we do it now and
/// then. Even someone who does not know Ctrl+L gets a clean screen a few seconds later. If
/// nothing on screen changed there is nothing new to break, so it is skipped. At 21KB a time
/// it is not a burden even done often — if the crumbs bother you lower it
/// (`ZYRIS_CODE_HEAL_MS=300`), and if it looks like flicker raise it.
fn heal_interval() -> Option<Duration> {
    // **The default is 2 seconds.** With a policy that lets the terminal use its own
    // background (`theme::page_bg`), the ratatui diff's protection that erases the trailing
    // cell behind a wide character (`previous.bg != Reset`) never fires — so that cell stays
    // "unchanged" in our buffer and is never erased. Periodically **overwriting** the whole
    // screen (`force_update`) clears that residue.
    //
    // This used to **clear** and redraw every 2 seconds, which looked like periodic flicker
    // on a slow SSH link. `AlwaysUpdate` does not clear; it just puts the same contents out
    // again, so it does not flicker — it uses the terminal "overwriting the same cell" as
    // the residue removal. If it looks like flicker raise it
    // (`ZYRIS_CODE_HEAL_MS=4000`), and to turn it off give 0.
    let ms: u64 = std::env::var("ZYRIS_CODE_HEAL_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|ms| *ms <= 3_600_000)
        .unwrap_or(2000);
    // Set too short, the gap between clearing and redrawing widens and looks like flicker.
    (ms > 0).then(|| Duration::from_millis(ms.max(50)))
}

/// What the periodic self-heal does, if anything at all.
///
/// **The default is nothing, because the residue is healed where it happens.** ratatui skips the
/// cell after a wide character, so a glyph that shrank leaves its right half behind in a cell
/// that is "unchanged" on both buffers — `widgets::draw` writes exactly those cells out again on
/// every frame, which costs a handful of cells and catches the case the moment it occurs.
///
/// What that replaces was a **whole-screen overwrite, twice a second, whenever anything was
/// being drawn** — measured on a 100×30 pty: every one of the 30 rows re-emitted with a cursor
/// move per row, ~3.8 KB a time (≈21 KB on a full window), for cells that were already correct.
/// That is the sweep a person reads as the screen flickering under them. The two older shapes
/// stay reachable for a terminal that wants them:
///
/// - `blank` — the blank-only pass (a few KB, and a space can never corrupt or double content,
///   which is why it was chosen for slow SSH links);
/// - `full` — the whole-screen overwrite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heal {
    Wide,
    Blank,
    Full,
}

/// Reads `$ZYRIS_CODE_HEAL`. Anything unreadable leaves the default alone — a typo must not be
/// the same as asking for the sweep back.
pub fn heal_mode() -> Heal {
    match std::env::var("ZYRIS_CODE_HEAL").unwrap_or_default().trim().to_ascii_lowercase().as_str()
    {
        "blank" => Heal::Blank,
        "full" => Heal::Full,
        _ => Heal::Wide,
    }
}

/// What the settings form's Enter does once `apply` has set `config_out`: the settings reach the
/// disk, and the language and palette the app runs with. Both event loops drain it through here, so
/// a setting cannot be saved by one loop and only shown by the other. The palette applies to the
/// very next frame — the same promise the directory policy makes to the gate, which each loop
/// tells itself (`bridge.sync`).
///
/// `before` is the settings the change was made from (`bridge.screen_config()`): only the keys
/// that differ from it are written, so a stale copy of another window's setting is not put back
/// (`Config::save_changes`).
fn save_config(state: &State, before: &crate::config::Config) {
    state.config.save_changes(before);
    crate::lang::set(state.lang);
    crate::lang::save(state.lang);
    crate::theme::set(state.config.theme.resolve());
}

/// The sequence that changes the terminal window title.
fn set_terminal_title(title: &str) {
    use std::io::Write;
    let mut out = io::stdout();
    let _ = write!(out, "\x1b]2;{}\x07", title_for_osc(title));
    let _ = out.flush();
}

/// A title that is safe to put inside an OSC.
///
/// The title is written by the server — that is, **text we did not write.** One control
/// character mixed in cuts the sequence short there and dumps the rest onto the screen as
/// literal text. The length is cut too.
fn title_for_osc(title: &str) -> String {
    title.chars().filter(|c| !c.is_control()).take(120).collect()
}

/// Sends the selection to the system clipboard (`clipboard::export`), for both loops.
///
/// **Silence is the worst answer when nothing could take it.** The drag's highlight looks like a
/// copy that worked, so left unsaid it is found out in another window, where the reason is nowhere
/// near — said once a run.
fn copy_out(state: &mut State) {
    let Some(text) = &state.selection else { return };
    if !crate::clipboard::export(text, state.caps.osc52)
        && !std::mem::replace(&mut state.said_clipboard_note, true)
    {
        state.set_status(state.lang.copy_not_sent());
    }
}

/// The I/O half of the copy and paste keys, for both loops. Called before `apply`, which drops
/// the highlight the copy reads.
///
/// **A key always answers.** The release already copied silently; somebody pressing a key is
/// asking whether it worked.
fn clipboard_key(state: &mut State, action: &Action, tx: &mpsc::UnboundedSender<AppMsg>) {
    match action {
        Action::Copy => {
            // The words held, or failing that the ones under the highlight now (`highlighted`).
            let under = state
                .drag
                .filter(|d| !d.is_click())
                .map(|d| state.selected_text(&d))
                .filter(|t| !t.trim().is_empty());
            let said = match &state.selection.clone().or(under) {
                None => state.lang.nothing_selected(),
                Some(text) if crate::clipboard::export(text, state.caps.osc52) => {
                    state.lang.copied()
                }
                Some(_) => state.lang.copy_not_sent(),
            };
            state.set_status(said);
        }
        Action::CopyCode => {
            let Some(code) = state.enroll.as_ref().map(|view| view.code.clone()) else { return };
            let said = match crate::clipboard::export(&code, state.caps.osc52) {
                true => state.lang.copied(),
                false => state.lang.copy_not_sent(),
            };
            state.set_status(said);
        }
        // **Off the loop**: the clipboard tool is a process, and a slow one must not hold keys.
        Action::PasteClipboard => {
            let (tx, lang) = (tx.clone(), state.lang);
            tokio::task::spawn_blocking(move || {
                // **A picture first**: asked for text, a clipboard holding one hands over nothing.
                let action = match crate::clipboard::read_image() {
                    Some(image) => Action::AttachImage(image),
                    None => match crate::clipboard::read() {
                        Some(text) => Action::Paste(paste_text(&text)),
                        None => Action::Frame(Frame::Notice(lang.paste_not_read().to_string())),
                    },
                };
                let _ = tx.send((None, action));
            });
        }
        _ => {}
    }
}

/// Opens a URL in the OS's default browser, spawned so it never blocks the draw loop.
///
/// This is the emulator-independent half of link opening: the transcript also wraps link
/// cells in OSC 8, but with mouse capture on some terminals (Alacritty) forward the
/// Ctrl+click to the app instead of opening the hyperlink themselves (alacritty#8129). So
/// the app opens it itself, and Ctrl+click behaves the same in every emulator.
///
/// **The opener gets no terminal.** With the app's stdio it could print `xdg-open:` or `gio:`
/// errors into the screen — cells ratatui's diff never repairs — or, with no desktop, start a
/// text browser that takes the terminal from the app. All three handles are null, and a thread
/// waits on the child so it does not stay behind as a zombie.
///
/// **Not through `cmd` on Windows.** `cmd /C start "" <url>` reads `&` as a command separator,
/// so an agent's link could carry a command after one; `url.dll` is handed the URL as it is.
///
/// Only what `markdown::safe_url` passes is opened, checked here as well because every link on
/// screen comes through this.
fn open_url(url: &str) -> std::io::Result<()> {
    let Some(url) = crate::markdown::safe_url(url) else {
        return Err(std::io::Error::other("not a web or mail link"));
    };
    crate::artifact::open_with_os(url.as_ref())
}

/// How wide an artifact is laid out in its panel.
const DOCUMENT_WIDTH: u16 = 76;

/// Opens what a click landed on: an artifact the in-app way, anything else as a link.
fn open_target(
    state: &mut State,
    url: &str,
    project: Option<&str>,
    api: &Arc<AttaccaApiClient>,
    peering: Option<&crate::peering::Peering>,
    tx: &mpsc::UnboundedSender<(Option<Origin>, Action)>,
) {
    if let Some(path) = url.strip_prefix(crate::markdown::DOC_SCHEME) {
        return open_doc(state, path, project, api, tx);
    }
    if url == crate::widgets::TODOS_LINK {
        state.todos_open = !state.todos_open;
        return;
    }
    if let Some(child) = url.strip_prefix(crate::widgets::SUBAGENT_LINK) {
        return open_subagent(state, child, api, tx);
    }
    match (url.strip_prefix(crate::widgets::ARTIFACT_LINK), peering) {
        (Some(id), Some(peering)) => open_artifact(state, id, api, peering, tx),
        _ => open_link(state, url),
    }
}

/// An artifact opens by its kind (user decision, 2026-12-05): markdown is fetched over p2p and read
/// in a panel, a picture is fetched and handed to the OS's own viewer, anything else is its web
/// view. **A fetch that fails falls back to the web view and says so** — the person asked to see
/// it, and there is always somewhere it can be seen.
fn open_artifact(
    state: &mut State,
    id: &str,
    api: &Arc<AttaccaApiClient>,
    peering: &crate::peering::Peering,
    tx: &mpsc::UnboundedSender<(Option<Origin>, Action)>,
) {
    use crate::artifact::Kind;
    let link = crate::artifact::link_for(id);
    let Some(found) = state.sidebar.artifacts.iter().find(|a| a.id == id) else {
        return open_link(state, &link);
    };
    let kind = Kind::of(&found.content_type, &found.name);
    if kind == Kind::Other {
        return open_link(state, &link);
    }
    let title = found.title.clone().unwrap_or_else(|| found.name.clone());
    let (api, peering, tx, id, lang) =
        (Arc::clone(api), peering.clone(), tx.clone(), id.to_string(), state.lang);
    tokio::spawn(async move {
        let fetched = peering.fetch(&api, &id).await;
        let shown = match (fetched, kind) {
            (Ok(path), Kind::Image) => {
                crate::artifact::open_with_os(path.as_os_str()).map(|_| None)
            }
            (Ok(path), _) => tokio::fs::read_to_string(&path).await.map(|text| {
                Some(Frame::Document(Box::new((
                    title,
                    link.clone(),
                    crate::artifact::prepare_markdown(&text, &link),
                ))))
            }),
            (Err(e), _) => Err(std::io::Error::other(format!("{e:#}"))),
        };
        let frame = match shown {
            Ok(frame) => frame,
            Err(e) => {
                tracing::warn!(error = %e, artifact = %id, "could not fetch an artifact");
                let _ = open_url(&link);
                Some(Frame::Notice(lang.artifact_fell_back(&link)))
            }
        };
        if let Some(frame) = frame {
            let _ = tx.send((None, Action::Frame(frame)));
        }
    });
}

/// A subagent's chat, read in a window: what it was asked, what it did, what it said (user
/// decision, 2026-12-05).
// shortcut: a snapshot — a subagent still running is not followed live; open it again to see more.
fn open_subagent(
    state: &mut State,
    child: &str,
    api: &Arc<AttaccaApiClient>,
    tx: &mpsc::UnboundedSender<(Option<Origin>, Action)>,
) {
    let title = crate::sidebar::subagents(state.timeline.items())
        .into_iter()
        .find(|s| s.child == child)
        .map(|s| s.name().to_string())
        .unwrap_or_else(|| state.lang.sidebar_subagents().to_string());
    let (api, tx, lang, child) = (Arc::clone(api), tx.clone(), state.lang, child.to_string());
    tokio::spawn(async move {
        let frame = match crate::conn::history(&api, &child).await {
            Ok(events) => Frame::Document(Box::new((
                title,
                lang.subagent_chat().to_string(),
                crate::event::transcript_markdown(&events),
            ))),
            Err(e) => Frame::Notice(format!("{e:#}")),
        };
        let _ = tx.send((None, Action::Frame(frame)));
    });
}

/// A project document (`docs/journal/….md`) read from attacca and shown in the document panel
/// (user decision, 2026-12-05). It lives in the project the session is in, never on this computer.
fn open_doc(
    state: &mut State,
    path: &str,
    project: Option<&str>,
    api: &Arc<AttaccaApiClient>,
    tx: &mpsc::UnboundedSender<(Option<Origin>, Action)>,
) {
    let Some(project) = project else {
        return state.set_status(state.lang.doc_not_read(path));
    };
    let (api, tx, lang) = (Arc::clone(api), tx.clone(), state.lang);
    let (project, path) = (project.to_string(), path.to_string());
    tokio::spawn(async move {
        let frame = match api.docs_read(project, path.clone()).await {
            Ok(doc) => {
                let name = doc.path.rsplit('/').next().unwrap_or(&doc.path).to_string();
                Frame::Document(Box::new((name, doc.path, doc.content)))
            }
            Err(e) => {
                tracing::warn!(error = %e, path, "could not read a project document");
                Frame::Notice(lang.doc_not_read(&path))
            }
        };
        let _ = tx.send((None, Action::Frame(frame)));
    });
}

/// Opens a link and says so when nothing would — for both loops, and both ways in (a click, and
/// Ctrl+click).
fn open_link(state: &mut State, url: &str) {
    // shortcut: an artifact opens its web view; reading it in the app comes with p2p fetching.
    let web;
    let url = match url.strip_prefix(crate::widgets::ARTIFACT_LINK) {
        Some(id) => {
            web = crate::artifact::link_for(id);
            web.as_str()
        }
        None => url,
    };
    if let Err(e) = open_url(url) {
        tracing::warn!(error = %e, url, "could not open link");
        state.set_status(state.lang.link_not_opened());
    }
}

/// The backstop for the kitty question, for a terminal that answers **neither** of the two
/// things asked.
///
/// It is no longer what decides the ordinary case: the device-attributes question does that, and
/// it comes back in single-digit milliseconds. Silence this long now means a terminal that does
/// not answer DA1 either — a pty in a test harness, or a pipe. If a real answer arrives after
/// this, crossterm quietly skips the leftover bytes (its public `Event` has no keyboard-flags
/// variant), so nothing breaks.
/// Unix only, with the probe it belongs to.
#[cfg(unix)]
const KITTY_PROBE_TIMEOUT: Duration = Duration::from_millis(300);

/// What the terminal has said so far about the kitty keyboard protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(unix)]
enum KittyVerdict {
    /// `CSI ? <flags> u` came back — only a terminal that knows the protocol answers that.
    Supported,
    /// The device-attributes answer came back **first**, so the question before it went
    /// unanswered. Settled: no support, and no reason to keep waiting.
    Unsupported,
    /// Nothing conclusive yet.
    Waiting,
}

/// Reads whatever has arrived so far and says whether it settles the question.
///
/// **Two questions go out, and the order of the answers is the whole trick.** `CSI ? u` asks for
/// the kitty flags and `CSI c` asks for device attributes; a terminal answers them in the order
/// they were asked. So the *first* `CSI ?` reply that arrives decides it — ending in `u` means
/// the protocol is there, ending in `c` means the kitty question was ignored and only the
/// universally-answered one came back.
///
/// That second question is what removes the guesswork. Waiting for silence cannot tell "this
/// terminal has no protocol" apart from "this answer is late", so on a slow link a supporting
/// terminal was being written off — and the flags value itself is never examined, because we
/// pushed flag 1 in ourselves and an answer arriving at all is the evidence.
///
/// A reply is found even with typed characters mixed in front; typing right at startup is not
/// rare. Parameter bytes are digits, `;` and `:` — anything else means this is not a reply to
/// either question, so it is skipped rather than trusted.
#[cfg(unix)]
fn kitty_verdict(resp: &[u8]) -> KittyVerdict {
    // Some other final byte is not an answer to either question, so it is looked past.
    match private_replies(resp).into_iter().find(|f| *f == b'u' || *f == b'c') {
        Some(b'u') => KittyVerdict::Supported,
        Some(_) => KittyVerdict::Unsupported,
        None => KittyVerdict::Waiting,
    }
}

/// What a person typed among the terminal's replies: every escape sequence taken out (the replies
/// themselves, and any arrow or Alt chord, which mean nothing in an empty draft), and the rest
/// brought to what a field can show (`paste_text`) — an Enter becomes a line break, never a send.
#[cfg(unix)]
fn typed_ahead(resp: &[u8]) -> String {
    let mut kept = Vec::new();
    let mut i = 0;
    while i < resp.len() {
        if resp[i] != 0x1b {
            kept.push(resp[i]);
            i += 1;
            continue;
        }
        i += 1;
        match resp.get(i) {
            // CSI: parameters, then one final byte in `@`..`~`.
            Some(b'[') => {
                i += 1;
                while i < resp.len() && !(0x40..=0x7e).contains(&resp[i]) {
                    i += 1;
                }
                i += 1;
            }
            // OSC: up to BEL, or ESC `\`.
            Some(b']') => {
                while i < resp.len() && resp[i] != 0x07 && resp[i] != 0x1b {
                    i += 1;
                }
                i += if resp.get(i) == Some(&0x1b) { 2 } else { 1 };
            }
            // Alt and a key.
            _ => i += 1,
        }
    }
    paste_text(&String::from_utf8_lossy(&kept))
}

/// The final byte of every complete `CSI ? … <final>` reply in `resp`, in the order they came.
/// One still mid-sequence ends the list — its final byte has not arrived yet.
#[cfg(unix)]
fn private_replies(resp: &[u8]) -> Vec<u8> {
    let mut finals = Vec::new();
    let mut rest = resp;
    while let Some(i) = rest.windows(3).position(|w| w == b"\x1b[?") {
        let tail = &rest[i + 3..];
        let Some(end) = tail.iter().position(|b| !(b.is_ascii_digit() || *b == b';' || *b == b':'))
        else {
            break;
        };
        finals.push(tail[end]);
        rest = &tail[end + 1..];
    }
    finals
}

/// Asks **at startup** whether the terminal supports the kitty keyboard protocol.
///
/// Shift+Enter only arrives distinguishable from Enter (CSI-u) on a terminal with the protocol
/// on. A terminal without it sends Shift+Enter as the very same single `\r` byte as Enter, so
/// there is no telling them apart from the bytes the app receives.
///
/// **Device attributes ride along so silence never has to be the answer** — see `kitty_verdict`.
///
/// **The background colour is asked in the same breath** (OSC 11, first, so its answer is in
/// before the device attributes that close the exchange), and what comes back goes to
/// `theme::answered`. Most terminals export nothing that says whether they are light, so this is
/// the one way `ThemeChoice::Auto` gets it right on a white background. Reading carries on until
/// the device-attributes reply rather than stopping at the kitty one, which also leaves no reply
/// behind for crossterm to trip over.
///
/// **crossterm has `supports_keyboard_enhancement()` and it is not used here.** Its comment
/// describes this very technique, but it polls for the keyboard-flags event alone, so the
/// device-attributes reply never satisfies the filter and it burns its whole 2000ms budget before
/// answering `Err`. Measured on a pty that answers nothing: ours 149ms, crossterm 2002ms — that is
/// two seconds of frozen startup on every terminal without the protocol, which is most of them.
///
/// **This reads stdin directly rather than going through crossterm.** At this point the event
/// source is not open yet (`EventStream` is built in `run_inner`), so there is no competitor for
/// the bytes. If an answer arrives after we stop reading, crossterm quietly skips it.
///
/// **A byte at a time with `read(2)`, not through `io::stdin()`.** std's stdin is buffered, and its
/// first read pulled up to 8 KB — everything typed after the verdict went into a buffer crossterm
/// never reads. And what *was* typed during the exchange, which it has to consume to find the
/// replies, is handed back as the second value (`typed_ahead`) for the draft, rather than lost:
/// typing straight after a launch chained with `&&`, or over a slow SSH round trip, is not rare.
pub fn probe_kitty_keyboard() -> (bool, String) {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::fd::AsRawFd;

        let mut out = io::stdout();
        if write!(out, "\x1b]11;?\x1b\\\x1b[?u\x1b[c").is_err() || out.flush().is_err() {
            return (false, String::new());
        }

        let fd = io::stdin().as_raw_fd();
        let deadline = Instant::now() + KITTY_PROBE_TIMEOUT;
        let mut resp = Vec::with_capacity(32);
        let mut byte = [0u8; 1];
        while Instant::now() < deadline && resp.len() < 128 {
            let left = deadline.saturating_duration_since(Instant::now());
            let mut pfd = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            // 0 = timed out, <0 = error. Either way, nothing more is coming.
            if unsafe { libc::poll(&mut pfd, 1, left.as_millis() as libc::c_int) } <= 0 {
                break;
            }
            // SAFETY: one byte into a one-byte buffer from a descriptor that poll just said is ready.
            match unsafe { libc::read(fd, byte.as_mut_ptr().cast(), 1) } {
                n if n <= 0 => break,
                _ => {
                    resp.push(byte[0]);
                    // The device attributes are always answered, and answered last.
                    if byte[0] == b'c' && private_replies(&resp).contains(&b'c') {
                        break;
                    }
                }
            }
        }
        crate::theme::answered(crate::theme::background_from_reply(&resp));
        // Silence reads as "no": a terminal with the protocol would have replied to the question.
        (kitty_verdict(&resp) == KittyVerdict::Supported, typed_ahead(&resp))
    }
    #[cfg(not(unix))]
    {
        // The Windows console carries modifiers in the input record as-is, so Shift+Enter
        // arrives as Enter+SHIFT even without the protocol — count it as supported. (We do
        // not send the question, since the answer could leak in as input.)
        //
        // crossterm's `supports_keyboard_enhancement()` answers a flat `Ok(false)` here, which
        // would take Shift+Enter away on the platform where it actually works.
        (true, String::new())
    }
}

/// Writes one mouse event and what the hit-test under it makes of the screen.
///
/// **The second half is the one that matters.** A click that does nothing is either a click this
/// app never received or a click that landed on a cell `view_cards` does not know about, and from
/// the outside those look exactly alike. `content_at` is the same call the click itself will make,
/// so the trace says which of the two it was.
fn trace_mouse(trace: &crate::trace::Trace, state: &State, m: crossterm::event::MouseEvent) {
    if !trace.wants(crate::trace::What::Mouse) {
        return;
    }
    let hit = match state.content_at(m.column, m.row) {
        Some((row, col)) => match state.view_cards.get(&row) {
            Some(seq) => format!("content row {row} col {col} → fold {seq}"),
            None => format!("content row {row} col {col} → nothing foldable"),
        },
        None => "off the conversation".to_string(),
    };
    trace.note(crate::trace::What::Mouse, &format!("{m:?} | {hit}"));
}

/// What a mouse event asks the app to do.
///
/// **Both loops go through here.** `run_inner` has two — the one that waits for the first
/// connection and the main one — and the waiting one used to drop mouse events on the floor
/// (`_ => {}`), so nothing on the screen it draws could be selected or copied. That screen is
/// where first enrolment lives, which made the one window a person most needs to copy out of
/// (the code) the one window they could not. Keeping the mapping in one place is the same rule
/// the git strip above it already follows.
fn mouse_actions(state: &State, m: crossterm::event::MouseEvent) -> Vec<Action> {
    match m.kind {
        MouseEventKind::ScrollUp => vec![Action::Wheel(1)],
        MouseEventKind::ScrollDown => vec![Action::Wheel(-1)],
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some(l) = state.pull_link.as_ref().filter(|l| {
                l.row == m.row && (l.start..l.end).contains(&m.column) && !l.url.is_empty()
            }) {
                return vec![Action::OpenLink(l.url.clone())];
            }
            // **A Ctrl+click opens a link instead of starting a drag.** The terminal is expected
            // to open OSC 8 hyperlinks on Ctrl+click — but with mouse capture on, Alacritty
            // forwards the click to the app rather than opening it (alacritty#8129). Opening it
            // here makes the feature work in every emulator identically, and it is the whole
            // reason a terminal that cannot read OSC 8 loses nothing but the underline.
            if m.modifiers.contains(KeyModifiers::CONTROL) {
                if let Some(url) = state.link_at(m.column, m.row) {
                    return vec![Action::OpenLink(url)];
                }
            }
            vec![Action::Press(m.column, m.row)]
        }
        MouseEventKind::Drag(MouseButton::Left) => vec![Action::DragTo(m.column, m.row)],
        MouseEventKind::Up(MouseButton::Left) => vec![Action::Release],
        _ => vec![],
    }
}

/// The one and only I/O place.
///
/// `ratatui::init()` takes raw mode and the alternate screen together — do not take them
/// again by hand. Only mouse capture is turned on separately. However it ends, not restoring
/// leaves the shell broken, so the body lives in its own function and recovery happens
/// regardless of the result.
/// Turn one terminal feature on or off. **A failure must not kill the screen.**
///
/// Features are a bonus — when one fails, only that feature is lost and the app
/// continues. The reason is left in the log only, so it can be found later why the
/// screen came up without that feature.
///
/// **Why one at a time:** on Windows, crossterm 0.29's kitty keyboard protocol
/// commands (`PushKeyboardEnhancementFlags`·`PopKeyboardEnhancementFlags`) are blocked
/// on the ANSI path (`is_ansi_code_supported() == false`) and die with `Unsupported`.
/// Bundled in one `execute!`, that single command **kills the whole screen** — with no
/// screen, instead of the first enrollment's code window the shell's waiting line
/// ("approve in the browser and it continues…") is all you see. Restoring in one chunk
/// would also leave a trailing `EnableLineWrap` un-sent, so the shell's line wrap stays
/// off.
/// Mouse tracking, asking for less than crossterm's own command does.
///
/// `EnableMouseCapture` turns on five modes at once: `1000` (buttons), `1002` (drag), **`1003`
/// (every movement)**, `1015` (urxvt coordinates) and `1006` (SGR coordinates). Only the first,
/// second and last are wanted here.
///
/// **`1003` reports the pointer whenever it moves at all**, button or no button. Nothing in this
/// app reads a bare hover, so every one of those reports is decoded and thrown away — and over
/// SSH they are bytes on the wire for nothing. It is also the mode emulators handle least
/// consistently. `1015` is the pre-SGR encoding that `1006` replaced; asking for both leaves it to
/// the terminal which one it answers in, and crossterm parses either, so the older one buys
/// nothing but ambiguity.
///
/// **Windows is told twice, and it has to be** — see `take_the_mouse`.
#[derive(Debug, Clone, Copy)]
enum MouseCapture {
    On,
    Off,
}

impl crossterm::Command for MouseCapture {
    fn write_ansi(&self, f: &mut impl std::fmt::Write) -> std::fmt::Result {
        match self {
            // **Ascending, because these are levels of one setting and the last one sent wins.**
            // `?1000`, `?1002` and `?1003` all write the *same* field: kitty's `screen.c` has
            // `MOUSE_MODE(MOUSE_BUTTON_TRACKING, mouse_tracking_mode, BUTTON_MODE)`,
            // `…MOTION_TRACKING…MOTION_MODE`, `…MOVE_TRACKING…ANY_MODE` — three assignments to one
            // enum, so what the terminal ends up in is whichever was sent last. This used to be
            // `?1006h ?1002h ?1000h` ("highest first, so a terminal that only knows the older ones
            // still lands somewhere useful"), which leaves kitty in **button-only** mode — and
            // kitty forwards motion-while-a-button-is-held only in its motion or any-motion mode
            // (`should_handle_in_kitty`, `kitty/mouse.c`). Presses and releases still arrived,
            // so clicks worked and **every drag was swallowed by the terminal** — nothing on this
            // side could see it, which is why that bug survived several rounds of looking here.
            //
            // `?1002h` last is the level this app actually reads. `?1003` is deliberately not
            // asked for: it adds motion with no button held, which nothing here reads and which
            // is bytes on the wire for every twitch of the mouse over SSH.
            MouseCapture::On => write!(f, "\x1b[?1000h\x1b[?1002h\x1b[?1006h"),
            MouseCapture::Off => write!(f, "\x1b[?1000l\x1b[?1002l\x1b[?1006l"),
        }
    }

    /// The fallback for a Windows with no VT output at all, where the sequence above reaches
    /// nothing. `take_the_mouse` has already made this same call by then; making it twice changes
    /// nothing, and leaving it out would drop the mouse entirely on those consoles.
    #[cfg(windows)]
    fn execute_winapi(&self) -> std::io::Result<()> {
        match self {
            MouseCapture::On => crossterm::event::EnableMouseCapture.execute_winapi(),
            MouseCapture::Off => crossterm::event::DisableMouseCapture.execute_winapi(),
        }
    }
}

/// Takes the mouse, or gives it back.
///
/// **The console mode is what does it on Windows.** `ENABLE_MOUSE_INPUT`, and with it
/// `ENABLE_QUICK_EDIT_MODE` off — quick edit is the console's own drag-to-select, and while it is
/// on the console keeps every drag for itself. Nothing but this call turns that off.
///
/// **The escape sequence is only a fallback there, and finding that out cost a release.** 0.2.3
/// sent it alongside the console-mode call, reasoning that ConPTY had spent years not passing that
/// call on to the terminal. It came straight back: on Windows the drag stopped working **at all**,
/// on a machine where the release before it had worked. The reasoning was not measured, and it was
/// wrong.
///
/// The likely mechanism is that asking the outer terminal for VT mouse reporting gets the events
/// delivered as escape sequences, while crossterm on Windows reads console input records and parses
/// no such thing — so they arrive in a shape nothing here understands. Whatever the exact path, the
/// measurement is plain: the console mode alone works, the two together do not.
///
/// So on Windows the escape goes out **only when there is no console mode to set** — `mintty` and
/// its like, where the program talks over pipes and the call fails. There it is the only thing left
/// to try, and it can take nothing away from somebody whose console already took the mouse.
///
/// **On unix the escape is all there is**, and that path is unchanged.
///
/// **The rectangle that started this is not this call's doing** (read out of crossterm 0.29,
/// 2026-08-18). `enable_mouse_capture` sets the console input mode to exactly
/// `ENABLE_MOUSE_INPUT | ENABLE_EXTENDED_FLAGS | ENABLE_WINDOW_INPUT` — quick edit, which is the
/// console's own rectangular select, is not among them, and the extended flag that makes leaving it
/// out count *is*. So a console that accepted this request does not draw rectangles, and the two
/// things left are both visible from outside this function: either the request failed, which the
/// line below writes to the log, or the selection was the terminal's own — Windows Terminal does it
/// on Shift+drag and makes it a block on Alt+Shift+drag, over the top of any app.
///
/// **So the log answers it.** A report of a rectangle with no `no console mouse mode` line in the
/// log is the terminal selecting, not this app; with one, it is a console that would not be told.
/// Neither needs guessing at again.
fn take_the_mouse(on: bool) {
    let (label, command) = if on {
        ("mouse capture", MouseCapture::On)
    } else {
        ("mouse capture off", MouseCapture::Off)
    };
    #[cfg(windows)]
    {
        use crossterm::Command;
        let native = if on {
            crossterm::event::EnableMouseCapture.execute_winapi()
        } else {
            crossterm::event::DisableMouseCapture.execute_winapi()
        };
        match native {
            // The console took it. Nothing else is sent — see above.
            Ok(()) => return,
            Err(e) => {
                tracing::warn!(error = %e, on, "no console mouse mode ‒ falling back to the escape")
            }
        }
    }
    terminal_feature(label, command);
}

fn terminal_feature(label: &'static str, command: impl crossterm::Command) {
    if let Err(e) = execute!(io::stdout(), command) {
        tracing::warn!(label, error = %e, "terminal feature change failed ‒ continuing without that feature");
    }
}

/// Switches on what the screen needs beyond raw mode and the alternate screen.
///
/// **Only settings that take the same value however often they are sent** — `run` calls this once,
/// and a resume after a stop (`resume`) calls it again without knowing what the shell did in
/// between. The two that stack are in `push_stacks`.
fn switch_on(caps: crate::term::Caps) {
    // Turn terminal features on **one at a time** — if any one fails, the screen still
    // comes up (see `terminal_feature`).
    // **Taking the mouse takes the terminal's own selection with it.** While tracking is on the
    // emulator hands every click and drag to us instead of highlighting text, so copy-on-select
    // and the scrollback drag stop working — that is the price of click-to-fold and drag-to-copy,
    // and `$ZYRIS_CODE_MOUSE=0` is how somebody declines to pay it.
    if caps.mouse {
        take_the_mouse(true);
    } else {
        // **Without the mouse, the wheel must not become arrow keys.** Terminals turn it into Up/Down
        // on the alternate screen when nothing is tracking it, and Up on an empty draft is history
        // recall: spinning the wheel over the conversation loaded old messages into the input.
        // Alternate scroll (`?1007`) is what does that; it is given back by `restore_terminal`.
        write_raw("\x1b[?1007l");
        ALT_SCROLL_OFF.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    // Coming back from another window, the terminal sometimes does not restore the
    // screen for us. We have to know focus came back to redraw the whole thing.
    terminal_feature("focus change", crossterm::event::EnableFocusChange);
    // **Receive a paste as one chunk.** With it off, the terminal lets a paste through
    // as if it were typed, the newlines in the content get read as Enter, and the first
    // line of a multi-line prompt gets sent as-is. With it on, the paste is wrapped in
    // ESC[200~…ESC[201~ and arrives as one `Event::Paste`.
    //
    // **Not on Windows.** crossterm cannot switch it on through the console API and its reader never
    // turns `ESC[200~` into a paste there, so under Windows Terminal the only effect of sending it
    // is that the markers may come back as literal keys.
    #[cfg(not(windows))]
    terminal_feature("bracketed paste", crossterm::event::EnableBracketedPaste);
    // **Turn off line wrapping.** If the width we counted and the width the terminal
    // draws differ by even one cell (glyphs like `●`, `·`, `─` become two cells
    // depending on terminal settings) the end of the line overflows and **spills onto
    // the line below**, pushing everything under it down. With it off, the overflowing
    // glyph is merely cut at that line, keeping the damage to one line.
    terminal_feature("line wrap off", crossterm::terminal::DisableLineWrap);
}

/// Whether `switch_on` turned the terminal's alternate-scroll mode off, so `restore_terminal` puts it back.
static ALT_SCROLL_OFF: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The two settings that are pushed onto a stack in the terminal, and popped by `restore_terminal`:
/// the kitty keyboard flags and the window title.
fn push_stacks() {
    // **Makes Shift+Enter distinguishable from Enter.** With the kitty keyboard protocol
    // on, modified keys arrive separately as CSI-u sequences. A terminal that does not
    // know it simply ignores this, so turning it on does no harm. On Windows crossterm
    // blocks the command and it fails (see the `terminal_feature` comment) — then
    // Shift+Enter just sends instead of newlining, and Alt+Enter newline and paste-burst
    // detection cover that spot.
    terminal_feature(
        "kitty keyboard protocol",
        crossterm::event::PushKeyboardEnhancementFlags(
            crossterm::event::KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES,
        ),
    );
    // **The shell's title is kept to be given back.** `set_terminal_title` writes the
    // conversation's title — which can hold the prompt a person typed — and it stayed on the tab
    // and in tmux's status line after quitting. xterm's title stack (`CSI 22 ; 0 t`, popped with
    // `CSI 23 ; 0 t`) is what vim and less use for the same; a terminal without it ignores both.
    write_raw("\x1b[22;0t");
}

/// Writes a sequence crossterm has no command for, the way `set_terminal_title` does.
fn write_raw(sequence: &str) {
    use std::io::Write;
    let mut out = io::stdout();
    let _ = out.write_all(sequence.as_bytes());
    let _ = out.flush();
}

/// **Ctrl+Z hands the shell back, the way vim and less do.**
///
/// Raw mode clears ISIG, so the key arrives as a byte and the terminal never stops the process by
/// itself; it used to do nothing at all. The whole terminal is given back first, the process stops
/// itself with SIGTSTP — the signal a shell's job control expects — and on `fg` everything is put
/// back and the screen drawn whole. In a process group with no job control the stop is discarded
/// and this returns at once, which puts the screen straight back.
#[cfg(unix)]
fn suspend(terminal: &mut ratatui::DefaultTerminal, caps: crate::term::Caps) {
    restore_terminal();
    // SAFETY: raise(3) with a standard signal number has no preconditions.
    unsafe { libc::raise(libc::SIGTSTP) };
    resume(terminal, caps);
    push_stacks();
}

/// No job control off unix: Ctrl+Z is never bound there (`on_key`).
#[cfg(not(unix))]
fn suspend(_: &mut ratatui::DefaultTerminal, _: crate::term::Caps) {}

/// Puts the screen back after the process was stopped and continued.
///
/// **Raw mode is taken again, not assumed.** A shell resets the terminal to its own modes while a
/// job is stopped, and crossterm would otherwise believe raw mode were still on. The alternate
/// screen and the settings in `switch_on` are harmless to repeat; `repaint` makes the next frame
/// draw every cell, since whatever the shell printed meanwhile is on the screen.
fn resume(terminal: &mut ratatui::DefaultTerminal, caps: crate::term::Caps) {
    let _ = crossterm::terminal::disable_raw_mode();
    if let Err(e) = crossterm::terminal::enable_raw_mode() {
        tracing::warn!(error = %e, "raw mode could not be taken back after a stop");
    }
    terminal_feature("alternate screen", crossterm::terminal::EnterAlternateScreen);
    switch_on(caps);
    repaint(terminal);
}

/// Repaints when the size the screen is drawn at really changed.
///
/// **The event's payload is not the geometry on Windows.** crossterm reports the console
/// *screen-buffer* size there, while ratatui lays out with the *window* rect — two different
/// quantities that drift apart. Deduping on the payload therefore skips repaints that were needed
/// and performs ones that were not, so both loops ask the backend what it is about to draw into.
fn repaint_if_resized(terminal: &mut ratatui::DefaultTerminal, last: &mut Option<(u16, u16)>) {
    use ratatui::backend::Backend;
    let now = terminal.backend().size().ok().map(|s| (s.width, s.height));
    if now.is_some() && *last != now {
        *last = now;
        repaint(terminal);
    }
}

/// The only place that talks to the terminal.
///
/// `ratatui::init()` takes raw mode and the alternate screen together — we don't take them again.
pub async fn run(
    api_rx: ApiRx,
    bridge: crate::tools::bridge::Bridge,
    die: tokio::sync::watch::Receiver<bool>,
) -> anyhow::Result<()> {
    // `try_init`, not `init`: a terminal that cannot be set up is an error to report, not a panic.
    let mut terminal = ratatui::try_init()?;
    // **A panic gives the terminal back whole, not half.** `ratatui::try_init` hooks panics too, but
    // its restore is raw mode and the alternate screen only — the mouse kept reporting and line
    // wrap stayed off, so the backtrace itself printed cut at the right edge. Installed after it,
    // this hook runs first; ratatui's then repeats two of the steps, which costs nothing.
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal();
        previous(info);
    }));
    let caps = crate::term::Caps::detect();
    switch_on(caps);
    push_stacks();

    // **Find out now whether this terminal takes Shift+Enter as a newline.** On a terminal
    // without support we point at Alt+Enter from the start — otherwise the user does not
    // know how to make a newline and just fires the message off.
    let (kitty, typed) = probe_kitty_keyboard();

    let for_exit = bridge.clone();
    // **What this terminal says it is, once.** The first line of any trace: two traces are only
    // readable side by side if each says which terminal it came from, and the kitty verdict is the
    // one thing about this terminal that changes how keys arrive.
    let trace = crate::trace::Trace::detect();
    trace.note(
        crate::trace::What::Term,
        &format!(
            "TERM={:?} TERM_PROGRAM={:?} LC_TERMINAL={:?} kitty_keyboard={kitty} caps={caps:?}",
            std::env::var("TERM").ok(),
            std::env::var("TERM_PROGRAM").ok(),
            std::env::var("LC_TERMINAL").ok(),
        ),
    );

    // **Leave no orphans.** When the app ends, background jobs end with it — left alive, a
    // cargo on this machine keeps eating RAM. `/quit` and Ctrl+C both funnel into the same
    // `break 'app`, so the way out is this one place — and a panic unwinds through here too,
    // which is why this is a guard dropped on the way out rather than a call after the await.
    let stop_jobs = StopJobs(for_exit);
    let result = run_inner(&mut terminal, api_rx, bridge, die, kitty, typed).await;
    drop(stop_jobs);

    restore_terminal();
    result
}

/// Stops the agent's background jobs when dropped — see `run`.
struct StopJobs(crate::tools::bridge::Bridge);

impl Drop for StopJobs {
    fn drop(&mut self) {
        if let Some(jobs) = self.0.jobs() {
            jobs.stop_all();
        }
    }
}

/// Undoes everything `run` switched on: **the one teardown every way out goes through.**
///
/// The normal exit, the panic hook, the loop watchdog, the forced exit after a signal and `main`'s
/// early-death path all call this. Each of them used to carry its own shorter list — raw mode and
/// the alternate screen at most — so any exit but the tidy one left the shell with mouse reports
/// arriving as text and line wrap off.
///
/// Turned off one by one: restoring tolerates failure too, and if one command dies (on Windows
/// `PopKeyboardEnhancementFlags` does) the ones after it must still go out. Everything is turned
/// off whether or not it was turned on — a previous run that died without restoring leaves the
/// terminal tracking, and one more `l` costs nothing.
pub fn restore_terminal() {
    take_the_mouse(false);
    terminal_feature("focus change off", crossterm::event::DisableFocusChange);
    terminal_feature("bracketed paste off", crossterm::event::DisableBracketedPaste);
    terminal_feature("kitty keyboard protocol off", crossterm::event::PopKeyboardEnhancementFlags);
    // Line wrapping is something the shell uses. Not restoring it makes long commands
    // look cut off in the shell.
    terminal_feature("line wrap on", crossterm::terminal::EnableLineWrap);
    if ALT_SCROLL_OFF.swap(false, std::sync::atomic::Ordering::Relaxed) {
        write_raw("\x1b[?1007h");
    }
    // The shell's own title, kept by `push_stacks`.
    write_raw("\x1b[23;0t");
    ratatui::restore();
}

/// The channel carrying the handle to the currently live connection.
///
/// When the connection drops and comes back, the handle changes. The app **takes the latest
/// one** from here every time — holding on to the first means every call after a reconnect
/// goes out on a dead connection.
pub type ApiRx = tokio::sync::watch::Receiver<Option<Arc<AttaccaApiClient>>>;

/// What rides the screen channel. `Some(session id)` is a frame from that session's turn
/// stream; `None` is something from off-screen (tools, the bridge).
///
/// **Frames from a stale session are dropped by the receiver.** Leave work running and
/// switch to another session, and the previous session's turn keeps running on the server
/// with its stream still sending frames — without the tag, the previous session's messages
/// mix into the timeline of the session being viewed. That actually happened.
pub type AppMsg = (Option<Origin>, Action);

/// Where a frame came from. `None` in `AppMsg` means off-screen work that belongs to the window
/// rather than to a conversation — git, the tool bridge — and always passes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    /// The session it is about.
    pub session: String,
    /// Which opening of that session's turn stream it came from. `None` for a one-shot answer
    /// (history, a title) — those are replies to a request, not a subscription that can pile up.
    pub stream: Option<u64>,
}

impl Origin {
    /// A one-shot answer about a session.
    pub fn asked(session: impl Into<String>) -> Origin {
        Origin { session: session.into(), stream: None }
    }
}

/// Is this frame from the conversation on screen, and from its live stream?
///
/// **Two ways to be stale, not one.** The session can have been left, and — because
/// `turn_events` is a subscription that never ends on its own — an older stream on the *same*
/// session can still be talking. Aborting stops a task sending more, but what it already put in
/// the channel is still queued behind this, and `push_delta` appends: a doubled frame doubles the
/// words being streamed.
fn frame_is_current(from: &Option<Origin>, current: Option<&str>, gen: u64) -> bool {
    match from {
        None => true,
        Some(o) => current == Some(o.session.as_str()) && o.stream.is_none_or(|s| s == gen),
    }
}

/// The current handle. `None` if not attached yet.
fn api_of(rx: &ApiRx) -> Option<Arc<AttaccaApiClient>> {
    rx.borrow().clone()
}

/// Clears the screen and makes **the next frame draw in full.**
///
/// **We do not use `Terminal::clear()`.** That one asks the terminal where the cursor is
/// (DSR `ESC[6n`) before clearing and **waits synchronously** for the answer. On a terminal
/// that does not answer it stops right there, and even when it does answer it steals those
/// bytes from our key input stream. A remote terminal is exactly the place where the answer
/// can be late or absent — the pty smoke test is precisely that situation, and the app
/// really did hang.
///
/// **Draws a frame the terminal presents as one picture, not as cells arriving one after another.**
///
/// `CSI ?2026h` and `CSI ?2026l` are DEC's synchronized update: between them the terminal keeps
/// the frame it already has and swaps the whole new one in at the end. Without it a frame goes out
/// cell by cell and the terminal paints what it has so far — the cursor visibly riding the writes
/// across the screen, and a half-finished picture on every large repaint. That is the half of the
/// "flicker" that was never about *what* this app writes.
///
/// **Measured, not guessed.** The two other TUIs people run in this same kitty do exactly this:
/// `claude` and `codex` each bracket every frame in `?2026h`/`?2026l` (probed on a pty, same
/// terminal). Neither of them enables a single mouse mode — no `?1000`, `?1002`, `?1006` — which is
/// the other half of the answer to "why does dragging work there": their drag *is* kitty's own
/// selection, while this app takes the mouse on purpose and has to do the gesture itself.
///
/// **Unconditional, because the mode is private and harmless.** A terminal that has never heard of
/// `?2026` ignores it — there is nothing else that sequence could mean — and the `end` goes out
/// even when the frame itself failed, so a broken frame can never leave the terminal holding a
/// picture it will not swap. That would freeze the screen until the next frame, and on the way out
/// of the app there is no next frame.
/// **Says "Working…" and draws it before something slow is awaited on the loop.** Until the await
/// returns nothing is drawn and no key is read, so without this the screen shows nothing for as
/// long as a `git clone` or a slow server takes, and Enter gets pressed again. A mark, not a
/// spinner: the loop cannot animate while it waits (`ponytail:` moving these off the loop is the
/// fix that makes this unnecessary).
fn busy(terminal: &mut ratatui::DefaultTerminal, state: &mut State) -> std::io::Result<()> {
    state.set_status(state.lang.working());
    draw_frame(terminal, state)
}

/// Takes `busy`'s notice down again, unless whatever ran has said something of its own since.
fn unbusy(state: &mut State) {
    if state.status() == Some(state.lang.working()) {
        state.clear_status();
    }
}

fn draw_frame(terminal: &mut ratatui::DefaultTerminal, state: &mut State) -> std::io::Result<()> {
    use crossterm::terminal::{BeginSynchronizedUpdate, EndSynchronizedUpdate};

    // **The frame is written between a begin and an end, and the cursor is not hidden for it.**
    //
    // Hiding it here kept the terminal's cursor from riding the diff's writes as they spread over
    // the screen. What it also did was turn that cursor off and on **once per frame** — and while a
    // turn streams that is up to sixty times a second. The input method draws the box a Korean
    // syllable is being assembled in *at that cursor*, so it blinked with every frame (reported
    // 2026-09-18, issue #36). A terminal that understands the synchronized update (mode 2026)
    // already draws the whole frame at once, so there is nothing for the hide to hide; one that
    // does not may let the cursor ride the writes for that frame, which is the lesser of the two.
    //
    // The position is still placed once, at the end, by whichever surface knows where the typing
    // is (`widgets::draw`), and that placement is also what shows the cursor again.
    execute!(io::stdout(), BeginSynchronizedUpdate)?;
    let drawn = terminal.draw(|f| crate::widgets::draw(f, state));
    let ended = execute!(io::stdout(), EndSynchronizedUpdate);
    match drawn {
        // The frame's own failure is the one worth reporting.
        Err(why) => Err(why),
        Ok(_) => ended,
    }
}

/// `resize` does the same thing (clear + full redraw on the next frame) without asking
/// anything.
fn repaint(terminal: &mut ratatui::DefaultTerminal) {
    use ratatui::backend::Backend;

    if let Ok(size) = terminal.backend().size() {
        let _ = terminal.resize(ratatui::layout::Rect::new(0, 0, size.width, size.height));
    }
}

/// Walks the working directory for the `@` list and sends the paths in as one frame.
///
/// **Off the loop, and blocking work off the async threads.** `ignore::Walk` is synchronous and
/// hits the disk for every directory; on a large checkout it takes long enough to be felt, and
/// awaiting it on the draw loop would freeze keys and drawing — the trap `### 목록과 히스토리는
/// 루프 밖에서 읽는다` records for the project and thread lists.
///
/// **`.gitignore` is honoured and `require_git` is off**, exactly as `tools::search` does it: the
/// default only reads ignore files inside a git repository, so a directory that is not one would
/// have its `target/` walked in full — tens of seconds on this machine.
fn spawn_files(cwd: &std::path::Path, tx: &mpsc::UnboundedSender<AppMsg>) {
    /// A ceiling on what one walk collects. Reached only by a tree far larger than anything
    /// `@` is useful on, and the alternative is holding an unbounded list for the whole run.
    const MAX: usize = 20_000;

    let cwd = cwd.to_path_buf();
    let tx = tx.clone();
    tokio::task::spawn_blocking(move || {
        let mut paths: Vec<String> = ignore::WalkBuilder::new(&cwd)
            .hidden(false)
            .require_git(false)
            .filter_entry(|e| e.file_name() != std::ffi::OsStr::new(".git"))
            .build()
            .filter_map(Result::ok)
            // Directories are not what `@` is for — every tool here takes a file.
            .filter(|e| e.file_type().is_some_and(|t| t.is_file()))
            .filter_map(|e| {
                e.path().strip_prefix(&cwd).ok().map(|p| p.to_string_lossy().into_owned())
            })
            .take(MAX)
            .collect();
        paths.sort();
        let _ = tx.send((None, Action::Frame(Frame::Files(paths))));
    });
}

/// Kicks off one `git status` in the background and sends the answer back as a frame.
///
/// **Both loops in `run_inner` go through this one definition.** The pre-connection loop draws a
/// screen too, so the strip has to be right from the first frame; two copies of "how to read
/// git" would drift the way `/mode` once drifted from Shift+Tab.
///
/// Returns without doing anything if a read is already out. **Runs must not overlap** — on a
/// slow checkout the previous call may still be running when the next tick lands.
fn spawn_git(
    cwd: &std::path::Path,
    tx: &mpsc::UnboundedSender<AppMsg>,
    busy: &Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::Ordering;
    if busy.swap(true, Ordering::SeqCst) {
        return;
    }
    let cwd = cwd.to_path_buf();
    let tx = tx.clone();
    let busy = Arc::clone(busy);
    tokio::spawn(async move {
        let got = crate::repo::read(&cwd).await;
        busy.store(false, Ordering::SeqCst);
        // No session tag — this is about the machine, not the conversation, so it must survive
        // a session switch (`frame_is_current`).
        let _ = tx.send((None, Action::Frame(Frame::Git(got))));
    });
}

/// How long a landed pull request stays on the strip before it is let go.
///
/// **Long enough to be read, short enough not to become furniture.** The row's job is to say what
/// is happening now, and a pull request that merged is a thing that has stopped happening.
const MERGED_SHOWS_FOR: Duration = Duration::from_secs(5);

/// Asks GitHub about the pull request this branch is on, in the background.
///
/// **Everything that would make this pointless is checked before the network is touched**: nobody
/// signed in, no GitHub remote, no branch. Each of those is the ordinary state of some perfectly
/// normal checkout, and none of them is worth three requests to discover again every half minute.
fn spawn_pull(
    cwd: &std::path::Path,
    branch: Option<String>,
    tx: &mpsc::UnboundedSender<AppMsg>,
    busy: &Arc<std::sync::atomic::AtomicBool>,
) {
    use std::sync::atomic::Ordering;
    let Some(branch) = branch.filter(|b| !b.is_empty()) else { return };
    let Some(repo) = crate::github::repo_of(cwd) else { return };
    let Some(account) = crate::github::auth::Accounts::load()
        .for_role(crate::github::auth::Role::User)
        .map(|a| a.token.clone())
    else {
        return;
    };
    if busy.swap(true, Ordering::SeqCst) {
        return;
    }
    let tx = tx.clone();
    let busy = Arc::clone(busy);
    tokio::spawn(async move {
        let found = match crate::github::api::Github::new(account) {
            Ok(client) => client.branch_pull(&repo, &branch).await.ok().flatten(),
            Err(_) => None,
        };
        busy.store(false, Ordering::SeqCst);
        // **A failed lookup says nothing rather than saying "no pull request".** A flaky network
        // must not take a live pull request off the strip and put it back a minute later.
        if let Some(pull) = found {
            let merged = pull.merged.then_some(pull.number);
            // No session tag: this is about the machine, not the conversation.
            let _ = tx.send((None, Action::Frame(Frame::Pull(Some(pull)))));
            // **The countdown starts when it is shown, not when it merged.** A pull request that
            // landed while the app was closed still gets its five seconds on the row.
            if let Some(number) = merged {
                tokio::time::sleep(MERGED_SHOWS_FOR).await;
                let _ = tx.send((None, Action::Frame(Frame::PullGone(number))));
            }
        }
    });
}

async fn run_inner(
    terminal: &mut ratatui::DefaultTerminal,
    mut api_rx: ApiRx,
    bridge: crate::tools::bridge::Bridge,
    mut die: tokio::sync::watch::Receiver<bool>,
    kitty: bool,
    typed: String,
) -> anyhow::Result<()> {
    let mut state = State::new();
    state.caps = crate::term::Caps::detect();
    // What was typed while the terminal was being asked about itself (`probe_kitty_keyboard`).
    state.input.insert_str(&typed);
    // Read once, from the environment: what to trace, if anything. See `crate::trace`.
    let trace = crate::trace::Trace::detect();
    // **The saved settings come in here.** `State::default` keeps the built-in defaults so
    // tests stay deterministic; this is the one place the disk is read.
    state.config = crate::config::Config::load();
    // **Before the first frame.** The palette decides every colour drawn from here on, and a
    // frame drawn in the other one flashes as it is corrected.
    crate::theme::set(state.config.theme.resolve());
    if let Some(mode) = state.config.default_mode {
        state.mode = mode;
    }
    // **Read once, here.** The `/` list is built on every keystroke, and reading the plugin
    // directories from the draw loop would put disk access on the typing path.
    state.plugin_commands = crate::plugin::commands(&crate::plugin::active(&state.cwd));

    // **Attach the screen first.** The enrollment code window has to reach it even before
    // the first connection — `enroll::ScreenEnroll` sends `Frame::Enroll` here.
    let (tx, mut rx) = mpsc::unbounded_channel::<AppMsg>();

    bridge.attach(tx.clone());
    bridge.sync(&state.config);

    // Off means the branch is simply never polled — the strip then shows the path alone.
    let git_every = crate::repo::poll_interval();
    let git_on = git_every.is_some();
    // **Runs must not overlap.** On a slow checkout the previous `git status` may still be out
    // when the next tick lands, and stacking them would put several gits on a four-thread
    // machine at once.
    let git_busy = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // **Ask once before the wait loop.** That loop draws a screen too — first enrollment sits
    // in it for as long as it takes someone to walk to a browser — and a strip that only fills
    // in after connecting would read as "this machine has no git".
    if git_on {
        spawn_git(&state.cwd, &tx, &git_busy);
    }
    // The pull request on the strip. **Off by the same shape as git**, and far slower — it costs
    // three requests to GitHub, and nothing it says changes in three seconds.
    let pull_every = crate::repo::pull_interval();
    let pull_on = pull_every.is_some();
    let pull_busy = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // **Nothing here looks for a release.** That happened before this screen existed, on the
    // terminal `main` still had (`update::at_launch`) — under `auto` this process is already the
    // new version, and under `notify` the tag arrives as a frame through the bridge.

    let mut keys = EventStream::new();
    // **Armed before the wait, not after it** — see `shutdown_signals`.
    let mut shutdown = shutdown_signals();
    let mut resumed = resumed_signal();
    let frame = frame_interval();
    state.frame_ms = frame.as_millis().max(1) as u64;
    let mut ticker = tokio::time::interval(frame);
    // **A missed frame is missed, not owed.** The default is to fire the skipped ticks back to
    // back, so any stall — a send over the wire, a slow draw over SSH, the healing repaint — is
    // followed by a burst of frames a millisecond apart. They draw the same picture as each other
    // and nobody sees them; what a person does see is the pause that came before.
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_size: Option<(u16, u16)> = None;
    // **A gesture is waiting to be drawn.** Set by the wheel and by pointer motion — both of which
    // are drawn by the frame tick rather than once per event (`draws_immediately`) — and read by
    // the two loops below: the tick draws while it is set, and the streaming batch in the main
    // loop is kept off it so a gesture somebody is making is never held back.
    //
    // Declared out here because **both loops need it**. The wait for the first connection draws a
    // screen too, and dragging across the enrollment code is how that code gets copied out.
    let mut gesture_dirty = false;
    let mut dirty = true;
    // The enrolment countdown's second as last drawn — see `enroll_second`.
    let mut shown_wait = (enroll_second(&state), false, false);
    let mut shown_second = shown_wait.0;

    // **Wait for the first handle while drawing the screen.** This stretch is the first
    // enrollment — the enrollment code window comes up over "connecting…". `on_connect`
    // sends the handle.
    let api = loop {
        if let Some(api) = api_of(&api_rx) {
            break api;
        }
        if *die.borrow() {
            anyhow::bail!(crate::lang::current().connection_lost());
        }
        tokio::select! {
            result = api_rx.changed() => {
                // The sender is gone — the runner ended. Stopping on a path other than
                // `die` too is what makes it close quietly.
                if result.is_err() {
                    anyhow::bail!(crate::lang::current().connection_lost());
                }
            }
            _ = die.changed() => {}
            // Nothing to stop yet: closing is the whole job, and `run` restores the terminal.
            Some(()) = shutdown.recv() => return Ok(()),
            Some((sid, action)) = rx.recv() => {
                // There is no session yet (first enrollment). A stream frame arriving now
                // is a stale one.
                if !frame_is_current(&sid, None, 0) {
                    continue;
                }
                apply(&mut state, &action);
                dirty = true;
            }
            Some(Ok(ev)) = keys.next() => {
                let mut quit = false;
                // Whether this event's own frame waits for the tick. Only a burst does — the wheel
                // and pointer motion arrived many to the frame regardless (`draws_immediately`).
                let mut deferred = false;
                match ev {
                    TermEvent::Key(k) => {
                        if trace.wants(crate::trace::What::Keys) {
                            trace.note(crate::trace::What::Keys, &format!("{k:?}"));
                        }
                        for action in on_key(&state, k) {
                            if matches!(action, Action::Quit) {
                                quit = true;
                                break;
                            }
                            if matches!(action, Action::Suspend) {
                                suspend(terminal, state.caps);
                            }
                            clipboard_key(&mut state, &action, &tx);
                            apply(&mut state, &action);
                        }
                    }
                    TermEvent::Paste(text) => {
                        for action in pasted(&text) {
                            apply(&mut state, &action);
                        }
                    }
                    // **This screen is selectable too.** Dropping mouse events here left the
                    // enrolment window — the one thing on it worth copying — impossible to drag
                    // across, while every other screen in the app could be.
                    TermEvent::Mouse(m) => {
                        trace_mouse(&trace, &state, m);
                        // **A drag waits for the tick here too.** One frame per motion sample is
                        // what puts the highlight seconds behind the hand, and this screen is
                        // where the enrollment code gets dragged across; the rule itself lives in
                        // `draws_immediately`, the same one the main loop uses.
                        let actions = mouse_actions(&state, m);
                        deferred = !actions.is_empty() && !draws_immediately(&actions);
                        if deferred {
                            gesture_dirty = true;
                        }
                        let released = actions.iter().any(|a| matches!(a, Action::Release));
                        for action in actions {
                            // **The enrollment address opens from here too.** This loop used to
                            // hand the action to `apply`, which does nothing with it.
                            if let Action::OpenLink(url) = &action {
                                open_link(&mut state, url);
                            }
                            apply(&mut state, &action);
                        }
                        // Releasing exports what was selected, the same as in the main loop —
                        // on the release only, not on every motion sample of the drag.
                        if released {
                            copy_out(&mut state);
                            if let Some(url) = state.link_out.take() {
                                open_link(&mut state, &url);
                            }
                        }
                    }
                    // Coming back to the window, redraw without clearing — the same trick the
                    // main loop uses, for a wait that can last as long as a walk to a browser.
                    TermEvent::FocusGained => state.force_update = true,
                    TermEvent::Resize(..) => repaint_if_resized(terminal, &mut last_size),
                    _ => {}
                }
                if quit {
                    // There is no session and no turn yet — just close.
                    return Ok(());
                }
                // **The gate has to hear about this loop's keys too.** First enrollment sits
                // here for as long as it takes someone to walk to a browser, and `/config` works
                // the whole time.
                if std::mem::take(&mut state.config_out) {
                    save_config(&state, &bridge.screen_config());
                }
                bridge.sync(&state.config);
                // A gesture is drawn by the tick it is waiting for; everything else draws here,
                // where it happened.
                if !deferred {
                    dirty = true;
                }
            }
            _ = ticker.tick() => {
                // With the enrollment code window up, the time left is ticking down — drawn
                // when the second it shows changes (`enroll_second`). A gesture waiting for a
                // frame is the other reason.
                // So are a notice running out and an armed quit letting go: both are text that
                // has to leave the screen with nothing else happening.
                let second = (enroll_second(&state), state.status().is_some(), state.quit_pending());
                if second != shown_wait || gesture_dirty {
                    shown_wait = second;
                    shown_second = second.0;
                    dirty = true;
                    gesture_dirty = false;
                }
            }
        }
        if dirty {
            draw_frame(terminal, &mut state)?;
            dirty = false;
        }
    };

    let mut api = api;
    // **Receiving artifacts over p2p**, started once and following every reconnect itself.
    let peering =
        crate::peering::dir().map(|dir| crate::peering::Peering::spawn(dir, api_rx.clone()));
    state.connected = true;
    state.ever_connected = true;
    // **Keep "connecting…" from freezing on the screen.** Always redraw once attached —
    // the last frame the wait loop drew is still pre-connection, and with `dirty` left off
    // "connecting…" stays until some key is pressed (it really did stay).
    // "connected" shows briefly, then drops to `idle` after 6 seconds. On a terminal that
    // cannot receive Shift+Enter we announce the alternative instead of the connection
    // notice — letting it go quietly leaves the user firing off a message with no idea why
    // a newline does not work.
    dirty = true;
    state.set_status(if kitty {
        state.lang.connected()
    } else {
        state.lang.kitty_shift_enter_hint()
    });

    // The person approving may have given less than was requested. **Then lists come back
    // quietly empty** — not an error but an empty result, so the user thinks their account
    // has no agents.
    //
    // The scopes fixed at approval never widen later. No amount of token refreshing changes
    // them. So what to say here is not "these are missing" but **what to do about it.**
    // **Do not wait forever on a dead connection.** If `me()` passes the deadline we treat
    // the server as dead and skip the credential check — the screen has to come up anyway.
    let me = crate::conn::within(&api, api.me()).await.ok();
    // The welcome banner: version, who is signed in, and where. What `me()` lacks is left out.
    let mut who = vec![crate::conn::agent_name()];
    if let Some(me) = &me {
        if !me.email.is_empty() {
            who.push(me.email.clone());
        }
    }
    let cwd = std::env::current_dir().unwrap_or_default();
    state.timeline.banner(format!(
        "Zyris-Code v{}\n{}\n{}",
        env!("CARGO_PKG_VERSION"),
        who.join(" ∙ "),
        crate::repo::path_text(&cwd, state.home.as_deref()),
    ));
    if let Some(me) = me {
        // Look at everything we request. This used to look at only three, so when
        // `agents:read` or `projects:read` was missing the list was just empty and nothing
        // was said.
        let missing = crate::conn::missing_scopes(&me.scopes);
        if !missing.is_empty() {
            // **Ask again once.** Upstream has no `renew_when_scopes_missing`, so we do it:
            // discarding the credential means the next launch shows a clean enrollment code
            // with no screen in the way. Where the user supplied the token by hand there is
            // no credential to discard, so we only say so.
            let reauth = bridge.reauth();
            let tried = reauth.as_ref().is_none_or(|r| r.spent());
            let asked_again = crate::conn::needs_reenrollment(&me.scopes, tried)
                && match &reauth {
                    Some(r) => r.discard_once().await,
                    None => false,
                };
            let said = if asked_again {
                // **Drop the connection so the enrolment window comes up now.** The old text said
                // "start it again", which was written when the code went to stdout and would have
                // been buried under the running TUI. It draws on screen now (`ScreenEnroll`), so
                // there is nothing to wait for: the runner redials, finds an emptied store, and
                // asks — the same path `/account logout` takes.
                if let Some(conn) = bridge.connection() {
                    state.reconnecting = true;
                    conn.close("re-enrolling for a scope that was not granted");
                }
                crate::conn::scopes_will_be_asked_again(&missing)
            } else {
                crate::conn::missing_scopes_message(&missing)
            };
            state.set_status(said.clone());
            state.timeline.say(said);
        }
    }

    state.agent = crate::conn::agent_name();
    let mut agent_id = match Session::agent_id(&api).await {
        Ok(id) => id,
        Err(e) => {
            state.set_error(e.to_string());
            String::new()
        }
    };
    // The skill list was decided by `tools::announce` and put on the bridge.
    let mut session = Session::new();

    // If a question is still awaiting an answer, go into that session. If it was not
    // answered before quitting, the server is still waiting, and having to hunt for it by
    // hand is as good as having no way to answer.
    if let Some(id) = crate::conn::session_awaiting_answer(&api).await {
        switch(&mut state, &mut session, id, None, &api, &tx);
    }
    // **Exactly one event stream is alive at a time.** This used to build a second one that
    // merely *shadowed* the pre-connection loop's — and shadowing does not drop the first, so
    // both stayed alive with a crossterm reader thread each, competing for the same terminal
    // input. Keystrokes then land in whichever one wins the race and the loser's are read by
    // nobody: that is what a key arriving late, or not at all, looks like.
    //
    // The old one is dropped explicitly rather than reused, because the two loops are separate
    // `select!`s — handing a stream from one to the other leaves its in-flight read to be
    // cancelled and re-polled by a different waker.
    drop(keys);
    // Peekable for `esc_follower`, which looks at the next key before deciding on an `Esc`.
    let mut keys = EventStream::new().peekable();
    // Whether this terminal has ever delivered a bracketed paste — see `keys_can_be_a_paste`.
    let mut seen_paste = false;
    let (frame, stream_min_gap) = render_cadence();
    state.frame_ms = frame.as_millis().max(1) as u64;
    let mut ticker = tokio::time::interval(frame);
    // **A missed frame is missed, not owed.** The default is to fire the skipped ticks back to
    // back, so any stall — a send over the wire, a slow draw over SSH, the healing repaint — is
    // followed by a burst of frames a millisecond apart. They draw the same picture as each other
    // and nobody sees them; what a person does see is the pause that came before.
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut poll = tokio::time::interval(POLL_INTERVAL);
    let mut git = tokio::time::interval(git_every.unwrap_or(Duration::from_secs(86400)));
    let mut pull = tokio::time::interval(pull_every.unwrap_or(Duration::from_secs(86400)));
    // Keys arriving at paste speed — the basis for detecting a paste burst on a terminal
    // without bracketed paste (`PasteBurst`).
    let mut burst = PasteBurst::default();
    // When focus last came back. The click that restored it must not act on the transcript.
    let mut focus_back_at: Option<Instant> = None;
    // When off, leave it as a timer that never fires. The point is not to add another
    // `select!` arm.
    let mut heal = tokio::time::interval(heal_interval().unwrap_or(Duration::from_secs(86400)));
    // Read once, like the interval above: the environment does not change under a running app.
    let heal_shape = heal_mode();
    // The default shape heals where the residue happens (`widgets::draw`) and has no use for a
    // timer; it used to wake the loop every two seconds to do nothing.
    let healing = heal_interval().is_some() && heal_shape != Heal::Wide;
    // Has the screen been touched since the last self-heal? Not having drawn means nothing
    // new can have broken.
    let mut drew_since_heal = false;
    let mut last_draw = Instant::now();
    set_terminal_title(&state.title);
    let mut shown_title = state.title.clone();
    // An armed quit releases on its own once time passes. But with no input there is nothing
    // to redraw, so the notice text stays on screen — catch the frame where it releases and
    // draw once more.
    let mut last_quit_pending = false;
    let mut last_had_status = false;
    // **The tempo of the two things that move on their own** — the breath's step and the dot's
    // phase as the last frame drew them. Both are clocks, not frame counts: see
    // `tick_draws_for_the_breath` and `picker_dot_moved`.
    let mut last_breath_step = crate::widgets::transcript::breath_step(state.breath_ms());
    let mut last_blink = crate::widgets::activity::blink_on(state.blink_ms());
    // **If the loop stalls, nobody finds out.** An await on a dead connection is released by
    // its deadline, but other blocking (a stuck terminal write, say) can remain. Then keys
    // and signals alike need a live loop to reach anything, and with the loop dead nothing
    // works at all. A separate task watches the progress counter and, if it has been stalled
    // a long time, restores the screen and ends the process — so an "unkillable" state
    // cannot arise structurally.
    let progress = Arc::new(AtomicU64::new(0));
    let watchdog_progress = Arc::clone(&progress);
    let watchdog = tokio::spawn(async move {
        loop {
            tokio::time::sleep(LOOP_WATCHDOG_INTERVAL).await;
            let seen = watchdog_progress.load(Ordering::Relaxed);
            tokio::time::sleep(LOOP_WATCHDOG_STALL).await;
            if watchdog_progress.load(Ordering::Relaxed) == seen {
                tracing::error!(
                    "the app loop stalled for {}s ‒ restoring the screen and ending",
                    LOOP_WATCHDOG_STALL.as_secs()
                );
                restore_terminal();
                std::process::exit(1);
            }
        }
    });

    'app: loop {
        progress.fetch_add(1, Ordering::Relaxed);
        tokio::select! {
            Some(Ok(ev)) = keys.next() => {
                // A resize or focus coming back: no action, and a frame owed at once.
                let mut redraw_now = false;
                let actions = match ev {
                    TermEvent::Key(k) => {
                        if trace.wants(crate::trace::What::Keys) {
                            trace.note(crate::trace::What::Keys, &format!("{k:?}"));
                        }
                        // **Rescue a paste burst as newlines.** A terminal without
                        // bracketed paste (mobile Termius and the like) lets a paste
                        // through as keys arriving in rapid succession. A *run* of them,
                        // at an interval no human can type at, is what an Enter inside it
                        // is read from — one key beside it is a person typing, or an input
                        // method committing a syllable, and both of those send
                        // (`PasteBurst`).
                        let in_burst = burst.key(&k, Instant::now())
                            && keys_can_be_a_paste(kitty, seen_paste);
                        if enter_becomes_newline(&state, &k, in_burst) {
                            // An Enter that arrived mid-burst is a newline — and the
                            // decision is `enter_becomes_newline`'s, so an approval,
                            // list, form or question keeps its confirm key.
                            vec![Action::Insert('\n')]
                        } else {
                            let actions = on_key(&state, k);
                            esc_or_chord(actions, &state, k, kitty, &mut keys).await
                        }
                    }
                    // A paste is not a key — it goes in as one chunk, not split on Enter.
                    TermEvent::Paste(text) => {
                        seen_paste = true;
                        pasted(&text)
                    }
                    // **The click that gave the window focus back is not a click in the app.**
                    // On Windows the activating click is delivered to us as well, and a press
                    // with no movement toggles the fold of whatever card head it lands on — so
                    // alt-tabbing back could silently unfold a card above the viewport and slide
                    // old text into view.
                    //
                    // **But it is still a press, and a drag from it is a person asking.** This
                    // used to swallow the event whole, and that killed the gesture: with focus
                    // following the pointer (Hyprland `follow_mouse = 1`), the *first* press after
                    // the pointer arrives in the window is inside this grace — and reaching for
                    // the mouse is what brings the pointer in, pressing is what a person does
                    // next. So the press goes through and only its click is withheld
                    // (`Action::ActivatingPress`).
                    TermEvent::Mouse(m)
                        if matches!(m.kind, MouseEventKind::Down(MouseButton::Left))
                            && focus_back_at
                                .is_some_and(|t: Instant| t.elapsed() < FOCUS_CLICK_GRACE) =>
                    {
                        focus_back_at = None;
                        trace_mouse(&trace, &state, m);
                        vec![Action::ActivatingPress(m.column, m.row)]
                    }
                    TermEvent::Mouse(m) => {
                        trace_mouse(&trace, &state, m);
                        mouse_actions(&state, m)
                    }
                    // On regaining focus, redraw but **do not clear.** The focus event
                    // arrives every time the keyboard opens and closes on mobile SSH
                    // (Termius) — clearing everything each time makes the screen flash.
                    //
                    // **Overwrite instead.** `force_update` puts every cell out again without
                    // clearing first, so a terminal that did not restore our screen while we
                    // were away gets it back with no flash. That is the same trick the
                    // periodic self-heal uses.
                    TermEvent::FocusGained => {
                        focus_back_at = Some(Instant::now());
                        state.force_update = true;
                        redraw_now = true;
                        vec![]
                    }
                    // Clear and redraw whole only when the size actually changed. With
                    // same-size resizes arriving back to back, clearing everything each
                    // time flickers.
                    TermEvent::Resize(..) => {
                        repaint_if_resized(terminal, &mut last_size);
                        redraw_now = true;
                        vec![]
                    }
                    _ => vec![],
                };
                let immediate = draws_immediately(&actions);
                for action in actions {
                    match &action {
                        // `run` restores the screen, and **the turn running on the server is
                        // stopped below this.**
                        Action::Quit => break 'app,
                        // **A Ctrl+click on a link opens it in the OS browser.** Opening is
                        // I/O, so it happens here — `apply` ignores the action. Spawned so
                        // the loop is not blocked on the browser.
                        Action::OpenLink(url) => {
                            open_target(&mut state, url, session.project(), &api, peering.as_ref(), &tx)
                        }
                        // **The list opens empty and fills itself.** Fetching it here would
                        // hold keys and drawing until the server answered, so the box goes up
                        // saying "loading…" and a task sends the rows in.
                        Action::OpenPicker => spawn_projects(&api, state.lang, &tx),
                        // All of "back" is decided here — from the session level, go back to
                        // the project list; at the project level, close.
                        Action::PickBack => {
                            let in_sessions = matches!(
                                state.picker.as_ref().map(|p| &p.level),
                                Some(crate::picker::Level::Sessions { .. })
                            );
                            if in_sessions {
                                state.picker = Some(crate::picker::Picker::loading_projects());
                                spawn_projects(&api, state.lang, &tx);
                            } else {
                                state.picker = None;
                            }
                        }
                        Action::PickConfirm => {
                            // The picks that wait on the network or on `git` say so first.
                            use crate::picker::Pick as P;
                            let slow = matches!(
                                state.picker.as_ref().and_then(crate::picker::Picker::pick),
                                Some(P::InstallPlugin { .. } | P::DeleteProject { .. } | P::UseAgent { .. })
                            );
                            if slow {
                                busy(terminal, &mut state)?;
                            }
                            pick(&api, &mut state, &mut session, &mut agent_id, &tx).await;
                            if slow {
                                unbusy(&mut state);
                            }
                        }
                        // **Off the loop, and its failure said.** It was awaited here before `apply`
                        // could mark the turn as stopping, so a slow link froze the screen for up to
                        // the call's deadline with no sign the key had gone in — and a refusal was
                        // thrown away, leaving "Stopping…" up over a turn that carried on.
                        Action::Cancel => {
                            if let Some(id) = session.id().map(str::to_string) {
                                let (api, tx) = (Arc::clone(&api), tx.clone());
                                tokio::spawn(async move {
                                    let asked = api.cancel_turn(id.clone(), None);
                                    if let Err(e) = crate::conn::within(&api, asked).await {
                                        let failed = Frame::StopFailed(e.to_string());
                                        let _ =
                                            tx.send((Some(Origin::asked(id)), Action::Frame(failed)));
                                    }
                                });
                            }
                        }
                        // Only clears the screen. It is redrawn just below.
                        Action::Repaint => {
                            repaint(terminal);
                        }
                        Action::Suspend => suspend(terminal, state.caps),
                        Action::Copy | Action::CopyCode | Action::PasteClipboard => {
                            clipboard_key(&mut state, &action, &tx)
                        }
                        // **A gesture is drawn by the frame tick, not once per event.** The wheel
                        // and the pointer both arrive in bursts — dozens of notches, hundreds of
                        // motion samples — and each one only moves the screen a little. Drawn per
                        // event they cost a frame apiece, which is what puts a drag seconds behind
                        // the hand (`draws_immediately` carries the measurement); drawn by the tick
                        // they cost nothing but the state update `apply` makes just below.
                        //
                        // `dirty` is what the tick reads; `gesture_dirty` is what keeps the
                        // streaming batch off it, so a gesture in flight is never held back.
                        //
                        // The scroll itself is drawn by the diff. This used to clear and redraw
                        // whole to wipe wide-character crumbs, but now every cell has a
                        // background (`theme::bg()`) so crumbs cannot arise structurally and
                        // there is nothing to clear — clearing makes the screen flash.
                        Action::Wheel(_) | Action::DragTo(..) => {
                            dirty = true;
                            gesture_dirty = true;
                        }
                        _ => {}
                    }
                    apply(&mut state, &action);

                    // **Selected text goes to the clipboard the moment the mouse is
                    // released.** There is no key to press — copy on a key would have to share it
                    // with something else, and the something else is quitting. `apply` sets the
                    // range, so
                    // this has to come after it. Exporting is I/O, hence here. A terminal
                    // that does not know OSC 52 ignores it quietly, at no cost — but one that
                    // was never going to read it is not asked at all (`caps.osc52`), because a
                    // terminal old enough to print the bytes instead would spray them over the
                    // transcript. The in-app clipboard is filled either way.
                    if matches!(action, Action::Release) {
                        copy_out(&mut state);
                        if let Some(url) = state.link_out.take() {
                            open_target(&mut state, &url, session.project(), &api, peering.as_ref(), &tx);
                        }
                    }

                    // Slash commands. `run_command` finishes the pure part, and only what
                    // needs the server or the disk is finished here.
                    if let Some(text) = state.command_out.take() {
                        // `/plugin` clones and updates with `git`, `/agent` asks the server.
                        let lower = text.to_ascii_lowercase();
                        let slow = lower.starts_with("/plugin") || lower.starts_with("/agent");
                        if slow {
                            busy(terminal, &mut state)?;
                        }
                        finish_command(
                            &api, &bridge, &mut state, &mut session, &mut agent_id, &text, &tx,
                        )
                            .await;
                        if slow {
                            unbusy(&mut state);
                        }
                        // `/quit`. The way out is the same as Ctrl+C — a running turn is
                        // stopped below.
                        if state.quitting {
                            break 'app;
                        }
                    }

                    // **The settings form's Enter reaches the disk and the gate here.**
                    // The exact three things `/config …` does in `finish_command` — one
                    // stopping short of any of them is how a setting changes on screen and
                    // nowhere else.
                    if std::mem::take(&mut state.config_out) {
                        save_config(&state, &bridge.screen_config());
                        bridge.sync(&state.config);
                    }

                    // **A manager key reaches the disk here.** `apply` only noted what was asked
                    // for; this is where an entry leaves a config file, a server is switched, or a
                    // fetched plugin is updated — and then the panel is rebuilt from what is now
                    // on disk, so the row shows the truth rather than what was asked for.
                    if let Some(ask) = state.manager_out.take() {
                        let slow = matches!(
                            ask,
                            ManagerAsk::InstallPlugin { .. } | ManagerAsk::UpdatePlugin { .. }
                        );
                        if slow {
                            busy(terminal, &mut state)?;
                        }
                        if let Some(said) = carry_out_manager_ask(&mut state, ask).await {
                            state.timeline.say(said);
                        }
                        refresh_the_manager(&mut state, &bridge);
                        if slow {
                            unbusy(&mut state);
                        }
                    }

                    // **The `@` list asked for a walk.** `apply` set the flag and put the
                    // loading box up; the disk is touched here, and only the first `@` of the
                    // run pays for it.
                    if std::mem::take(&mut state.files_wanted) {
                        spawn_files(&state.cwd, &tx);
                    }

                    // **Creating a new project.** When the form takes Enter, it is created
                    // here — it is I/O, so `apply` cannot. On failure the reason is left on
                    // the form and the form stays — it has to be fixable and retryable.
                    if let Some((name, description)) = state.project_out.take() {
                        busy(terminal, &mut state)?;
                        let created = crate::conn::create_project(&api, &name, Some(&description)).await;
                        unbusy(&mut state);
                        match created {
                            Ok((id, name)) => {
                                // **Create it and go inside.** Having to pick it again after
                                // creating is doing the work twice, and it invites the
                                // accident of starting work somewhere other than what was
                                // just created.
                                session.enter_project(id);
                                state.project_name = Some(name.clone());
                                session.stage_new_default();
                                // Clear the previous session's turn state — moving to a new
                                // project must not leave "working" behind.
                                leave_session(&mut state);
                                state.new_project = None;
                                state.picker = None;
                                let said = state.lang.project_created(&name);
                                state.timeline.say(said);
                            }
                            Err(e) => {
                                if let Some(form) = &mut state.new_project {
                                    form.error = Some(e.to_string());
                                }
                            }
                        }
                    }

                    // **What the GitHub screen asked for.** Same shape as the project form: the
                    // pure side records the ask, this side does it, and the answer goes back onto
                    // the screen so it can be corrected and retried without reopening anything.
                    if let Some(ask) = state.github_out.take() {
                        run_github_ask(&mut state, ask, &tx);
                    }

                    // **What `apply` decided goes out, goes out here** — Enter, a question
                    // card's answer, a plugin command's prompt (`State::outbox`).
                    //
                    // **The screen is drawn before the wait.** The send is a round trip — up to
                    // `CALL_TIMEOUT`, and opening a session costs more — and until it returns the
                    // loop draws nothing, so the draft sat there uncleared and unechoed and got
                    // Enter pressed on it a second time.
                    if let Some(text) = state.outbox.take() {
                        draw_frame(terminal, &mut state)?;
                        deliver(&api, &mut state, &mut session, &mut agent_id, &text, &tx).await;
                        dirty = true;
                    }
                    // **Draw right where the key was pressed.** One frame is 64 bytes so
                    // there is nothing to save, and waiting for a tick makes the hand feel
                    // sluggish by exactly that much.
                    //
                    // **But only when the event asked for something.** On Windows mouse motion
                    // cannot be switched off — `EnableMouseCapture` turns on the whole console
                    // mouse mode — so merely sliding the pointer across the window delivers a
                    // `Moved` event per sample, each mapping to no action at all. Drawing for
                    // every one of them is a full frame per mouse sample, and that is what the
                    // flicker and the sluggishness are made of.
                    if immediate {
                        draw_frame(terminal, &mut state)?;
                        dirty = false;
                        gesture_dirty = false;
                        drew_since_heal = true;
                        last_draw = Instant::now();
                    }
                }
                // **A resize is drawn here, not by the next tick.** `repaint` has just cleared the
                // screen, and the draw above sits inside the loop over actions — of which a resize
                // has none — so every resize left the window blank until the ticker came round,
                // twice as long while a turn streamed.
                if redraw_now {
                    draw_frame(terminal, &mut state)?;
                    dirty = false;
                    gesture_dirty = false;
                    drew_since_heal = true;
                    last_draw = Instant::now();
                }
            }
            Some((sid, action)) = rx.recv() => {
                // **Drop frames from a stale session.** After switching the screen, the
                // previous session's messages must not keep coming up — leave work running
                // and talk in another session, and that work's events pour in here. The
                // turn keeps running on the server, and going back to that session shows it
                // all as history on reopen.
                if !frame_is_current(&sid, session.id(), session.stream_gen()) {
                    continue;
                }
                // **A poll that found nothing new must not wake the screen.** git is read every
                // few seconds; marking the frame dirty each time would redraw an idle terminal
                // forever for a value that did not move.
                if let Action::Frame(Frame::Git(got)) = &action {
                    if got == &state.repo {
                        continue;
                    }
                }
                // Same for the pull request: polled on its own timer, and redrawing an idle
                // terminal every half minute for a value that did not move is the same waste.
                if let Action::Frame(Frame::Pull(got)) = &action {
                    if got == &state.pull {
                        continue;
                    }
                }
                apply(&mut state, &action);

                // **The turn stream opens once the history is in — and this is where it lands.**
                // A switch reaches a session through `spawn_history`, whose frame arrives here on
                // the channel, so the live turn feed has to be opened from here. It used to be
                // opened from the key path, where `Frame::History` never appears — `on_key` only
                // ever produces user actions — so switching into a session that was still working
                // showed its past and then nothing, reading as "Taking a break". It resumes from
                // just past what was re-read; that cursor exists only after the replay, so opening
                // any earlier would re-deliver the whole thread or skip what arrived while it
                // loaded.
                if matches!(
                    action,
                    Action::Frame(Frame::History { .. } | Frame::PickerFailed { for_list: None, .. })
                ) {
                    if let Some(id) = session.id().map(str::to_string) {
                        spawn_stream(Arc::clone(&api), &mut session, id, state.last_cursor, tx.clone());
                    }
                }
                // If background polling changed the title, the window title follows. `switch`
                // changes state.title too, so both are watched here in one place.
                if state.title != shown_title {
                    set_terminal_title(&state.title);
                    shown_title = state.title.clone();
                }
                // The frame ending a turn arrives here — so this is also where the queue is
                // flushed.
                flush_queue(&api, &mut session, &mut agent_id, &mut state, &tx).await;
                dirty = true;
            }
            // Reconnect. Swap the handle in and reopen the stream for the session in view.
            Ok(()) = api_rx.changed() => {
                if let Some(fresh) = api_of(&api_rx) {
                    api = fresh;
                    state.connected = true;
                    state.dropped_because = None;
                    // The drop this was waiting for has come and gone; left set, a later genuine
                    // drop would be reported as the quiet "Reconnecting".
                    state.reconnecting = false;
                    state.ever_connected = true;
                    // A drop and reattach shows on screen too — connecting → connected →
                    // idle.
                    state.set_status(state.lang.connected());
                    // **What was held for want of a connection goes now.** The only other
                    // trigger is a turn ending, and an idle session has none coming — so "1
                    // queued" sat on the bar for as long as nobody else started one.
                    if !state.queued.is_empty() {
                        state.flush_queue = true;
                    }
                    if let Some(id) = session.id().map(str::to_string) {
                        spawn_stream(
                            Arc::clone(&api),
                            &mut session,
                            id,
                            state.last_cursor,
                            tx.clone(),
                        );
                    }
                    flush_queue(&api, &mut session, &mut agent_id, &mut state, &tx).await;
                    dirty = true;
                }
            }
            // Usage and title do not arrive as events, so ask for them periodically.
            //
            // **The network runs outside the loop.** An await on a dead connection holds the
            // loop until the deadline (`within`) releases it, and keys and drawing stop
            // meanwhile — that is exactly where the screen stutters on a flaky network. Here
            // we only spawn a task and the result comes back as `Frame::Poll`. That is when
            // `dirty = true` is set and it gets drawn.
            // **git runs outside the loop, exactly like `poll`.** `read` shells out to a
            // process; awaiting that here would stall keys and drawing for as long as it takes.
            _ = git.tick(), if git_on => spawn_git(&state.cwd, &tx, &git_busy),
            // **The branch comes from the git poll**, so this asks about whatever was last read
            // rather than running git again to find out.
            _ = pull.tick(), if pull_on => {
                let branch = state.repo.as_ref().map(|r| r.branch.clone());
                spawn_pull(&state.cwd, branch, &tx, &pull_busy);
            }
            _ = poll.tick() => {
                if let Some(id) = session.id().map(str::to_string) {
                    let api = Arc::clone(&api);
                    let tx = tx.clone();
                    let goal_id = session.goal_id().map(str::to_string);
                    tokio::spawn(async move {
                        let usage = crate::conn::usage(&api, &id).await;
                        let title = crate::conn::session_title(&api, &id).await;
                        let fetched = crate::conn::sidebar(&api, &id, goal_id.as_deref()).await;
                        let _ = tx.send((
                            Some(Origin::asked(id.clone())),
                            Action::Frame(Frame::Poll { usage, title }),
                        ));
                        let _ = tx.send((
                            Some(Origin::asked(id)),
                            Action::Frame(Frame::Sidebar(Box::new(fetched))),
                        ));
                    });
                }
                // While the thread list is open, keep its statuses live: a thread that goes
                // idle (or a new one that appears) shows up without closing and reopening.
                // Runs off the loop like poll/git so a slow server cannot stall keys.
                if let Some(p) = &state.picker {
                    if let crate::picker::Level::Sessions { project_id, project_name } = &p.level {
                        spawn_sessions(
                            &api,
                            &tx,
                            project_id.clone(),
                            project_name.clone(),
                            state.lang,
                            state.thread_status.clone(),
                            state.thread_was_running.clone(),
                        );
                    }
                }
                if state.title != shown_title {
                    set_terminal_title(&state.title);
                    shown_title = state.title.clone();
                }
            }
            _ = ticker.tick() => {
                // **Which conversation is on screen, kept level in one place.** A job row carries
                // the conversation that asked for it, and every screen that draws one has to say
                // whether it is this one — so this is the answer they read, and it is written
                // here rather than wherever a session happens to change.
                if state.session_id.as_deref() != session.id() {
                    state.session_id = session.id().map(str::to_string);
                }
                // **What has happened since the last draw, before this tick adds to it.** The
                // batching below is about that: a frame carrying a streaming chunk is 3.4KB,
                // while one where only an animation moved is the handful of cells that moved.
                let mut content = dirty;
                // A fade that has run its course ends here — and a fold that was waiting on one
                // finally collapses.
                if state.settle_folds() {
                    dirty = true;
                }
                let pending = state.quit_pending();
                // We have to redraw at the moment a notice fades too. Without it the erased
                // text stays on screen — same reason as the armed quit.
                let has_status = state.status().is_some();
                if has_status != last_had_status {
                    last_had_status = has_status;
                    dirty = true;
                    content = true;
                }
                if pending != last_quit_pending {
                    last_quit_pending = pending;
                    if !pending {
                        // The arming released, so clear the state too. Left set, the next
                        // check catches on it again.
                        state.quit_armed_at = None;
                    }
                    dirty = true;
                    content = true;
                }
                // **What moves on its own, and when it is drawn.** A running turn owes a frame
                // when the breath steps; a list with a thread running in it owes one when its dot
                // moves. Neither is a reason to draw on every tick — the measurements are on
                // `tick_draws_for_the_breath`.
                let breath_moved = tick_draws_for_the_breath(&state, last_breath_step);
                last_breath_step = crate::widgets::transcript::breath_step(state.breath_ms());
                let dot_moved = picker_dot_moved(&state, last_blink);
                last_blink = crate::widgets::activity::blink_on(state.blink_ms());
                if breath_moved || dot_moved {
                    dirty = true;
                }
                // Something is still fading in, so the next frame is a different picture even
                // though nothing happened. **Ends by itself** — `opening` only answers true for the
                // few hundred milliseconds after a fold was opened, so an idle screen goes back to
                // being drawn only when it changes.
                if state.opening() {
                    dirty = true;
                }
                // With the enrollment code window up, the time left is ticking down, so it is
                // drawn when the second it shows changes.
                let second = enroll_second(&state);
                if second != shown_second {
                    shown_second = second;
                    dirty = true;
                }
                // While a turn runs, batch the drawing of what the turn is sending. One streaming
                // chunk is 3.4KB, so twenty a second is the heaviest thing for a remote terminal —
                // ten or twenty looks the same to the eye but halves the volume out.
                //
                // **Only a frame that carries content is held.** While the agent is thinking
                // with nothing to send, `content` is false and the breath gets every frame; while
                // it is streaming, the breath rides along at whatever rate the content is drawn.
                // Coarser, but even — and it is the drawing that costs, not the breath, which is
                // one span rewritten on a copy that was about to be drawn anyway.
                // **A gesture is never held.** The wheel and a drag in flight draw as often as the
                // tick allows, whatever an answer streaming in costs.
                let held = content
                    && state.running
                    && !gesture_dirty
                    && last_draw.elapsed() < stream_min_gap;
                if dirty && !held {
                    draw_frame(terminal, &mut state)?;
                    dirty = false;
                    gesture_dirty = false;
                    drew_since_heal = true;
                    last_draw = Instant::now();
                }
            }
            // **Being told to quit from outside quits the same way.** `kill` or closing the
            // terminal window (SIGHUP) arrives here — dying by that path would leave a turn
            // running on the server.
            Some(()) = shutdown.recv() => break 'app,
            // **Continued after a stop from outside** (`kill -STOP`, a wrapper's SIGTSTP): the
            // shell had the terminal meanwhile, so the screen is taken back and drawn whole.
            Some(()) = resumed.recv() => {
                resume(terminal, state.caps);
                dirty = true;
            }
            // **The runner ended.** When `main` signals this channel (a fatal error) the
            // screen closes quietly too — `main` says the reason after the terminal is
            // restored.
            _ = die.changed(), if *die.borrow() => break 'app,
            // Self-healing. Only done if something was drawn since the last heal — a screen
            // sitting still cannot break, and an idle session has no reason to keep pushing
            // bytes over SSH.
            _ = heal.tick(), if healing => {
                // **The residue is healed every frame, where it happens** (`widgets::draw`), so
                // the timer has nothing left to sweep on the default: `Heal::Wide` does nothing
                // here. What this arm used to do unconditionally was re-emit the whole screen
                // (or every blank on it) twice a second for as long as anything was being
                // drawn, and on a real window that is a cursor dragged across every row — the
                // flicker this heal was reported as. The two older shapes are still here by
                // name (`$ZYRIS_CODE_HEAL=blank|full`) for a terminal that needs them.
                if drew_since_heal {
                    match heal_shape {
                        Heal::Wide => {}
                        Heal::Blank => state.force_update_blank = true,
                        Heal::Full => state.force_update = true,
                    }
                    if heal_shape != Heal::Wide {
                        // **Force cells out again without clearing.** clear is what causes
                        // the flicker — `AlwaysUpdate` bypasses the diff and overwrites.
                        // The next draw goes back to the normal diff.
                        draw_frame(terminal, &mut state)?;
                        dirty = false;
                        drew_since_heal = false;
                    }
                }
            }
        }

        // **The gate hears what the screen decided, every time round, from one place.** The sync
        // used to hang off a few events only, and a setting changed anywhere else never reached
        // the gate. One lock and a store; there is no edge worth tracking.
        sync_gate(&bridge, &state);

        // **Asking for an update is leaving.** Nothing about installing belongs on this side: the
        // installer prints as it works and the new version needs this terminal, and neither is
        // possible while ratatui holds the screen. So the screen closes, and `main` — back on the
        // plain terminal — does it. On Windows this is the whole bug: the old shape started the
        // new binary from a process that was ending, which gave it a console of its own and left
        // the window somebody was watching with nothing in it.
        if std::mem::take(&mut state.update_wanted) {
            crate::update::request();
            break 'app;
        }
    }

    // This is the normal exit path. A watchdog task left running could end the process on a
    // false alarm 60 seconds later, so cut it here.
    watchdog.abort();

    // **Leaving is not stopping** (user decision, 2026-09-18, issue #35).
    //
    // Quitting used to cancel the turn on the server as well, so closing the window stopped the
    // work wherever the person happened to be in it — and `Ctrl+C`, the key a hand reaches for to
    // get out of a terminal, is not a key that should stop anything. It does not any more:
    // **`Esc` is the only thing that stops a turn.**
    //
    // A stop sent on the way out is a stop nobody asked for: the turn is cut and the window is
    // gone, so there is nothing left to watch it end on. What the turn then does without a node
    // is the server's business, and it says so in the thread.
    Ok(())
}

/// Carries the screen's decision material — the settings — to the gate the tools ask
/// (`Bridge::decide`).
fn sync_gate(bridge: &crate::tools::bridge::Bridge, state: &State) {
    bridge.sync(&state.config);
}

/// Gathers the shutdown signals sent from outside into one channel.
///
/// Ctrl+C the key does not come here — raw mode makes it arrive as a byte rather than a signal,
/// and `on_key` receives it. This side is `kill` (SIGTERM), the terminal window closing (SIGHUP),
/// and a real SIGINT or SIGQUIT from outside — `kill -INT`, `timeout --signal=INT`, an IDE's stop
/// button. **Any of them used to kill the process with the terminal still raw** while the app sat
/// on its first-connection screen, so this is armed before that wait, not after it.
///
/// On Windows it is the console's close, Ctrl+Break, logoff and shutdown events. Anywhere with none
/// of these there is no sender, so `recv()` is immediately `None` and `select!` disables that arm —
/// quieter than removing the arm with cfg.
fn shutdown_signals() -> mpsc::Receiver<()> {
    let (tx, rx) = mpsc::channel(1);
    // **Windows: the console closing, Ctrl+Break, logoff and shutdown.** None of them used to
    // reach the normal way out, so background jobs the agent started could outlive the window.
    // tokio holds the console's handler open while a listener exists, which gives the loop the
    // few seconds Windows allows to leave through `run`.
    #[cfg(windows)]
    {
        use tokio::signal::windows;
        macro_rules! forward {
            ($listen:expr) => {
                if let Ok(mut sig) = $listen {
                    let tx = tx.clone();
                    tokio::spawn(async move {
                        if sig.recv().await.is_some() {
                            let _ = tx.send(()).await;
                        }
                    });
                }
            };
        }
        forward!(windows::ctrl_close());
        forward!(windows::ctrl_break());
        forward!(windows::ctrl_logoff());
        forward!(windows::ctrl_shutdown());
    }
    // **Off unix, letting go of this sender is what closes the channel** once the listeners above
    // are gone (or, elsewhere, at once): `recv()` then answers `None` and `select!` disables that
    // arm. Said out loud rather than left to the end of the function, where it also reads as an
    // unused binding.
    #[cfg(not(unix))]
    drop(tx);
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};

        for kind in [
            SignalKind::terminate(),
            SignalKind::hangup(),
            SignalKind::interrupt(),
            SignalKind::quit(),
        ] {
            let Ok(mut sig) = signal(kind) else { continue };
            let tx = tx.clone();
            tokio::spawn(async move {
                sig.recv().await;
                let _ = tx.send(()).await;
                // **If the loop is stuck somewhere, the signal above is never handled.**
                // (The loop has to come around to see `select!`'s shutdown arm.) If it has
                // still not ended a few seconds later, restore the screen and force the
                // exit — so `kill` always works. A normal exit finishes before that, so
                // this line never runs first.
                tokio::time::sleep(SHUTDOWN_FORCE).await;
                // Even a forced exit gives the whole terminal back, not just raw mode.
                restore_terminal();
                std::process::exit(0);
            });
        }
    }
    rx
}

/// SIGCONT, one message per continue — see the main loop's `resumed` arm. Off unix it never fires.
fn resumed_signal() -> mpsc::Receiver<()> {
    let (tx, rx) = mpsc::channel(1);
    #[cfg(not(unix))]
    drop(tx);
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut sig) = signal(SignalKind::from_raw(libc::SIGCONT)) {
            tokio::spawn(async move {
                while sig.recv().await.is_some() {
                    // A continue already waiting says the same thing; one is enough.
                    let _ = tx.try_send(());
                }
            });
        }
    }
    rx
}

/// How many thread outcomes are derived at once.
///
/// Each is a history read of its own, so all of them at once would open a socket per thread on
/// a busy project; one at a time would take as long as the sum. This is the middle.
const STATUS_AT_ONCE: usize = 6;

/// Fetches the project list off the loop.
///
/// **Nothing here may be awaited on the draw loop.** The list is one request, but on a big
/// account it is not a fast one, and while it runs neither keys nor drawing happen — which is
/// exactly what "the window freezes when I press ←" was.
fn spawn_projects(
    api: &Arc<AttaccaApiClient>,
    lang: crate::lang::Lang,
    tx: &mpsc::UnboundedSender<AppMsg>,
) {
    let (api, tx) = (Arc::clone(api), tx.clone());
    tokio::spawn(async move {
        let frame = match crate::conn::projects(&api).await {
            Ok(items) => Frame::Picker {
                picker: crate::picker::Picker::projects(items, lang),
                thread_was_running: None,
            },
            Err(e) => Frame::PickerFailed {
                why: e.to_string(),
                for_list: Some(crate::picker::Level::Projects),
            },
        };
        let _ = tx.send((None, Action::Frame(frame)));
    });
}

/// Fetches a project's thread list off the loop, then **streams each thread's outcome dot in
/// as it lands.**
///
/// The rows go up the moment the one list request returns; the dots follow. Deriving an
/// outcome means reading that thread's history, so waiting for every one of them before
/// showing anything is what made opening a busy project look like a hang.
///
/// A thread that is running shows as `Running` at once. A finished one reuses the cached
/// outcome unless it was running on the last refresh — running→idle means a turn just ended,
/// so that one is re-derived.
fn spawn_sessions(
    api: &Arc<AttaccaApiClient>,
    tx: &mpsc::UnboundedSender<AppMsg>,
    project_id: String,
    project_name: String,
    lang: crate::lang::Lang,
    cached: std::collections::HashMap<String, crate::picker::ThreadStatus>,
    was_running: std::collections::HashMap<String, bool>,
) {
    use crate::picker::ThreadStatus;
    let (api, tx) = (Arc::clone(api), tx.clone());
    tokio::spawn(async move {
        let items = match crate::conn::sessions(&api, &project_id).await {
            Ok(v) => v,
            Err(e) => {
                let for_list = Some(crate::picker::Level::Sessions { project_id, project_name });
                let failed = Frame::PickerFailed { why: e.to_string(), for_list };
                let _ = tx.send((None, Action::Frame(failed)));
                return;
            }
        };
        let mut rows = Vec::with_capacity(items.len());
        let mut derive: Vec<String> = Vec::new();
        let mut now_running = std::collections::HashMap::with_capacity(items.len());
        for (id, title, running) in items {
            let was = was_running.get(&id).copied().unwrap_or(false);
            let status = if running {
                ThreadStatus::Running
            } else {
                let known = cached.get(&id).copied().unwrap_or(ThreadStatus::Unknown);
                if known != ThreadStatus::Unknown && !was {
                    known
                } else {
                    // Not known yet — the row goes up with a grey dot and the real one
                    // arrives on its own.
                    derive.push(id.clone());
                    ThreadStatus::Unknown
                }
            };
            now_running.insert(id.clone(), running);
            rows.push((id, title, status));
        }
        let _ = tx.send((
            None,
            Action::Frame(Frame::Picker {
                picker: crate::picker::Picker::sessions(project_id, project_name, rows, lang),
                thread_was_running: Some(now_running),
            }),
        ));

        let room = Arc::new(tokio::sync::Semaphore::new(STATUS_AT_ONCE));
        for id in derive {
            let (api, tx, room) = (Arc::clone(&api), tx.clone(), Arc::clone(&room));
            tokio::spawn(async move {
                let Ok(_permit) = room.acquire().await else { return };
                // A thread whose history says nothing keeps the grey dot it went up with.
                let status = crate::conn::session_status(&api, &id)
                    .await
                    .unwrap_or(crate::picker::ThreadStatus::Unknown);
                let _ = tx.send((None, Action::Frame(Frame::ThreadStatus { id, status })));
            });
        }
    });
}

/// Fetches the agent list off the loop. Same reason as `spawn_projects`.
fn spawn_agents(api: &Arc<AttaccaApiClient>, tx: &mpsc::UnboundedSender<AppMsg>) {
    let (api, tx) = (Arc::clone(api), tx.clone());
    tokio::spawn(async move {
        let frame = match crate::conn::within(&api, api.list_agents()).await {
            Ok(agents) => {
                let rows = agents
                    .into_iter()
                    .map(|a| crate::picker::Row {
                        id: Some(a.name.clone()),
                        label: a.name,
                        note: None,
                        enabled: true,
                        status: None,
                    })
                    .collect();
                Frame::Picker {
                    picker: crate::picker::Picker::agents(rows),
                    thread_was_running: None,
                }
            }
            Err(e) => Frame::PickerFailed {
                why: crate::lang::current().agent_list_error(&e.to_string()),
                for_list: Some(crate::picker::Level::Agents),
            },
        };
        let _ = tx.send((None, Action::Frame(frame)));
    });
}

/// Fetches a thread's history off the loop and sends it in as one frame.
///
/// **Tagged with the session id.** Switching again while this is in flight leaves an answer
/// nobody wants any more, and `frame_is_current` drops it — otherwise the loser would land on
/// top of the thread the person actually chose.
fn spawn_history(api: &Arc<AttaccaApiClient>, tx: &mpsc::UnboundedSender<AppMsg>, id: String) {
    let (api, tx) = (Arc::clone(api), tx.clone());
    tokio::spawn(async move {
        let frame = match crate::conn::history(&api, &id).await {
            Ok(events) => Frame::History { entries: history_past(&events) },
            Err(e) => Frame::PickerFailed { why: e.to_string(), for_list: None },
        };
        let _ = tx.send((Some(Origin::asked(id)), Action::Frame(frame)));
    });
}

/// Turns a thread's history into the `Past` entries `apply_frame` replays.
///
/// **A question the person already moved past is treated as answered.** A `question` left
/// `answered: false` reopens its screen when the thread is entered again — which is right for one
/// the person never touched, and wrong for one they dealt with by sending a message that moved the
/// conversation on. The answer itself is sent as an ordinary message too, but then the event's
/// result says `answered` and the flag is already true; a *later* user message under a still-false
/// flag is the sign that the question was skipped rather than answered, so it is marked answered
/// and does not reopen. That is the exception the thread reopen otherwise lacks (2026-08-18).
fn history_past(events: &[zyris_attacca::ZSessionEvent]) -> Vec<Past> {
    let mut past: Vec<Past> = events
        .iter()
        .map(|e| Past {
            cursor: e.cursor,
            entry: crate::event::entry_from(e),
            todo: crate::todos::change_from(e),
            plan: crate::plan::submitted_from(e).map(Box::new),
        })
        .collect();

    // Walk back to front, remembering whether a user message appeared after this point. A
    // Question still marked unanswered that has such a message after it was skipped, not
    // awaiting — so it reads as answered and does not take the screen when the thread reopens.
    let mut user_message_after = false;
    for p in past.iter_mut().rev() {
        if let Some(Entry { kind: EntryKind::Question { answered, .. }, .. }) = &mut p.entry {
            if !*answered && user_message_after {
                *answered = true;
            }
        }
        if matches!(p.entry, Some(Entry { kind: EntryKind::User(_), .. })) {
            user_message_after = true;
        }
    }
    past
}

/// Actually acts on what was chosen from the list.
async fn pick(
    api: &Arc<AttaccaApiClient>,
    state: &mut State,
    session: &mut Session,
    agent_id: &mut String,
    tx: &mpsc::UnboundedSender<AppMsg>,
) {
    use crate::picker::{Pick, Picker};

    let Some(chosen) = state.picker.as_ref().and_then(Picker::pick) else {
        return;
    };
    // **Every way out of a thread list stays in that project** — opening a thread, making one,
    // or closing with Esc. Taken here once rather than in each arm, so a new arm cannot forget
    // it and leave the bottom bar naming a project we already left.
    if let Some(crate::picker::Level::Sessions { project_name, .. }) =
        state.picker.as_ref().map(|p| &p.level)
    {
        state.project_name = Some(project_name.clone());
    }
    match chosen {
        Pick::Unavailable(why) => state.set_error(why),
        Pick::OpenProject { id, name } => {
            // **Remember it the moment we enter.** Even if it closes with Esc without a
            // session being chosen, jobs and works opened from here must belong to this
            // project.
            session.enter_project(id.clone());
            state.project_name = Some(name.clone());
            state.picker = Some(Picker::loading_sessions(id.clone(), name.clone()));
            spawn_sessions(
                api,
                tx,
                id,
                name,
                state.lang,
                state.thread_status.clone(),
                state.thread_was_running.clone(),
            );
        }
        Pick::OpenSession { id, project_id } => {
            switch(state, session, id, Some(project_id), api, tx);
        }
        Pick::NewSession { project_id } => {
            // **Do not create it on the server now.** It is created when the first message
            // is sent — empty sessions that were only opened and looked at must not pile up
            // on the account. Here we only remember which project to create it in.
            session.stage_new(project_id);
            // The previous session's turn does not belong to this screen — clear the status
            // line and the queue.
            leave_session(state);
            clear_conversation(state);
            // A new session has no title yet.
            state.title = "Zyris Code".into();
            state.usage.clear();
            state.picker = None;
            let _ = agent_id;
        }
        // **Fetching is the moment somebody else's code lands on this machine**, so it happens
        // only once the person has said where — never as a side effect of typing the address.
        Pick::InstallPlugin { source, project } => {
            state.picker = None;
            let into = if project {
                state.cwd.join(".zyris-code/plugins")
            } else {
                crate::plugin::install_dir()
            };
            let said = match crate::plugin::install_into(&into, &source).await {
                Ok(p) => {
                    let contents = state.lang.plugin_contents_text(&p);
                    state.lang.plugin_added(&p, &contents)
                }
                Err(why) => why,
            };
            state.timeline.say(said);
        }
        Pick::UseAgent { name } => {
            state.picker = None;
            switch_agent(api, state, session, agent_id, &name).await;
        }
        // **Do not create it right away.** A name and a description have to be taken — the
        // form owns that job.
        // **The list is fetched again rather than patched.** Removing the row here would show a
        // list this account does not have if the request failed, and the failure is exactly the
        // case where believing the screen matters.
        Pick::DeleteProject { id, name } => {
            if let Some(picker) = state.picker.as_mut() {
                picker.confirm = None;
            }
            match crate::conn::within(api, api.delete_project(id)).await {
                Ok(()) => {
                    state.set_status(state.lang.picker_deleted(&name));
                    state.picker = Some(Picker::loading_projects());
                    spawn_projects(api, state.lang, tx);
                }
                Err(e) => state.set_error(e.to_string()),
            }
        }
        Pick::NewProject => {
            // **Leave the list as it is.** The form goes on top of it, and closing with Esc
            // returns right to that spot — no need to reopen and refetch the list.
            state.new_project = Some(crate::newproject::Form::new());
        }
        // **Do not run it right away.** Some take arguments, like `/mode`, so it has to be
        // possible to keep typing after choosing. A trailing space lets the argument be
        // typed immediately.
        Pick::TypeCommand { text } => {
            state.picker = None;
            state.input.take();
            state.input.insert_str(&format!("{text} "));
        }
        // **Replaces the `@…`, it does not append to it.** The draft is a sentence being written,
        // so the path goes exactly where the reference was — and only that span, because the rest
        // of the sentence is still wanted.
        Pick::InsertPath { at, path } => insert_path(state, at, &path),
        // **Replaces the draft outright.** It was chosen from a search over whole messages, so
        // that message is what is wanted — merging it into a half-written line would make a
        // sentence nobody wrote. The cursor lands at the end, ready to edit before sending.
        Pick::UseHistory { text } => use_history(state, text),
    }
}

/// Called where the screen leaves this session. Clears the previous session's turn state.
///
/// The turn itself keeps running on the server — cutting it here would amount to killing the
/// server's work. Only the screen stops belonging to that session, so we clear that turn's
/// indicators (`running`, `stopping`) and the queue. **Without clearing, the status line
/// freezes on "working"**: a new session has no stream yet so nobody sets `running` back to
/// false, and frames from the stale session are dropped by `frame_is_current` so it does not
/// come from there either. Left as it is, the queue also fires the held messages off at the
/// end of this or the next session's turn.
///
/// **What was held goes back into the draft, not into the bin.** Messages held for want of a
/// connection were typed for the conversation being left; sending them into the next one would be
/// a surprise, and dropping them — which is what this did — lost them without a word.
///
/// **The plan goes too.** It belongs to the thread that submitted it: left up, Enter on an empty
/// draft sent the approval into the *next* thread. History replay puts a thread's own plan back (`apply_frame`).
fn leave_session(state: &mut State) {
    state.running = false;
    state.stopping = false;
    state.flush_queue = false;
    if !state.queued.is_empty() {
        let held = std::mem::take(&mut state.queued).join("\n");
        state.give_back(&held);
    }
    state.plan = None;
    state.sidebar = crate::sidebar::Sidebar::default();
    // **Whatever was loading was the thread being left.** Its history frame is tagged with that
    // thread and dropped as stale once the session moves, so nothing else would ever clear this,
    // and "Loading..." outranks everything else the activity line has to say.
    state.loading_history = false;
    // A tool call's end comes from the serving future; one cut off with the session never reports.
    state.running_tool = None;
}

/// Tears the conversation down, so what the next session draws is only its own.
///
/// **One place, because everything here belongs to a session.** Both the folds and the todo list
/// are keyed by that session's event `seq`s, so leaving either behind puts the last thread's
/// state on the next thread's rows. There are two ways out of a conversation — replacing it with
/// a fetched history, and staging a brand new one — and when they each cleared their own list the
/// next field added was always going to be forgotten by one of them.
fn clear_conversation(state: &mut State) {
    leave_session(state);
    state.sent.clear();
    state.recall = None;
    // **News about a conversation goes with it.** "could not send" from the thread just left,
    // sitting on the line that is supposed to say what is happening here, reads as this thread
    // failing.
    state.clear_status();
    state.timeline = state.timeline.fresh();
    state.todos = crate::todos::Todos::new();
    state.folds = Folds::new();
    // What the run that was on screen was thinking belongs to it; the conversation arriving has
    // its own.
    state.reasoning_title = None;
    state.asking = None;
    state.dismissed_question = None;
    state.last_cursor = None;
    state.scroll = Scroll::new(); // Start from the bottom.
                                  // **A highlight belongs to the conversation it was made on.** It is anchored to screen rows
                                  // of text that is about to be gone, and frames no longer drop it (`apply`), so leaving a
                                  // thread is the one thing that has to.
    state.drag = None;
    state.selection = None;
}

/// Switches to another session. Re-reads the past record to fill the screen and reopens the
/// live stream.
fn switch(
    state: &mut State,
    session: &mut Session,
    id: String,
    project_id: Option<String>,
    api: &Arc<AttaccaApiClient>,
    tx: &mpsc::UnboundedSender<AppMsg>,
) {
    // **The screen is not torn down here.** History is fetched off the loop, and a long thread
    // takes a while; blanking now would leave an empty window for all of it. `Frame::History`
    // does the clearing when it lands, so until then the previous thread stays readable.
    session.switch_to(id.clone(), project_id);
    leave_session(state);
    state.usage.clear();
    state.picker = None;
    // **Cleared at the click, not when the history lands.** A notice outranks "loading…" on the
    // activity line, so the thread being left would keep talking for the whole fetch.
    state.clear_status();
    state.loading_history = true;
    // A title is asked for separately so it is not held up behind the history — a window
    // title still naming the previous thread makes it unclear which conversation is in view.
    state.title = "Zyris Code".into();
    spawn_history(api, tx, id.clone());
    let (api, tx, sid) = (Arc::clone(api), tx.clone(), id);
    tokio::spawn(async move {
        let title = crate::conn::session_title(&api, &sid).await;
        let _ =
            tx.send((Some(Origin::asked(sid)), Action::Frame(Frame::Poll { usage: None, title })));
    });
}

/// Secures a session (creating one if there is none), sends the message, and opens the turn
/// stream. Once the turn ends, sends the held messages in order.
///
/// **If one fails, stop there and leave the rest.** They are retried at the end of the next
/// turn — quietly dropping what could not be sent leaves the user believing it went out.
/// Finishes the slash commands **that need the server or the disk**.
///
/// `run_command` already finished the pure part. Only four kinds reach here.
async fn finish_command(
    api: &Arc<AttaccaApiClient>,
    bridge: &crate::tools::bridge::Bridge,
    state: &mut State,
    session: &mut Session,
    agent_id: &mut String,
    text: &str,
    tx: &mpsc::UnboundedSender<AppMsg>,
) {
    use crate::command::{AccountAction, Command};
    let Some(cmd) = run_command(state, text) else { return };
    match cmd {
        // **Read off disk at the moment it is asked for.** Another client may have added a server
        // since this window started, and a list that only knew about launch time would keep saying
        // it is not there.
        Command::Mcp(None) => {
            open_mcp_panel(state, bridge);
        }
        Command::Mcp(Some(switch)) => {
            use crate::command::McpSwitch;
            let (slug, on) = match &switch {
                McpSwitch::On(slug) => (slug.clone(), true),
                McpSwitch::Off(slug) => (slug.clone(), false),
                McpSwitch::Unknown(what) => {
                    let help = crate::command::help_text(state.lang);
                    state.timeline.say(state.lang.unknown_command(what, &help));
                    return;
                }
            };
            // **Only candidates can be switched.** User-level zyris-code config is already an
            // explicit choice; repository config and discoveries are inert until this command.
            let found =
                crate::mcp::discovery::found(&state.cwd).into_iter().find(|f| f.spec.slug == slug);
            let Some(found) = found else {
                state.timeline.say(state.lang.mcp_not_found(&slug));
                return;
            };
            let mut allowed = crate::mcp::discovery::Allowed::load();
            let said = if allowed.set_found(&state.cwd, &found, on) {
                allowed.save();
                state.lang.mcp_switched(&slug, on)
            } else {
                state.lang.mcp_already(&slug, on)
            };
            state.timeline.say(said);
        }
        // Stopping is I/O that touches the registry. The listing was already said by `run_command`.
        // **We don't drop it from the list** — that it died is what the reaper's `JobEnded` says.
        Command::Jobs(Some(id)) => {
            let stopped = bridge.jobs().is_some_and(|jobs| jobs.stop(&id));
            state.timeline.say(if stopped {
                state.lang.jobs_stopped(&id)
            } else {
                state.lang.jobs_unknown(&id)
            });
        }
        Command::Skills => {
            let skills = crate::tools::skill::Skills::discover(&state.cwd);
            state.panel = Some(crate::panel::skills(state.lang, &skills.list()));
        }
        // **The preamble is an invisible place.** This is the only way to find out when
        // something quietly failed to load into it.
        Command::Rules => {
            let found = crate::instructions::collect(&state.cwd);
            state.timeline.say(state.lang.rules_text(&found));
        }
        // Off the loop, like every other list — see `spawn_projects`.
        Command::Agent(None) => {
            state.picker = Some(crate::picker::Picker::loading_agents());
            spawn_agents(api, tx);
        }
        Command::Agent(Some(name)) => switch_agent(api, state, session, agent_id, &name).await,
        Command::Plugin(what) => {
            use crate::command::Plugin as P;
            match what {
                // The listing is a panel now — one row per plugin reads better than
                // a paragraph of bullets.
                P::List => open_plugin_panel(state),
                other => {
                    let said = run_plugin(state, other).await;
                    // **An empty answer means the command opened something instead of finishing.**
                    // `/plugin add` puts up the where-to list; saying nothing there would add a
                    // blank line to the transcript under the box.
                    if !said.is_empty() {
                        state.timeline.say(said);
                    }
                }
            }
        }
        // **A setting change reaches the disk and the gate.** `run_command` only touched
        // the state; `save` writes the file and `bridge.sync` carries the new policy to the
        // tools (same lesson as `/mode` forgetting `bridge.sync`).
        // **Drop the socket and let the runner redial.** The way back from a connection that has
        // stopped carrying calls without closing: nothing here can detect that state, and a redial
        // announces this node from scratch.
        Command::Reconnect => match bridge.connection() {
            Some(conn) => {
                state.reconnecting = true;
                state.set_status(state.lang.reconnecting());
                conn.close("reconnect requested from /reconnect");
            }
            None => state.set_error(state.lang.reconnect_not_attached()),
        },
        Command::Config(Some(action)) => {
            state.config.save_changes(&bridge.screen_config());
            // The palette applies to the very next frame — the same promise the directory
            // policy makes to the gate. Missing it is how a setting changes on screen and
            // nowhere else.
            crate::theme::set(state.config.theme.resolve());
            bridge.sync(&state.config);
            if let crate::command::ConfigAction::Lang(lang) = action {
                crate::lang::set(lang);
                crate::lang::save(lang);
            }
        }
        // **Read the files at the moment it is opened.** Another window may have written these
        // settings since this one launched, so the form has to show what is on disk now, not the
        // copy this window loaded at start — that stale view was the whole complaint, and worse, a
        // save from here would then write the old values back over the other window's change. The
        // same read-at-open that `Mcp(None)` does. The palette and the directory policy are the two
        // that change behaviour, so the window follows what it now shows rather than displaying one
        // value while acting on another. `run_command` built the panel from the in-memory copy;
        // rebuild it from disk.
        Command::Config(None) => {
            state.config = crate::config::Config::load();
            if let Some(l) = crate::lang::load() {
                crate::lang::set(l);
                state.lang = l;
            }
            crate::theme::set(state.config.theme.resolve());
            bridge.sync(&state.config);
            state.panel = Some(crate::panel::config(state.lang, state.config));
        }
        Command::Changes => {
            let said = match bridge.undo() {
                Some(undo) => state.lang.changes_text(&undo.changed(), &state.cwd),
                None => state.lang.undo_log_not_ready().to_string(),
            };
            state.timeline.say(said);
        }
        // **Needs no server call** — but the session (id, project) only lives on the I/O side.
        Command::Status => {
            state.panel = Some(crate::panel::status(state.lang, &status_info(state, session)));
        }
        Command::Undo => {
            let said = match bridge.undo() {
                Some(undo) => match undo.revert_last() {
                    Ok(path) => {
                        let shown = path.strip_prefix(&state.cwd).unwrap_or(&path);
                        // **Do not tell the agent.** Slipping "what you did was reverted"
                        // into the middle of a running turn makes it retry the same edit.
                        // Reading the file next turn shows the change anyway.
                        state.lang.reverted(&shown.display().to_string())
                    }
                    Err(why) => why,
                },
                None => state.lang.undo_log_not_ready().to_string(),
            };
            state.timeline.say(said);
        }
        // **Who this node is attached as.** `me()` needs no scope of its own, so it answers
        // even for a grant that came back short — and that is exactly the case where the
        // account view must still work.
        Command::Account(None) => match crate::conn::within(api, api.me()).await {
            Ok(me) => {
                let name =
                    if me.display_name.trim().is_empty() { &me.email } else { &me.display_name };
                state.panel = Some(crate::panel::account(
                    state.lang,
                    name,
                    &me.email,
                    &me.user_id,
                    me.plan.as_deref(),
                    me.credits.as_deref(),
                    &me.scopes,
                ));
            }
            Err(e) => state.timeline.say(state.lang.account_error(&e.to_string())),
        },
        // **Logging out drops the credentials and then drops the connection**, so the enrolment
        // window comes up on the spot.
        //
        // It used to clear the file and say "restart the app". That was written when the
        // enrolment code went to stdout, where it would have been buried under the running TUI —
        // it now draws on screen (`enroll::ScreenEnroll`), so there is nothing left to protect
        // against and nothing to explain: closing the socket makes the runner redial, the redial
        // finds no credential, and the code appears exactly as it does on a first launch.
        //
        // It also went through `discard_once`, which allows one discard per process for the
        // automatic scope check. Once that allowance was spent, pressing logout **cleared nothing
        // and reported failure** while the credentials stayed on disk and kept working.
        Command::Account(Some(AccountAction::Logout(_))) => {
            let said = match bridge.reauth() {
                // Where a token was given directly there is nothing to discard.
                None => state.lang.account_logout_nothing().to_string(),
                Some(reauth) => {
                    if reauth.discard().await {
                        // **Only after the credentials are gone.** Cutting first would let the
                        // redial succeed with the credential still there and reconnect as if
                        // nothing had been asked for.
                        // Not attached means there is nothing to cut — the next attempt already
                        // has no credential to use.
                        if let Some(conn) = bridge.connection() {
                            state.reconnecting = true;
                            conn.close("logged out from /account");
                        }
                        state.panel = None;
                        state.lang.account_logged_out().to_string()
                    } else {
                        state.lang.account_logout_failed().to_string()
                    }
                }
            };
            state.timeline.say(said);
        }
        // **Signing in is the person's to do, not the agent's.** The tools refuse until it has
        // happened and say so, which is the only honest way round — a node cannot open a browser
        // on somebody's behalf and should not try.
        Command::Github(action) => {
            let said = run_github(state, action.clone(), tx);
            if !said.is_empty() {
                state.timeline.say(said);
            }
        }
        // **Ask before closing anything.** `run_command` has already decided to leave if the
        // release was known; this is the other case, where nobody has looked yet — under `off`
        // nothing ever did, and under the others the answer is as old as this process.
        //
        // **Off the loop**, like every other network call the screen makes: the check waits up to
        // ten seconds, and keys and drawing must not.
        Command::Update if !state.update_wanted => {
            let tx = tx.clone();
            let current = env!("CARGO_PKG_VERSION");
            tokio::spawn(async move {
                let found = crate::update::newer_than(current).await;
                let _ = tx.send((None, Action::Frame(Frame::UpdateChecked(found))));
            });
        }
        _ => {}
    }
}

/// `/github`. Opens the screen, signs out, or starts a sign-in — **never waits on one.** The
/// person has to approve a code in a browser, which takes minutes, and that wait belongs to a
/// task off the loop (`spawn_github_login`) reporting back through `Frame::Github`.
fn run_github(
    state: &mut State,
    action: Option<crate::command::AccountAction>,
    tx: &mpsc::UnboundedSender<AppMsg>,
) -> String {
    use crate::github::auth;

    match action {
        // Both slots at once. **Saying only the user's would hide which account reviews go out
        // under**, which is the one thing the two-slot arrangement exists to make visible.
        // **`/github` on its own opens the screen.** A wall of text saying who is connected is
        // not something anyone can act on; the screen is, and it is the only place a reviewer
        // token can be pasted.
        None => {
            let accounts = auth::Accounts::load();
            state.github_form = Some(crate::githubform::Form::new(
                accounts.exactly(auth::Role::User).map(|a| a.login.clone()),
                accounts.exactly(auth::Role::Reviewer).map(|a| a.login.clone()),
            ));
            String::new()
        }
        Some(crate::command::AccountAction::Logout(role)) => {
            if auth::Accounts::forget(role) {
                state.lang.github_logged_out(role)
            } else {
                state.lang.github_nothing_to_log_out().to_string()
            }
        }
        // **The same screen and the same background sign-in the screen's own row uses.** This
        // form of the command used to run device flow right here, awaited on the loop: nothing
        // was drawn — not even the code it had just written — no key was read, and the watchdog
        // ended the app a minute later.
        Some(crate::command::AccountAction::Login(role)) => {
            let accounts = auth::Accounts::load();
            let mut form = crate::githubform::Form::new(
                accounts.exactly(auth::Role::User).map(|a| a.login.clone()),
                accounts.exactly(auth::Role::Reviewer).map(|a| a.login.clone()),
            );
            form.busy = true;
            state.github_form = Some(form);
            spawn_github_login(role, state.lang, tx);
            String::new()
        }
    }
}

/// Carries out what the `/github` screen asked for.
///
/// **Every path ends with the screen updated**, because the screen is what the person is looking
/// at — a silent success reads exactly like a key that did not register.
fn run_github_ask(
    state: &mut State,
    ask: crate::githubform::Ask,
    tx: &mpsc::UnboundedSender<AppMsg>,
) {
    use crate::github::auth;
    use crate::githubform::Ask;

    match ask {
        // **Off the loop.** Device flow is a wait of up to fifteen minutes; doing it here froze
        // the app so completely that the code it was waiting on never reached the screen.
        Ask::LoginUser => spawn_github_login(auth::Role::User, state.lang, tx),
        // One request, but with a twenty-second timeout on it — long enough that holding the draw
        // loop would read as a hang.
        Ask::SetReviewer(token) => spawn_github_token(token, state.lang, tx),
        // These only touch a file, so they finish here.
        Ask::LogoutUser => {
            let worked = auth::Accounts::forget(auth::Role::User);
            let note = match worked {
                true => state.lang.github_logged_out(auth::Role::User),
                false => state.lang.github_nothing_to_log_out().to_string(),
            };
            settle_github(state, note, worked);
        }
        Ask::ClearReviewer => {
            let worked = auth::Accounts::forget(auth::Role::Reviewer);
            let note = match worked {
                true => state.lang.github_logged_out(auth::Role::Reviewer),
                false => state.lang.github_nothing_to_log_out().to_string(),
            };
            settle_github(state, note, worked);
        }
        // **Off the loop as well.** Making a key can take seconds on a machine short of entropy,
        // and it may need a trip through the browser for one more permission first.
        Ask::SetUpSigning => spawn_github_signing(state.lang, tx),
        Ask::StopSigning => {
            let worked = crate::github::signing::Signing::forget();
            let note = match worked {
                true => state.lang.github_signing_stopped().to_string(),
                false => state.lang.github_nothing_to_log_out().to_string(),
            };
            settle_github(state, note, worked);
        }
    }
}

/// Sets commit signing up, in the background.
///
/// **Four things have to be true and each is checked rather than assumed**: GnuPG is on this
/// machine, the token may add a key to the account, a key exists for the account's noreply
/// address, and GitHub has its public half. Any of them failing says which one it was — a single
/// "could not set signing up" would leave the person with nowhere to go.
///
/// The scope is the interesting one. A token saved before this feature existed cannot add keys, so
/// this walks the person through the browser again asking for one more permission. **That is the
/// grant the feature was described in terms of** — nobody is asked for it until they ask for this.
fn spawn_github_signing(lang: crate::lang::Lang, tx: &mpsc::UnboundedSender<AppMsg>) {
    use crate::github::{api, auth, signing};
    let tx = tx.clone();
    tokio::spawn(async move {
        let say = |news: GithubNews| {
            let _ = tx.send((None, Action::Frame(Frame::Github(news))));
        };
        let failed = |why: String| GithubNews::Settled {
            note: lang.github_signing_failed(&why),
            worked: false,
        };

        // **First, because it is the one this app cannot work around.** Everything else can be
        // arranged from here; a machine with no GnuPG needs a person to install it.
        if !signing::installed().await {
            return say(GithubNews::Settled {
                note: lang.github_signing_no_gpg().to_string(),
                worked: false,
            });
        }

        let Some(account) = auth::Accounts::load().for_role(auth::Role::User).cloned() else {
            return say(failed("nobody is signed in".into()));
        };
        let client = match api::Github::new(account.token.clone()) {
            Ok(c) => c,
            Err(e) => return say(failed(e.to_string())),
        };
        let who = match client.account().await {
            Ok(who) => who,
            Err(e) => return say(failed(e.to_string())),
        };

        // The token is either already allowed to add a key, or the person goes through the
        // browser once more for exactly that.
        let (token, who) = match who.may(signing::GPG_SCOPE) {
            true => (account.token.clone(), who),
            false => match ask_for_the_gpg_scope(lang, &tx).await {
                Ok(pair) => pair,
                Err(why) => return say(failed(why)),
            },
        };

        let email = signing::noreply(who.id, &who.login);
        say(GithubNews::Step(lang.github_signing_step("making a key")));
        let fingerprint = match signing::generate(&email, &who.login).await {
            Ok(f) => f,
            Err(e) => return say(failed(e.to_string())),
        };
        let armored = match signing::public_key(&fingerprint).await {
            Ok(a) => a,
            Err(e) => return say(failed(e.to_string())),
        };
        say(GithubNews::Step(lang.github_signing_step("telling GitHub about it")));
        let client = match api::Github::new(token) {
            Ok(c) => c,
            Err(e) => return say(failed(e.to_string())),
        };
        if let Err(e) = client
            .add_gpg_key(
                &armored,
                &format!(
                    "zyris-code on {}",
                    zyris::machine_name().unwrap_or_else(|| "this machine".to_string())
                ),
            )
            .await
        {
            return say(failed(e.to_string()));
        }

        // **Saved last.** The record is what makes every later commit set `commit.gpgsign`, so it
        // must not exist until there is a key on both sides to back it up.
        let record = signing::Signing { fingerprint, email: email.clone(), login: who.login };
        say(match record.save() {
            Ok(()) => GithubNews::Settled { note: lang.github_signing_on(&email), worked: true },
            Err(e) => failed(e.to_string()),
        });
    });
}

/// Walks the person through the browser once more, for a token that may add a key.
///
/// **The new token replaces the old one.** It carries everything the old one did and one thing
/// more, so keeping both would mean deciding which to use on every call for no gain.
async fn ask_for_the_gpg_scope(
    lang: crate::lang::Lang,
    tx: &mpsc::UnboundedSender<AppMsg>,
) -> Result<(String, crate::github::api::Account), String> {
    use crate::github::{api, auth, signing};
    let say = |news: GithubNews| {
        let _ = tx.send((None, Action::Frame(Frame::Github(news))));
    };
    let pending = auth::begin_with(signing::SIGNING_SCOPES).await.map_err(|e| e.to_string())?;
    say(GithubNews::Code {
        code: pending.user_code.clone(),
        uri: pending.verification_uri.clone(),
        role: auth::Role::User,
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(pending.expires_in);
    let mut wait = std::time::Duration::from_secs(pending.interval);
    let token = loop {
        if std::time::Instant::now() >= deadline {
            return Err(lang.github_login_failed("the code expired"));
        }
        tokio::time::sleep(wait).await;
        match auth::poll(&pending).await {
            auth::Poll::Waiting { interval } => wait = std::time::Duration::from_secs(interval),
            auth::Poll::Failed(why) => return Err(why),
            auth::Poll::Done(token) => break token,
        }
    };
    let client = api::Github::new(token.clone()).map_err(|e| e.to_string())?;
    let who = client.account().await.map_err(|e| e.to_string())?;
    // **Refused rather than carried on with.** Approving the screen without the extra permission
    // is possible, and going on would fail at the upload with GitHub's own 404 — which reads like
    // this app is broken rather than like a box that was left unticked.
    if !who.may(signing::GPG_SCOPE) {
        return Err(lang.github_signing_failed("the extra permission was not granted"));
    }
    let mut accounts = auth::Accounts::load();
    accounts.set(
        auth::Role::User,
        Some(auth::Account { token: token.clone(), login: who.login.clone() }),
    );
    accounts.save().map_err(|e| e.to_string())?;
    Ok((token, who))
}

/// Runs the browser sign-in in the background, reporting through `Frame::Github`.
///
/// **Nothing here touches the screen directly.** It cannot: the screen is on the other side of the
/// loop this was moved off. The code goes back as news the moment GitHub hands it over.
fn spawn_github_login(
    role: crate::github::auth::Role,
    lang: crate::lang::Lang,
    tx: &mpsc::UnboundedSender<AppMsg>,
) {
    use crate::github::auth;
    let tx = tx.clone();
    tokio::spawn(async move {
        let say = |news: GithubNews| {
            let _ = tx.send((None, Action::Frame(Frame::Github(news))));
        };
        let pending = match auth::begin().await {
            Ok(p) => p,
            Err(why) => {
                return say(GithubNews::Settled {
                    note: lang.github_login_failed(&why.to_string()),
                    worked: false,
                })
            }
        };
        say(GithubNews::Code {
            code: pending.user_code.clone(),
            uri: pending.verification_uri.clone(),
            role,
        });
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs(pending.expires_in);
        let mut wait = std::time::Duration::from_secs(pending.interval);
        loop {
            if std::time::Instant::now() >= deadline {
                return say(GithubNews::Settled {
                    note: lang.github_login_failed("the code expired"),
                    worked: false,
                });
            }
            tokio::time::sleep(wait).await;
            match auth::poll(&pending).await {
                auth::Poll::Waiting { interval } => wait = std::time::Duration::from_secs(interval),
                auth::Poll::Failed(why) => {
                    return say(GithubNews::Settled {
                        note: lang.github_login_failed(&why),
                        worked: false,
                    })
                }
                auth::Poll::Done(token) => {
                    // **The login is asked for straight away** so the screen can name the account
                    // without another round trip, and a token that does not work is caught here
                    // rather than at the first tool call.
                    let login = match crate::github::api::Github::new(token.clone()) {
                        Ok(client) => client.me().await.unwrap_or_default(),
                        Err(_) => String::new(),
                    };
                    let mut accounts = auth::Accounts::load();
                    accounts.set(role, Some(auth::Account { token, login: login.clone() }));
                    return say(match accounts.save() {
                        Ok(()) => GithubNews::Settled {
                            note: lang.github_logged_in(&login, role),
                            worked: true,
                        },
                        Err(e) => GithubNews::Settled {
                            note: lang.github_login_failed(&e.to_string()),
                            worked: false,
                        },
                    });
                }
            }
        }
    });
}

/// Checks a pasted token and keeps it, in the background.
///
/// **Checked before it is kept.** A token that does not work has to fail here, where it can be
/// pasted again, and not weeks later at the first review.
fn spawn_github_token(token: String, lang: crate::lang::Lang, tx: &mpsc::UnboundedSender<AppMsg>) {
    use crate::github::auth;
    let tx = tx.clone();
    tokio::spawn(async move {
        let news = match crate::github::api::Github::new(token.clone()) {
            Ok(client) => match client.me().await {
                Ok(login) => {
                    let mut accounts = auth::Accounts::load();
                    accounts.set(
                        auth::Role::Reviewer,
                        Some(auth::Account { token, login: login.clone() }),
                    );
                    match accounts.save() {
                        Ok(()) => GithubNews::Settled {
                            note: lang.github_logged_in(&login, auth::Role::Reviewer),
                            worked: true,
                        },
                        Err(e) => GithubNews::Settled {
                            note: lang.github_login_failed(&e.to_string()),
                            worked: false,
                        },
                    }
                }
                Err(e) => GithubNews::Settled {
                    note: lang.github_token_refused(&e.to_string()),
                    worked: false,
                },
            },
            Err(e) => GithubNews::Settled {
                note: lang.github_login_failed(&e.to_string()),
                worked: false,
            },
        };
        let _ = tx.send((None, Action::Frame(Frame::Github(news))));
    });
}

/// Puts the answer on the screen and re-reads who is connected.
fn settle_github(state: &mut State, note: String, worked: bool) {
    let accounts = crate::github::auth::Accounts::load();
    if let Some(form) = state.github_form.as_mut() {
        form.user = accounts.exactly(crate::github::auth::Role::User).map(|a| a.login.clone());
        form.reviewer =
            accounts.exactly(crate::github::auth::Role::Reviewer).map(|a| a.login.clone());
        form.settled(note, worked);
    }
}

/// Switches the agent. **If it cannot be found, nothing changes.**
///
/// Falling back quietly produces a hard-to-diagnose state where the status line shows the new
/// name but sending fails with `Agent not found` — a spot `conn.rs` already went through.
async fn switch_agent(
    api: &Arc<AttaccaApiClient>,
    state: &mut State,
    session: &mut Session,
    agent_id: &mut String,
    name: &str,
) {
    match Session::agent_id_named(api, name).await {
        Ok(id) => {
            *agent_id = id;
            state.agent = name.to_string();
            // **A session's agent is fixed at creation and there is no API to change it**
            // (`ZNewSession.agent_id`). So we stage a new session — nothing is created on
            // the server yet, and it opens on the next message.
            session.stage_new_default();
            // The previous session's turn goes off-screen — clear it so the status line does
            // not freeze on "working".
            leave_session(state);
            state.timeline.say(state.lang.agent_staged(name));
        }
        Err(e) => state.timeline.say(format!("{e}")),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// The `/mcp` and `/plugin` managers
// ─────────────────────────────────────────────────────────────────────────────

/// What a manager key asked the I/O side for.
///
/// **`apply` is pure, so it cannot do any of it.** Each variant is one write to disk or one
/// approval recorded, and the loop that owns the disk carries it out — the road `command_out` and
/// `project_out` already take.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagerAsk {
    /// Switch a server: `/mcp on|off` under another name.
    SetMcp {
        slug: String,
        on: bool,
    },
    /// Take a server out of the file it is written in.
    RemoveMcp {
        slug: String,
    },
    /// Forget that this machine said yes to a server another program set up.
    ForgetMcp {
        slug: String,
    },
    SetPlugin {
        name: String,
        on: bool,
    },
    RemovePlugin {
        name: String,
    },
    UpdatePlugin {
        name: String,
    },
    /// Write a new MCP server into one of our two config files.
    AddMcp {
        name: String,
        transport: crate::mcp::bridge::Transport,
        to: crate::mcp::bridge::Where,
    },
    /// Fetch a plugin from somewhere.
    InstallPlugin {
        source: String,
        project: bool,
    },
    /// Read the disk again.
    Reload,
}

/// Which act a key asked for, so one function turns a row into the right request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verb {
    Switch,
    Remove,
    Update,
}

/// The form of the manager that is up, if one is open.
fn manager_form(state: &mut State) -> Option<&mut crate::panel::ManagerForm> {
    state.panel.as_mut()?.manager.as_mut()?.form.as_mut()
}

/// Why a filled-in form was refused.
#[derive(Debug)]
enum FormProblem {
    /// A field has to be answered — the key says which, so the caret can go there.
    Missing(&'static str),
    /// A sentence already written for the screen.
    Said(String),
}

/// Turns a filled-in form into what to ask the I/O side for.
///
/// **The only place a form becomes an act.** Which field is required, what an address has to look
/// like, and which file the answer goes into all live here — so the drawing side and the writing
/// side cannot drift apart.
fn ask_from_form(
    form: &crate::panel::ManagerForm,
    lang: crate::lang::Lang,
) -> Result<ManagerAsk, FormProblem> {
    use crate::mcp::bridge::{Transport, Where};
    use crate::panel::ManagerKind;
    match form.kind {
        ManagerKind::Mcp => {
            let name = form.get("name").unwrap_or_default();
            if name.is_empty() {
                return Err(FormProblem::Missing("name"));
            }
            // **A name with a space in it is not a name here.** It becomes the capability name the
            // agent calls (`mcp_<name>`), and `sanitize` would wash the space out — the row would
            // then say one thing and the wire another.
            if name.contains(char::is_whitespace) {
                return Err(FormProblem::Said(lang.f_no_space("name")));
            }
            let remote = form.chosen("kind") == Some(1);
            let target = form.get("command").unwrap_or_default();
            if target.is_empty() {
                return Err(FormProblem::Missing(if remote { "url" } else { "command" }));
            }
            let handed = form.get("env").unwrap_or_default();
            let transport = if remote {
                if !(target.starts_with("http://") || target.starts_with("https://")) {
                    return Err(FormProblem::Said(lang.f_bad_url().to_string()));
                }
                Transport::http(&target, &handed)
                    .map_err(|token| FormProblem::Said(lang.f_bad_pair(&token)))?
            } else {
                let args = form.get("args").unwrap_or_default();
                Transport::stdio(&target, &args, &handed)
                    .map_err(|token| FormProblem::Said(lang.f_bad_pair(&token)))?
            };
            let to = if form.chosen("where") == Some(1) { Where::Project } else { Where::User };
            Ok(ManagerAsk::AddMcp { name, transport, to })
        }
        ManagerKind::Plugins => {
            let source = form.get("source").unwrap_or_default();
            if source.is_empty() {
                return Err(FormProblem::Missing("source"));
            }
            Ok(ManagerAsk::InstallPlugin { source, project: form.chosen("where") == Some(1) })
        }
    }
}

/// Turns the row under the cursor into what to ask for. `None` when the row will not take that key
/// — which the caller says out loud rather than swallowing.
fn ask_from(
    kind: crate::panel::ManagerKind,
    row: &crate::panel::ManagerRow,
    verb: Verb,
) -> Option<ManagerAsk> {
    use crate::panel::{ManagerKind as K, Origin, Removal};
    use ManagerAsk as A;
    match (kind, verb) {
        (K::Mcp, Verb::Switch) => row.toggle.map(|on| A::SetMcp { slug: row.id.clone(), on: !on }),
        (K::Mcp, Verb::Remove) => match row.remove {
            Some(Removal::FromFile) => Some(A::RemoveMcp { slug: row.id.clone() }),
            Some(Removal::Approval) => Some(A::ForgetMcp { slug: row.id.clone() }),
            _ => None,
        },
        (K::Plugins, Verb::Switch) => {
            row.toggle.map(|on| A::SetPlugin { name: row.id.clone(), on: !on })
        }
        (K::Plugins, Verb::Remove) => match row.remove {
            Some(Removal::Directory) => Some(A::RemovePlugin { name: row.id.clone() }),
            _ => None,
        },
        // **Only something fetched can be pulled.** A plugin placed by hand has no remote, and one
        // in a repository belongs to that repository's history — `git pull` here would fetch into
        // somebody else's tree.
        (K::Plugins, Verb::Update) => {
            matches!(row.origin, Origin::Fetched).then(|| A::UpdatePlugin { name: row.id.clone() })
        }
        (K::Mcp, Verb::Update) => None,
    }
}

/// Opens the `/mcp` manager.
///
/// **Read off disk at the moment it is asked for.** Another client may have added a server since
/// this window started, and a list that only knew about launch time would keep saying it is not
/// there.
fn open_mcp_panel(state: &mut State, bridge: &crate::tools::bridge::Bridge) {
    let lang = state.lang;
    let allowed = crate::mcp::discovery::Allowed::load();
    let found = crate::mcp::discovery::found(&state.cwd);
    let plugins = crate::plugin::active(&state.cwd);
    let rows = mcp_rows(lang, &state.cwd, &bridge.mcp_report(), &allowed, &found, &plugins);
    state.panel = Some(crate::panel::mcp_manager(lang, rows));
}

/// Opens the `/plugin` manager.
///
/// **`discover`, not `active`.** A plugin switched off still gets a row, with its dot hollow —
/// listing only what is on would make switching one back on impossible from here.
fn open_plugin_panel(state: &mut State) {
    let lang = state.lang;
    let allowed = crate::mcp::discovery::Allowed::load();
    let rows = plugin_rows(lang, &state.cwd, &crate::plugin::discover(&state.cwd), &allowed);
    state.panel = Some(crate::panel::plugin_manager(lang, rows));
}

/// Rebuilds a manager's body from its own state. **Pure** — the cursor moved, nothing is read.
fn refresh_the_manager_body(state: &mut State) {
    if let Some(panel) = state.panel.as_mut() {
        panel.refresh();
    }
}

/// Reads the disk again and rebuilds whichever manager is up, **keeping the cursor on the same row
/// where that row is still there**.
///
/// **After every act.** The panel would otherwise show what was asked for rather than what
/// happened, and the failure case is exactly the one where believing the screen costs something.
fn refresh_the_manager(state: &mut State, bridge: &crate::tools::bridge::Bridge) {
    use crate::panel::ManagerKind;
    let Some(kind) = state.panel.as_ref().and_then(|p| p.manager.as_ref()).map(|m| m.kind) else {
        return;
    };
    let was = state
        .panel
        .as_ref()
        .and_then(|p| p.manager.as_ref())
        .and_then(|m| m.row())
        .map(|row| row.id.clone());
    let lang = state.lang;
    let allowed = crate::mcp::discovery::Allowed::load();
    let mut fresh = match kind {
        ManagerKind::Mcp => {
            let found = crate::mcp::discovery::found(&state.cwd);
            let plugins = crate::plugin::active(&state.cwd);
            let rows = mcp_rows(lang, &state.cwd, &bridge.mcp_report(), &allowed, &found, &plugins);
            crate::panel::mcp_manager(lang, rows)
        }
        ManagerKind::Plugins => {
            let rows =
                plugin_rows(lang, &state.cwd, &crate::plugin::discover(&state.cwd), &allowed);
            crate::panel::plugin_manager(lang, rows)
        }
    };
    if let (Some(was), Some(manager)) = (was, fresh.manager.as_mut()) {
        if let Some(at) = manager.rows.iter().position(|row| row.id == was) {
            manager.cursor = at;
        }
    }
    state.panel = Some(fresh);
}

/// Every MCP server this machine knows about, **one row each**.
///
/// Layered exactly the way they are started (`tools::start_mcp`): what the plugins contribute, then
/// this app's own config, then the repository and the other clients' discoveries — a later
/// definition replacing an earlier one of the same name, because the definition nearest this
/// working directory is the specific one.
///
/// **One row per server, not one per place it is mentioned.** Two sections meant the same server
/// could appear twice — once as something that failed to start and once as the candidate it came
/// from — and the cursor could only ever act on one of them.
fn mcp_rows(
    lang: crate::lang::Lang,
    cwd: &std::path::Path,
    running: &[(String, Result<usize, String>)],
    allowed: &crate::mcp::discovery::Allowed,
    found: &[crate::mcp::discovery::Found],
    plugins: &[crate::plugin::Plugin],
) -> Vec<crate::panel::ManagerRow> {
    use crate::panel::{ManagerRow as Row, Origin, Removal};

    /// What is known about one server before the panel's own shape is put on it.
    struct Draft {
        spec: crate::mcp::bridge::ServerSpec,
        origin: Origin,
        subtitle: String,
        toggle: Option<bool>,
        remove: Option<Removal>,
    }
    fn put(drafts: &mut Vec<Draft>, draft: Draft) {
        match drafts.iter_mut().find(|d| d.spec.slug == draft.spec.slug) {
            Some(slot) => *slot = draft,
            None => drafts.push(draft),
        }
    }

    let mut drafts: Vec<Draft> = Vec::new();
    for plugin in plugins {
        for spec in &plugin.mcp {
            put(
                &mut drafts,
                Draft {
                    spec: spec.clone(),
                    origin: Origin::Plugin(plugin.name.clone()),
                    subtitle: lang.mcp_from_plugin(&plugin.name),
                    // A plugin is switched off as a whole, one row over.
                    toggle: None,
                    remove: None,
                },
            );
        }
    }
    for spec in crate::mcp::bridge::load_user_config() {
        put(
            &mut drafts,
            Draft {
                spec,
                origin: Origin::User,
                subtitle: lang.mcp_from_user().to_string(),
                // **Written down here, so it starts itself.** There is nothing to switch; what
                // this row offers is the way to take it out of the file.
                toggle: None,
                remove: Some(Removal::FromFile),
            },
        );
    }
    for one in found {
        let on = allowed.allows_found(cwd, one);
        let (origin, remove) = if one.project {
            (Origin::Project, Removal::FromFile)
        } else {
            (Origin::Elsewhere, Removal::Approval)
        };
        put(
            &mut drafts,
            Draft {
                spec: one.spec.clone(),
                origin,
                subtitle: lang.mcp_found_from(&one.source, on),
                toggle: Some(on),
                remove: Some(remove),
            },
        );
    }

    let mut rows: Vec<Row> = Vec::new();
    for draft in drafts {
        // **The name the bridge recorded is the sanitized capability name** (`mcp_<slug>`), not the
        // slug itself — matching on the slug would find nothing and draw every server as stopped.
        let wire = crate::mcp::client::sanitize(&format!("mcp_{}", draft.spec.slug));
        let outcome = running.iter().find(|(name, _)| *name == wire).map(|(_, outcome)| outcome);
        let (subtitle, state) = match outcome {
            Some(Ok(n)) => (lang.mcp_row_running(*n), lang.mcp_row_running(*n)),
            Some(Err(why)) => (lang.mcp_failed(why), lang.mcp_failed(why)),
            None => (
                draft.subtitle.clone(),
                match draft.toggle {
                    Some(on) => lang.on_off(on).to_string(),
                    None => lang.mcp_row_always_on().to_string(),
                },
            ),
        };
        let mut detail = vec![
            (lang.d_state().to_string(), state),
            (lang.d_source().to_string(), draft.subtitle.clone()),
            (lang.d_runs().to_string(), draft.spec.transport.detail()),
        ];
        let handed = draft.spec.transport.handed_names();
        if !handed.is_empty() {
            detail.push((lang.d_env().to_string(), handed.join(", ")));
        }
        detail.push((lang.d_agent().to_string(), wire));
        if let Some(Ok(n)) = outcome {
            detail.push((lang.d_tools().to_string(), lang.mcp_tools(*n)));
        }
        rows.push(Row {
            id: draft.spec.slug.clone(),
            title: draft.spec.slug,
            subtitle,
            detail,
            origin: draft.origin,
            toggle: draft.toggle,
            remove: draft.remove,
        });
    }
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    rows
}

/// Every plugin, whatever its tier, as one row each — with what its manifest says about itself and
/// what it contributes.
fn plugin_rows(
    lang: crate::lang::Lang,
    cwd: &std::path::Path,
    plugins: &[crate::plugin::Plugin],
    allowed: &crate::mcp::discovery::Allowed,
) -> Vec<crate::panel::ManagerRow> {
    use crate::panel::{ManagerRow as Row, Origin, Removal};
    let install = crate::plugin::install_dir();
    let project_dir = cwd.join(".zyris-code/plugins");
    let mut rows: Vec<Row> = plugins
        .iter()
        .map(|p| {
            let origin = if p.root.starts_with(&install) {
                Origin::Fetched
            } else if p.root.starts_with(&project_dir) {
                Origin::InProject
            } else {
                Origin::HandPlaced
            };
            let on = !allowed.plugin_off(&p.name)
                && (!matches!(origin, Origin::InProject) || allowed.allows_plugin(cwd, p));
            let subtitle = match origin {
                Origin::InProject => lang.plugin_row_project(on),
                _ => lang.plugin_row_fetched().to_string(),
            };
            let mut detail: Vec<(String, String)> = Vec::new();
            if !p.description.is_empty() {
                detail.push((lang.d_about().to_string(), p.description.clone()));
            }
            let about = &p.about;
            for (label, value) in [
                (lang.d_version(), about.version.clone()),
                (lang.d_author(), about.author.clone()),
                (lang.d_home(), about.homepage.clone()),
                (lang.d_repo(), about.repository.clone()),
                (lang.d_license(), about.license.clone()),
            ] {
                if let Some(value) = value {
                    detail.push((label.to_string(), value));
                }
            }
            if !about.keywords.is_empty() {
                detail.push((lang.d_keywords().to_string(), about.keywords.join(", ")));
            }
            detail.push((lang.d_path().to_string(), p.root.display().to_string()));
            let skills = usize::from(p.skills.is_some()) + usize::from(p.agents.is_some());
            detail.push((
                lang.d_adds().to_string(),
                lang.plugin_adds_line(p.commands.len(), skills, p.hooks.len(), p.mcp.len()),
            ));
            if !p.commands.is_empty() {
                let names: Vec<String> =
                    p.commands.iter().map(|c| format!("/{}", c.name)).collect();
                detail.push((lang.d_agent().to_string(), names.join(" ")));
            }
            Row {
                id: p.name.clone(),
                title: p.name.clone(),
                subtitle,
                detail,
                origin: origin.clone(),
                toggle: Some(on),
                // **Only what was fetched is deleted** — that flag is what tells the two apart, and
                // it is also what makes the act safe: this app put the directory there.
                remove: matches!(origin, Origin::Fetched).then_some(Removal::Directory),
            }
        })
        .collect();
    rows.sort_by(|a, b| a.id.cmp(&b.id));
    rows
}

/// Carries out what a manager key asked for, and says what happened.
///
/// **The sentence goes to the conversation**, the way every other command's answer does; the panel
/// is rebuilt from disk right after (`refresh_the_manager`), so the row itself shows the truth.
async fn carry_out_manager_ask(state: &mut State, ask: ManagerAsk) -> Option<String> {
    use ManagerAsk as A;
    match ask {
        A::SetMcp { slug, on } => {
            let found =
                crate::mcp::discovery::found(&state.cwd).into_iter().find(|f| f.spec.slug == slug);
            let Some(found) = found else { return Some(state.lang.mcp_not_found(&slug)) };
            let mut allowed = crate::mcp::discovery::Allowed::load();
            Some(if allowed.set_found(&state.cwd, &found, on) {
                allowed.save();
                state.lang.mcp_switched(&slug, on)
            } else {
                state.lang.mcp_already(&slug, on)
            })
        }
        A::RemoveMcp { slug } => {
            // **Which file it is in decides which file is written.** A name in this app's own
            // config is not necessarily in the repository's, and the two mean different things.
            let in_user = crate::mcp::bridge::load_user_config().iter().any(|s| s.slug == slug);
            let at = if in_user {
                crate::conn::app_dir().map(|dir| dir.join("mcp.json"))
            } else {
                Some(state.cwd.join(".mcp.json"))
            };
            Some(match at {
                Some(path) => match crate::mcp::bridge::remove_server(&path, &slug) {
                    Ok(()) => state.lang.mcp_removed(&slug, &path.display().to_string()),
                    Err(why) => why,
                },
                None => state.lang.mcp_not_found(&slug),
            })
        }
        A::ForgetMcp { slug } => {
            let mut allowed = crate::mcp::discovery::Allowed::load();
            if allowed.set(&slug, false) {
                allowed.save();
            }
            Some(state.lang.mcp_forgotten(&slug))
        }
        A::SetPlugin { name, on } => Some(switch_plugin(state, &name, on)),
        A::RemovePlugin { name } => Some(match crate::plugin::remove(&name) {
            Ok(()) => state.lang.plugin_removed(&name),
            Err(why) => why,
        }),
        A::UpdatePlugin { name } => {
            let done = crate::plugin::update(Some(&name)).await;
            Some(state.lang.plugin_update_text(&done))
        }
        A::AddMcp { name, transport, to } => {
            let at = to.path(&state.cwd);
            Some(match at {
                Some(path) => match crate::mcp::bridge::put_server(&path, &name, &transport) {
                    Ok(()) => state.lang.f_mcp_added(&name, &path.display().to_string()),
                    Err(why) => why,
                },
                // **The machine tier has nowhere to go without a config directory.** Said rather
                // than quietly writing into the repository instead, which is a different promise.
                None => "there is no config directory; set ZYRIS_CONFIG_DIR".to_string(),
            })
        }
        A::InstallPlugin { source, project } => {
            // **The same two destinations `/plugin add` asks about** — and the same install, so a
            // plugin fetched from the panel is fetched exactly the way the command fetches it.
            let into = if project {
                state.cwd.join(".zyris-code/plugins")
            } else {
                crate::plugin::install_dir()
            };
            Some(match crate::plugin::install_into(&into, &source).await {
                Ok(plugin) => {
                    let contents = state.lang.plugin_contents_text(&plugin);
                    state.lang.f_plugin_added(&plugin.name, &contents)
                }
                Err(why) => why,
            })
        }
        // Nothing said: re-reading the disk is not news, and the panel redrawing is the answer.
        A::Reload => None,
    }
}

/// `/plugin`. **Installing means putting someone else's code on this computer** — say so.
async fn run_plugin(state: &mut State, what: crate::command::Plugin) -> String {
    use crate::command::Plugin as P;
    use crate::plugin;

    match what {
        // **The list is a panel now** (`finish_command` routes it there) — this arm
        // is only a safety net for a direct call.
        P::List => state.lang.plugin_list_text(&plugin::discover(&state.cwd)),
        // **Asks where before fetching anything.** On this machine it is there for every project;
        // in the project it travels with the repo and shows up in `git status`. The address cannot
        // say which of those was wanted, so the person does (`Pick::InstallPlugin`).
        P::Add(source) => {
            state.picker = Some(crate::picker::Picker::plugin_target(source, state.lang));
            String::new()
        }
        P::Remove(name) => match plugin::remove(&name) {
            Ok(()) => state.lang.plugin_removed(&name),
            Err(why) => why,
        },
        P::Update(name) => {
            let done = plugin::update(name.as_deref()).await;
            state.lang.plugin_update_text(&done)
        }
        P::On(name) => switch_plugin(state, &name, true),
        P::Off(name) => switch_plugin(state, &name, false),
        P::Unknown(why) => state.lang.plugin_unknown(&why),
    }
}

fn switch_plugin(state: &State, name: &str, on: bool) -> String {
    // **The key does not know which tier it is acting on, and must not have to.** A plugin in the
    // repository was never trusted, so switching it on is an approval bound to what its files
    // contain (`Allowed::set_plugin` forgets that approval the moment they change); one fetched or
    // placed by hand is already trusted, so switching it off is a plain no (`set_plugin_off`) and
    // switching it on takes it back.
    let found = crate::plugin::discover(&state.cwd).into_iter().find(|p| p.name == name);
    let Some(found) = found else { return state.lang.plugin_switch_not_found(name) };
    let mut allowed = crate::mcp::discovery::Allowed::load();
    let changed = if found.root.starts_with(state.cwd.join(".zyris-code/plugins")) {
        allowed.set_plugin(&state.cwd, &found, on)
    } else {
        allowed.set_plugin_off(name, !on)
    };
    if changed {
        allowed.save();
        state.lang.plugin_switched(name, on)
    } else {
        state.lang.plugin_already(name, on)
    }
}

async fn flush_queue(
    api: &Arc<AttaccaApiClient>,
    session: &mut Session,
    agent_id: &mut String,
    state: &mut State,
    tx: &mpsc::UnboundedSender<AppMsg>,
) {
    if !state.flush_queue {
        return;
    }
    // **Only with somewhere to send it.** A turn stream ends when the connection drops, and that
    // end used to spend the flush on a dead socket; left raised, the reconnect sends it instead.
    if !state.connected {
        return;
    }
    state.flush_queue = false;
    if let Err(why) = ensure_agent(api, state, agent_id).await {
        state.set_error(why);
        return;
    }
    let agent_id = agent_id.as_str();
    while let Some(text) = state.queued.first().cloned() {
        match send(api, session, agent_id, &text, state, tx).await {
            Ok(()) => {
                state.queued.remove(0);
                state.images.retain(|(marker, _)| !text.contains(marker.as_str()));
                // **A held message goes up when it really goes out, not when it was typed.**
                // Until then it is still editable — ↑ pulls it back out of the queue — and an
                // echo left behind by a message that was pulled back would be a line nobody
                // ever sent. The same rule `remember_sent` follows on the next line.
                state.timeline.echo(text.as_str());
                state.start_sending();
                state.remember_sent(&text);
            }
            Err(e) => {
                state.set_error(e.to_string());
                return;
            }
        }
    }
}

/// Changes the mode, unless a conversation is already open. `true` when it changed.
///
/// **A conversation keeps the mode it started in** (user decision, 2026-12-05): the mode decides
/// what the first message opens — a job, a thread, a ghost job — and once that exists, another
/// mode would describe something that is not there. A new conversation can start in any.
fn change_mode(state: &mut State, to: Mode) -> bool {
    if to == state.mode {
        return false;
    }
    if state.session_id.is_some() {
        state.set_error(state.lang.mode_locked(state.mode.label()));
        return false;
    }
    state.mode = to;
    true
}

/// The mode `dir` rows along the `/mode` list, wrapping at both ends.
///
/// The list on screen is `Mode::ALL` in order, so the step has to be that order — walking
/// `Mode::next` would tie the panel's cursor to whatever order the cycle happens to use.
fn step_mode(from: crate::mode::Mode, dir: i32) -> crate::mode::Mode {
    let all = crate::mode::Mode::ALL;
    let at = all.iter().position(|m| *m == from).unwrap_or(0);
    all[crate::panel::step(at, dir, all.len())]
}

/// Sends one message `apply` put in the outbox — or, when it could not go, gives it back
/// (`State::unsend`).
///
/// **What it opened is not announced** (user decision, 2026-12-05): the id said nothing a person
/// acts on, and the conversation it opened is already on screen.
async fn deliver(
    api: &Arc<AttaccaApiClient>,
    state: &mut State,
    session: &mut Session,
    agent_id: &mut String,
    text: &str,
    tx: &mpsc::UnboundedSender<AppMsg>,
) {
    if let Err(why) = ensure_agent(api, state, agent_id).await {
        state.unsend(text, why);
        return;
    }
    match send(api, session, agent_id, text, state, tx).await {
        Ok(()) => state.images.retain(|(marker, _)| !text.contains(marker.as_str())),
        Err(e) => state.unsend(text, e.to_string()),
    }
    // **Level now, not on the next tick**: a Shift+Tab in between would change the mode of a
    // conversation that already exists.
    state.session_id = session.id().map(str::to_string);
}

/// Makes sure there is an agent to send to, looking it up again if the one at startup failed.
///
/// **The startup lookup is one call on a connection that may be minutes old.** A timeout there
/// used to leave `agent_id` empty for the rest of the run, and every Enter after it said only "No
/// agent" — with nothing to say why, and nothing but a restart to fix it. Asked again at the send,
/// a passing failure heals itself; a real one says its cause and the way out.
async fn ensure_agent(
    api: &Arc<AttaccaApiClient>,
    state: &State,
    agent_id: &mut String,
) -> Result<(), String> {
    if !agent_id.is_empty() {
        return Ok(());
    }
    match Session::agent_id_named(api, &state.agent).await {
        Ok(id) => {
            *agent_id = id;
            Ok(())
        }
        Err(e) => Err(state.lang.agent_cannot_send(&e.to_string())),
    }
}

async fn send(
    api: &Arc<AttaccaApiClient>,
    session: &mut Session,
    agent_id: &str,
    text: &str,
    state: &State,
    tx: &mpsc::UnboundedSender<AppMsg>,
) -> anyhow::Result<()> {
    // The pictures whose markers the text still holds go with it (`pasted`).
    let data = crate::pasted::datums(&state.images, text);
    let after = state.last_cursor;
    let opened = session.open_for(api, agent_id, text, state.mode, &data).await?;
    let id = opened.id;
    // **For jobs and works the opening request already consumed the first message**
    // (`ZNewJob::message`). Sending again here puts the same words in twice, and the job
    // reads that as a new instruction.
    if !opened.sent {
        crate::conn::within(api, api.send_message(id.clone(), text.to_string(), data))
            .await
            .map_err(|e| anyhow::anyhow!(crate::lang::current().send_failed(&e.to_string())))?;
    }

    // **`after` must not be left empty.** Empty means "only live frames from now on", and
    // the `chat_user` event for the message just sent was already recorded before the stream
    // opened, so it is never seen — the sent message disappears from the transcript. If
    // nothing has been seen yet, re-read from 0.
    spawn_stream(Arc::clone(api), session, id, Some(after.unwrap_or(0)), tx.clone());
    Ok(())
}

/// Reads the turn stream in the background and forwards it as actions.
///
/// **Opening one abandons the last.** `turn_events` is a live subscription that never ends by
/// itself, and this used to be called on every message and every switch with nothing ever closed
/// — so a session talked to five times had five subscriptions handing over the same frames, and
/// `push_delta` appends them all. The answer being streamed came out five times over.
///
/// Every frame goes out **tagged with its session and this stream's number.** The receiver drops
/// frames from a session that was left and from a stream that was abandoned (`frame_is_current`):
/// aborting the task stops it sending more, but not what it already queued.
///
/// **Abandoning does not stop the turn**; it keeps running on the server and is read back as
/// history on return.
fn spawn_stream(
    api: Arc<AttaccaApiClient>,
    session: &mut Session,
    session_id: String,
    after: Option<i64>,
    tx: mpsc::UnboundedSender<AppMsg>,
) {
    let gen = session.next_stream();
    let task = tokio::spawn(async move {
        let tag = || Some(Origin { session: session_id.clone(), stream: Some(gen) });
        match crate::conn::within(&api, api.turn_events(session_id.clone(), after)).await {
            Ok(mut stream) => {
                // `Streaming` splits into head and items. head carries the current running
                // state.
                let running = stream.head.running;
                let _ = tx.send((tag(), Action::Frame(Frame::Status { running })));
                while let Some(frame) = stream.items.next().await {
                    match frame {
                        Ok(f) => {
                            if tx.send((tag(), Action::Frame(frame_from(f)))).is_err() {
                                break; // The app ended.
                            }
                        }
                        Err(e) => {
                            tracing::warn!(error = %e, "the turn stream dropped");
                            break;
                        }
                    }
                }
                // When the stream ends the turn has ended too. The status line must not
                // freeze on "working".
                //
                // **An abandoned stream never reaches here** — abort cuts the task inside
                // `next()`. Otherwise an old stream ending would report the *new* stream's turn
                // finished, and the activity line would go idle in the middle of one.
                let _ = tx.send((tag(), Action::Frame(Frame::Status { running: false })));
            }
            // **Said, not only logged.** The line reads "connected" either way, and a stream that
            // never opened means none of the turn's answers will ever appear.
            Err(e) => {
                tracing::error!(error = %e, "could not open the turn stream");
                let said = crate::lang::current().stream_failed(&e.to_string());
                let _ = tx.send((tag(), Action::Frame(Frame::Problem(said))));
            }
        }
    });
    session.holds_stream(task.abort_handle());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Entry, EntryKind};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    /// **Attached, unless a test says otherwise.** Almost every test here is about an app with a
    /// session behind it, and before the first connection nothing reaches outward by design.
    fn state() -> State {
        let mut s = State::new();
        // **Attached, and attached now.** What holds a message back is `!connected` — nowhere to
        // send it — so a test that wants that case says so itself.
        s.connected = true;
        s.ever_connected = true;
        s
    }

    fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    #[test]
    fn render_cadence_defaults_are_local_60_and_ssh_20() {
        assert_eq!(
            render_cadence_from(None, false),
            (Duration::from_millis(16), Duration::from_millis(32))
        );
        assert_eq!(
            render_cadence_from(None, true),
            (Duration::from_millis(50), Duration::from_millis(100))
        );
        assert_eq!(
            render_cadence_from(Some("120"), true),
            (Duration::from_millis(8), Duration::from_millis(16))
        );
    }

    #[test]
    fn wheel_bursts_wait_for_the_frame_tick() {
        assert!(!draws_immediately(&[Action::Wheel(1)]));
        assert!(!draws_immediately(&[Action::Wheel(-1), Action::Wheel(-1)]));
        assert!(draws_immediately(&[Action::Insert('x')]));
    }

    /// **A drag waits for the tick like a wheel burst, and the reason is measured.**
    ///
    /// A mouse reports at the rate the hand moves — hundreds of events a second on a real desk —
    /// while one frame of this app on a 58x211 terminal costs about 10ms in a debug build
    /// (measured under a pty: 11 motion events, each answered in 7-12ms, one frame apiece). Drawn
    /// per event, the pointer's events arrive faster than they can be drawn and pile up in the
    /// terminal's input queue; deferred to the tick, a motion event costs one state update and the
    /// highlight is never more than a frame behind.
    #[test]
    fn a_drag_waits_for_the_frame_tick_too() {
        assert!(!draws_immediately(&[Action::DragTo(4, 9)]));
        assert!(!draws_immediately(&[Action::Wheel(1), Action::DragTo(4, 9)]));
        // The two ends of the gesture are discrete and asked for once: the press begins a
        // selection and the release ends it, and both are drawn where they happen.
        assert!(draws_immediately(&[Action::Press(4, 9)]));
        assert!(draws_immediately(&[Action::Release]));
    }

    /// A screen with a conversation long enough to scroll, and the viewport measurements the
    /// drawing side would have written down. Rows 0-9 are the conversation; anything below is the
    /// activity line, the input and the bars.
    fn scrollable() -> State {
        let mut s = state();
        s.view_total = 100;
        s.view_height = 10;
        s.view_origin = (0, 0);
        s.scroll.on_content(100, 10);
        s
    }

    /// Shift+Enter and Alt+Enter are newlines, not submits. With the kitty keyboard protocol
    /// on, Shift+Enter arrives separately as Enter+SHIFT, and Alt+Enter (ESC+\r) is the
    /// fallback for terminals without the protocol.
    #[test]
    fn shift_enter_and_alt_enter_insert_a_newline_instead_of_submitting() {
        let mut s = state();
        apply(&mut s, &Action::Insert('a'));
        assert_eq!(on_key(&s, key(KeyCode::Enter, KeyModifiers::ALT)), vec![Action::Insert('\n')]);
        assert_eq!(
            on_key(&s, key(KeyCode::Enter, KeyModifiers::SHIFT)),
            vec![Action::Insert('\n')]
        );
        assert_eq!(
            on_key(&s, key(KeyCode::Enter, KeyModifiers::NONE)),
            vec![Action::Submit("a".into())]
        );
    }

    /// **A double click takes the row.** Nothing moves the pointer between the two presses, so the
    /// second one names the row under it. The first press went through `Release`, which folds
    /// whatever a click lands on — and that has to be put back: the person asked for the line, not
    /// for a card to open (2026-09-15).
    #[test]
    fn a_double_click_selects_the_row_and_leaves_the_fold_alone() {
        let mut s = state();
        s.view_height = 24;
        s.view_cards.insert(0, 7);
        s.view_open.insert(0, false);
        s.screen = vec!["  ◆ 지난 답".to_string()];

        // One click: the card head on that row folds, which is what a click is for.
        apply(&mut s, &Action::Press(4, 0));
        apply(&mut s, &Action::Release);
        assert_eq!(s.folds.get(&7).map(|f| f.open), Some(true), "the click did not fold it");

        // The second press takes the row instead, and puts the fold back where it was.
        apply(&mut s, &Action::Press(4, 0));
        assert_eq!(s.folds.get(&7).map(|f| f.open), Some(false), "the fold was left flipped");
        assert_eq!(s.selection.as_deref(), Some("지난 답"), "{:?}", s.selection);
        assert!(s.drag.is_some_and(|d| !d.is_click()), "nothing was left selected");
    }

    /// **Every screen is draggable, overlays included.** The mapping lives in one function so the
    /// two loops in `run_inner` cannot drift — the waiting one dropped mouse events entirely,
    /// which made the enrolment window the one screen whose text could not be selected, and it is
    /// the screen with the code on it.
    #[test]
    fn a_press_starts_a_drag_wherever_it_lands() {
        use crossterm::event::{MouseEvent, MouseEventKind};
        let s = state();
        let at = |kind, col, row, modifiers| MouseEvent { kind, column: col, row, modifiers };

        let press = at(MouseEventKind::Down(MouseButton::Left), 12, 9, KeyModifiers::NONE);
        assert_eq!(mouse_actions(&s, press), vec![Action::Press(12, 9)]);
        let drag = at(MouseEventKind::Drag(MouseButton::Left), 20, 9, KeyModifiers::NONE);
        assert_eq!(mouse_actions(&s, drag), vec![Action::DragTo(20, 9)]);
        let up = at(MouseEventKind::Up(MouseButton::Left), 20, 9, KeyModifiers::NONE);
        assert_eq!(mouse_actions(&s, up), vec![Action::Release]);

        // Ctrl over nothing clickable still starts a drag — otherwise holding Ctrl would make
        // parts of the screen unselectable for no reason the person can see.
        let ctrl = at(MouseEventKind::Down(MouseButton::Left), 12, 9, KeyModifiers::CONTROL);
        assert_eq!(mouse_actions(&s, ctrl), vec![Action::Press(12, 9)]);
    }

    /// **The screen never installs anything on its own, whatever the policy says.** Installing is
    /// done on the plain terminal before this screen exists (`update::at_launch`), so a release
    /// reported to it is news and nothing more. The old shape acted on `auto` from here, closed
    /// itself, and left a detached script to start the new version — which on Windows opened a
    /// console of its own and looked, from the window somebody was watching, like quitting.
    #[test]
    fn a_release_found_while_the_screen_is_up_is_only_mentioned() {
        for policy in crate::update::Policy::ALL {
            let mut s = state();
            s.config.update = policy;
            apply(&mut s, &Action::Frame(Frame::UpdateFound("v9.9.9".into())));
            assert!(!s.update_wanted, "{policy:?} installed from the screen");
            assert_eq!(s.update_tag.as_deref(), Some("v9.9.9"), "{policy:?} lost the tag");
            // **Into the transcript, not the status line.** The status line is taken by
            // "connected" the moment after, so the notice has to live where it can be read.
            let mentioned = s.timeline.items().iter().any(|item| {
                matches!(item, crate::timeline::Item::System { text, .. } if text.contains("v9.9.9"))
            });
            assert!(mentioned, "{policy:?} did not say the new version in the conversation");
        }
    }

    /// **A draft with lines in it is walked line by line.** Until now Up and Down went straight to
    /// the history whatever the draft held, so a message written with Shift+Enter could only be
    /// moved through one character at a time.
    ///
    /// **At the top there is still no recall**, because the draft is not empty — that rule is
    /// older than this one and it is what stops a half-written message being thrown away by a
    /// keypress. Walking the lines does not weaken it; it only fills in what those keys did with
    /// a draft they could not move through.
    #[test]
    fn arrows_walk_a_multi_line_draft_without_giving_it_away() {
        let mut s = state();
        s.sent.push("an earlier message".into());
        s.input.insert_str("first\nsecond");
        s.input.cursor = s.input.text.chars().count();

        // Bottom line, so Up moves inside the draft.
        assert_eq!(on_key(&s, key(KeyCode::Up, KeyModifiers::NONE)), vec![Action::CursorUp]);
        for a in on_key(&s, key(KeyCode::Up, KeyModifiers::NONE)) {
            apply(&mut s, &a);
        }
        assert_eq!(s.input.text, "first\nsecond", "moving the cursor changed the draft");
        assert_eq!(s.input.cursor, 5, "it did not land on the line above");

        // Top line now: nothing above, and the draft is not handed to the history.
        assert!(
            on_key(&s, key(KeyCode::Up, KeyModifiers::NONE)).is_empty(),
            "it walked off the top and recalled over the draft"
        );

        // And back down again.
        for a in on_key(&s, key(KeyCode::Down, KeyModifiers::NONE)) {
            apply(&mut s, &a);
        }
        assert_eq!(s.input.cursor, 11, "down did not come back to where up started");
    }

    /// A draft of one line is untouched by this: both arrows are history, exactly as before.
    #[test]
    fn a_single_line_draft_still_hands_both_arrows_to_the_history() {
        let mut s = state();
        s.sent.push("an earlier message".into());
        assert_eq!(on_key(&s, key(KeyCode::Up, KeyModifiers::NONE)), vec![Action::RecallOlder]);
        s.input.insert_str("halfway through a thought");
        // With text and nowhere to go, Up is neither — the draft is not lost to a recall.
        assert!(on_key(&s, key(KeyCode::Up, KeyModifiers::NONE)).is_empty());
    }

    /// `/update` asks for the handover whatever the policy is — that is what it is for, and
    /// `notify` would otherwise have no way to act on what it reported.
    #[test]
    fn the_update_command_asks_for_it_under_any_policy() {
        for policy in crate::update::Policy::ALL {
            let mut s = state();
            s.config.update = policy;
            apply(&mut s, &Action::Frame(Frame::UpdateFound("v9.9.9".into())));
            s.update_wanted = false;
            run_command(&mut s, "/update");
            assert!(s.update_wanted, "/update did nothing under {policy:?}");
        }
    }

    /// **Nothing to install is not worth closing a conversation for.** Closing the screen is what
    /// gives the installer the terminal, so it used to come first and the check after — and
    /// `/update` on an up-to-date copy threw the session away to print "already the newest" at a
    /// shell prompt (reported 2026-08-18). With no release known, the command goes and asks, and
    /// only an answer that names one leaves.
    #[test]
    fn update_with_nothing_newer_says_so_and_keeps_the_conversation() {
        let mut s = state();
        assert_eq!(s.update_tag, None, "this is the case where nothing has been found");

        run_command(&mut s, "/update");
        assert!(!s.update_wanted, "it left before anybody had looked");
        assert!(s.status().is_some(), "it went quiet while it looked");

        // The check comes back with nothing newer.
        apply(&mut s, &Action::Frame(Frame::UpdateChecked(None)));
        assert!(!s.update_wanted, "being current closed the screen anyway");
        let said = s.timeline.items().iter().any(|item| {
            matches!(item, crate::timeline::Item::System { text, .. }
                if text.contains(crate::lang::Lang::En.update_current()))
        });
        assert!(said, "it closed nothing and said nothing either");
    }

    /// And when the answer does name a release, that is when it leaves.
    #[test]
    fn update_that_finds_a_release_is_what_closes_the_screen() {
        let mut s = state();
        run_command(&mut s, "/update");
        assert!(!s.update_wanted, "it left before the answer came");

        apply(&mut s, &Action::Frame(Frame::UpdateChecked(Some("v9.9.9".into()))));
        assert!(s.update_wanted, "a release was found and it stayed put");
        assert_eq!(s.update_tag.as_deref(), Some("v9.9.9"));
    }

    /// Deciding on the answer to `CSI ? u`. The format is `CSI ? <flags> u` — only a terminal
    /// that knows the protocol can answer, so the format alone is enough.
    // Unix only, with the probe it reads for: off unix the answer is settled without asking.
    #[cfg(unix)]
    #[test]
    fn a_flags_reply_settles_it_as_supported() {
        use KittyVerdict::*;
        assert_eq!(kitty_verdict(b"\x1b[?1u"), Supported, "flag 1 as-is");
        assert_eq!(kitty_verdict(b"\x1b[?3u"), Supported, "several flags");
        assert_eq!(kitty_verdict(b"\x1b[?1;2u"), Supported, "event type too");
        assert_eq!(kitty_verdict(b"x\x1b[?1u"), Supported, "typed characters in front");
    }

    /// **The device-attributes reply is what makes silence unnecessary.** Both questions go out
    /// together and a terminal answers them in order, so a DA reply arriving first means the
    /// kitty question was ignored — settled, without waiting out the clock.
    ///
    /// Without this the only signal was silence, which cannot tell "no protocol here" from "this
    /// answer is late": a supporting terminal on a slow link was written off, and every terminal
    /// without the protocol paid the full timeout at startup.
    // Unix only, with the probe it reads for: off unix the answer is settled without asking.
    #[cfg(unix)]
    #[test]
    fn a_device_attributes_reply_arriving_first_settles_it_as_unsupported() {
        use KittyVerdict::*;
        assert_eq!(kitty_verdict(b"\x1b[?62;1;6c"), Unsupported, "xterm-style attributes");
        assert_eq!(kitty_verdict(b"\x1b[?6c"), Unsupported, "the short form");
        // Order is what decides — the flags reply is sent first by a terminal that has them.
        assert_eq!(kitty_verdict(b"\x1b[?1u\x1b[?62;1;6c"), Supported, "flags came first");
    }

    /// Nothing conclusive means keep reading. Answering early on a half-arrived sequence would
    /// read the verdict off whatever byte happened to land first.
    // Unix only, with the probe it reads for: off unix the answer is settled without asking.
    #[cfg(unix)]
    #[test]
    fn an_incomplete_or_unrelated_reply_decides_nothing() {
        use KittyVerdict::*;
        assert_eq!(kitty_verdict(b""), Waiting, "no answer yet");
        assert_eq!(kitty_verdict(b"abc"), Waiting, "plain text");
        assert_eq!(kitty_verdict(b"\x1b[?1"), Waiting, "the final byte has not arrived");
        assert_eq!(kitty_verdict(b"\x1b[?62;1;"), Waiting, "mid-parameters");
        // A `CSI ?` sequence that is neither reply is stepped over, not trusted.
        assert_eq!(kitty_verdict(b"\x1b[?25h"), Waiting, "cursor visibility, not an answer");
        assert_eq!(kitty_verdict(b"\x1b[?25h\x1b[?1u"), Supported, "and the real reply after it");
        // The background's answer rides in front, and is not a `CSI ?` reply at all.
        let all = b"\x1b]11;rgb:ffff/ffff/ffff\x1b\\\x1b[?1u\x1b[?62c";
        assert_eq!(kitty_verdict(all), Supported);
        assert_eq!(private_replies(all), b"uc");
    }

    /// **What was typed during the startup exchange comes back**, and nothing the terminal said.
    #[cfg(unix)]
    #[test]
    fn typing_among_the_replies_is_kept_and_the_replies_are_not() {
        let resp = b"he\x1b]11;rgb:0000/0000/0000\x1b\\l\x1b[?1ul\x1b[Ao\x1bb\r\x1b[?62;22c";
        assert_eq!(typed_ahead(resp), "hello\n");
        assert_eq!(typed_ahead("안\x1b[?62c녕".as_bytes()), "안녕");
        assert_eq!(typed_ahead(b"\x1b[?1u\x1b[?62c"), "");
    }

    /// **A paste arrives as the fields can show it.** CRLF and a bare CR are one line break, a tab
    /// is spaces, and other control characters — drawn as nothing but counted as a column — go.
    #[test]
    fn a_paste_is_brought_to_what_a_field_can_show() {
        assert_eq!(paste_text("a\r\nb\rc\nd"), "a\nb\nc\nd");
        assert_eq!(paste_text("\tx"), "    x");
        assert_eq!(paste_text("a\x1b[31mb\x07\u{85}c"), "a[31mbc");
        assert_eq!(paste_text("한글 그대로"), "한글 그대로");
    }

    /// **`Ctrl+H` is Backspace** — the byte a `^H` Backspace key sends — in the input and in a list's
    /// query alike, and `Ctrl+J` is a newline where Shift+Enter cannot be told apart.
    #[test]
    fn the_legacy_backspace_and_newline_bytes_do_what_they_say() {
        let mut s = state();
        for c in "ab".chars() {
            apply(&mut s, &Action::Insert(c));
        }
        assert_eq!(
            on_key(&s, key(KeyCode::Char('h'), KeyModifiers::CONTROL)),
            vec![Action::Backspace]
        );
        assert_eq!(
            on_key(&s, key(KeyCode::Char('j'), KeyModifiers::CONTROL)),
            vec![Action::Insert('\n')]
        );
        // A plain `h` is still a letter.
        assert_eq!(
            on_key(&s, key(KeyCode::Char('h'), KeyModifiers::NONE)),
            vec![Action::Insert('h')]
        );
        // Tab in the draft is text, and the same text a pasted tab becomes.
        assert_eq!(
            on_key(&s, key(KeyCode::Tab, KeyModifiers::NONE)),
            vec![Action::Paste(TAB.into())]
        );
    }

    /// **The burst guess is only made where a paste can arrive as keys.** Once a terminal has
    /// delivered a bracketed paste, or speaks the kitty protocol on unix, a fast Enter is a person's.
    #[test]
    fn only_a_terminal_without_bracketed_paste_has_its_keys_read_as_one() {
        assert!(keys_can_be_a_paste(false, false));
        assert!(!keys_can_be_a_paste(false, true), "a bracketed paste was already seen");
        assert!(!keys_can_be_a_paste(true, true));
        assert_eq!(keys_can_be_a_paste(true, false), !cfg!(unix), "Windows assumes kitty");
    }

    /// A paste keeps its newlines — splitting on Enter would fire off the first line of a
    /// multi-line prompt on its own.
    #[test]
    fn paste_inserts_multiline_verbatim() {
        let mut s = state();
        apply(&mut s, &Action::Paste("한 줄\n두 줄".into()));
        assert_eq!(s.input.text, "한 줄\n두 줄");
        assert_eq!(s.input.height(40), 2);
    }

    /// A paste lands at the cursor. Pasting mid-text leaves what is before and after intact.
    #[test]
    fn paste_lands_at_the_cursor() {
        let mut s = state();
        apply(&mut s, &Action::Insert('가'));
        apply(&mut s, &Action::Insert('다'));
        apply(&mut s, &Action::Left);
        apply(&mut s, &Action::Paste("나\n라".into()));
        assert_eq!(s.input.text, "가나\n라다");
    }

    /// Windows sends press and release as separate KeyEvents. Without filtering the release,
    /// one press types twice — the bug where `/exit` becomes `//eexxitit` (ratatui issue
    /// #347). macOS/Linux have no release event, so this test simply guards it there.
    #[test]
    fn a_key_release_is_not_typed_twice() {
        let s = state();
        assert_eq!(
            on_key(&s, key(KeyCode::Char('x'), KeyModifiers::NONE)),
            vec![Action::Insert('x')],
            "a press should be input"
        );
        let release =
            KeyEvent::new_with_kind(KeyCode::Char('x'), KeyModifiers::NONE, KeyEventKind::Release);
        assert_eq!(
            on_key(&s, release),
            vec![],
            "a release should not be input — on Windows one press would type twice"
        );
    }

    fn enroll() -> EnrollView {
        EnrollView {
            code: "WXQR-7KBD".into(),
            uri: "https://attacca.example/settings/zyris/device".into(),
            expires_at: Instant::now() + Duration::from_secs(600),
            phase: EnrollPhase::Waiting,
        }
    }

    /// **Esc is the only key that closes the enrollment code window.** If another key clears
    /// it away, the approval step goes by without the code ever being seen — `y` stays a
    /// plain character here, not an answer to anything.
    #[test]
    fn the_enroll_window_closes_only_with_esc() {
        let mut s = state();
        // Still attached — there is a conversation behind the window to go back to.
        s.connected = true;
        apply(&mut s, &Action::Frame(Frame::Enroll(enroll())));
        assert!(s.enroll.is_some());

        // Any other key leaves the window as it is.
        assert_eq!(
            on_key(&s, key(KeyCode::Char('y'), KeyModifiers::NONE)),
            vec![],
            "y must not be taken as an approval while enrolling"
        );
        assert_eq!(on_key(&s, key(KeyCode::Enter, KeyModifiers::NONE)), vec![]);
        assert_eq!(on_key(&s, key(KeyCode::Up, KeyModifiers::NONE)), vec![]);

        // Esc alone closes it.
        assert_eq!(on_key(&s, key(KeyCode::Esc, KeyModifiers::NONE)), vec![Action::EnrollClose]);
        apply(&mut s, &Action::EnrollClose);
        assert!(s.enroll.is_none(), "Esc should close it");
    }

    /// **Closing the last thing on screen has to end the app.** With no connection the enrollment
    /// window is the whole of what this process can do; Esc used to put it away and leave a dead
    /// shell — a conversation that cannot be typed into, lists that cannot be opened, and no way
    /// back to the code short of restarting.
    ///
    /// The judgement is whether a connection is up, not whether a credential exists. Being attached
    /// is what makes there be something behind the window worth returning to.
    #[test]
    fn esc_ends_the_app_when_the_enroll_window_is_all_there_is() {
        let mut s = state();
        // Nothing has attached yet — which is the whole state this is about, and the one the
        // helper no longer starts from.
        s.connected = false;
        s.ever_connected = false;
        apply(&mut s, &Action::Frame(Frame::Enroll(enroll())));
        assert!(!s.connected, "nothing has attached yet");
        assert_eq!(on_key(&s, key(KeyCode::Esc, KeyModifiers::NONE)), vec![Action::Quit]);
    }

    /// **Nothing reaches outward before the first connection.** Sending, the project and thread
    /// lists, the slash commands and the history all go through a session that does not exist yet,
    /// so offering them answers with an empty window or with silence — which reads as the app being
    /// broken rather than as it waiting for somebody to approve it.
    ///
    /// What belongs to this screen alone stays. Typing and the editing keys are how a first message
    /// gets written while the wait goes on, and a mode picked here is meant to reach the gate.
    #[test]
    fn nothing_reaches_outward_before_the_first_connection() {
        let mut s = state();
        s.ever_connected = false;
        s.sent.push("earlier".into());

        // Typed, but there is nowhere to send it and no list to offer.
        for c in "/help".chars() {
            apply(&mut s, &Action::Insert(c));
        }
        assert_eq!(s.input.text, "/help", "typing is this screen's own");
        assert!(s.picker.is_none(), "the command list opened with no session to run against");

        apply(&mut s, &Action::Insert(' '));
        apply(&mut s, &Action::Insert('@'));
        assert!(s.picker.is_none(), "the file list opened before there was anything to send to");

        apply(&mut s, &Action::Submit("hello".into()));
        assert!(s.outbox.is_none(), "a message went out before anything had attached");

        apply(&mut s, &Action::OpenPicker);
        assert!(s.picker.is_none(), "the project list opened with nothing to read it from");
        apply(&mut s, &Action::OpenHistory);
        assert!(s.picker.is_none(), "the history list opened");

        // Changing mode is this screen's own and must still land — first enrolment sits here for
        // as long as it takes to walk to a browser.
        let was = s.mode;
        apply(&mut s, &Action::CycleMode);
        assert_ne!(s.mode, was, "the mode did not change while waiting");

        // Once something has attached it all answers again.
        s.ever_connected = true;
        apply(&mut s, &Action::OpenPicker);
        assert!(s.picker.is_some(), "the list must open once attached");
    }

    /// **The way out is not blocked even with the enrollment code window up.** Ctrl+C always
    /// works — a screen left dead while covering the code leaves no way out.
    #[test]
    fn ctrl_c_still_quits_while_the_enroll_window_is_up() {
        let mut s = state();
        apply(&mut s, &Action::Frame(Frame::Enroll(enroll())));
        assert_eq!(
            on_key(&s, key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            vec![Action::ArmQuit]
        );
    }

    /// **The window closes on its own once approval arrives.** Even without the user pressing
    /// Esc, once attached there is no reason for the enrollment window to remain.
    #[test]
    fn approving_clears_the_enroll_window() {
        let mut s = state();
        apply(&mut s, &Action::Frame(Frame::Enroll(enroll())));
        apply(&mut s, &Action::Frame(Frame::EnrollDone));
        assert!(s.enroll.is_none(), "approved, but the window is still there");
    }

    /// A lapse or a denial does not close the window, it **only changes what it says** — a
    /// new code redraws over it, so closing would lose the intermediate state.
    #[test]
    fn a_lapsed_or_denied_code_changes_the_phase_not_the_window() {
        let mut s = state();
        apply(&mut s, &Action::Frame(Frame::Enroll(enroll())));
        apply(&mut s, &Action::Frame(Frame::EnrollPhase(EnrollPhase::Lapsed)));
        assert_eq!(s.enroll.as_ref().unwrap().phase, EnrollPhase::Lapsed);
        assert!(s.enroll.is_some(), "a lapse must not close the window");

        apply(&mut s, &Action::Frame(Frame::EnrollPhase(EnrollPhase::Denied)));
        assert_eq!(s.enroll.as_ref().unwrap().phase, EnrollPhase::Denied);
    }

    /// The last thing the app said.
    fn last_system(state: &mut State) -> String {
        state
            .timeline
            .items()
            .iter()
            .rev()
            .find_map(|i| match i {
                crate::timeline::Item::System { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap_or_default()
    }

    fn typed(state: &mut State, text: &str) {
        for c in text.chars() {
            apply(state, &Action::Insert(c));
        }
    }

    /// **Slash commands never reach the server.** One typo must not spend credits.
    #[test]
    fn a_slash_command_never_reaches_the_server() {
        let mut s = state();
        apply(&mut s, &Action::Submit("/cwd".into()));
        assert_eq!(s.command_out.as_deref(), Some("/cwd"));
        assert!(s.queued.is_empty(), "the command leaked into the queue");
    }

    /// A command runs now even mid-work — changing the mode has no reason to wait for a turn.
    #[test]
    fn a_command_runs_even_while_a_turn_is_going() {
        let mut s = state();
        s.running = true;
        apply(&mut s, &Action::Submit("/mode 계획".into()));
        assert_eq!(s.command_out.as_deref(), Some("/mode 계획"));
        assert!(s.queued.is_empty(), "{:?}", s.queued);
    }

    /// An ordinary message still goes to the server.
    #[test]
    fn a_normal_message_still_goes_to_the_server() {
        let mut s = state();
        apply(&mut s, &Action::Submit("안녕".into()));
        assert!(s.command_out.is_none());
    }

    /// `/mode goal` changes the mode and says so on screen, by the English name in either
    /// language.
    #[test]
    fn the_mode_command_changes_the_mode_and_says_so() {
        for lang in [crate::lang::Lang::Ko, crate::lang::Lang::En] {
            let mut s = state();
            s.lang = lang;
            run_command(&mut s, "/mode goal");
            assert_eq!(s.mode, crate::mode::Mode::Goal);
            assert!(last_system(&mut s).contains("Goal"), "{}", last_system(&mut s));
        }
    }

    /// **A conversation keeps the mode it started in.** Shift+Tab and `/mode` both refuse once one
    /// is open, and say why in the current mode's name.
    #[test]
    fn the_mode_cannot_change_once_a_session_is_open() {
        let mut s = state();
        s.session_id = Some("s-1".into());
        for a in on_key(&s, key(KeyCode::BackTab, KeyModifiers::SHIFT)) {
            apply(&mut s, &a);
        }
        assert_eq!(s.mode, crate::mode::Mode::Work);
        assert!(s.status().is_some_and(|m| m.contains("Work")), "{:?}", s.status());

        run_command(&mut s, "/mode ghost");
        assert_eq!(s.mode, crate::mode::Mode::Work);
    }

    #[test]
    fn the_mode_can_change_before_anything_is_sent() {
        let mut s = state();
        for a in on_key(&s, key(KeyCode::BackTab, KeyModifiers::SHIFT)) {
            apply(&mut s, &a);
        }
        assert_eq!(s.mode, crate::mode::Mode::Goal);
    }

    /// Without an argument `/mode` opens a panel instead of a line of text — the
    /// current mode and the three alternatives at a glance. Esc closes it, and
    /// nothing was dumped into the conversation.
    #[test]
    fn mode_without_an_argument_opens_a_panel() {
        let mut s = state();
        s.mode = crate::mode::Mode::Ghost;
        run_command(&mut s, "/mode");
        let panel = s.panel.as_ref().expect("the mode panel should be up");
        assert!(
            panel.lines.iter().any(|l| l.to_string().contains('❯')),
            "the current mode is not marked: {panel:?}"
        );
        assert!(s.timeline.items().is_empty(), "no text went into the conversation");
        apply(&mut s, &Action::PanelClose);
        assert!(s.panel.is_none(), "Esc closes the panel");
    }

    /// ↑↓ scroll a panel that only shows something, and so does the wheel while it is open —
    /// the transcript is hidden behind it, so scrolling that instead would move unseen text.
    ///
    /// **This used `/mode` until `/mode` grew a cursor.** A panel that offers a choice takes the
    /// arrows for the choice (`the_mode_panel_moves_its_cursor_and_applies_it`), so scrolling is
    /// tested on a panel that has nothing to choose.
    #[test]
    fn keys_and_wheel_scroll_the_panel() {
        let mut s = state();
        s.panel = Some(crate::panel::Panel::new(
            "t".into(),
            (0..30).map(|i| ratatui::text::Line::from(format!("row {i}"))).collect(),
        ));
        for a in on_key(&s, key(KeyCode::Down, KeyModifiers::NONE)) {
            apply(&mut s, &a);
        }
        assert_eq!(s.panel.as_ref().unwrap().scroll, 1);
        apply(&mut s, &Action::Wheel(-1));
        assert_eq!(s.panel.as_ref().unwrap().scroll, 2);
        apply(&mut s, &Action::Wheel(5));
        assert_eq!(s.panel.as_ref().unwrap().scroll, 0);
        // While the panel is open the wheel must not move the transcript.
        assert_eq!(s.scroll.top, 0, "the transcript scroll moved");
    }

    /// **`/mode` answers to the arrows, and Enter applies the row the cursor is on.** The panel
    /// draws a cursor beside one of four modes, so `↑↓` is what anybody presses — it used to be a
    /// scroll over a list that already fitted, which did nothing at all, in every terminal.
    #[test]
    fn the_mode_panel_moves_its_cursor_and_applies_it() {
        let mut s = state();
        run_command(&mut s, "/mode");
        assert_eq!(s.panel.as_ref().unwrap().mode_pick, Some(crate::mode::Mode::Work));
        // One row down from Work is Goal.
        for a in on_key(&s, key(KeyCode::Down, KeyModifiers::NONE)) {
            apply(&mut s, &a);
        }
        assert_eq!(s.panel.as_ref().unwrap().mode_pick, Some(crate::mode::Mode::Goal));
        assert_eq!(s.mode, crate::mode::Mode::Work, "moving the cursor changed the mode");
        apply(&mut s, &Action::PanelChoose);
        assert_eq!(s.mode, crate::mode::Mode::Goal, "Enter did not apply the row");
        assert!(s.panel.is_none(), "the panel stayed up");
    }

    /// Esc on `/mode` leaves the mode alone. **Choosing and closing are different keys** — one
    /// Enter is the only way to apply, or the panel would be a trap for anyone who only meant to
    /// look at it.
    #[test]
    fn escape_on_the_mode_panel_changes_nothing() {
        let mut s = state();
        s.mode = crate::mode::Mode::Ghost;
        run_command(&mut s, "/mode");
        for a in on_key(&s, key(KeyCode::Down, KeyModifiers::NONE)) {
            apply(&mut s, &a);
        }
        apply(&mut s, &Action::PanelClose);
        assert_eq!(s.mode, crate::mode::Mode::Ghost, "closing the panel applied the cursor");
    }

    /// Tab moves focus onto the account panel's logout button, and Enter activates
    /// it — the same path as typing `/account logout`, not a second logout flow.
    #[test]
    fn the_account_button_focuses_with_tab_and_activates_with_enter() {
        let mut s = state();
        s.panel = Some(crate::panel::account(
            crate::lang::Lang::Ko,
            "루마",
            "me@standoor.org",
            "user-1",
            None,
            None,
            &[],
        ));
        // Tab: focus moves to the button.
        for a in on_key(&s, key(KeyCode::Tab, KeyModifiers::NONE)) {
            apply(&mut s, &a);
        }
        assert!(s.panel.as_ref().unwrap().button_focused, "Tab must focus the button");
        // Enter: the button activates — the logout command is queued, the panel closes.
        for a in on_key(&s, key(KeyCode::Enter, KeyModifiers::NONE)) {
            apply(&mut s, &a);
        }
        assert_eq!(s.command_out.as_deref(), Some("/account logout"));
        assert!(s.panel.is_none(), "the panel closes when the button activates");
    }

    /// A panel without a button keeps the old keys — Tab does nothing, Enter closes.
    #[test]
    fn a_buttonless_panel_ignores_tab_and_enter_closes() {
        let mut s = state();
        run_command(&mut s, "/mode");
        let actions = on_key(&s, key(KeyCode::Tab, KeyModifiers::NONE));
        assert!(actions.is_empty(), "no button: Tab must not focus anything: {actions:?}");
        for a in on_key(&s, key(KeyCode::Enter, KeyModifiers::NONE)) {
            apply(&mut s, &a);
        }
        assert!(s.panel.is_none(), "Enter still closes a panel without a button");
    }

    /// An unknown command says what does exist. Just "unknown" means getting it wrong again
    /// next time.
    #[test]
    fn an_unknown_command_lists_what_exists() {
        let mut s = state();
        run_command(&mut s, "/nope");
        assert!(last_system(&mut s).contains("/help"), "{}", last_system(&mut s));
    }

    /// A bad argument names the argument, not "not a command".
    #[test]
    fn a_bad_argument_is_named() {
        let mut s = state();
        s.lang = crate::lang::Lang::En;
        run_command(&mut s, "/mode plan now");
        let said = last_system(&mut s);
        assert!(said.contains("`/mode` does not accept `plan now`"), "{said}");
    }

    /// `/status` paints the whole picture — thread, project, agent, mode, usage, cwd — in
    /// both languages, and a session-less state says so honestly.
    #[test]
    fn status_shows_the_session_picture() {
        let mut s = state();
        s.lang = crate::lang::Lang::Ko;
        let mut session = Session::new();
        session.switch_to("세션-1".into(), Some("프로젝트-1".into()));
        s.agent = "Main Agent".into();
        s.usage.model = Some("claude-opus-5-1m".into());
        s.usage.context_tokens = Some(500_000);
        s.usage.credits_used = Some("1.23".into());
        let said = s.lang.status_text(&status_info(&s, &session));
        assert!(said.contains("세션-1"), "{said}");
        assert!(said.contains("프로젝트-1"), "{said}");
        assert!(said.contains("Main Agent"), "{said}");
        assert!(said.contains("claude-opus-5-1m"), "{said}");
        assert!(said.contains("1.23"), "{said}");

        // The English screen says the same things, and a session-less state says so honestly.
        let mut s = state();
        s.lang = crate::lang::Lang::En;
        s.agent = "Main Agent".into();
        let session = Session::new();
        let said = s.lang.status_text(&status_info(&s, &session));
        assert!(said.contains("none yet"), "{said}");
        assert!(said.contains("Main Agent"), "{said}");
    }

    /// `/clear` empties **only the screen.** Clearing must not read as the session being gone.
    #[test]
    fn clearing_says_the_session_is_still_there() {
        let mut s = state();
        apply(&mut s, &work_start(1));
        run_command(&mut s, "/clear");
        assert!(last_system(&mut s).contains("thread"), "{}", last_system(&mut s));
        assert_eq!(s.timeline.items().len(), 1, "after clearing only the one notice remains");
    }

    /// `/config` opens the settings panel — the values are marked there, so looking at
    /// the settings is looking at the panel.
    #[test]
    fn the_config_command_opens_the_settings_panel() {
        let mut s = state();
        s.lang = crate::lang::Lang::Ko;
        run_command(&mut s, "/config");
        assert!(s.panel.is_some(), "the panel must open");
        assert_eq!(s.panel.as_ref().unwrap().title, "설정");
        assert!(s.panel.as_ref().unwrap().form.is_some(), "it is a form, not a listing");
    }

    /// Drives the settings form the way the keyboard does.
    fn press(state: &mut State, code: KeyCode) {
        for action in on_key(state, key(code, KeyModifiers::NONE)) {
            apply(state, &action);
        }
    }

    /// ←→ change the value, ↑↓ change the row, and Enter takes the lot — leaving the
    /// saving itself to the I/O side, which is what `config_out` says.
    #[test]
    fn the_settings_form_takes_the_arrows_and_enter_saves() {
        let mut s = state();
        s.lang = crate::lang::Lang::Ko;
        run_command(&mut s, "/config");
        assert_eq!(s.config.dir_access, crate::config::DirAccess::Deny, "the default");

        // The cursor opens on the first row, so → toggles directory access.
        press(&mut s, KeyCode::Right);
        assert_eq!(
            s.panel.as_ref().unwrap().form.unwrap().draft.dir_access,
            crate::config::DirAccess::Allow
        );
        // **Nothing has moved outside the draft yet.**
        assert_eq!(s.config.dir_access, crate::config::DirAccess::Deny, "not saved yet");
        assert!(!s.config_out);

        // Down twice to the mode row, then → picks the first mode.
        press(&mut s, KeyCode::Down);
        press(&mut s, KeyCode::Down);
        press(&mut s, KeyCode::Right);
        assert_eq!(s.panel.as_ref().unwrap().form.unwrap().draft.default_mode, Some(Mode::ALL[0]));

        press(&mut s, KeyCode::Enter);
        assert!(s.panel.is_none(), "Enter closes the form");
        assert_eq!(s.config.dir_access, crate::config::DirAccess::Allow);
        assert_eq!(s.config.default_mode, Some(Mode::ALL[0]));
        assert!(s.config_out, "the I/O side still has to save it and tell the gate");
    }

    /// **Esc throws the draft away.** A form you cannot back out of is a form nobody
    /// experiments in.
    #[test]
    fn esc_closes_the_settings_form_and_changes_nothing() {
        let mut s = state();
        s.lang = crate::lang::Lang::Ko;
        let before = s.config;
        run_command(&mut s, "/config");
        press(&mut s, KeyCode::Right);
        press(&mut s, KeyCode::Down);
        press(&mut s, KeyCode::Right);
        press(&mut s, KeyCode::Esc);
        assert!(s.panel.is_none(), "Esc closes the form");
        assert_eq!(s.config, before, "nothing was kept");
        assert_eq!(s.lang, crate::lang::Lang::Ko, "not even the language");
        assert!(!s.config_out, "nothing to save");
    }

    /// Typing must not leak into the message box behind the form, and the form does not
    /// scroll — it is built to fit.
    #[test]
    fn the_settings_form_swallows_everything_else() {
        let mut s = state();
        run_command(&mut s, "/config");
        press(&mut s, KeyCode::Char('x'));
        press(&mut s, KeyCode::Backspace);
        assert_eq!(s.input.len_chars(), 0, "typing leaked into the message box");
        assert!(s.panel.is_some(), "the form stayed open");
        assert_eq!(s.panel.as_ref().unwrap().scroll, 0);
    }

    /// `option value` changes the setting and says so — the panel only shows.
    #[test]
    fn the_config_command_sets_and_reports_settings() {
        let mut s = state();
        s.lang = crate::lang::Lang::Ko;
        run_command(&mut s, "/config dir allow");
        assert_eq!(s.config.dir_access, crate::config::DirAccess::Allow);
        assert!(last_system(&mut s).contains("허용"), "{}", last_system(&mut s));

        run_command(&mut s, "/config mode goal");
        assert_eq!(s.config.default_mode, Some(crate::mode::Mode::Goal));

        run_command(&mut s, "/config mode off");
        assert_eq!(s.config.default_mode, None);
    }

    /// `/config lang` changes the screen language.
    #[test]
    fn the_config_command_changes_the_language() {
        let mut s = state();
        run_command(&mut s, "/config lang en");
        assert_eq!(s.lang, crate::lang::Lang::En);
    }

    /// `/quit` only raises the flag. Quitting is the I/O side's job — a running turn is
    /// stopped there too.
    #[test]
    fn the_quit_command_asks_the_io_side_to_leave() {
        let mut s = state();
        assert!(!s.quitting);
        run_command(&mut s, "/quit");
        assert!(s.quitting);
    }

    /// With nothing changed, say so.
    #[test]
    fn the_changes_list_says_when_nothing_was_touched() {
        let said =
            crate::lang::Lang::Ko.changes_text(&[], std::path::Path::new("/home/ruma/zyris-code"));
        assert!(said.contains("없습니다"), "{said}");
    }

    /// **A created file is marked as such.** Reverting means deleting it, which carries a
    /// different weight.
    #[test]
    fn the_changes_list_shows_counts_and_marks_new_files() {
        let cwd = std::path::Path::new("/home/ruma/zyris-code");
        let said = crate::lang::Lang::Ko.changes_text(
            &[
                crate::undo::Changed {
                    path: cwd.join("src/app.rs"),
                    edits: 3,
                    created: false,
                    added: 42,
                    removed: 7,
                },
                crate::undo::Changed {
                    path: cwd.join("src/enroll.rs"),
                    edits: 1,
                    created: true,
                    added: 90,
                    removed: 0,
                },
            ],
            cwd,
        );
        // Paths are shortened against the working directory — ten absolute paths cannot be
        // told apart by eye.
        assert!(said.contains("`src/app.rs`  +42 −7"), "{said}");
        assert!(said.contains("3번 고침"), "{said}");
        assert!(said.contains("새로 만든 것"), "{said}");
        assert!(!said.contains("/home/ruma"), "an absolute path came out verbatim:\n{said}");
    }

    /// **Typing `/` brings the list up.** Without it there is no way to know what commands
    /// exist.
    #[test]
    fn typing_a_slash_opens_the_command_list() {
        let mut s = state();
        typed(&mut s, "/");
        assert!(s.picker.is_some(), "the list did not come up");
        assert!(matches!(
            s.picker.as_ref().map(|p| &p.level),
            Some(crate::picker::Level::Commands)
        ));
    }

    /// It has to narrow as typing goes on for picking to be worth anything.
    #[test]
    fn typing_narrows_the_command_list() {
        let mut s = state();
        typed(&mut s, "/mo");
        let rows = &s.picker.as_ref().expect("there is no list").rows;
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].label, "/mode");
    }

    /// **Characters are still plain input while the list is up.** If k/j were taken as
    /// movement keys, `/skills` could not be typed.
    #[test]
    fn letters_still_type_while_the_command_list_is_open() {
        let mut s = state();
        typed(&mut s, "/s");
        assert_eq!(
            on_key(&s, key(KeyCode::Char('k'), KeyModifiers::NONE)),
            vec![Action::Insert('k')]
        );
        assert_eq!(
            on_key(&s, key(KeyCode::Char('j'), KeyModifiers::NONE)),
            vec![Action::Insert('j')]
        );
    }

    /// **Typing a path has to make the list go away.** `/home/...` is not a command.
    #[test]
    fn a_path_closes_the_command_list() {
        let mut s = state();
        typed(&mut s, "/home");
        assert!(s.picker.is_none(), "the list is still up on a path");
    }

    /// Once an argument starts, the list has done its job.
    #[test]
    fn the_command_list_closes_once_an_argument_starts() {
        let mut s = state();
        typed(&mut s, "/mode ");
        assert!(s.picker.is_none(), "the list covers the screen while typing an argument");
    }

    /// **A fully typed command must run on the first Enter.** If Enter only ever meant
    /// "pick" because the list is up, typing it to the end and pressing would just rewrite
    /// the same text and do nothing.
    #[test]
    fn a_fully_typed_command_runs_on_the_first_enter() {
        let mut s = state();
        typed(&mut s, "/rules");
        assert!(s.picker.is_some(), "the situation has to be one where the list is up");
        assert_eq!(
            on_key(&s, key(KeyCode::Enter, KeyModifiers::NONE)),
            vec![Action::Submit("/rules".into())]
        );
    }

    /// Something not fully typed is right to pick from the list.
    #[test]
    fn a_half_typed_command_still_picks_from_the_list() {
        let mut s = state();
        typed(&mut s, "/ru");
        assert_eq!(on_key(&s, key(KeyCode::Enter, KeyModifiers::NONE)), vec![Action::PickConfirm]);
    }

    /// Submitting closes the list. Left open it covers the screen while the answer arrives.
    #[test]
    fn submitting_closes_the_command_list() {
        let mut s = state();
        typed(&mut s, "/cwd");
        apply(&mut s, &Action::Submit("/cwd".into()));
        assert!(s.picker.is_none(), "the list is still there");
    }

    /// Erasing it all closes the list too.
    #[test]
    fn erasing_the_slash_closes_the_list() {
        let mut s = state();
        typed(&mut s, "/m");
        apply(&mut s, &Action::Backspace);
        apply(&mut s, &Action::Backspace);
        assert!(s.picker.is_none(), "erased it all, but the list is still there");
    }

    // ── Lists that load off the loop ───────────────────────────────────

    /// **← answers at once.** The list used to be fetched on the draw loop, so between the
    /// press and the server's answer neither keys nor drawing happened — on a big account
    /// that is a window that looks hung.
    #[test]
    fn pressing_left_puts_the_list_up_before_its_rows_arrive() {
        let mut s = state();
        apply(&mut s, &Action::OpenPicker);
        let p = s.picker.as_ref().expect("the list did not open");
        assert!(p.loading, "it must say it is loading: {p:?}");
        assert!(p.rows.is_empty(), "{p:?}");
    }

    fn thread_rows(ids: &[(&str, crate::picker::ThreadStatus)]) -> crate::picker::Picker {
        crate::picker::Picker::sessions(
            "p1".into(),
            "프로젝트".into(),
            ids.iter().map(|(id, st)| ((*id).to_string(), (*id).to_string(), *st)).collect(),
            crate::lang::Lang::Ko,
        )
    }

    /// **A dot that lands late patches its own row.** Deriving each outcome is a request of
    /// its own, so they arrive one at a time — redrawing the whole list per dot would reset
    /// the cursor under whoever is choosing.
    #[test]
    fn a_thread_status_that_lands_late_fills_in_only_its_own_row() {
        use crate::picker::ThreadStatus;
        let mut s = state();
        s.picker = Some(thread_rows(&[("a", ThreadStatus::Unknown), ("b", ThreadStatus::Unknown)]));
        apply(
            &mut s,
            &Action::Frame(Frame::ThreadStatus { id: "b".into(), status: ThreadStatus::Failed }),
        );
        let rows = &s.picker.as_ref().unwrap().rows;
        let at = |id: &str| rows.iter().find(|r| r.id.as_deref() == Some(id)).unwrap().status;
        assert_eq!(at("b"), Some(ThreadStatus::Failed));
        assert_eq!(at("a"), Some(ThreadStatus::Unknown), "an unrelated row moved");
        assert_eq!(s.thread_status.get("b").copied(), Some(ThreadStatus::Failed));
    }

    /// **A running dot is not overwritten by a late outcome.** Running is what is happening
    /// now; the derived one is only how the last turn ended.
    #[test]
    fn a_late_outcome_never_overwrites_a_running_dot() {
        use crate::picker::ThreadStatus;
        let mut s = state();
        s.picker = Some(thread_rows(&[("a", ThreadStatus::Running)]));
        apply(
            &mut s,
            &Action::Frame(Frame::ThreadStatus { id: "a".into(), status: ThreadStatus::Success }),
        );
        let rows = &s.picker.as_ref().unwrap().rows;
        assert_eq!(rows[1].status, Some(ThreadStatus::Running), "{rows:?}");
    }

    /// **A derivation that came back empty leaves a settled dot alone.** It knows less than the
    /// row already does, and writing it back would turn a read thread grey again.
    #[test]
    fn an_empty_derivation_never_greys_out_a_settled_dot() {
        use crate::picker::ThreadStatus;
        let mut s = state();
        s.picker = Some(thread_rows(&[("a", ThreadStatus::Success)]));
        apply(
            &mut s,
            &Action::Frame(Frame::ThreadStatus { id: "a".into(), status: ThreadStatus::Unknown }),
        );
        let rows = &s.picker.as_ref().unwrap().rows;
        assert_eq!(rows[1].status, Some(ThreadStatus::Success), "{rows:?}");
    }

    /// **A refresh never blanks a dot that is already on screen.** It only knows the outcomes
    /// it had cached when it started, and it runs every few seconds — a rebuild that dropped
    /// the rest would make them blink out and back for as long as the derivation took.
    #[test]
    fn a_refresh_keeps_the_dots_that_already_landed() {
        use crate::picker::ThreadStatus;
        let mut s = state();
        s.picker = Some(thread_rows(&[("a", ThreadStatus::Success), ("b", ThreadStatus::Unknown)]));
        apply(
            &mut s,
            &Action::Frame(Frame::Picker {
                picker: thread_rows(&[("a", ThreadStatus::Unknown), ("b", ThreadStatus::Failed)]),
                thread_was_running: None,
            }),
        );
        let rows = &s.picker.as_ref().unwrap().rows;
        let at = |id: &str| rows.iter().find(|r| r.id.as_deref() == Some(id)).unwrap().status;
        assert_eq!(at("a"), Some(ThreadStatus::Success), "a settled dot was blanked");
        assert_eq!(at("b"), Some(ThreadStatus::Failed), "a fresh dot was not taken");
    }

    /// **A list that arrives after the person moved on is dropped.** A slow project list
    /// landing once they are already inside a project would throw them back out.
    #[test]
    fn a_list_that_arrives_too_late_is_dropped() {
        let mut s = state();
        s.picker = Some(thread_rows(&[("a", crate::picker::ThreadStatus::Unknown)]));
        apply(
            &mut s,
            &Action::Frame(Frame::Picker {
                picker: crate::picker::Picker::projects(vec![], crate::lang::Lang::Ko),
                thread_was_running: None,
            }),
        );
        assert!(
            matches!(
                s.picker.as_ref().map(|p| &p.level),
                Some(crate::picker::Level::Sessions { .. })
            ),
            "the thread list was replaced by a stale project list"
        );
    }

    /// **The thread on screen stays until the new one's history lands.** Blanking at the
    /// moment of the click would leave an empty window for however long the fetch takes.
    #[test]
    fn switching_threads_keeps_the_old_one_on_screen_until_the_new_one_arrives() {
        let mut s = state();
        s.timeline.say("앞선 대화");
        s.connected = true;
        s.loading_history = true;
        assert!(s.timeline.items().iter().count() > 0, "it was cleared too early");
        assert_eq!(
            crate::widgets::activity::parts(&s).1,
            s.lang.loading(),
            "the activity line must say what is going on"
        );

        apply(&mut s, &Action::Frame(Frame::History { entries: vec![] }));
        assert!(!s.loading_history);
        assert!(s.timeline.items().is_empty(), "the previous thread was left behind");
    }

    // ── The new-project form

    /// With the form open, characters go to its active field — they must not leak into the
    /// input below.
    #[test]
    fn typing_goes_to_the_form_while_it_is_open() {
        let mut s = state();
        s.new_project = Some(crate::newproject::Form::new());
        apply(&mut s, &Action::Insert('가'));
        apply(&mut s, &Action::FormNext);
        apply(&mut s, &Action::Insert('나'));
        let form = s.new_project.as_ref().unwrap();
        assert_eq!(form.name.text, "가");
        assert_eq!(form.description.text, "나");
        assert!(s.input.text.is_empty(), "it leaked into the input below: {:?}", s.input.text);
    }

    /// Creating. **An empty name is not passed over quietly** — the reason goes on the form.
    #[test]
    fn confirming_without_a_name_says_so() {
        let mut s = state();
        s.new_project = Some(crate::newproject::Form::new());
        apply(&mut s, &Action::FormConfirm);
        let form = s.new_project.as_ref().unwrap();
        assert!(form.error.is_some(), "the name is empty but there is no reason given");
        assert!(s.project_out.is_none(), "must not call the server");
    }

    /// With a name, (name, description) goes to the creating slot — it is not created yet.
    #[test]
    fn confirming_with_a_name_stages_creation() {
        let mut s = state();
        s.new_project = Some(crate::newproject::Form::new());
        for c in "제목".chars() {
            apply(&mut s, &Action::Insert(c));
        }
        apply(&mut s, &Action::FormConfirm);
        assert_eq!(s.project_out, Some(("제목".to_string(), String::new())));
        assert!(s.new_project.is_some(), "the form should remain until it is created");
    }

    /// Esc closes the form — the list stays underneath, so it returns right to that spot.
    #[test]
    fn escaping_closes_the_form_not_the_list() {
        let mut s = state();
        s.picker = Some(crate::picker::Picker::loading_projects());
        s.new_project = Some(crate::newproject::Form::new());
        apply(&mut s, &Action::FormCancel);
        assert!(s.new_project.is_none());
        assert!(s.picker.is_some(), "closing the list too would mean refetching it");
    }

    /// With the form open, keys go to the form.
    #[test]
    fn keys_route_to_the_form_while_it_is_open() {
        let mut s = state();
        s.new_project = Some(crate::newproject::Form::new());
        assert_eq!(on_key(&s, key(KeyCode::Enter, KeyModifiers::NONE)), vec![Action::FormConfirm]);
        assert_eq!(on_key(&s, key(KeyCode::Esc, KeyModifiers::NONE)), vec![Action::FormCancel]);
        assert_eq!(on_key(&s, key(KeyCode::Tab, KeyModifiers::NONE)), vec![Action::FormNext]);
        assert_eq!(on_key(&s, key(KeyCode::BackTab, KeyModifiers::NONE)), vec![Action::FormPrev]);
    }

    fn work_start(seq: i64) -> Action {
        Action::Frame(Frame::Event {
            cursor: seq,
            entry: Some(Entry { id: None, seq, kind: EntryKind::WorkStart(String::new()) }),
            todo: None,
            plan: None,
        })
    }

    /// The fold key Ctrl+O targets — the last card's head.
    fn last_card_key(s: &mut State) -> i64 {
        let item = s
            .timeline
            .items()
            .iter()
            .rev()
            .find(|i| matches!(i, crate::timeline::Item::Work { .. }))
            .expect("no work card");
        item.seq()
    }

    /// The key people press reflexively when the screen breaks. It must get no other meaning.
    #[test]
    fn ctrl_l_asks_for_a_full_repaint() {
        let s = state();
        assert_eq!(
            on_key(&s, key(KeyCode::Char('l'), KeyModifiers::CONTROL)),
            vec![Action::Repaint]
        );
    }

    /// Repainting is the screen's business alone. Touching state would let Ctrl+L change the
    /// work.
    #[test]
    fn repainting_changes_no_state() {
        let mut s = state();
        s.input.insert('가');
        s.view_top = 7;
        apply(&mut s, &Action::Repaint);
        assert_eq!(s.input.text, "가");
        assert_eq!(s.view_top, 7);
    }

    /// A press anywhere starts a drag — blank space included. Only the question screen is
    /// excepted: a click there picks an option instead.
    #[test]
    fn pressing_anywhere_starts_a_drag() {
        let mut s = state();
        apply(&mut s, &Action::Press(5, 3));
        assert_eq!(s.drag, Some(crate::selection::Drag::new((3, 5))));
        assert!(s.dragging, "the drag must be live even over empty cells");
    }

    /// `link_at` returns the URL recorded under a cell in the final composed frame.
    #[test]
    fn link_at_finds_the_url_under_a_cell() {
        let mut s = state();
        s.screen_links =
            vec![ScreenLink { row: 1, start: 5, end: 10, url: "https://example.com/x".into() }];
        assert_eq!(
            s.link_at(2 + 3, 1),
            Some("https://example.com/x".to_string()),
            "first link column"
        );
        assert_eq!(
            s.link_at(2 + 7, 1),
            Some("https://example.com/x".to_string()),
            "last covered column"
        );
        assert_eq!(s.link_at(2 + 8, 1), None, "column past the link's end");
        assert_eq!(s.link_at(2 + 2, 1), None, "column before the link's start");
        assert_eq!(s.link_at(2, 1), None, "offset column maps to no link");
    }

    /// `link_at` returns `None` outside every visible registered link.
    #[test]
    fn link_at_is_none_outside_the_transcript() {
        let mut s = state();
        s.screen_links =
            vec![ScreenLink { row: 0, start: 0, end: 2, url: "https://e.com/".into() }];
        assert_eq!(s.link_at(1, 5), None, "line beyond the transcript");
        assert_eq!(s.link_at(1, 0), Some("https://e.com/".to_string()));
        assert_eq!(s.screen_links.len(), 1);
    }

    /// A Ctrl+click on a link becomes `Action::OpenLink`; a plain press still starts a drag.
    /// This is exercised through `apply` — the mouse-to-action mapping itself is I/O-side.
    #[test]
    fn open_link_is_a_noop_in_apply() {
        let mut s = state();
        apply(&mut s, &Action::OpenLink("https://example.com/".into()));
        assert!(s.drag.is_none(), "opening a link must not start a selection");
        assert!(!s.dragging, "no drag was begun");
        assert!(s.selection.is_none(), "no selection was made");
    }

    /// **`c` in the enrollment window asks for the code**, and nothing else there is bound.
    #[test]
    fn the_enroll_window_copies_its_code_on_a_key() {
        let mut s = state();
        s.enroll = Some(EnrollView {
            code: "ABCD-1234".into(),
            uri: "https://example.com/device".into(),
            expires_at: Instant::now() + Duration::from_secs(60),
            phase: EnrollPhase::Waiting,
        });
        assert_eq!(on_key(&s, key(KeyCode::Char('c'), KeyModifiers::NONE)), vec![Action::CopyCode]);
        assert_eq!(on_key(&s, key(KeyCode::Char('o'), KeyModifiers::NONE)), vec![]);
    }

    /// **A plain click on a link asks for it to be opened**, and starts no selection.
    #[test]
    fn a_click_on_a_link_opens_it() {
        let mut s = state();
        s.screen_links =
            vec![ScreenLink { row: 3, start: 2, end: 9, url: "https://example.com/".into() }];
        apply(&mut s, &Action::Press(4, 3));
        apply(&mut s, &Action::Release);
        assert_eq!(s.link_out.as_deref(), Some("https://example.com/"));
        assert!(s.drag.is_none());
        // A drag across it is a selection, not a click.
        let mut s = state();
        s.screen_links =
            vec![ScreenLink { row: 3, start: 2, end: 9, url: "https://example.com/".into() }];
        apply(&mut s, &Action::Press(4, 3));
        apply(&mut s, &Action::DragTo(8, 3));
        apply(&mut s, &Action::Release);
        assert!(s.link_out.is_none());
    }

    /// **A form does not swallow the pointer**: what it shows can be dragged across and copied.
    #[test]
    fn a_drag_over_a_form_still_selects() {
        let mut s = state();
        s.new_project = Some(crate::newproject::Form::new());
        s.screen = vec!["│ ABCD-1234 │".to_string()];
        apply(&mut s, &Action::Press(2, 0));
        apply(&mut s, &Action::DragTo(10, 0));
        apply(&mut s, &Action::Release);
        assert_eq!(s.selection.as_deref(), Some("ABCD-1234"));
    }

    /// **A double click on a window's row takes the text, not the border around it.**
    #[test]
    fn a_double_click_leaves_the_border_out() {
        let mut s = state();
        s.screen = vec!["      │   ABCD-1234   │".to_string()];
        apply(&mut s, &Action::Press(12, 0));
        apply(&mut s, &Action::Release);
        apply(&mut s, &Action::Press(12, 0));
        assert_eq!(s.selection.as_deref(), Some("ABCD-1234"));
    }

    /// The drag extracts from the last drawn screen, not from the conversation alone — the
    /// enrollment code and the status line are selectable too.
    #[test]
    fn dragging_extracts_what_is_on_the_screen() {
        let mut s = state();
        s.screen =
            vec!["first row".to_string(), "second row".to_string(), "세 번째 줄".to_string()];
        apply(&mut s, &Action::Press(0, 0));
        apply(&mut s, &Action::DragTo(4, 2));
        // Read when the button comes up, not on every sample of the motion.
        apply(&mut s, &Action::Release);
        assert_eq!(s.selection.as_deref(), Some("first row\nsecond row\n세 번"));
    }

    /// A drag that covers only blank space selects nothing — the range exists, the text is empty.
    #[test]
    fn dragging_blank_space_selects_nothing() {
        let mut s = state();
        s.screen = vec!["     ".to_string(), "     ".to_string()];
        apply(&mut s, &Action::Press(0, 0));
        apply(&mut s, &Action::DragTo(4, 1));
        assert_eq!(s.selection, None);
    }

    /// A click on empty space folds nothing and leaves no range behind.
    #[test]
    fn clicking_blank_space_does_nothing() {
        let mut s = state();
        apply(&mut s, &Action::Press(30, 12));
        apply(&mut s, &Action::Release);
        assert!(s.drag.is_none());
        assert!(s.selection.is_none());
    }

    /// A click on a work card header still folds it. The drag is in screen coordinates now,
    /// so the row is mapped back to a transcript content row on release.
    #[test]
    fn clicking_a_card_header_folds_it() {
        let mut s = state();
        s.view_origin = (0, 0);
        s.view_top = 0;
        s.view_height = 10;
        s.view_cards.insert(2, 5);
        apply(&mut s, &Action::Press(1, 2));
        apply(&mut s, &Action::Release);
        assert_eq!(s.folds.get(&5).map(|f| f.open), Some(true));
    }

    /// **Closing a card forgets what was opened inside it.** Every foldable node lives in one flat
    /// map keyed by seq, so a tool row opened inside a card kept its entry when the card was shut —
    /// and opening the card again spilled that tool's output back out, long after anyone had asked
    /// for it (reported 2026-08-18). Closing something is how a person says they are done with it.
    #[test]
    fn closing_a_card_forgets_what_was_open_inside_it() {
        let mut s = state();
        apply(&mut s, &work_start(1));
        apply(
            &mut s,
            &Action::Frame(Frame::Event {
                cursor: 2,
                entry: Some(Entry {
                    id: None,
                    seq: 2,
                    kind: EntryKind::Tool {
                        name: "read".into(),
                        action: "src/app.rs".into(),
                        state: crate::tool_view::ToolState::Ok,
                        detail: crate::tool_view::Detail::Body {
                            label: "src/app.rs".into(),
                            text: "what it said".into(),
                        },
                    },
                }),
                todo: None,
                plan: None,
            }),
        );

        // Open the card, then the tool inside it.
        s.flip_fold(1);
        s.flip_fold(2);
        assert_eq!(s.folds.get(&2).map(|f| f.open), Some(true), "the tool never opened");

        // Close the card. **What was inside goes the same moment** — closing snaps shut (the
        // fade-out was what smeared a fade across the whole screen), so the children are forgotten
        // here and now, not at the end of a fade that no longer exists.
        s.flip_fold(1);
        assert_eq!(s.folds.get(&2), None, "the tool kept its own state past the card closing",);

        // So opening the card again shows the tool shut, the way it starts out.
        s.flip_fold(1);
        assert_eq!(
            s.folds.get(&2).map(|f| f.open),
            None,
            "reopening the card brought the tool back open",
        );
    }

    /// **Both ways move, but only one way ends with a fade.** Opening a fold starts its body
    /// arriving; closing snaps shut, so the frame loop stops drawing the moment it flips. The
    /// frame loop keeps drawing while anything is fading, so a fade that never finished would
    /// hold an idle screen redrawing for ever.
    #[test]
    fn opening_a_fold_starts_it_arriving_and_closing_snaps_it_shut() {
        let mut s = state();
        apply(&mut s, &work_start(1));

        s.flip_fold(1);
        assert!(s.opening(), "opening said nothing was arriving");
        assert!(s.fading_in().contains_key(&1), "the body it revealed is not fading in");

        // Closing does not fade — it is done, so nothing is arriving and nothing is drawn for it.
        s.flip_fold(1);
        assert!(!s.opening(), "closing should not keep the screen redrawing");
        assert!(s.fading_in().is_empty(), "closing should not fade the body on its way out");

        // Opening again is the one that fades, and it is over once the fade has run.
        s.flip_fold(1);
        assert!(s.opening(), "reopening said nothing was arriving");
        s.opened_at.insert(1, Fade { at: Instant::now() - FADE_IN });
        s.settle_folds();
        assert!(!s.opening(), "the arrival left the screen redrawing after it ended");
        assert!(s.fading_in().is_empty());
    }

    /// And it finishes by itself, so the screen goes back to being drawn only when it changes.
    #[test]
    fn an_arrival_ends_on_its_own() {
        let mut s = state();
        apply(&mut s, &work_start(1));
        s.flip_fold(1);
        let long_ago = Instant::now() - FADE_IN - Duration::from_millis(1);
        s.opened_at.insert(1, Fade { at: long_ago });
        assert!(!s.opening(), "the fade never ended");
        assert!(s.fading_in().is_empty(), "a finished fade is still being applied");
    }

    /// **A highlight in the conversation rides along with it.** Scrolling moves the text and the
    /// colour the same distance, so the selection stays on the words it was drawn around. It used
    /// to be dropped outright, and one notch of the wheel looked like the selection had been
    /// lost — copied text and all, though the copy had already been made.
    #[test]
    fn scrolling_carries_the_highlight_with_the_text() {
        let mut s = scrollable();
        apply(&mut s, &Action::Press(0, 1));
        apply(&mut s, &Action::DragTo(5, 3));
        apply(&mut s, &Action::Wheel(-1));
        assert!(s.drag.is_some(), "one notch of the wheel threw the selection away");
    }

    /// **What the conversation cannot carry, it lets go of.** Below it are the activity line, the
    /// input and the bars, and those do not scroll — half a highlight sliding out from under the
    /// other half reads as the screen being broken, which is worse than losing the colour.
    #[test]
    fn a_highlight_that_reaches_past_the_conversation_goes_when_it_scrolls() {
        let mut s = scrollable();
        apply(&mut s, &Action::Press(0, 1));
        // Past `view_height`: onto the input line.
        apply(&mut s, &Action::DragTo(5, 12));
        // **Let go of it first.** A finished highlight is carried as one piece, which is what it
        // cannot survive here; one still being made has its far end pinned to the pointer instead
        // and is kept — see the test below.
        apply(&mut s, &Action::Release);
        apply(&mut s, &Action::Wheel(-1));
        assert!(s.drag.is_none(), "it was left to slide over rows that never move");
    }

    /// **Scrolling with the button still down extends the selection; it does not slide it.** The
    /// anchor is on a word and goes where that word goes, while the far end is under a pointer that
    /// did not move and stays on its cell. Carrying both — right once the button is up — moved the
    /// whole highlight away from the pointer, so scrolling to reach further took in nothing new
    /// (reported 2026-08-18).
    #[test]
    fn scrolling_mid_drag_moves_the_anchor_and_leaves_the_pointer_end_alone() {
        let mut s = scrollable();
        s.view_top = 50;
        apply(&mut s, &Action::Press(0, 4));
        assert_eq!(s.drag_anchor, Some(54), "the anchor did not remember its line");
        apply(&mut s, &Action::DragTo(5, 2));

        // Three lines' worth of scrolling up: the text — and the word the drag was started on —
        // moves three rows down the screen. The pointer has not moved.
        s.view_top = 47;
        s.reanchor_drag();

        let drag = s.drag.expect("a drag being made is never let go of");
        assert_eq!(drag.from.0, 7, "the anchor did not travel with the text it was put on");
        assert_eq!(drag.to, (2, 5), "the end under the pointer moved away from the pointer");
        assert_eq!(s.drag_top, 47, "the travel was counted twice — once here and once when drawn");
    }

    /// The anchor is held at the edge while its line is off-screen, but the line itself is what is
    /// remembered — so scrolling back puts it where it was rather than where it was clamped.
    #[test]
    fn an_anchor_scrolled_out_of_sight_comes_back_to_the_line_it_was_put_on() {
        let mut s = scrollable();
        s.view_top = 50;
        apply(&mut s, &Action::Press(0, 4));
        apply(&mut s, &Action::DragTo(5, 2));

        // Far enough that the anchor's line is above the top of the conversation.
        s.view_top = 80;
        s.reanchor_drag();
        assert_eq!(s.drag.expect("still being made").from.0, 0, "it was not held at the edge");

        s.view_top = 50;
        s.reanchor_drag();
        assert_eq!(
            s.drag.expect("still being made").from,
            (4, 0),
            "clamping it to the edge lost which line it was on",
        );
    }

    /// A drag reaching onto the input line survives scrolling **while it is being made** — dragging
    /// out past the edge and then scrolling is how a selection longer than the screen is made, and
    /// the far end cannot slide out from under the anchor because it is pinned to the pointer.
    #[test]
    fn a_drag_still_being_made_survives_scrolling_even_when_it_reaches_the_bars() {
        let mut s = scrollable();
        s.view_top = 50;
        apply(&mut s, &Action::Press(0, 1));
        apply(&mut s, &Action::DragTo(5, 12));
        apply(&mut s, &Action::Wheel(-1));
        assert!(s.drag.is_some(), "scrolling to reach further threw the selection away");
    }

    /// Where the conversation stood is written down when the drag begins, because that is what
    /// the distance is measured from. Without it there is nothing to compare and the highlight
    /// is drawn where the text used to be.
    #[test]
    fn a_drag_remembers_where_the_conversation_stood() {
        let mut s = scrollable();
        s.view_top = 42;
        apply(&mut s, &Action::Press(0, 1));
        assert_eq!(s.drag_top, 42);
    }

    /// PageUp/PageDown scroll the conversation by a page — the keyboard path that still
    /// works where the wheel does not (mobile SSH, tmux without mouse).
    #[test]
    fn page_keys_scroll_the_transcript() {
        let mut s = state();
        s.view_total = 100;
        s.view_height = 10;
        s.scroll.on_content(100, 10);
        for a in on_key(&s, key(KeyCode::PageUp, KeyModifiers::NONE)) {
            apply(&mut s, &a);
        }
        assert_eq!(s.scroll.top, 80, "one page up");
        for a in on_key(&s, key(KeyCode::PageDown, KeyModifiers::NONE)) {
            apply(&mut s, &a);
        }
        assert_eq!(s.scroll.top, 90, "one page down lands at the bottom");
    }

    /// Page-scrolling follows the same rule as the wheel — it is the same conversation moving.
    #[test]
    fn page_scrolling_treats_the_highlight_the_same_way() {
        let mut inside = scrollable();
        apply(&mut inside, &Action::Press(0, 1));
        apply(&mut inside, &Action::DragTo(5, 3));
        apply(&mut inside, &Action::Page(1));
        assert!(inside.drag.is_some(), "a page threw away what a notch keeps");

        // Reaching onto the input line and **let go of**, so it is carried as one piece and
        // cannot be. Still being made, a page keeps it for the same reason a notch does.
        let mut over = scrollable();
        apply(&mut over, &Action::Press(0, 1));
        apply(&mut over, &Action::DragTo(5, 12));
        apply(&mut over, &Action::Release);
        apply(&mut over, &Action::Page(1));
        assert!(over.drag.is_none());

        let mut held = scrollable();
        apply(&mut held, &Action::Press(0, 1));
        apply(&mut held, &Action::DragTo(5, 12));
        apply(&mut held, &Action::Page(1));
        assert!(held.drag.is_some(), "a page threw away a selection still being made");
    }

    /// The title is written by the server — text we did not write. A control character mixed
    /// in cuts the OSC short there and dumps the rest onto the screen as literal text.
    #[test]
    fn a_title_cannot_break_out_of_the_escape_sequence() {
        let out = title_for_osc("깨\u{7}뜨리\u{1b}기\n다음 줄");
        assert_eq!(out, "깨뜨리기다음 줄");
        assert!(!out.chars().any(char::is_control));
    }

    /// A very long title is cut short. Terminals differ in the length they accept.
    #[test]
    fn a_very_long_title_is_cut_short() {
        assert_eq!(title_for_osc(&"가".repeat(500)).chars().count(), 120);
    }

    #[test]
    fn enter_submits_the_typed_text() {
        let mut s = state();
        for c in "안녕".chars() {
            apply(&mut s, &Action::Insert(c));
        }
        let actions = on_key(&s, key(KeyCode::Enter, KeyModifiers::NONE));
        assert_eq!(actions, vec![Action::Submit("안녕".into())]);
    }

    #[test]
    fn enter_on_an_empty_input_does_nothing() {
        let s = state();
        assert!(on_key(&s, key(KeyCode::Enter, KeyModifiers::NONE)).is_empty());
    }

    /// **Reasoning is hidden from the start.** A pile of thinking must not push out the
    /// screen someone came to for the answer.
    #[test]
    fn a_work_card_starts_folded_and_stays_that_way_while_reasoning_streams() {
        let mut s = state();
        apply(&mut s, &work_start(1));
        assert!(!s.folds[&1].open, "it should be folded from the start");
        apply(
            &mut s,
            &Action::Frame(Frame::Delta { kind: ZDeltaKind::Reasoning, text: "생각 중".into() }),
        );
        assert!(!s.folds[&1].open, "streaming reasoning must not unfold it on its own");
    }

    /// **Nor does it fold on its own.** The screen must not move by itself while it is
    /// unfolded and being read.
    #[test]
    fn an_opened_card_is_never_folded_behind_the_users_back() {
        let mut s = state();
        apply(&mut s, &work_start(1));
        apply(
            &mut s,
            &Action::Frame(Frame::Delta { kind: ZDeltaKind::Reasoning, text: "생각".into() }),
        );
        apply(&mut s, &Action::ToggleFold);
        let key = last_card_key(&mut s);
        assert!(s.folds[&key].open, "one Ctrl+O unfolds the card");
        assert!(s.folds[&key].user_touched, "a manual toggle is remembered");

        for kind in [ZDeltaKind::Reasoning, ZDeltaKind::Assistant] {
            apply(&mut s, &Action::Frame(Frame::Delta { kind, text: "무언가".into() }));
        }
        assert!(s.folds[&key].open, "a delta folded a card the person opened");
    }

    #[test]
    fn ctrl_o_toggles_the_latest_card() {
        let mut s = state();
        apply(&mut s, &work_start(1));
        let actions = on_key(&s, key(KeyCode::Char('o'), KeyModifiers::CONTROL));
        assert_eq!(actions, vec![Action::ToggleFold]);
    }

    /// One `todo_add`, as it actually arrives — a `tool_call` event off the wire.
    fn todo_added(seq: i64, id: &str, content: &str) -> Action {
        let payload = serde_json::json!({
            "name": "todo_add",
            "arguments": {"content": content},
            "result": {"id": id, "content": content, "status": "pending"},
        });
        let event = zyris_attacca::ZSessionEvent {
            id: None,
            seq,
            cursor: seq,
            kind: "tool_call".into(),
            payload,
            created_at: None,
        };
        Action::Frame(Frame::Event {
            cursor: seq,
            entry: crate::event::entry_from(&event),
            todo: crate::todos::change_from(&event),
            plan: None,
        })
    }

    /// **The whole path, from the event to the list.** `todos.rs` being right is no use if the
    /// frame does not carry the change or `apply` drops it on the floor.
    #[test]
    fn a_todo_tool_call_lands_on_the_sessions_plan() {
        let mut s = state();
        apply(&mut s, &todo_added(1, "t1", "테스트 고치기"));
        assert_eq!(s.todos.items().len(), 1, "{:?}", s.todos.items());
        assert_eq!(s.todos.items()[0].title, "테스트 고치기");
        assert_eq!(s.todos.counts(), (0, 1));
    }

    /// **The plan belongs to the session.** Opening another thread must not leave the one just
    /// left showing its tasks — the same reason the timeline is torn down here.
    #[test]
    fn opening_another_thread_leaves_its_plan_behind() {
        let mut s = state();
        apply(&mut s, &todo_added(1, "t1", "앞 쓰레드의 할 일"));
        apply(&mut s, &Action::Frame(Frame::History { entries: vec![] }));
        assert!(s.todos.is_empty(), "{:?}", s.todos.items());
    }

    /// **A click on the sidebar's blank space does nothing to the conversation beside it**
    /// (reported 2026-12-05): it folded the row at the same height.
    #[test]
    fn a_click_on_the_sidebar_is_not_a_click_on_the_conversation() {
        let mut s = state();
        s.sidebar_area = Some(ratatui::layout::Rect { x: 80, y: 0, width: 33, height: 20 });
        s.timeline.upsert(crate::event::Entry {
            id: None,
            seq: 1,
            kind: crate::event::EntryKind::Agent("hello".into()),
        });
        let before = s.folds.clone();
        apply(&mut s, &Action::Press(90, 3));
        apply(&mut s, &Action::Release);
        assert_eq!(s.folds, before, "a fold moved");
        assert!(s.drag.is_none());
    }

    /// The position for resuming must not be lost.
    #[test]
    fn the_last_cursor_is_remembered_for_resume() {
        let mut s = state();
        apply(
            &mut s,
            &Action::Frame(Frame::Event { cursor: 42, entry: None, todo: None, plan: None }),
        );
        assert_eq!(s.last_cursor, Some(42));
    }

    /// **A pull request that landed is let go, and does not come back.** The poll knows nothing
    /// about what the screen has finished with, so without the filtering here the next answer
    /// half a minute later would put the same merged request straight back on the row — for
    /// ever, since it stays merged.
    #[test]
    fn a_merged_pull_request_goes_and_stays_gone() {
        let landed = crate::repo::Pull {
            number: 53,
            added: 118,
            removed: 30,
            merged: true,
            ..Default::default()
        };
        let mut s = state();
        apply(&mut s, &Action::Frame(Frame::Pull(Some(landed.clone()))));
        assert_eq!(s.pull.as_ref().map(|p| p.number), Some(53), "it has to be seen first");

        apply(&mut s, &Action::Frame(Frame::PullGone(53)));
        assert!(s.pull.is_none(), "it did not go");

        apply(&mut s, &Action::Frame(Frame::Pull(Some(landed))));
        assert!(s.pull.is_none(), "the next poll put it back");

        // **A different pull request is a different thing.** Reusing the branch opens a new one,
        // and that one has not had its moment.
        let next = crate::repo::Pull { number: 54, ..Default::default() };
        apply(&mut s, &Action::Frame(Frame::Pull(Some(next))));
        assert_eq!(s.pull.as_ref().map(|p| p.number), Some(54));
    }

    /// **The countdown names the request it was started for.** By the time it fires the poll may
    /// have moved on, and clearing whatever happens to be there would take a live pull request
    /// off the row.
    #[test]
    fn a_countdown_that_fires_late_only_clears_what_it_was_about() {
        let mut s = state();
        apply(
            &mut s,
            &Action::Frame(Frame::Pull(Some(crate::repo::Pull {
                number: 54,
                ..Default::default()
            }))),
        );
        apply(&mut s, &Action::Frame(Frame::PullGone(53)));
        assert_eq!(s.pull.as_ref().map(|p| p.number), Some(54), "#54 was cleared by #53's timer");
    }

    /// **Closing is instant; opening is the only thing that fades.** A fade-out used to keep the
    /// node laid out while its body left, and that was the version that smeared a fade over the
    /// whole screen — drawing lines the layout had dropped and putting them back. Closing now just
    /// snaps shut: the fold flips, nothing is drawn for it, and the screen goes quiet at once.
    /// Opening a fold at the bottom lets go of the bottom, so the clicked line stays where it was
    /// and the body opens below it.
    #[test]
    fn opening_a_fold_keeps_the_view_where_it_is() {
        let mut s = state();
        s.scroll.on_content(100, 10);
        let top = s.scroll.top;
        s.view_open.insert(7, false);
        s.flip_fold(7);
        assert!(!s.scroll.stick, "the view still follows the bottom");
        s.scroll.on_content(140, 10);
        assert_eq!(s.scroll.top, top, "opening slid the view");
    }

    #[test]
    fn closing_a_fold_snaps_it_shut_without_a_fade() {
        let mut s = state();
        s.view_open.insert(7, true);
        s.flip_fold(7);

        let fold = s.folds[&7];
        assert!(!fold.open, "the fold itself is shut ‒ a second click has to reopen it");
        assert!(!s.view_open[&7]);
        // Nothing is on its way out and nothing is arriving — the frame loop can go quiet.
        assert!(!s.opening(), "closing left the screen redrawing for a body nobody can see");
        assert!(s.fading_in().is_empty(), "closing started a fade");
        assert!(!s.settle_folds(), "there was nothing to settle");

        // Reopening is the one that fades, and it ends by itself.
        s.flip_fold(7);
        assert!(s.opening(), "reopening did not fade in");
        assert!(s.fading_in().contains_key(&7), "the reveal is not fading");
        s.opened_at.insert(7, Fade { at: Instant::now() - FADE_IN });
        assert!(s.settle_folds(), "the reveal had run and nothing happened");
        assert!(!s.opening(), "and the screen goes quiet again");
    }

    /// Opening is a journey that ends by itself.
    #[test]
    fn opening_a_fold_arrives_rather_than_appearing() {
        let mut s = state();
        s.view_open.insert(7, false);
        s.flip_fold(7);
        assert!(s.folds[&7].open);
        let amount = s.fading_in().get(&7).copied().expect("it is fading");
        assert!(amount > 0.5, "a reveal just begun should still be near the background: {amount}");
    }

    /// **A plan opens the panel, and deciding it closes the panel.** There
    /// is no approve call in the protocol: attacca reads the message following an open
    /// `submit_plan` as the decision, so sending is approving.
    #[test]
    fn a_submitted_plan_can_be_approved() {
        let mut s = state();

        let plan = crate::plan::Submitted {
            seq: 5,
            markdown: "# Plan

- step one"
                .into(),
            decided: false,
        };
        apply(
            &mut s,
            &Action::Frame(Frame::Event {
                cursor: 5,
                entry: None,
                todo: None,
                plan: Some(Box::new(plan)),
            }),
        );
        assert_eq!(s.plan.as_ref().map(|p| p.seq), Some(5), "the plan never reached the screen");

        // The plan starts folded: the first Enter opens it and approves nothing.
        assert_eq!(on_key(&s, key(KeyCode::Enter, KeyModifiers::NONE)), vec![Action::TogglePlan]);
        apply(&mut s, &Action::TogglePlan);

        // Enter on an empty draft, once it is open, is what sends the approval.
        let keys = on_key(&s, key(KeyCode::Enter, KeyModifiers::NONE));
        let Some(Action::Submit(said)) = keys.first() else {
            panic!("Enter did not approve: {keys:?}")
        };
        assert_eq!(said, s.lang.plan_approved());

        apply(&mut s, &Action::Submit(said.clone()));
        assert!(s.plan.is_none(), "the panel stayed up after it was decided");
    }

    /// **A revised plan comes back up.** The agent submitting again is how the loop goes round.
    #[test]
    fn a_revised_plan_has_to_be_agreed_all_over_again() {
        let mut s = state();

        let plan = crate::plan::Submitted { seq: 9, markdown: "# v2".into(), decided: false };
        apply(
            &mut s,
            &Action::Frame(Frame::Event {
                cursor: 9,
                entry: None,
                todo: None,
                plan: Some(Box::new(plan)),
            }),
        );
        assert_eq!(s.plan.as_ref().map(|p| p.seq), Some(9));

        // Ctrl+P is what reads the whole of it.
        assert_eq!(
            on_key(&s, key(KeyCode::Char('p'), KeyModifiers::CONTROL)),
            vec![Action::TogglePlan],
        );
        apply(&mut s, &Action::TogglePlan);
        assert!(s.plan.as_ref().is_some_and(|p| p.open));
    }

    /// **A decided plan takes the panel away rather than leaving it to be approved twice.** The
    /// event is updated in place when the wait ends, so this is how a decision made elsewhere —
    /// or in an earlier run of this app — reaches the screen.
    #[test]
    fn a_plan_already_decided_never_opens_the_panel() {
        let mut s = state();
        let settled = crate::plan::Submitted { seq: 5, markdown: "# Plan".into(), decided: true };
        apply(
            &mut s,
            &Action::Frame(Frame::Event {
                cursor: 5,
                entry: None,
                todo: None,
                plan: Some(Box::new(settled.clone())),
            }),
        );
        assert!(s.plan.is_none());

        // And one that opened closes when its own decision lands.
        let open = crate::plan::Submitted { decided: false, ..settled.clone() };
        apply(
            &mut s,
            &Action::Frame(Frame::Event {
                cursor: 5,
                entry: None,
                todo: None,
                plan: Some(Box::new(open)),
            }),
        );
        assert!(s.plan.is_some());
        apply(
            &mut s,
            &Action::Frame(Frame::Event {
                cursor: 6,
                entry: None,
                todo: None,
                plan: Some(Box::new(settled)),
            }),
        );
        assert!(s.plan.is_none(), "the panel stayed up on a plan that was already decided");
    }

    /// **A frame from a stale session must not reach the screen.** Leave work running and
    /// switch to another session, and the previous session's turn keeps running on the
    /// server with its stream still sending — a tag differing from the current session is
    /// dropped. Anything from off-screen (tools, the bridge) always passes.
    #[test]
    fn a_frame_from_a_stale_session_is_dropped() {
        // What came from off-screen (None) passes regardless of the session.
        assert!(frame_is_current(&None, Some("현재"), 1));
        assert!(frame_is_current(&None, None, 1));
        // A frame from its own session passes.
        assert!(frame_is_current(&Some(Origin::asked("a")), Some("a"), 1));
        // **A frame from a stale session is dropped** — the previous session's messages must
        // not keep coming up after switching the screen.
        assert!(!frame_is_current(&Some(Origin::asked("옛 세션")), Some("새 세션"), 1));
        // A stream frame arriving while there is no session yet is stale too.
        assert!(!frame_is_current(&Some(Origin::asked("어떤 세션")), None, 1));
    }

    /// **A second stream on the same session is the one that doubled the words.**
    ///
    /// `turn_events` is a subscription that never ends on its own, and this app opened one on
    /// every message and every switch, closing none. Two of them hand over the same `Delta`, and
    /// `push_delta` appends — so a session talked to five times streamed its answer five times
    /// over, interleaved. Aborting the old task stops it sending more; this drops what it had
    /// already queued.
    #[test]
    fn a_frame_from_an_abandoned_stream_of_the_same_session_is_dropped() {
        let live = |gen| Some(Origin { session: "a".into(), stream: Some(gen) });
        assert!(frame_is_current(&live(2), Some("a"), 2), "the live stream must pass");
        assert!(!frame_is_current(&live(1), Some("a"), 2), "the abandoned one must not");
        // A one-shot answer (history, a title) carries no stream number and is not affected —
        // nothing about it can pile up.
        assert!(frame_is_current(&Some(Origin::asked("a")), Some("a"), 2));
    }

    /// **Leaving a session abandons its stream then and there**, so the next opening gets a
    /// number of its own and anything still queued from the old one is stale.
    #[test]
    fn leaving_a_session_gives_up_its_stream() {
        let mut s = crate::conn::Session::new();
        let first = s.next_stream();
        s.switch_to("a".into(), None);
        assert_ne!(s.stream_gen(), first, "switching must abandon the stream");
        let after_switch = s.stream_gen();
        s.stage_new_default();
        assert_ne!(s.stream_gen(), after_switch, "staging a new one must too");
    }

    /// The wheel moves against the viewport size as last drawn — apply has to stay pure so it
    /// cannot know the size itself and reads what the widget wrote down.
    #[test]
    fn the_wheel_uses_the_last_drawn_viewport() {
        let mut s = state();
        s.view_total = 100;
        s.view_height = 10;
        s.scroll.on_content(100, 10);
        apply(&mut s, &Action::Wheel(1));
        assert_eq!(s.scroll.top, 87);
    }

    /// **Ctrl+C over a selection copies, again and again, until the highlight goes.** A terminal without the kitty protocol sends `Ctrl+Shift+C` as this
    /// very key, which is how reaching for the terminal's copy closed the window (issue #55).
    #[test]
    fn ctrl_c_copies_a_selection_before_it_quits() {
        let mut s = state();
        s.selection = Some("고른 것".into());
        s.running = true;
        let c = key(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(on_key(&s, c), vec![Action::Copy]);
        apply(&mut s, &Action::Copy);
        assert!(!s.quit_pending(), "a copy counted towards the quit");
        // **The highlight stays**, so a second Ctrl+C copies again rather than wiping a draft.
        assert_eq!(on_key(&s, c), vec![Action::Copy]);
        apply(&mut s, &Action::ClearSelection);
        assert_eq!(on_key(&s, c), vec![Action::ArmQuit]);
    }

    /// **A message on its way says so under it until its turn answers** (user decision,
    /// 2026-12-05): the server's copy of the message is not an answer, the agent thinking is; a
    /// send that failed takes it down too.
    #[test]
    fn a_message_on_its_way_says_so_until_its_turn_answers() {
        let mut s = state();
        s.connected = true;
        apply(&mut s, &Action::Submit("hello".into()));
        let pending = |s: &mut State| {
            s.timeline.items().iter().any(|i| matches!(i, crate::timeline::Item::Pending { .. }))
        };
        assert!(pending(&mut s), "{:?}", s.timeline.items());
        let event = |seq, kind| Frame::Event {
            cursor: seq,
            entry: Some(crate::event::Entry { id: None, seq, kind }),
            todo: None,
            plan: None,
        };
        apply(&mut s, &Action::Frame(event(1, crate::event::EntryKind::User("hello".into()))));
        assert!(pending(&mut s), "the message's own copy is not an answer");
        let thinking = crate::event::EntryKind::Thinking { title: None, text: "hm".into() };
        apply(&mut s, &Action::Frame(event(2, thinking)));
        assert!(!pending(&mut s));

        apply(&mut s, &Action::Submit("again".into()));
        s.unsend("again", "down".into());
        assert!(!pending(&mut s), "a failed send left it up");
    }

    /// **"Preparing" for a new conversation, "sending" for an open one, until the agent is seen
    /// reasoning** (user decision, 2026-12-06). The first reasoning streams as a delta, not an
    /// event, and the card above the row is still the live one; a turn that ends takes what
    /// streamed with it.
    #[test]
    fn the_sending_row_says_which_wait_it_is_and_goes_with_the_first_reasoning() {
        use crate::timeline::Item;
        let text = |s: &mut State| {
            s.timeline.items().iter().find_map(|i| match i {
                Item::Pending { text, .. } => Some(text.clone()),
                _ => None,
            })
        };
        let mut s = state();
        s.lang = crate::lang::Lang::Ko;
        s.connected = true;
        apply(&mut s, &Action::Submit("hello".into()));
        assert_eq!(text(&mut s).as_deref(), Some("세션 준비 중…"));

        let mut s = state();
        s.lang = crate::lang::Lang::Ko;
        s.connected = true;
        s.session_id = Some("s1".into());
        apply(&mut s, &Action::Submit("hello".into()));
        assert_eq!(text(&mut s).as_deref(), Some("메시지 전송 중…"));
        apply(&mut s, &Action::Frame(Frame::Status { running: true }));
        assert!(text(&mut s).is_some(), "running is not the agent answering");
        apply(
            &mut s,
            &Action::Frame(Frame::Delta { kind: ZDeltaKind::Reasoning, text: "hm".into() }),
        );
        assert_eq!(text(&mut s), None);

        // The turn ends with that reasoning never gone durable: nothing is left under it.
        apply(&mut s, &Action::Frame(Frame::Status { running: false }));
        assert!(
            !s.timeline.items().iter().any(|i| matches!(i, Item::Work { .. })),
            "{:?}",
            s.timeline.items()
        );
    }

    /// **A highlight on screen means Ctrl+C copies, even when the words under it were lost**
    /// (reported 2026-12-05): a redraw that read only blanks under it left `selection` empty, and
    /// the draft was wiped while the highlight stayed.
    #[test]
    fn ctrl_c_over_a_visible_highlight_never_wipes_the_draft() {
        let mut s = state();
        s.input.insert_str("반쯤 쓴 말");
        s.drag = Some(crate::selection::Drag { from: (2, 0), to: (3, 10) });
        s.selection = None;
        let c = key(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(on_key(&s, c), vec![Action::Copy]);
        apply(&mut s, &Action::Copy);
        assert_eq!(s.input.text, "반쯤 쓴 말");
        assert_eq!(on_key(&s, c), vec![Action::Copy], "the highlight is still up");
        // A click is not a highlight.
        s.drag = Some(crate::selection::Drag { from: (2, 4), to: (2, 4) });
        assert_eq!(on_key(&s, c), vec![Action::ClearDraft]);
    }

    /// **Ctrl+C over a typed draft wipes it** (user decision, 2026-12-05); a selection still
    /// copies first, and with nothing typed the next press is the quit.
    #[test]
    fn ctrl_c_wipes_a_draft_before_it_quits() {
        let mut s = state();
        s.input.insert_str("반쯤 쓴 말");
        let c = key(KeyCode::Char('c'), KeyModifiers::CONTROL);
        s.selection = Some("고른 것".into());
        assert_eq!(on_key(&s, c), vec![Action::Copy], "a selection copies first");
        s.selection = None;
        assert_eq!(on_key(&s, c), vec![Action::ClearDraft]);
        apply(&mut s, &Action::ClearDraft);
        assert!(s.input.text.is_empty(), "the draft survived");
        assert_eq!(on_key(&s, c), vec![Action::ArmQuit]);
    }

    /// **A picture goes into the draft as a marker** and waits for the message that holds it; one
    /// too big for the gateway is refused out loud, not dropped.
    #[test]
    fn a_pasted_picture_is_a_marker_in_the_draft() {
        let mut s = state();
        s.lang = crate::lang::Lang::En;
        let image = |len: usize| crate::pasted::Image {
            name: "shot.png".into(),
            media_type: "image/png".into(),
            bytes: vec![0; len],
        };
        s.input.insert_str("see ");
        apply(&mut s, &Action::AttachImage(image(3)));
        apply(&mut s, &Action::AttachImage(image(3)));
        assert_eq!(s.input.text, "see [Image #1][Image #2]");
        assert_eq!(s.images.len(), 2);
        assert_eq!(crate::pasted::datums(&s.images, "see [Image #2]").len(), 1);

        apply(&mut s, &Action::AttachImage(image(zyris::INLINE_BLOB_MAX + 1)));
        assert_eq!(s.images.len(), 2, "an oversized picture was kept");
        assert!(!s.input.text.contains("#3"), "{}", s.input.text);
    }

    /// **Ctrl+Shift+C never quits**, selection or not, behind any window, and in either case the
    /// Windows console may report its letter in.
    #[test]
    fn ctrl_shift_c_is_copy_and_never_the_quit() {
        let mut s = state();
        let both = KeyModifiers::CONTROL | KeyModifiers::SHIFT;
        for code in [KeyCode::Char('c'), KeyCode::Char('C')] {
            assert_eq!(on_key(&s, key(code, both)), vec![Action::Copy]);
        }
        apply(&mut s, &Action::ArmQuit);
        assert_eq!(on_key(&s, key(KeyCode::Char('c'), both)), vec![Action::Copy]);
        apply(&mut s, &Action::Copy);
        assert!(!s.quit_pending(), "the armed quit survived another key");
    }

    /// **Caps Lock does not take the Ctrl keys away.** The Windows console reports the letter
    /// upper-cased with only Ctrl held, and that matched no arm at all.
    #[test]
    fn a_ctrl_chord_is_read_whatever_case_its_letter_came_in() {
        let s = state();
        let caps = |c| on_key(&s, key(KeyCode::Char(c), KeyModifiers::CONTROL));
        assert_eq!(caps('C'), vec![Action::ArmQuit]);
        assert_eq!(caps('L'), vec![Action::Repaint]);
        assert_eq!(caps('H'), vec![Action::Backspace]);
    }

    /// **Ctrl+V asks for the clipboard from anywhere**; where it lands is `Paste`'s to decide.
    #[test]
    fn ctrl_v_pastes_the_clipboard() {
        let mut s = state();
        let v = key(KeyCode::Char('v'), KeyModifiers::CONTROL);
        assert_eq!(on_key(&s, v), vec![Action::PasteClipboard]);
        s.picker = Some(crate::picker::Picker::loading_projects());
        assert_eq!(on_key(&s, v), vec![Action::PasteClipboard]);
    }

    /// **Esc is the only key that stops a turn.** Ctrl+C used to stop it first and quit on the
    /// second press, so one press could mean two things and the one a person did not intend is the
    /// one that cannot be taken back (2026-09-15).
    #[test]
    fn ctrl_c_does_not_stop_the_running_turn() {
        let mut s = state();
        s.running = true;
        let c = key(KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert_eq!(on_key(&s, c), vec![Action::ArmQuit], "Ctrl+C stopped the turn");
        apply(&mut s, &Action::ArmQuit);
        assert_eq!(on_key(&s, c), vec![Action::Quit], "the second press must still quit");

        // The same turn, stopped the way it can be stopped.
        let mut s = state();
        s.running = true;
        assert_eq!(on_key(&s, key(KeyCode::Esc, KeyModifiers::NONE)), vec![Action::Cancel]);
    }

    /// **The window has to be closable even when the turn will not stop.**
    ///
    /// When the server hangs, `running` stays true and the turn never ends. Ctrl+C does not wait
    /// on that: the first press arms the quit and the second closes the window, whatever the
    /// session is doing.
    #[test]
    fn ctrl_c_reaches_the_quit_while_a_turn_is_running() {
        let mut s = state();
        s.running = true;
        let k = key(KeyCode::Char('c'), KeyModifiers::CONTROL);

        let first = on_key(&s, k);
        assert_eq!(first, vec![Action::ArmQuit], "the first press arms the quit");
        apply(&mut s, &first[0]);

        assert_eq!(on_key(&s, k), vec![Action::Quit], "the second press quits the window");
    }

    /// The request to stop lasts only for that turn. On the next turn Esc has to go back
    /// to cancelling.
    #[test]
    fn asking_to_stop_lasts_only_for_that_turn() {
        let mut s = state();
        apply(&mut s, &Action::Frame(Frame::Status { running: true }));
        apply(&mut s, &Action::Cancel);
        assert!(s.stopping);

        // The same state arrives many times while running. It must not release each time.
        apply(&mut s, &Action::Frame(Frame::Status { running: true }));
        assert!(s.stopping, "the same state arriving again mid-run must not release it");

        apply(&mut s, &Action::Frame(Frame::Status { running: false }));
        assert!(!s.stopping, "it should release once the turn ends");
    }

    /// **A turn stopped with `Esc` must not be recorded as one that finished.** The card left on
    /// screen is the one the reasoning was cut in, and a head saying `완료`/`Done` over it is the
    /// opposite of what the person just did (2026-09-15 user report).
    ///
    /// What the head then draws is `rows`'s half; this is the wire. The stop has to be recorded
    /// **before `stopping` is released** — that clearing is the only thing that knows the turn was
    /// cut rather than finished, and it happens in this same frame.
    #[test]
    fn stopping_a_turn_marks_the_card_it_was_cut_in() {
        let work = |seq: i64| {
            Action::Frame(Frame::Event {
                cursor: seq,
                entry: Some(Entry {
                    id: None, seq, kind: EntryKind::WorkStart("빌드 중".into())
                }),
                todo: None,
                plan: None,
            })
        };
        let marked = |s: &mut State| {
            let items = s.timeline.items();
            let crate::timeline::Item::Work { stopped, .. } = &items[0] else {
                panic!("no card: {items:?}")
            };
            *stopped
        };

        let mut s = state();
        apply(&mut s, &work(1));
        apply(&mut s, &Action::Frame(Frame::Status { running: true }));
        apply(&mut s, &Action::Cancel);
        apply(&mut s, &Action::Frame(Frame::Status { running: false }));
        assert!(marked(&mut s), "the card that was cut still reads as done");

        // **A turn that ran its course is not marked.** Otherwise every finished turn would say
        // somebody had stopped it.
        let mut s = state();
        apply(&mut s, &work(1));
        apply(&mut s, &Action::Frame(Frame::Status { running: true }));
        apply(&mut s, &Action::Frame(Frame::Status { running: false }));
        assert!(!marked(&mut s), "a turn that finished says it was stopped");
    }

    /// One press arms, the second quits. One accidental press must not quit.
    #[test]
    fn ctrl_c_needs_two_presses_to_quit() {
        let mut s = state();
        let k = key(KeyCode::Char('c'), KeyModifiers::CONTROL);

        let first = on_key(&s, k);
        assert_eq!(first, vec![Action::ArmQuit], "the first should arm the quit");
        apply(&mut s, &first[0]);

        assert_eq!(on_key(&s, k), vec![Action::Quit], "the second should quit");
    }

    /// The arming releases on its own once time passes — a Ctrl+C much later turning into a
    /// quit is a nasty surprise.
    #[test]
    fn the_quit_warning_expires() {
        let mut s = state();
        apply(&mut s, &Action::ArmQuit);
        assert!(s.quit_pending_at(Instant::now()));

        let later = Instant::now() + QUIT_WINDOW + Duration::from_millis(1);
        assert!(!s.quit_pending_at(later), "it should release after 1.5 seconds");
    }

    /// **A notice fades once time passes too.**
    ///
    /// Holding on to a past circumstance means that spot can no longer say what is happening
    /// now — "Zyris로는 아직 만들 수 없습니다" used to stay forever.
    #[test]
    fn a_notice_fades_on_its_own() {
        let mut s = state();
        s.set_status("Zyris로는 아직 만들 수 없습니다");
        assert_eq!(s.status_at(Instant::now()), Some("Zyris로는 아직 만들 수 없습니다"));

        let later = Instant::now() + STATUS_WINDOW + Duration::from_millis(1);
        assert_eq!(s.status_at(later), None, "it should be gone once time passes");
    }

    /// **Ctrl+U still wipes a draft**, because the cursor is at the end of one — every path that
    /// puts text in the field leaves it there (typing, and `RecallOlder`/`RecallNewer`, which
    /// both call `end`). That is why taking `bash`'s narrower meaning costs nothing in the
    /// everyday case while doing the right thing mid-draft.
    #[test]
    fn ctrl_u_wipes_a_draft_but_spares_what_is_ahead_of_the_cursor() {
        let mut s = state();
        for c in "지울 말".chars() {
            apply(&mut s, &Action::Insert(c));
        }
        let actions = on_key(&s, key(KeyCode::Char('u'), KeyModifiers::CONTROL));
        assert_eq!(actions, vec![Action::KillToStart]);
        apply(&mut s, &Action::KillToStart);
        assert_eq!(s.input.text, "", "the everyday press still clears the draft");

        // Mid-draft it takes only what is behind. The old behaviour threw away the rest too.
        let mut s = state();
        for c in "앞 뒤".chars() {
            apply(&mut s, &Action::Insert(c));
        }
        s.input.home();
        apply(&mut s, &Action::Right);
        apply(&mut s, &Action::KillToStart);
        assert_eq!(s.input.text, " 뒤");

        // And what it took can be put back — the only way back, since this field has no undo.
        apply(&mut s, &Action::Yank);
        assert_eq!(s.input.text, "앞 뒤");
    }

    /// **Ctrl+Backspace deletes a word.** It used to wipe the whole draft, which no other program
    /// does — every GUI editor and browser deletes one word. The wipe kept its own key.
    #[test]
    fn ctrl_backspace_deletes_a_word_the_way_every_editor_does() {
        let s = state();
        assert_eq!(
            on_key(&s, key(KeyCode::Backspace, KeyModifiers::CONTROL)),
            vec![Action::DeleteWord]
        );
    }

    /// **The keys a terminal already taught, all of them reaching the field.** Bound against what
    /// `bash -ic 'bind -p'` and `zsh -c bindkey` actually report on this machine, not from memory
    /// — the two shells disagree about `Ctrl+U`, and guessing is how that gets missed.
    #[test]
    fn the_readline_keys_a_terminal_person_already_knows_all_arrive() {
        let mut s = state();
        for c in "alpha beta".chars() {
            apply(&mut s, &Action::Insert(c));
        }
        let ctrl = |c| on_key(&s, key(KeyCode::Char(c), KeyModifiers::CONTROL));
        let alt = |c| on_key(&s, key(KeyCode::Char(c), KeyModifiers::ALT));
        assert_eq!(ctrl('k'), vec![Action::KillToEnd]);
        assert_eq!(ctrl('y'), vec![Action::Yank]);
        assert_eq!(ctrl('w'), vec![Action::DeleteWord]);
        assert_eq!(ctrl('a'), vec![Action::Home]);
        assert_eq!(ctrl('e'), vec![Action::End]);
        assert_eq!(ctrl('b'), vec![Action::Left]);
        assert_eq!(ctrl('f'), vec![Action::Right]);
        assert_eq!(alt('b'), vec![Action::WordLeft]);
        assert_eq!(alt('f'), vec![Action::WordRight]);
        assert_eq!(alt('d'), vec![Action::DeleteWordAfter]);
        assert_eq!(
            on_key(&s, key(KeyCode::Backspace, KeyModifiers::ALT)),
            vec![Action::DeleteWordBefore]
        );

        // Modified arrows move by word, and must not open the list — that arm sits below.
        assert_eq!(on_key(&s, key(KeyCode::Left, KeyModifiers::CONTROL)), vec![Action::WordLeft]);
        assert_eq!(on_key(&s, key(KeyCode::Right, KeyModifiers::ALT)), vec![Action::WordRight]);
        let empty = state();
        assert_eq!(
            on_key(&empty, key(KeyCode::Left, KeyModifiers::CONTROL)),
            vec![Action::WordLeft],
            "a modified arrow moves; only a bare one opens the list"
        );

        // **Ctrl+D deletes forward and never quits.** A shell ends the session on an empty line;
        // here a second one-keystroke way out would be exactly the accident Ctrl+C's rule avoids.
        assert_eq!(ctrl('d'), vec![Action::Delete]);
        assert_eq!(
            on_key(&empty, key(KeyCode::Char('d'), KeyModifiers::CONTROL)),
            vec![Action::Delete],
            "on an empty draft it still deletes nothing rather than quitting"
        );
    }

    /// A plain Backspace still deletes one character — the arm above must not swallow it.
    #[test]
    fn a_plain_backspace_still_deletes_one_character() {
        let s = state();
        assert_eq!(
            on_key(&s, key(KeyCode::Backspace, KeyModifiers::NONE)),
            vec![Action::Backspace]
        );
    }

    fn sent(texts: &[&str]) -> State {
        let mut s = state();
        for t in texts {
            apply(&mut s, &Action::Submit(t.to_string()));
        }
        s
    }

    /// With the input empty, ↑ brings back the last thing sent.
    #[test]
    fn up_brings_back_the_last_thing_sent() {
        let mut s = sent(&["첫 말", "둘째 말"]);
        assert_eq!(on_key(&s, key(KeyCode::Up, KeyModifiers::NONE)), vec![Action::RecallOlder]);
        apply(&mut s, &Action::RecallOlder);
        assert_eq!(s.input.text, "둘째 말");
        assert_eq!(
            s.input.cursor,
            s.input.len_chars(),
            "the cursor must sit at the end to keep typing"
        );
    }

    /// **It must not stop at the second ↑.** After a recall the input is no longer empty, so
    /// the single condition "only when empty" would only ever walk back one step.
    #[test]
    fn up_keeps_walking_further_back() {
        let mut s = sent(&["첫 말", "둘째 말"]);
        apply(&mut s, &Action::RecallOlder);
        assert_eq!(on_key(&s, key(KeyCode::Up, KeyModifiers::NONE)), vec![Action::RecallOlder]);
        apply(&mut s, &Action::RecallOlder);
        assert_eq!(s.input.text, "첫 말");
        // There is nothing further back. It holds at the top.
        apply(&mut s, &Action::RecallOlder);
        assert_eq!(s.input.text, "첫 말");
    }

    /// Walking down past the bottom empties the input — back to where the typing was.
    #[test]
    fn down_walks_back_out_of_the_history() {
        let mut s = sent(&["첫 말", "둘째 말"]);
        apply(&mut s, &Action::RecallOlder);
        apply(&mut s, &Action::RecallNewer);
        assert_eq!(s.input.text, "");
        assert!(!s.recalling());
    }

    /// Editing a recalled message leaves the history. Otherwise one ↓ would lose the edit.
    #[test]
    fn editing_a_recalled_message_leaves_the_history() {
        let mut s = sent(&["보낸 말"]);
        apply(&mut s, &Action::RecallOlder);
        apply(&mut s, &Action::Insert('!'));
        assert!(!s.recalling());
        assert_eq!(on_key(&s, key(KeyCode::Down, KeyModifiers::NONE)), vec![]);
        assert_eq!(s.input.text, "보낸 말!");
    }

    /// With nothing ever sent, ↑ does nothing.
    #[test]
    fn up_does_nothing_with_an_empty_history() {
        let mut s = state();
        apply(&mut s, &Action::RecallOlder);
        assert_eq!(s.input.text, "");
    }

    /// The same message sent twice is remembered once — passing the same line twice while
    /// recalling makes recall look broken.
    #[test]
    fn the_same_message_twice_is_remembered_once() {
        let s = sent(&["같은 말", "같은 말"]);
        assert_eq!(s.sent.len(), 1);
    }

    /// **What is typed mid-turn goes out.** attacca takes it and carries it to the next turn, so
    /// holding it here only meant the server never saw it and it died with the app.
    #[test]
    fn typing_during_a_turn_sends_rather_than_queueing() {
        let mut s = state();
        s.running = true;
        apply(&mut s, &Action::Submit("일하는 중에 친 말".into()));
        assert!(s.queued.is_empty(), "the message was held back: {:?}", s.queued);
        assert_eq!(s.sent, vec!["일하는 중에 친 말".to_string()]);
        assert_eq!(s.input.text, "", "the input must be cleared");
    }

    /// **With nowhere to send it, it is still held, and the bar says so.** A dropped connection is
    /// the one case the hold exists for now.
    #[test]
    fn a_message_with_no_connection_is_held() {
        let mut s = state();
        s.connected = false;
        s.running = true;
        apply(&mut s, &Action::Submit("연결이 끊긴 동안 친 말".into()));
        assert_eq!(
            s.queued,
            vec!["연결이 끊긴 동안 친 말"],
            "nothing is holding it: {}",
            s.connected
        );
        assert!(s.sent.is_empty(), "it entered the sent history before being sent");
    }

    /// Says to drain the hold the moment the turn ends. The sending itself is done by the I/O side.
    #[test]
    fn the_end_of_a_turn_asks_for_the_held_message_to_be_flushed() {
        let mut s = state();
        s.connected = false;
        s.running = true;
        apply(&mut s, &Action::Submit("나중에 보낼 말".into()));
        apply(&mut s, &Action::Frame(Frame::Status { running: false }));
        assert!(s.flush_queue, "the turn ended but there is no signal to send");
    }

    /// With an empty queue there is nothing to send when the turn ends.
    #[test]
    fn an_empty_queue_asks_for_nothing() {
        let mut s = state();
        s.running = true;
        apply(&mut s, &Action::Frame(Frame::Status { running: false }));
        assert!(!s.flush_queue);
    }

    /// **↑ takes from the queue first.** That is the only message still open to editing.
    #[test]
    fn up_pulls_the_queued_message_back_first() {
        let mut s = state();
        apply(&mut s, &Action::Submit("이미 보낸 말".into()));
        s.running = true;
        apply(&mut s, &Action::Submit("대기 중인 말".into()));

        apply(&mut s, &Action::RecallOlder);
        assert_eq!(s.input.text, "대기 중인 말");
        assert!(s.queued.is_empty(), "once taken it must leave the queue");
        assert_eq!(s.input.cursor, s.input.len_chars());
    }

    /// Taking one out and pressing ↑ again must not lose what is being edited now.
    #[test]
    fn pulling_a_queued_message_back_stops_the_walk() {
        let mut s = state();
        apply(&mut s, &Action::Submit("이미 보낸 말".into()));
        s.running = true;
        // Held rather than sent — ↑ is what reaches for it.
        s.connected = false;
        apply(&mut s, &Action::Submit("대기 중인 말".into()));
        apply(&mut s, &Action::RecallOlder);
        assert_eq!(on_key(&s, key(KeyCode::Up, KeyModifiers::NONE)), vec![]);
    }

    /// **No delta ever touches a fold.**
    ///
    /// This is where the "it unfolds by itself" a user hit came from — pausing to think while
    /// answering made a Reasoning delta arrive late, and each one refolded the card so the
    /// answer being read was pushed down. Auto-folding is gone, so there is no room for that now.
    #[test]
    fn no_delta_ever_changes_a_fold() {
        let mut s = state();
        apply(&mut s, &work_start(1));
        for kind in [ZDeltaKind::Reasoning, ZDeltaKind::Assistant, ZDeltaKind::Reasoning] {
            apply(&mut s, &Action::Frame(Frame::Delta { kind, text: "무언가".into() }));
            assert!(!s.folds[&1].open, "a delta unfolded the card");
        }
    }

    /// **A new stretch of working carries no choice of the person's.** What they folded was that
    /// card, not every card to come — and a fold inherited from an earlier one would look like the
    /// screen deciding for them.
    #[test]
    fn a_new_work_run_does_not_inherit_a_fold() {
        let mut s = state();
        apply(&mut s, &work_start(1));
        apply(&mut s, &Action::ToggleFold);
        let first = last_card_key(&mut s);
        assert!(s.folds[&first].user_touched, "Ctrl+O must be remembered on the card");

        // Speaking closes the stretch; what is thought next opens a fresh one.
        apply(
            &mut s,
            &Action::Frame(Frame::Event {
                cursor: 2,
                entry: Some(Entry {
                    id: None,
                    seq: 2,
                    kind: EntryKind::Agent("먼저 볼게요".into()),
                }),
                todo: None,
                plan: None,
            }),
        );
        apply(
            &mut s,
            &Action::Frame(Frame::Delta { kind: ZDeltaKind::Reasoning, text: "새 생각".into() }),
        );
        let second = last_card_key(&mut s);
        assert_ne!(second, first, "speaking must have opened a new card");
        let f = s.folds.get(&second).copied().unwrap_or_default();
        assert!(!f.user_touched, "a fresh card must not be the person's choice");
    }

    // ── Tool approval ──────────────────────────────────────────────────

    /// An open shell that never reaches the screen becomes a ghost shell.
    /// What runs in the background must be on screen. **Unseen, a person quits the app not knowing.**
    #[test]
    fn a_background_job_shows_up_and_leaves_when_it_ends() {
        let mut s = state();
        let start = Frame::JobStart { id: "b1".into(), label: "cargo build".into(), session: None };
        apply(&mut s, &Action::Frame(start.clone()));
        assert_eq!(s.jobs.len(), 1);
        // The same id arriving twice must not produce two rows.
        apply(&mut s, &Action::Frame(start));
        assert_eq!(s.jobs.len(), 1);

        apply(&mut s, &Action::Frame(Frame::JobEnded { id: "b1".into(), ok: true, secs: 252 }));
        assert!(s.jobs.is_empty());
        // A finished one is said once on the status line and then disappears.
        assert!(s.status().is_some_and(|t| t.contains("b1")), "{:?}", s.status());
    }

    /// **A background job is work, not a row on the activity line** (issue #34, 2026-09-18).
    ///
    /// It used to be listed there by id and label. The line says what is happening *now*, and a
    /// job is a thing that is happening — `/jobs` is where the list itself lives.
    #[test]
    fn a_background_job_shows_on_the_activity_line_as_work() {
        let mut s = state();
        s.connected = true;
        s.running = true;
        apply(
            &mut s,
            &Action::Frame(Frame::JobStart {
                id: "b1".into(),
                label: "cargo build".into(),
                session: None,
            }),
        );
        let (_, text, _) = crate::widgets::activity_parts_at(&s, std::time::Instant::now());
        assert_eq!(text, s.lang.working().to_string(), "the line listed the job: {text}");
    }

    /// **While the agent thinks, the line wears the thought's own title** (issue #34,
    /// 2026-09-18).
    ///
    /// The tool's name is not on this line any more and neither is the run's subtitle: a tool call
    /// and a background job are both `working`, and what is left to say something more is the
    /// title of the reasoning being written — the very words the chip under the card is wearing.
    #[test]
    fn the_activity_line_wears_the_reasoning_title_while_the_agent_thinks() {
        let mut s = state();
        s.connected = true;
        apply(&mut s, &Action::Frame(Frame::Status { running: true }));

        // Before any title has landed there is nothing better than the word.
        let (_, text, hint) = crate::widgets::activity_parts_at(&s, std::time::Instant::now());
        assert_eq!(text, s.lang.working().to_string(), "{text}");
        assert_eq!(hint, s.lang.esc_stops());

        // The server titles the block and it rides the line.
        apply(
            &mut s,
            &Action::Frame(Frame::Event {
                cursor: 1,
                entry: Some(Entry {
                    id: None,
                    seq: 1,
                    kind: EntryKind::Thinking {
                        title: Some("위젯 picker를 고치는 중".into()),
                        text: "본문".into(),
                    },
                }),
                todo: None,
                plan: None,
            }),
        );
        let (_, text, _) = crate::widgets::activity_parts_at(&s, std::time::Instant::now());
        assert!(text.contains("위젯 picker를 고치는 중"), "{text}");

        // **A tool call takes it back to the word.** Something is running now, and what is running
        // is not the thought.
        apply(
            &mut s,
            &Action::Frame(Frame::ExecStart { id: 1, tool: "exec".into(), session: None }),
        );
        let (_, text, _) = crate::widgets::activity_parts_at(&s, std::time::Instant::now());
        assert_eq!(text, s.lang.working().to_string(), "{text}");

        // **The end of the run takes the title with it.** The next turn writes its own.
        apply(&mut s, &Action::Frame(Frame::ExecDone { id: 1 }));
        apply(&mut s, &Action::Frame(Frame::Status { running: false }));
        apply(&mut s, &Action::Frame(Frame::Status { running: true }));
        let (_, text, _) = crate::widgets::activity_parts_at(&s, std::time::Instant::now());
        assert!(!text.contains("위젯"), "a finished run's title was still up: {text}");
    }

    /// **`Esc 중단` stops this session's turn and nothing else.** A tool call reaches this node
    /// with no session on it — attacca sends `zyris__node__cap__tool` and nothing more — and
    /// another window on the same directory shares the node besides. So work running here while
    /// this conversation is idle belongs to somebody else: shown, because the machine really is
    /// busy, but without a hint that would not do what it says.
    #[test]
    fn work_that_is_not_this_conversations_gets_no_stop_hint() {
        let mut s = state();
        s.connected = true;
        let job = Action::Frame(Frame::JobStart {
            id: "b1".into(),
            label: "cargo build".into(),
            session: None,
        });
        apply(&mut s, &job);

        s.running = true;
        let (mine, _, hint) = crate::widgets::activity_parts_at(&s, std::time::Instant::now());
        assert_eq!(hint, s.lang.esc_stops(), "our own turn can be stopped");

        s.running = false;
        let (theirs, text, hint) = crate::widgets::activity_parts_at(&s, std::time::Instant::now());
        // **Said, but as work and not as this conversation's.** The word is the muted one and no
        // hint comes with it, because Esc would not stop somebody else's job (issue #34).
        assert_eq!(text, s.lang.working().to_string(), "the machine being busy: {text}");
        assert_eq!(hint, "", "nothing here for Esc to stop");
        assert_ne!(theirs, mine, "and it must not be painted as this conversation's");
    }

    /// **A command this conversation did not ask for is not narrated at all.**
    ///
    /// It used to be shown without the stop hint, on the grounds that the machine really was
    /// busy. But the activity line says what *this conversation* is doing, and a command from a
    /// session open in another window read exactly like this one's work — the person watching
    /// had no way to tell whose it was. A bounded `exec` is also nothing this window could stop.
    ///
    /// Backgrounded jobs stay visible under a different rule
    /// (`work_that_is_not_this_conversations_gets_no_stop_hint`): those outlive the turn and die
    /// with the app, so hiding one takes a build down with a window nobody knew was holding it.
    #[test]
    fn a_command_this_conversation_did_not_ask_for_is_not_shown() {
        let mut s = state();
        s.connected = true;
        apply(
            &mut s,
            &Action::Frame(Frame::ExecStart { id: 1, tool: "exec".into(), session: None }),
        );
        let (_, text, hint) = crate::widgets::activity_parts_at(&s, std::time::Instant::now());
        assert!(!text.contains("exec"), "somebody else's command was named: {text}");
        assert_eq!(hint, "", "this session has no turn to stop");

        // Ours, though, is exactly what this line is for: it says the machine is busy **and** the
        // hint that stops it comes back.
        apply(&mut s, &Action::Frame(Frame::Status { running: true }));
        apply(
            &mut s,
            &Action::Frame(Frame::ExecStart { id: 2, tool: "exec".into(), session: None }),
        );
        let (_, text, hint) = crate::widgets::activity_parts_at(&s, std::time::Instant::now());
        assert_eq!(text, s.lang.working().to_string(), "{text}");
        assert_eq!(hint, s.lang.esc_stops());
    }

    /// **When the server says who asked, the guess steps aside.**
    ///
    /// The rule above — a turn of ours is running, so the call is ours — is a stand-in for a fact
    /// nobody was sending. attacca has held `session_id` all along and now puts it on the call
    /// (`Envelope::Req`'s `meta`), so a command can be attributed instead of inferred.
    ///
    /// Two things have to hold, and they pull in opposite directions. A named command from
    /// **another** conversation must not be drawn even while our own turn runs — the case the
    /// guess gets wrong, because it reads any call arriving during our turn as ours. And a named
    /// command from **this** conversation must be drawn even when no turn of ours is running —
    /// the case the guess also gets wrong, since a call can land in the gap before `Status`.
    #[test]
    fn a_named_command_is_judged_by_who_asked_not_by_what_we_are_doing() {
        let mut s = state();
        s.connected = true;
        // The conversation on screen. It lives on `Session`, which the loop holds beside `State`,
        // and it is what `frame_is_current` weighs an arriving frame against.
        let on_screen = Some("ours");

        // Ours, and no turn of ours is running: the fact wins over the guess.
        let mine = Frame::ExecStart { id: 1, tool: "exec".into(), session: Some("ours".into()) };
        assert!(frame_is_current(&mine.session().map(Origin::asked), on_screen, 0));
        apply(&mut s, &Action::Frame(mine));
        let (_, text, _) = crate::widgets::activity_parts_at(&s, std::time::Instant::now());
        // **Shown as work.** The tool's name is not on this line any more (issue #34), so what
        // says the call was not withheld is that the line left `idle` for `working`.
        assert_eq!(text, s.lang.working().to_string(), "our own command was withheld: {text}");

        // Another conversation's, while our turn is running: the guess would have shown it.
        apply(&mut s, &Action::Frame(Frame::Status { running: true }));
        let theirs =
            Frame::ExecStart { id: 2, tool: "exec".into(), session: Some("theirs".into()) };
        assert!(
            !frame_is_current(&theirs.session().map(Origin::asked), on_screen, 0),
            "a command another conversation asked for reached this screen"
        );
    }

    /// **A question opens only on the conversation that was asked.** `state.asking` is set from
    /// one place — a `Question` entry inside `Frame::Event` — and every such frame carries the
    /// session it came from, so one aimed at a thread that is not on screen is dropped before it
    /// is ever applied (`frame_is_current`). This is the half that was reported as windows
    /// interfering; the tool-approval box that really did leak is gone.
    #[test]
    fn a_question_for_another_thread_never_opens_here() {
        let asked = |seq: i64| {
            Action::Frame(Frame::Event {
                cursor: seq,
                entry: Some(crate::event::Entry {
                    id: None,
                    seq,
                    kind: EntryKind::Question {
                        steps: vec![crate::question::Step {
                            header: None,
                            question: "which one?".into(),
                            multi: false,
                            options: vec![],
                        }],
                        answered: false,
                    },
                }),
                todo: None,
                plan: None,
            })
        };
        // Aimed at another thread: dropped at the door, so nothing is applied here.
        assert!(!frame_is_current(&Some(Origin::asked("other")), Some("mine"), 1));

        let mut s = state();
        apply(&mut s, &asked(7));
        assert!(s.asking.is_some(), "a question for the thread on screen does open");
    }

    /// **Reopening a thread must reopen the question it is waiting on.** History replays every
    /// event through this same path, so a thread left with an unanswered question comes back with
    /// its screen up — and where several went unanswered, the one that stands is the **last**, not
    /// whichever happened to be replayed first.
    ///
    /// The judgement is by `seq` rather than by arrival: a question's event is updated in place
    /// when its wait runs out, so the older one's frame can arrive after the newer one's.
    #[test]
    fn the_last_unanswered_question_is_the_one_left_on_screen() {
        let asked = |seq: i64, q: &str, answered: bool| {
            Action::Frame(Frame::Event {
                cursor: seq,
                entry: Some(crate::event::Entry {
                    id: None,
                    seq,
                    kind: EntryKind::Question {
                        steps: vec![crate::question::Step {
                            header: None,
                            question: q.into(),
                            multi: false,
                            options: vec![],
                        }],
                        answered,
                    },
                }),
                todo: None,
                plan: None,
            })
        };
        let showing = |s: &State| s.asking.as_ref().unwrap().1.current().question.clone();

        let mut s = state();
        apply(&mut s, &asked(3, "first", false));
        apply(&mut s, &asked(9, "second", false));
        assert_eq!(showing(&s), "second", "a newer question takes the screen");

        // The first one's event is updated in place afterwards — it must not pull the screen back.
        apply(&mut s, &asked(3, "first", false));
        assert_eq!(showing(&s), "second", "an older question does not take it back");

        // Answering is what closes it, and only the one that was open.
        apply(&mut s, &asked(3, "first", true));
        assert_eq!(showing(&s), "second", "answering an older one leaves this one alone");
        apply(&mut s, &asked(9, "second", true));
        assert!(s.asking.is_none(), "answering the open one closes it");
    }

    fn event(seq: i64, kind: &str, payload: serde_json::Value) -> zyris_attacca::ZSessionEvent {
        zyris_attacca::ZSessionEvent {
            id: None,
            seq,
            cursor: seq,
            kind: kind.into(),
            payload,
            created_at: None,
        }
    }

    /// **A question the person already moved past does not reopen.** Entering a thread replays its
    /// history; a `question` left `answered: false` would otherwise take the screen again — right
    /// for one the person never touched, wrong for one they got past by sending a message. The
    /// answer itself is sent as an ordinary message too, but then the event's result says
    /// `answered` and the flag is already true; a later user message under a still-false flag is
    /// the sign that it was skipped, so it reads as answered.
    #[test]
    fn a_question_followed_by_a_user_message_is_treated_as_answered_on_reopen() {
        let events = [
            event(1, "chat_user", serde_json::json!({ "content": "할 일 정리해줘" })),
            event(
                2,
                "tool_call",
                serde_json::json!({
                    "name": "question",
                    "arguments": { "questions": [{ "question": "어느 쪽으로?" }] },
                    "result": { "status": "timeout" },
                }),
            ),
            // The person moved on instead of answering the question.
            event(3, "chat_user", serde_json::json!({ "content": "아무 쪽이나" })),
        ];
        let past = history_past(&events);
        let questions: Vec<&Past> = past
            .iter()
            .filter(|p| matches!(p.entry, Some(Entry { kind: EntryKind::Question { .. }, .. })))
            .collect();
        assert_eq!(questions.len(), 1, "there must be one question: {past:?}");
        match questions[0].entry.as_ref().map(|e| &e.kind) {
            Some(EntryKind::Question { answered, .. }) => {
                assert!(*answered, "a skipped question must not reopen");
            }
            other => panic!("not a question: {other:?}"),
        }
    }

    /// **A question with nothing after it still opens.** The exception is about a question the
    /// person moved past; one that is genuinely last in the thread — still awaiting an answer —
    /// keeps `answered: false` and reopens.
    #[test]
    fn a_question_that_is_still_last_reopens() {
        let events = [event(
            1,
            "tool_call",
            serde_json::json!({
                "name": "question",
                "arguments": { "questions": [{ "question": "어느 쪽으로?" }] },
            }),
        )];
        let past = history_past(&events);
        match past[0].entry.as_ref().map(|e| &e.kind) {
            Some(EntryKind::Question { answered, .. }) => assert!(!*answered),
            other => panic!("not a question: {other:?}"),
        }
    }

    /// **What a conversation had to say goes with it.** "could not send" from the thread just
    /// left, on the line that says what is happening here, reads as this thread failing — and a
    /// notice outranks "loading…", so it would stand for the whole fetch.
    #[test]
    fn news_about_the_thread_just_left_does_not_follow_you() {
        let mut s = state();
        s.set_error("보내지 못했습니다");
        assert!(s.status().is_some());
        apply(&mut s, &Action::Frame(Frame::History { entries: vec![] }));
        assert_eq!(s.status(), None, "{:?}", s.status());
    }

    /// **A long error outlives the activity line.** The line is one row that fades in six
    /// seconds, so the cause of a failure was cut at the edge and then gone; a long one is said in
    /// the conversation too, and a short one is left to the line alone.
    #[test]
    fn a_long_error_is_also_said_in_the_conversation() {
        let mut s = state();
        s.set_error("보내지 못했습니다");
        assert!(s.timeline.items().is_empty(), "{:?}", s.timeline.items());
        let long = format!("connection lost: {}", "tls handshake failed; ".repeat(4));
        s.set_error(long.clone());
        let said = s
            .timeline
            .items()
            .iter()
            .any(|i| matches!(i, crate::timeline::Item::System { text, .. } if *text == long));
        assert!(said, "{:?}", s.timeline.items());
        assert_eq!(s.status(), Some(long.as_str()));
    }

    /// One manager row, so these tests say what the keys do rather than repeating the shape.
    fn manager_row(
        id: &str,
        origin: crate::panel::Origin,
        toggle: Option<bool>,
        remove: Option<crate::panel::Removal>,
    ) -> crate::panel::ManagerRow {
        crate::panel::ManagerRow {
            id: id.into(),
            title: id.into(),
            subtitle: String::new(),
            detail: Vec::new(),
            origin,
            toggle,
            remove,
        }
    }

    /// **The form becomes an act, and it says what is missing.** The only place a filled-in form is
    /// turned into a write, so it is where the required fields and the address rule live.
    #[test]
    fn the_add_forms_become_acts_and_say_what_is_missing() {
        use crate::lang::Lang;
        use crate::mcp::bridge::Where;
        let lang = Lang::En;
        let type_into = |form: &mut crate::panel::ManagerForm, key: &str, text: &str| {
            let field = form
                .fields
                .iter_mut()
                .find(|f| f.key == key)
                .unwrap_or_else(|| panic!("no {key} row"))
                .editor()
                .unwrap_or_else(|| panic!("{key} is not a text row"));
            // **Replaced, not appended to.** A test that types a second value into a field is
            // asking what the form does with that value, not with the two stuck together.
            field.take();
            field.insert_str(text);
        };

        let mut form = crate::panel::ManagerForm::mcp(lang);
        assert!(matches!(ask_from_form(&form, lang), Err(FormProblem::Missing("name"))));
        type_into(&mut form, "name", "github");
        assert!(matches!(ask_from_form(&form, lang), Err(FormProblem::Missing("command"))));
        type_into(&mut form, "command", "npx");
        match ask_from_form(&form, lang).expect("a name and a command is enough") {
            ManagerAsk::AddMcp { name, transport, to } => {
                assert_eq!(name, "github");
                assert_eq!(to, Where::User, "this machine is the default tier");
                assert_eq!(transport.summary(), "npx");
            }
            other => panic!("{other:?}"),
        }

        // **The tier the form is on is the file that gets written.**
        let mut project = form.clone();
        project.cursor = project.fields.iter().position(|f| f.key == "where").expect("a where row");
        project.shift(1);
        assert!(matches!(
            ask_from_form(&project, lang),
            Ok(ManagerAsk::AddMcp { to: Where::Project, .. })
        ));

        // **A remote server needs an address**, not whatever was typed in the command row.
        let mut remote = form.clone();
        remote.fields.iter_mut().find(|f| f.key == "kind").expect("a kind row").shift(1);
        assert_eq!(remote.chosen("kind"), Some(1));
        assert!(
            matches!(ask_from_form(&remote, lang), Err(FormProblem::Said(_))),
            "a bare word was taken as an address"
        );
        type_into(&mut remote, "command", "https://x.test/mcp");
        assert!(matches!(ask_from_form(&remote, lang), Ok(ManagerAsk::AddMcp { .. })));

        // And a plugin form only needs the place to fetch from.
        let mut plugins = crate::panel::ManagerForm::plugin(lang);
        assert!(matches!(ask_from_form(&plugins, lang), Err(FormProblem::Missing("source"))));
        type_into(&mut plugins, "source", "owner/repo");
        assert_eq!(
            ask_from_form(&plugins, lang).expect("a source is enough"),
            ManagerAsk::InstallPlugin { source: "owner/repo".into(), project: false }
        );
    }

    /// **The keys of `/mcp` become acts, and the acts become writes.** `apply` is pure, so what it
    /// does is note the ask down; the loop below carries it out.
    #[test]
    fn the_mcp_keys_note_down_what_to_do_and_removal_asks_first() {
        use crate::panel::{Origin, Removal};
        let mut s = state();
        s.panel = Some(crate::panel::mcp_manager(
            s.lang,
            vec![
                manager_row("cursor-one", Origin::Elsewhere, Some(false), Some(Removal::Approval)),
                manager_row("ours", Origin::User, None, Some(Removal::FromFile)),
            ],
        ));

        // Enter switches the row under the cursor, whichever way it is not.
        apply(&mut s, &Action::ManagerAct);
        assert_eq!(s.manager_out, Some(ManagerAsk::SetMcp { slug: "cursor-one".into(), on: true }));

        // **The first `d` asks and does nothing else.** A deleted thing cannot be put back.
        s.manager_out = None;
        apply(&mut s, &Action::ManagerRemove);
        assert_eq!(s.manager_out, None, "the first press took something away");
        let manager = s.panel.as_ref().and_then(|p| p.manager.as_ref()).expect("a manager");
        assert_eq!(manager.confirm.as_deref(), Some("cursor-one"));
        assert!(manager.note.is_some(), "nothing was asked");

        // The second press answers it, and the act matches where the row came from.
        apply(&mut s, &Action::ManagerRemove);
        assert_eq!(s.manager_out, Some(ManagerAsk::ForgetMcp { slug: "cursor-one".into() }));

        // A row with nothing to switch says so rather than doing nothing quietly.
        s.manager_out = None;
        apply(&mut s, &Action::ManagerMove(1));
        apply(&mut s, &Action::ManagerAct);
        assert_eq!(s.manager_out, None);
        let manager = s.panel.as_ref().and_then(|p| p.manager.as_ref()).expect("a manager");
        assert!(manager.note.is_some(), "a key that does nothing said nothing");
    }

    /// **A plugin's key knows which store to write to.** A repository plugin is an approval bound
    /// to its contents; one fetched or placed by hand is a plain name on the off list.
    #[test]
    fn the_plugin_keys_take_the_tier_into_account() {
        use crate::panel::{Origin, Removal};
        let mut s = state();
        s.panel = Some(crate::panel::plugin_manager(
            s.lang,
            vec![
                manager_row("project-one", Origin::InProject, Some(false), None),
                manager_row("fetched-one", Origin::Fetched, Some(true), Some(Removal::Directory)),
            ],
        ));

        apply(&mut s, &Action::ManagerAct);
        assert_eq!(
            s.manager_out,
            Some(ManagerAsk::SetPlugin { name: "project-one".into(), on: true })
        );

        s.manager_out = None;
        apply(&mut s, &Action::ManagerMove(1));
        apply(&mut s, &Action::ManagerUpdate);
        assert_eq!(s.manager_out, Some(ManagerAsk::UpdatePlugin { name: "fetched-one".into() }));

        // Removing is offered on a fetched plugin and nowhere else.
        s.manager_out = None;
        apply(&mut s, &Action::ManagerRemove);
        apply(&mut s, &Action::ManagerRemove);
        assert_eq!(s.manager_out, Some(ManagerAsk::RemovePlugin { name: "fetched-one".into() }));
    }

    /// **A frame is not a key.** While an answer streams — or on an idle screen, where the usage
    /// poll still lands every few seconds — a selection used to die on the next frame, which is
    /// precisely when somebody drags over the output to copy it.
    #[test]
    fn news_from_the_server_does_not_take_the_selection_away() {
        let mut s = State {
            view_origin: (0, 0),
            view_height: 10,
            screen: vec!["hello world".to_string(); 12],
            ..State::default()
        };

        apply(&mut s, &Action::Press(2, 1));
        apply(&mut s, &Action::DragTo(8, 1));
        assert!(s.dragging, "the button is down");

        apply(&mut s, &Action::Frame(Frame::Poll { usage: None, title: None }));
        assert!(s.drag.is_some(), "a frame took the drag the person is still making");

        apply(&mut s, &Action::Release);
        assert_eq!(s.selection.as_deref(), Some("llo wor"), "the drag copied nothing");

        // What is on screen is still the last frame's text, so the words stay under it too.
        apply(&mut s, &Action::Frame(Frame::Git(None)));
        assert!(s.selection.is_some(), "a frame threw away what was just copied");

        // **A key still ends it** — that is the rule that was always meant.
        apply(&mut s, &Action::Insert('x'));
        assert!(s.selection.is_none() && s.drag.is_none());
    }

    /// **Another conversation's job is not this line's news.** The line exists to say what is
    /// happening *here*: a build somebody started in a thread nobody is looking at used to be drawn
    /// on it as this conversation's own work, and naming it as somebody else's (which came next)
    /// is still this conversation being told about work it did not ask for. It is not hidden —
    /// `/jobs` lists it, marked, and quitting kills it with the rest.
    #[test]
    fn another_conversations_job_does_not_take_the_activity_line() {
        let mut s = state();
        s.connected = true;
        s.session_id = Some("s-here".into());
        apply(
            &mut s,
            &Action::Frame(Frame::JobStart {
                id: "b1".into(),
                label: "verify-panels".into(),
                session: Some("s-elsewhere".into()),
            }),
        );

        // The line says what is happening here, and nothing about that job.
        let (_, activity, hint) = crate::widgets::activity_parts_at(&s, std::time::Instant::now());
        assert_eq!(activity, s.lang.idle(), "another conversation's job took the activity line");
        assert!(hint.is_empty(), "{hint}");

        // `/jobs` still lists it, marked — that is where it is visible on purpose.
        let marker = s.lang.jobs_row_elsewhere("").trim().to_string();
        let listed = jobs_text(&s.jobs, s.lang, s.session_id.as_deref());
        assert!(listed.contains(&marker), "{listed}");

        // **This conversation's own job does take the line** — as work, not by name.
        let mut mine = state();
        mine.connected = true;
        mine.session_id = Some("s-here".into());
        apply(
            &mut mine,
            &Action::Frame(Frame::JobStart {
                id: "b2".into(),
                label: "cargo build".into(),
                session: Some("s-here".into()),
            }),
        );
        let (_, activity, _) = crate::widgets::activity_parts_at(&mine, std::time::Instant::now());
        assert_eq!(activity, mine.lang.working().to_string());
        let listed = jobs_text(&mine.jobs, mine.lang, mine.session_id.as_deref());
        assert!(!listed.contains(&marker), "this conversation's own job {listed}");
    }

    /// **The click that focused the window is still a press.** It used to be swallowed whole — no
    /// drag, no highlight, nothing copied — and with focus following the pointer (Hyprland's
    /// `follow_mouse = 1`) the *first* press after the pointer arrives in the window falls inside
    /// that grace, which is exactly the press a person makes after reaching for the mouse to select
    /// something. It drags like any other press now; only its **click** is withheld, so letting go
    /// without moving still cannot fold a card nobody aimed at.
    #[test]
    fn the_press_that_focused_the_window_still_drags() {
        let mut s = State {
            view_origin: (0, 0),
            view_height: 10,
            screen: vec!["hello world".to_string(); 12],
            ..State::default()
        };
        // A card head on the row the press lands on: a click there folds it.
        s.view_cards.insert(3, 42);

        // Let go without moving: no fold, and nothing selected.
        apply(&mut s, &Action::ActivatingPress(2, 3));
        assert!(s.dragging, "the press must start a drag");
        apply(&mut s, &Action::Release);
        assert_ne!(s.view_open.get(&42), Some(&true), "an incidental click folded a card");
        assert!(s.selection.is_none(), "a press that never moved selected something");

        // With movement it is a drag like any other — this is the gesture that was being lost.
        apply(&mut s, &Action::ActivatingPress(2, 3));
        apply(&mut s, &Action::DragTo(8, 3));
        apply(&mut s, &Action::Release);
        assert_eq!(s.selection.as_deref(), Some("llo wor"), "the activating press could not drag");

        // **And an ordinary press still clicks**, which is what the grace protects.
        apply(&mut s, &Action::Press(2, 3));
        apply(&mut s, &Action::Release);
        assert_eq!(s.view_open.get(&42), Some(&true), "a plain click no longer folds");
    }

    /// **The end of it is news for the conversation that asked, and for no other.** The row goes
    /// from every thread — the process really is gone — but the word does not: in a thread that
    /// never started it, it is news about somebody else's work on the one line that exists to say
    /// what is happening here.
    #[test]
    fn another_conversations_job_finishing_says_nothing_here() {
        let mut s = state();
        s.session_id = Some("s-here".into());
        apply(
            &mut s,
            &Action::Frame(Frame::JobStart {
                id: "b1".into(),
                label: "build".into(),
                session: Some("s-elsewhere".into()),
            }),
        );
        apply(&mut s, &Action::Frame(Frame::JobEnded { id: "b1".into(), ok: true, secs: 3 }));

        assert!(s.jobs.is_empty(), "the row must go from every conversation");
        assert_eq!(s.status(), None, "another conversation's job was announced here");
    }

    /// `/jobs` says **only the list and how to stop**. Dumping logs would cover the transcript.
    #[test]
    fn the_jobs_command_lists_what_runs_and_how_to_stop_it() {
        let mut s = state();
        // The words come from `lang` — hardcoding them here breaks when the screen language changes.
        assert_eq!(jobs_text(&s.jobs, s.lang, Some("s1")), s.lang.jobs_none());
        apply(
            &mut s,
            &Action::Frame(Frame::JobStart {
                id: "b1".into(),
                label: "cargo build".into(),
                session: None,
            }),
        );
        let text = jobs_text(&s.jobs, s.lang, Some("s1"));
        assert!(text.contains("b1") && text.contains("cargo build"), "{text}");
        assert!(text.contains("/jobs stop"), "{text}");
    }

    #[test]
    fn opening_and_closing_a_shell_updates_the_shells_list() {
        let mut s = state();
        apply(&mut s, &Action::Frame(Frame::ShellOpened { id: "p1".into(), name: "zsh".into() }));
        assert_eq!(s.shells.len(), 1);
        // The same one arriving twice must not produce two entries.
        apply(&mut s, &Action::Frame(Frame::ShellOpened { id: "p1".into(), name: "zsh".into() }));
        assert_eq!(s.shells.len(), 1);
        apply(&mut s, &Action::Frame(Frame::ShellClosed { id: "p1".into() }));
        assert!(s.shells.is_empty());
    }

    /// Cancelling only means something while something is running.
    #[test]
    fn esc_cancels_only_while_a_turn_runs() {
        let mut s = state();
        assert!(on_key(&s, key(KeyCode::Esc, KeyModifiers::NONE)).is_empty());
        apply(&mut s, &Action::Frame(Frame::Status { running: true }));
        assert_eq!(on_key(&s, key(KeyCode::Esc, KeyModifiers::NONE)), vec![Action::Cancel]);
    }

    /// **Leaving is not stopping** (user decision, 2026-09-18, issue #35).
    ///
    /// Quitting used to cancel the turn on the server as well, so closing the window stopped the
    /// work wherever the person happened to be in it — and the key a hand reaches for to get out
    /// of a terminal is not a key that is supposed to stop anything. It does not any more:
    /// **`Esc` is the only thing that stops a turn.** What the turn does once the node is gone is
    /// the server's business, and it says so in the thread.
    ///
    /// A stop sent on the way out is a stop nobody asked for: with the turn cut and the window
    /// gone, there is nothing left to watch it end on.
    #[test]
    fn quitting_while_a_turn_runs_asks_the_server_for_nothing() {
        let mut s = state();
        let mut session = Session::new();
        session.switch_to("세션-1".into(), None);
        apply(&mut s, &Action::Frame(Frame::Status { running: true }));

        // **Nothing is derived to send.** `turn_to_stop` is gone from the exit path, and this is
        // what stood there: a session with a turn running, which used to come back as that
        // session's id. There is no such helper to call any more, so what is locked here is the
        // state it read — a running turn, in a session that exists — and that nothing about it is
        // sent on the way out.
        assert!(s.running, "a turn is not running, so this test says nothing");
        assert!(session.id().is_some(), "a session with no id has nothing to cancel anyway");
    }

    /// **Leaving a session clears the previous one's turn state.** Without that the status line
    /// freezes on "working" (a new session has no stream, so nobody sets it back to false) and
    /// what was held goes out to the wrong session.
    #[test]
    fn leaving_a_session_clears_the_old_turn_state() {
        let mut s = state();
        s.running = true;
        s.stopping = true;
        s.queued.push("나중에 보낼 말".into());
        s.flush_queue = true;

        leave_session(&mut s);

        assert!(!s.running, "running is still set");
        assert!(!s.stopping, "stopping is still set");
        assert!(s.queued.is_empty(), "the queue was not drained: {:?}", s.queued);
        assert!(!s.flush_queue, "the flush signal is still set");
    }

    /// **A message sent in a new thread is not tied to the previous session's turn.** The previous
    /// turn state was cleared (`leave_session`), so what is typed here does not leak into the queue
    /// and goes straight into the sent history. Without that clearing, `running` would still be set,
    /// this message would join the queue, and a new session has no stream to drain it.
    #[test]
    fn a_fresh_thread_does_not_queue_messages_behind_the_old_turn() {
        let mut s = state();
        s.running = true; // the previous session's turn is running
                          // **Nowhere to send it, so it is held.** A live connection no longer holds anything —
                          // attacca takes a mid-turn message and carries it to the next turn.
        s.connected = false;
        apply(&mut s, &Action::Submit("앞 턴에 담아 둔 말".into()));
        assert_eq!(s.queued, vec!["앞 턴에 담아 둔 말"]);

        // A new thread was opened — the previous session's turn state gets cleared.
        leave_session(&mut s);
        s.connected = true; // attached again, in the new thread
        assert!(
            s.queued.is_empty(),
            "the queue from the previous turn survived into the new screen: {:?}",
            s.queued
        );

        // A message sent in a new thread does not leak into the queue; it enters the sent history at once.
        apply(&mut s, &Action::Submit("새 쓰레드에서 보낸 말".into()));
        assert!(
            s.queued.is_empty(),
            "the message for the new thread went to the queue: {:?}",
            s.queued
        );
        assert_eq!(s.sent, vec!["새 쓰레드에서 보낸 말"]);
    }

    /// What the strip shows is replaced wholesale, never merged.
    #[test]
    fn a_git_frame_replaces_what_the_strip_shows() {
        let mut s = state();
        assert_eq!(s.repo, None);
        let got = crate::repo::Repo { branch: "main".into(), staged: 1, ..Default::default() };
        apply(&mut s, &Action::Frame(Frame::Git(Some(got.clone()))));
        assert_eq!(s.repo, Some(got));
        // Leaving a repository behind must clear it, not keep the last thing it said.
        apply(&mut s, &Action::Frame(Frame::Git(None)));
        assert_eq!(s.repo, None);
    }

    /// **An Enter arriving mid-burst becomes a newline** — the paste protection for
    /// terminals without bracketed paste. But only when Enter really means "send" there.
    #[test]
    fn a_burst_enter_while_typing_becomes_a_newline() {
        let mut s = state();
        apply(&mut s, &Action::Insert('a'));
        assert!(
            enter_becomes_newline(&s, &key(KeyCode::Enter, KeyModifiers::NONE), true),
            "a burst Enter must be a newline"
        );
    }

    /// Outside a burst an Enter is a send — the interval between keys decides.
    #[test]
    fn a_lone_enter_is_not_a_paste_newline() {
        let mut s = state();
        apply(&mut s, &Action::Insert('a'));
        assert!(!enter_becomes_newline(&s, &key(KeyCode::Enter, KeyModifiers::NONE), false));
    }

    /// A Windows key-release must not become a newline — the same filtering `on_key` does.
    #[test]
    fn a_burst_release_enter_is_not_a_newline() {
        let mut s = state();
        apply(&mut s, &Action::Insert('a'));
        let release =
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Release);
        assert!(!enter_becomes_newline(&s, &release, true));
    }

    /// **The input method's commit is not a paste.** fcitx hands the app the syllable it was
    /// composing and the Enter in the same read, microseconds apart — the case reported as "the
    /// first Enter after a word goes to the next line": with one key counted as a burst, the
    /// message only left on the second Enter.
    #[test]
    fn a_committed_syllable_does_not_turn_the_enter_into_a_newline() {
        let mut s = state();
        for c in "안녕".chars() {
            apply(&mut s, &Action::Insert(c));
        }
        let mut burst = PasteBurst::default();
        let now = Instant::now();
        // The syllable still being composed, committed by the Enter, and then the Enter.
        assert!(!burst.key(&key(KeyCode::Char('녕'), KeyModifiers::NONE), now));
        let in_burst = burst.key(&key(KeyCode::Enter, KeyModifiers::NONE), now);
        assert!(!in_burst, "one committed character is not a paste");
        // Which is what decides it: not a burst, so this Enter sends.
        assert!(!enter_becomes_newline(&s, &key(KeyCode::Enter, KeyModifiers::NONE), in_burst));
    }

    /// **A run is what a paste looks like.** Five keys in a row at paste speed, and the Enter
    /// among them is a newline — the protection this rule was written for.
    #[test]
    fn a_run_of_keys_at_paste_speed_is_a_burst() {
        let mut burst = PasteBurst::default();
        let mut now = Instant::now();
        for (i, c) in "hello".chars().enumerate() {
            let in_run = burst.key(&key(KeyCode::Char(c), KeyModifiers::NONE), now);
            // Three keys have to arrive at paste speed before the next one is inside a run: the
            // first one can't be, and each of the other two has fewer than three behind it.
            assert_eq!(in_run, i > PASTE_RUN, "key {i}");
            now += Duration::from_millis(1);
        }
        assert!(
            burst.key(&key(KeyCode::Enter, KeyModifiers::NONE), now),
            "an Enter inside a paste is a newline"
        );
    }

    /// Two keys a person typed, however close together, are not a paste either — and neither is
    /// a key they held down until it repeated.
    #[test]
    fn keys_at_a_hand_s_speed_are_never_a_burst() {
        let mut burst = PasteBurst::default();
        let mut now = Instant::now();
        for c in "안녕하세요".chars() {
            now += Duration::from_millis(120);
            assert!(!burst.key(&key(KeyCode::Char(c), KeyModifiers::NONE), now));
        }
        now += Duration::from_millis(120);
        assert!(!burst.key(&key(KeyCode::Enter, KeyModifiers::NONE), now));
    }

    /// **A release is not a key.** Windows sends a press and a release for each one; counted as
    /// keystrokes they would halve the interval a burst is measured over.
    #[test]
    fn a_key_release_neither_makes_nor_breaks_a_burst() {
        let mut burst = PasteBurst::default();
        let mut now = Instant::now();
        for _ in 0..5 {
            assert!(!burst.key(&key(KeyCode::Char('a'), KeyModifiers::NONE), now));
            let release = KeyEvent::new_with_kind(
                KeyCode::Char('a'),
                KeyModifiers::NONE,
                KeyEventKind::Release,
            );
            assert!(!burst.key(&release, now + Duration::from_millis(5)));
            now += Duration::from_millis(40);
        }
        let release =
            KeyEvent::new_with_kind(KeyCode::Enter, KeyModifiers::NONE, KeyEventKind::Release);
        assert!(!burst.key(&release, now));
        assert!(
            !burst.key(&key(KeyCode::Enter, KeyModifiers::NONE), now + Duration::from_millis(5)),
            "five slow presses are not a paste, however many releases came with them"
        );
    }

    /// **A running turn owes a frame when the breath steps, not on every tick.** Sixty frames a
    /// second for the whole of a turn is what the loop used to spend, and a frame is 12-20ms at
    /// this size in a debug build — the flicker reported while typing into a running turn.
    #[test]
    fn a_running_turn_owes_a_frame_when_the_breath_steps() {
        let mut s = state();
        s.running = true;
        let step = crate::widgets::transcript::breath_step(s.breath_ms());
        assert!(!tick_draws_for_the_breath(&s, step), "the breath had not stepped");
        // Fifty ticks inside one step: not one of them is a reason to draw.
        for _ in 0..50 {
            assert!(!tick_draws_for_the_breath(&s, step));
        }
        assert!(
            tick_draws_for_the_breath(&s, step + 1),
            "the breath stepped and nothing asked for a frame"
        );
        // Nothing running: there is no breath on the screen to draw.
        s.running = false;
        assert!(!tick_draws_for_the_breath(&s, step + 1));
    }

    /// **A turn costs twenty frames over the breath's period, not one per tick.** This is the
    /// whole of what the fix is worth: at 60fps a 1.6s period held ninety-six frames.
    #[test]
    fn the_breath_is_drawn_twenty_times_over_its_period() {
        use crate::widgets::transcript::{breath_step, BREATH_PERIOD_MS};
        let mut s = state();
        s.running = true;
        let mut asked = 0;
        let mut last = breath_step(0);
        for ms in (0..=BREATH_PERIOD_MS).step_by(16) {
            // The loop reads its own clock; this is that clock walked a tick at a time.
            s.breath_origin = std::time::Instant::now() - std::time::Duration::from_millis(ms);
            if tick_draws_for_the_breath(&s, last) {
                asked += 1;
            }
            last = breath_step(s.breath_ms());
        }
        assert_eq!(asked, 20, "a 1.6s period at 60fps asked for {asked} frames");
    }

    /// The picker's dot is a tempo too — the only animated thing left when no turn runs.
    #[test]
    fn the_pickers_dot_is_drawn_when_it_moves() {
        let mut s = state();
        let phase = crate::widgets::activity::blink_on(s.blink_ms());
        // No list up: nothing to move, however the clock turns.
        assert!(!picker_dot_moved(&s, phase));
        assert!(!picker_dot_moved(&s, !phase));
        // A list that is up, with nothing running in it, is not animated either —
        // `loading_projects` has no rows yet.
        s.picker = Some(crate::picker::Picker::loading_projects());
        assert!(!picker_dot_moved(&s, !phase));
    }

    /// With the command picker open, Enter is a pick. A burst must not swallow it — the
    /// case where a quick ↓→Enter inserted a newline into `/m` instead of picking.
    #[test]
    fn a_burst_enter_does_not_swallow_the_pickers_confirm() {
        let mut s = state();
        for c in "/m".chars() {
            apply(&mut s, &Action::Insert(c));
        }
        assert!(s.picker.is_some(), "the command list must be open");
        assert!(!enter_becomes_newline(&s, &key(KeyCode::Enter, KeyModifiers::NONE), true));
    }

    /// With the new-project form open, Enter confirms — it must not be swallowed by a burst.
    #[test]
    fn a_burst_enter_does_not_swallow_the_form_confirm() {
        let mut s = state();
        s.new_project = Some(crate::newproject::Form::new());
        assert!(!enter_becomes_newline(&s, &key(KeyCode::Enter, KeyModifiers::NONE), true));
    }

    /// While choosing an answer to a question, Enter confirms — same spot as a list.
    #[test]
    fn a_burst_enter_does_not_swallow_the_questions_confirm() {
        let mut s = state();
        s.asking = Some((
            7,
            crate::question::Answering::new(vec![crate::question::Step {
                header: None,
                question: "어느 쪽?".into(),
                multi: false,
                options: vec![
                    crate::question::Opt { label: "A".into(), description: None },
                    crate::question::Opt { label: "B".into(), description: None },
                ],
            }]),
        ));
        assert!(!enter_becomes_newline(&s, &key(KeyCode::Enter, KeyModifiers::NONE), true));
    }

    /// While typing free text in a question, that input is the send target — pasting
    /// several lines in a burst must not submit on the first line.
    #[test]
    fn a_burst_enter_keeps_multiline_pastes_in_the_free_answer() {
        let mut s = state();
        s.asking = Some((
            7,
            crate::question::Answering::new(vec![crate::question::Step {
                header: None,
                question: "하고 싶은 말?".into(),
                multi: false,
                options: vec![],
            }]),
        ));
        {
            let (_, a) = s.asking.as_mut().unwrap();
            a.typing = true;
            a.input.insert_str("한 줄");
        }
        assert!(enter_becomes_newline(&s, &key(KeyCode::Enter, KeyModifiers::NONE), true));
        // An empty field has nothing to newline — it submits as-is.
        {
            let (_, a) = s.asking.as_mut().unwrap();
            a.input.take();
        }
        assert!(!enter_becomes_newline(&s, &key(KeyCode::Enter, KeyModifiers::NONE), true));
    }

    /// **A failing terminal feature does not kill the screen.** On Windows crossterm 0.29's
    /// kitty keyboard protocol command (`PushKeyboardEnhancementFlags`) dies with
    /// `Unsupported`. Bundled in one `execute!`, that single command killed the whole
    /// screen — with no screen, instead of the enrollment code window the shell's waiting
    /// line was all you saw. The helper swallows the failure and carries on.
    #[test]
    fn a_failing_terminal_feature_does_not_kill_the_screen() {
        // The same failure `PushKeyboardEnhancementFlags` emits on Windows.
        struct Unsupported;
        impl crossterm::Command for Unsupported {
            fn write_ansi(&self, _f: &mut impl std::fmt::Write) -> std::fmt::Result {
                Ok(())
            }
            #[cfg(windows)]
            fn execute_winapi(&self) -> std::io::Result<()> {
                Err(std::io::Error::new(
                    std::io::ErrorKind::Unsupported,
                    "kitty keyboard protocol is not supported on Windows",
                ))
            }
        }
        // It must pass quietly — only the failed feature is lost, the screen still comes up.
        terminal_feature("unsupported", Unsupported);
    }
}

#[cfg(test)]
mod file_reference {
    use super::*;

    /// **Attached, unless a test says otherwise.** Almost every test here is about an app with a
    /// session behind it, and before the first connection nothing reaches outward by design.
    fn state() -> State {
        let mut s = State::new();
        // **Attached, and attached now.** What holds a message back is `!connected` — nowhere to
        // send it — so a test that wants that case says so itself.
        s.connected = true;
        s.ever_connected = true;
        s
    }

    fn drafted(text: &str) -> State {
        let mut s = state();
        for c in text.chars() {
            apply(&mut s, &Action::Insert(c));
        }
        s
    }

    /// **An `@` that is part of a word is not a reference.** Email addresses are written in
    /// drafts, and opening a file list in the middle of one would fight the person typing.
    #[test]
    fn only_an_at_that_starts_a_word_asks_for_a_file() {
        assert_eq!(at_token("@app", 4), Some((0, "app".into())));
        assert_eq!(at_token("look at @src/a", 14), Some((8, "src/a".into())));
        assert_eq!(at_token("@", 1), Some((0, String::new())), "the bare @ opens the whole list");

        assert_eq!(at_token("you@example.com", 15), None, "an address is not a reference");
        // The reference ends at the whitespace. Carrying on with the sentence closes the list
        // rather than leaving it up over words that have nothing to do with it.
        assert_eq!(at_token("@src/a and then", 15), None);
        // A cursor moved in front of the `@` is not typing it.
        assert_eq!(at_token("@app", 0), None);
    }

    /// **The walk is asked for once and only off the loop.** `apply` is pure, so all it can do is
    /// raise the flag; walking a checkout on the draw loop is the freeze that
    /// `### 목록과 히스토리는 루프 밖에서 읽는다` exists to prevent.
    #[test]
    fn the_first_at_asks_for_the_walk_and_shows_that_it_is_loading() {
        let mut s = drafted("@");
        assert!(s.files_wanted, "the walk was never asked for");
        let p = s.picker.as_ref().expect("the box goes up before the answer does");
        assert!(p.loading);
        assert!(matches!(p.level, crate::picker::Level::Files { at: 0 }));

        // Typing more while it is still out must not ask again — one walk per run.
        s.files_wanted = false;
        apply(&mut s, &Action::Insert('a'));
        assert!(!s.files_wanted, "the walk was asked for twice");

        // When it lands, the list fills in and narrows to what has been typed so far.
        apply(&mut s, &Action::Frame(Frame::Files(vec!["src/app.rs".into(), "README.md".into()])));
        let p = s.picker.as_ref().unwrap();
        assert!(!p.loading);
        // Both hold an "a"; the one whose *name* starts with it comes first.
        assert_eq!(p.rows[0].label, "src/app.rs", "rows: {:?}", p.rows);

        // Typing on narrows further, with no second walk.
        apply(&mut s, &Action::Insert('p'));
        let p = s.picker.as_ref().unwrap();
        assert_eq!(p.rows.len(), 1, "narrowed to what follows the @: {:?}", p.rows);
        assert!(!s.files_wanted, "narrowing must not walk the disk again");
    }

    /// **A walk that lands on a screen that moved on is kept, not drawn.** It takes as long as it
    /// takes, and the interesting case is `Esc`: the list is dismissed while the `@…` is still
    /// sitting in the draft, so the reference alone cannot say whether the list is wanted. Only
    /// the list still being up can. Putting it back would undo a dismissal the person just made.
    #[test]
    fn a_walk_that_arrives_after_the_list_was_dismissed_does_not_reopen_it() {
        let mut s = drafted("@a");
        s.picker = None; // what Esc leaves behind: no list, but the `@a` is still typed
        apply(&mut s, &Action::Frame(Frame::Files(vec!["src/app.rs".into()])));
        assert!(s.picker.is_none(), "the late answer put a dismissed list back up");
        assert_eq!(s.files.len(), 1, "but it is kept, so the next @ needs no second walk");

        // Erasing the reference closes it too, and that one `follow_the_at` handles on its own.
        let mut s = drafted("@a");
        apply(&mut s, &Action::Backspace);
        apply(&mut s, &Action::Backspace);
        assert!(s.picker.is_none(), "erasing the @ closes the list");
    }

    /// **Picking replaces the reference in place.** The draft is a sentence being written, so the
    /// path goes exactly where the `@…` was and the rest of the sentence survives.
    #[test]
    fn picking_a_file_replaces_the_reference_and_leaves_the_sentence() {
        let mut s = drafted("read @app please");
        // Put the cursor back inside the reference, where it was when the list opened.
        for _ in 0.." please".len() {
            apply(&mut s, &Action::Left);
        }
        s.files = vec!["crates/zyris-code/src/app.rs".into()];
        follow_the_at(&mut s);
        let pick = s.picker.as_ref().unwrap().pick().unwrap();
        assert_eq!(
            pick,
            crate::picker::Pick::InsertPath { at: 5, path: "crates/zyris-code/src/app.rs".into() }
        );
        let crate::picker::Pick::InsertPath { at, path } = &pick else { unreachable!() };
        insert_path(&mut s, *at, path);
        assert_eq!(s.input.text, "read crates/zyris-code/src/app.rs please");
        assert_eq!(s.input.cursor, "read crates/zyris-code/src/app.rs".chars().count());
        assert!(s.picker.is_none(), "the list closes once it has been used");
    }

    /// **A hit on the file's own name beats one anywhere in the path.** Typing `app` means
    /// `app.rs`; a path that merely contains those letters is a worse answer, and putting it
    /// first makes the list feel like it ignored what was typed.
    #[test]
    fn the_file_you_named_ranks_above_a_path_that_merely_contains_it() {
        let all: Vec<String> =
            vec!["docs/apparatus/notes.md".into(), "src/app.rs".into(), "src/happy.rs".into()];
        let p = crate::picker::Picker::files(&all, "app", 0);
        let labels: Vec<&str> = p.rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, vec!["src/app.rs", "src/happy.rs", "docs/apparatus/notes.md"]);
    }
}

#[cfg(test)]
mod history_search {
    use super::*;

    /// **Attached, unless a test says otherwise.** Almost every test here is about an app with a
    /// session behind it, and before the first connection nothing reaches outward by design.
    fn state() -> State {
        let mut s = State::new();
        // **Attached, and attached now.** What holds a message back is `!connected` — nowhere to
        // send it — so a test that wants that case says so itself.
        s.connected = true;
        s.ever_connected = true;
        s
    }

    fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    fn with_history(sent: &[&str]) -> State {
        let mut s = state();
        s.sent = sent.iter().map(|t| t.to_string()).collect();
        s
    }

    /// **The search types into itself, never into the draft.** It is opened over a message being
    /// written — that is when someone reaches for something they said before — so a search that
    /// swallowed those keystrokes into the draft would wreck the very thing it was opened to help.
    #[test]
    fn searching_the_history_leaves_the_draft_untouched() {
        let mut s = with_history(&["fix the parser", "run the tests", "fix the picker"]);
        for c in "half-written".chars() {
            apply(&mut s, &Action::Insert(c));
        }
        apply(&mut s, &Action::OpenHistory);

        // A character now goes to the query, not to the draft.
        assert_eq!(
            on_key(&s, key(KeyCode::Char('f'), KeyModifiers::NONE)),
            vec![Action::PickType('f')]
        );
        for c in "fix".chars() {
            apply(&mut s, &Action::PickType(c));
        }
        assert_eq!(s.input.text, "half-written", "the search ate the draft");

        let p = s.picker.as_ref().unwrap();
        let labels: Vec<&str> = p.rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, vec!["fix the picker", "fix the parser"], "newest first");

        // Backspace widens the search rather than editing the draft.
        apply(&mut s, &Action::PickErase);
        assert_eq!(s.picker.as_ref().unwrap().rows.len(), 2, "still both `fi…` messages");
        for _ in 0..2 {
            apply(&mut s, &Action::PickErase);
        }
        assert_eq!(s.picker.as_ref().unwrap().rows.len(), 3, "an empty query is everything");
        assert_eq!(s.input.text, "half-written");
    }

    /// **Picking replaces the draft.** What was searched for was a whole message, so that is what
    /// comes back — spliced into the half-written line it would be a sentence nobody wrote.
    #[test]
    fn picking_from_the_history_replaces_the_draft_and_leaves_the_cursor_at_the_end() {
        let mut s = with_history(&["run the tests"]);
        for c in "scrap this".chars() {
            apply(&mut s, &Action::Insert(c));
        }
        apply(&mut s, &Action::OpenHistory);
        let pick = s.picker.as_ref().unwrap().pick().unwrap();
        assert_eq!(pick, crate::picker::Pick::UseHistory { text: "run the tests".into() });
        pick_history(&mut s, pick);
        assert_eq!(s.input.text, "run the tests");
        assert_eq!(s.input.cursor, "run the tests".chars().count(), "ready to edit before sending");
        assert!(s.picker.is_none());
    }

    /// Nothing sent yet means nothing to search — an empty box reads as broken.
    #[test]
    fn the_search_does_not_open_with_nothing_to_search() {
        let mut s = state();
        apply(&mut s, &Action::OpenHistory);
        assert!(s.picker.is_none());
    }

    /// **A multi-line message is flattened for the row, not for the pick.** It would otherwise
    /// take over the list, and what comes back has to be the message as it was written.
    #[test]
    fn a_multi_line_message_stays_one_row_but_comes_back_whole() {
        let mut s = with_history(&["first line\nsecond line"]);
        apply(&mut s, &Action::OpenHistory);
        let p = s.picker.as_ref().unwrap();
        assert_eq!(p.rows[0].label, "first line second line");
        let pick = p.pick().unwrap();
        pick_history(&mut s, pick);
        assert_eq!(s.input.text, "first line\nsecond line");
    }

    /// Drives the real thing rather than a copy of it.
    fn pick_history(state: &mut State, pick: crate::picker::Pick) {
        let crate::picker::Pick::UseHistory { text } = pick else { unreachable!() };
        use_history(state, text);
    }
}

#[cfg(test)]
mod polish {
    use super::*;

    /// **Attached, unless a test says otherwise.** Almost every test here is about an app with a
    /// session behind it, and before the first connection nothing reaches outward by design.
    fn state() -> State {
        let mut s = State::new();
        // **Attached, and attached now.** What holds a message back is `!connected` — nowhere to
        // send it — so a test that wants that case says so itself.
        s.connected = true;
        s.ever_connected = true;
        s
    }

    /// **Any edit to the draft re-decides the list, not just typing and backspace.** `Ctrl+U` on
    /// `@app` leaves no reference behind, so a file list still sitting there is pointing at a
    /// question that is no longer being asked.
    #[test]
    fn cutting_the_reference_away_closes_the_list_too() {
        let mut s = state();
        s.files = vec!["src/app.rs".into()];
        for c in "@app".chars() {
            apply(&mut s, &Action::Insert(c));
        }
        assert!(s.picker.is_some(), "the @ opened the list");
        apply(&mut s, &Action::KillToStart);
        assert_eq!(s.input.text, "");
        assert!(s.picker.is_none(), "the list outlived the reference it was for");
    }

    /// The same for the slash list — `Ctrl+W` back over `/rules` leaves no command being typed.
    #[test]
    fn cutting_a_command_away_closes_the_command_list() {
        let mut s = state();
        for c in "/rules".chars() {
            apply(&mut s, &Action::Insert(c));
        }
        assert!(s.picker.is_some());
        apply(&mut s, &Action::DeleteWord);
        assert!(s.picker.is_none(), "the command list outlived the command");
    }

    /// **Moving the cursor out of a reference closes the list.** The reference ends at the word,
    /// so a cursor that walked off it is no longer typing one.
    #[test]
    fn walking_the_cursor_off_the_reference_closes_the_list() {
        let mut s = state();
        s.files = vec!["src/app.rs".into()];
        for c in "@app x".chars() {
            apply(&mut s, &Action::Insert(c));
        }
        assert!(s.picker.is_none(), "the space already ended the reference");
        for _ in 0..2 {
            apply(&mut s, &Action::Left);
        }
        assert!(s.picker.is_some(), "back inside the reference, the list is wanted again");
    }
}

/// **Interaction flows across surfaces** — what a key, a frame and the loop's hand-off do together
/// (UI audit C).
#[cfg(test)]
mod interaction {
    use super::*;
    use crate::event::EntryKind;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    /// Attached, and attached now — the same default as the other test modules.
    fn state() -> State {
        let mut s = State::new();
        s.connected = true;
        s.ever_connected = true;
        s
    }

    fn key(code: KeyCode, mods: KeyModifiers) -> KeyEvent {
        KeyEvent::new(code, mods)
    }

    /// The lines echoed locally and not yet replaced by the server's copy.
    fn echoes(s: &mut State) -> Vec<String> {
        s.timeline
            .items()
            .iter()
            .filter_map(|item| match item {
                crate::timeline::Item::User { seq, text } if *seq < 0 => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    /// A one-step question with two options, as the stream delivers it.
    fn question_frame(seq: i64) -> Action {
        let opt = |label: &str| crate::question::Opt { label: label.into(), description: None };
        Action::Frame(Frame::Event {
            cursor: seq,
            entry: Some(crate::event::Entry {
                id: None,
                seq,
                kind: EntryKind::Question {
                    steps: vec![crate::question::Step {
                        header: None,
                        question: "which one?".into(),
                        multi: false,
                        options: vec![opt("A"), opt("B")],
                    }],
                    answered: false,
                },
            }),
            todo: None,
            plan: None,
        })
    }

    fn type_in(s: &mut State, text: &str) {
        for c in text.chars() {
            apply(s, &Action::Insert(c));
        }
    }

    /// **A line typed mid-turn is handed to the sender, not only echoed.** `apply` stopped holding
    /// it and the loop kept skipping every `Submit` while a turn ran, so the line showed as sent
    /// and the agent never saw it (C1). Now the one decision is `apply`'s, and the loop sends
    /// whatever it leaves in the outbox.
    #[test]
    fn a_line_typed_during_a_turn_is_handed_to_the_sender() {
        let mut s = state();
        s.running = true;
        type_in(&mut s, "그거 말고 이거");
        for action in on_key(&s, key(KeyCode::Enter, KeyModifiers::NONE)) {
            apply(&mut s, &action);
        }
        assert_eq!(s.outbox.as_deref(), Some("그거 말고 이거"), "nothing was handed over to send");
        assert!(s.queued.is_empty());
    }

    /// Held messages never reach the outbox — they go out through the queue, once there is
    /// somewhere to send them.
    #[test]
    fn a_held_message_is_not_handed_to_the_sender() {
        let mut s = state();
        s.connected = false;
        apply(&mut s, &Action::Submit("나중에".into()));
        assert!(s.outbox.is_none());
        assert_eq!(s.queued, vec!["나중에"]);
    }

    /// **A send that failed gives the words back.** The draft used to be empty and the echo stayed
    /// in the conversation as if delivered, with a six-second notice as the only trace (C11).
    #[test]
    fn a_failed_send_comes_back_into_the_draft_and_off_the_conversation() {
        let mut s = state();
        apply(&mut s, &Action::Submit("보낼 말".into()));
        assert_eq!(echoes(&mut s), vec!["보낼 말"]);
        // Typing had started again while the send was out.
        type_in(&mut s, "다음 말");

        let text = s.outbox.take().expect("handed over");
        s.unsend(&text, "timed out".into());
        assert_eq!(s.input.text, "보낼 말\n다음 말", "the words did not come back");
        assert!(echoes(&mut s).is_empty(), "the echo still reads as delivered");
        assert_eq!(s.status_severity(), Severity::Error);
    }

    /// **Answering a question leaves the draft alone.** The answer used to be written into the
    /// input and sent from there, which threw away whatever was being typed when the question came
    /// (C12).
    #[test]
    fn answering_a_question_keeps_the_draft() {
        let mut s = state();
        type_in(&mut s, "반쯤 쓴 말");
        apply(&mut s, &question_frame(4));
        // Pick A, skip on to the review screen, submit.
        apply(&mut s, &Action::AskConfirm);
        apply(&mut s, &Action::AskDown);
        apply(&mut s, &Action::AskDown);
        apply(&mut s, &Action::AskDown);
        apply(&mut s, &Action::AskConfirm);
        assert!(s.asking.as_ref().is_some_and(|(_, a)| a.in_review()), "not on the review screen");
        apply(&mut s, &Action::AskConfirm);

        assert!(s.asking.is_none());
        assert_eq!(s.input.text, "반쯤 쓴 말", "the draft was replaced by the answer");
        assert!(s.outbox.as_deref().is_some_and(|a| a.contains("which one?") && a.contains('A')));
    }

    /// **Declining a question takes a second Enter** (C27); any other key takes it back.
    #[test]
    fn declining_a_question_needs_a_second_enter() {
        let mut s = state();
        apply(&mut s, &question_frame(4));
        apply(&mut s, &Action::AskConfirm);
        for _ in 0..3 {
            apply(&mut s, &Action::AskDown);
        }
        apply(&mut s, &Action::AskConfirm);
        assert!(s.asking.as_ref().is_some_and(|(_, a)| a.in_review()));
        // Up wraps from Submit to Reject.
        press(&mut s, KeyCode::Up, KeyModifiers::NONE);
        press(&mut s, KeyCode::Enter, KeyModifiers::NONE);
        assert!(s.asking.as_ref().is_some_and(|(_, a)| a.reject_armed), "first Enter did not arm");
        assert!(s.outbox.is_none(), "declined on one Enter");
        // Another key cancels, and the next Enter has to arm again.
        press(&mut s, KeyCode::Down, KeyModifiers::NONE);
        assert!(s.asking.as_ref().is_some_and(|(_, a)| !a.reject_armed));
        assert!(s.outbox.is_none());
        press(&mut s, KeyCode::Enter, KeyModifiers::NONE);
        assert!(s.asking.as_ref().is_some_and(|(_, a)| a.reject_armed));
        press(&mut s, KeyCode::Enter, KeyModifiers::NONE);
        assert!(s.asking.is_none());
        assert_eq!(s.outbox.as_deref(), Some(s.lang.question_refused()));
    }

    /// **A card over a draft ignores Space and Enter for a moment** (C12); over an empty one it
    /// does not wait.
    #[test]
    fn a_card_over_a_draft_holds_space_and_enter_off_for_a_moment() {
        let mut s = state();
        type_in(&mut s, "half a sentence");
        apply(&mut s, &question_frame(4));
        let t0 = Instant::now();
        let enter = key(KeyCode::Enter, KeyModifiers::NONE);
        let space = key(KeyCode::Char(' '), KeyModifiers::NONE);
        assert!(s.asking.as_ref().unwrap().1.guard_until.is_some(), "no guard over a draft");
        // Just after opening both keys are dropped; Up still works.
        s.asking.as_mut().unwrap().1.guard_from(t0);
        let a = &s.asking.as_ref().unwrap().1;
        assert!(ask_key(a, enter, false, t0).is_empty());
        assert!(ask_key(a, space, false, t0).is_empty());
        assert_eq!(ask_key(a, key(KeyCode::Down, KeyModifiers::NONE), false, t0).len(), 1);
        // Past the window they act normally.
        let later = t0 + crate::question::Answering::GUARD;
        assert_eq!(ask_key(a, enter, false, later), vec![Action::AskConfirm]);

        let mut s = state();
        apply(&mut s, &question_frame(4));
        assert!(s.asking.as_ref().unwrap().1.guard_until.is_none(), "an empty draft waited");
    }

    /// **Blank is empty.** Spaces and a stray newline used to go out as a message (C24).
    #[test]
    fn a_blank_draft_is_not_sent() {
        let mut s = state();
        type_in(&mut s, "  \n ");
        assert_eq!(on_key(&s, key(KeyCode::Enter, KeyModifiers::NONE)), vec![]);
    }

    /// **While a thread loads, what is typed waits for it** and goes out once it has landed —
    /// sent at once, it went with the old thread's cursor and its echo was wiped by the history
    /// (C14).
    #[test]
    fn a_message_typed_while_a_thread_loads_goes_out_when_it_lands() {
        let mut s = state();
        s.loading_history = true;
        apply(&mut s, &Action::Submit("로딩 중에 친 말".into()));
        assert!(s.outbox.is_none(), "sent into a thread that is not on screen yet");
        assert_eq!(s.queued, vec!["로딩 중에 친 말"]);

        apply(&mut s, &Action::Frame(Frame::History { entries: vec![] }));
        assert!(!s.loading_history);
        assert_eq!(s.queued, vec!["로딩 중에 친 말"], "the history landing threw it away");
        assert!(s.flush_queue, "nothing asks for it to go out");
    }

    /// **Leaving a thread gives back what was held for it**, rather than dropping it or sending it
    /// into the next one.
    #[test]
    fn leaving_a_thread_puts_held_messages_back_in_the_draft() {
        let mut s = state();
        s.connected = false;
        apply(&mut s, &Action::Submit("하나".into()));
        apply(&mut s, &Action::Submit("둘".into()));
        type_in(&mut s, "쓰는 중");
        leave_session(&mut s);
        assert!(s.queued.is_empty());
        assert_eq!(s.input.text, "하나\n둘\n쓰는 중");
    }

    /// **Leaving a thread ends its loading**, so "Loading..." cannot outlive the fetch that was
    /// abandoned (C13).
    #[test]
    fn leaving_a_thread_while_it_loads_ends_the_loading() {
        let mut s = state();
        s.loading_history = true;
        leave_session(&mut s);
        assert!(!s.loading_history);
    }

    fn plan_frame(seq: i64, decided: bool) -> Action {
        let plan = crate::plan::Submitted { seq, markdown: "# Plan".into(), decided };
        Action::Frame(Frame::Event {
            cursor: seq,
            entry: None,
            todo: None,
            plan: Some(Box::new(plan)),
        })
    }

    /// **A plan belongs to its thread.** Left behind, Enter on the next thread's empty draft sent
    /// the approval there (C6).
    #[test]
    fn leaving_a_thread_leaves_its_plan_behind() {
        let mut s = state();
        apply(&mut s, &plan_frame(5, false));
        leave_session(&mut s);
        assert!(s.plan.is_none());
        assert_eq!(on_key(&s, key(KeyCode::Enter, KeyModifiers::NONE)), vec![]);
    }

    /// **Coming back to a thread shows the plan it is still waiting on**, not one already agreed.
    /// Leaving drops it, so the thread's own history is where it has to come from.
    #[test]
    fn a_thread_comes_back_with_the_plan_it_is_waiting_on() {
        let mut s = state();
        let past = |seq: i64, decided: bool| Past {
            cursor: seq,
            entry: None,
            todo: None,
            plan: Some(Box::new(crate::plan::Submitted {
                seq,
                markdown: "# Plan".into(),
                decided,
            })),
        };
        apply(&mut s, &Action::Frame(Frame::History { entries: vec![past(5, true)] }));
        assert!(s.plan.is_none(), "an agreed plan came back up");

        apply(
            &mut s,
            &Action::Frame(Frame::History { entries: vec![past(5, true), past(9, false)] }),
        );
        assert_eq!(s.plan.as_ref().map(|p| p.seq), Some(9));
    }

    /// **`/github login` returns at once, with the screen up and busy.** It used to run device
    /// flow awaited on the loop — nothing drawn, no key read, and the watchdog ended the app a
    /// minute in (C3). A current-thread runtime never polls the spawned sign-in here, because the
    /// test never yields: what is checked is that the command itself does not wait.
    #[tokio::test(flavor = "current_thread")]
    async fn github_login_opens_the_screen_instead_of_waiting() {
        use crate::command::AccountAction;
        use crate::github::auth::Role;
        let mut s = state();
        let (tx, _rx) = mpsc::unbounded_channel();
        let said = run_github(&mut s, Some(AccountAction::Login(Role::User)), &tx);
        assert!(said.is_empty(), "{said}");
        assert!(s.github_form.as_ref().is_some_and(|f| f.busy), "the sign-in has no screen");
    }

    /// **A code with nowhere to go goes into the conversation**, the way the screen's comment
    /// always said it did — the screen can be closed while the sign-in carries on.
    #[test]
    fn a_github_code_with_the_screen_closed_is_still_said() {
        let mut s = state();
        apply(
            &mut s,
            &Action::Frame(Frame::Github(GithubNews::Code {
                code: "WXQR-7KBD".into(),
                uri: "https://github.com/login/device".into(),
                role: crate::github::auth::Role::User,
            })),
        );
        let said = s.timeline.items().iter().any(|item| {
            matches!(item, crate::timeline::Item::System { text, .. } if text.contains("WXQR-7KBD"))
        });
        assert!(said, "the code was dropped");
    }

    fn press(s: &mut State, code: KeyCode, mods: KeyModifiers) {
        for action in on_key(s, key(code, mods)) {
            apply(s, &action);
        }
    }

    /// Every form that can be up when a question lands, alone.
    fn with_each_form() -> Vec<(&'static str, State)> {
        let mut github = state();
        github.github_form = Some(crate::githubform::Form::default());
        let mut project = state();
        project.new_project = Some(crate::newproject::Form::new());
        vec![("github", github), ("new project", project)]
    }

    /// **A question over a form answers to its keys.** `on_key` routed Esc, Enter and the arrows to
    /// the card, and the form branches of `apply` swallowed every one of them — the screen was
    /// wedged until the process was killed (C4).
    #[test]
    fn a_question_over_a_form_takes_its_keys() {
        for (name, mut s) in with_each_form() {
            apply(&mut s, &question_frame(3));
            press(&mut s, KeyCode::Down, KeyModifiers::NONE);
            assert_eq!(s.asking.as_ref().map(|(_, a)| a.cursor), Some(1), "{name}: ↓ was lost");
            press(&mut s, KeyCode::Enter, KeyModifiers::NONE);
            assert!(s.asking.as_ref().is_some_and(|(_, a)| a.is_chosen(1)), "{name}: Enter lost");
            press(&mut s, KeyCode::Esc, KeyModifiers::NONE);
            assert!(s.asking.is_none(), "{name}: Esc did not put the card away");
            // With the card gone, the form has the keys again.
            press(&mut s, KeyCode::Esc, KeyModifiers::NONE);
            assert!(s.github_form.is_none() && s.new_project.is_none(), "{name}: form stuck");
        }
    }

    /// **Ctrl+C arms the quit from every surface.** Its arming was swallowed by the forms, so the
    /// second press could never quit (C4).
    #[test]
    fn ctrl_c_arms_the_quit_from_every_form() {
        for (name, mut s) in with_each_form() {
            press(&mut s, KeyCode::Char('c'), KeyModifiers::CONTROL);
            assert!(s.quit_pending(), "{name}: the first Ctrl+C was swallowed");
            assert_eq!(
                on_key(&s, key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
                vec![Action::Quit],
                "{name}"
            );
        }
    }

    /// **The enrolment window over a form closes on Esc.** The form swallowed its close too.
    #[test]
    fn the_enrolment_window_over_a_form_closes() {
        for (name, mut s) in with_each_form() {
            s.enroll = Some(EnrollView {
                code: "ABCD".into(),
                uri: "https://example.com".into(),
                expires_at: Instant::now() + Duration::from_secs(60),
                phase: EnrollPhase::Waiting,
            });
            press(&mut s, KeyCode::Esc, KeyModifiers::NONE);
            assert!(s.enroll.is_none(), "{name}: the window stayed");
            assert!(s.github_form.is_some() || s.new_project.is_some(), "{name}: form went too");
        }
    }

    /// **A paste goes where a key would have.** It landed in the draft behind a history search,
    /// out of sight, and went out with the next Enter (C8).
    #[test]
    fn a_paste_into_the_history_search_searches() {
        let mut s = state();
        s.sent = vec!["빌드 고쳐".into(), "테스트 돌려".into()];
        apply(&mut s, &Action::OpenHistory);
        apply(&mut s, &Action::Paste("테스트".into()));
        assert_eq!(s.input.text, "", "the paste went into the hidden draft");
        assert!(matches!(
            s.picker.as_ref().map(|p| &p.level),
            Some(crate::picker::Level::History { query }) if query == "테스트"
        ));
    }

    /// Nothing under a panel, a card or a list of its own takes a paste.
    #[test]
    fn a_paste_over_a_panel_or_a_card_goes_nowhere() {
        let mut s = state();
        s.panel = Some(crate::panel::mode(s.lang, s.mode, None));
        apply(&mut s, &Action::Paste("x".into()));
        assert_eq!(s.input.text, "");

        let mut s = state();
        apply(&mut s, &question_frame(3));
        apply(&mut s, &Action::Paste("x".into()));
        assert_eq!(s.input.text, "", "the card is not being typed into");
    }

    /// **The wheel and a click do not reach the conversation under a list.** Both moved or folded
    /// rows nobody could see (C8).
    #[test]
    fn the_wheel_and_a_click_stay_off_a_covered_conversation() {
        let mut s = state();
        s.view_total = 100;
        s.view_height = 10;
        s.scroll.on_content(100, 10);
        s.view_cards.insert(2, 7);
        s.picker = Some(crate::picker::Picker::loading_projects());
        let before = (s.scroll.top, s.scroll.stick);
        apply(&mut s, &Action::Wheel(3));
        assert_eq!((s.scroll.top, s.scroll.stick), before, "the hidden conversation scrolled");

        apply(&mut s, &Action::Press(4, 2));
        apply(&mut s, &Action::Release);
        assert!(!s.folds.contains_key(&7), "a card under the list was folded");
    }

    /// **A burst Enter on the GitHub screen or a panel is still their Enter**, not a newline in
    /// the draft behind them (C8).
    #[test]
    fn a_burst_enter_is_not_a_newline_behind_a_form_or_panel() {
        let enter = key(KeyCode::Enter, KeyModifiers::NONE);
        let mut s = state();
        s.input.insert_str("draft");
        s.github_form = Some(crate::githubform::Form::default());
        assert!(!enter_becomes_newline(&s, &enter, true));
        s.github_form = None;
        s.panel = Some(crate::panel::mode(s.lang, s.mode, None));
        assert!(!enter_becomes_newline(&s, &enter, true));
    }

    /// **Editing keys work with the command list up.** Only characters, Backspace and ←→ got
    /// through; Delete, Home and the Ctrl keys were dead on a line starting with `/` (C23).
    #[test]
    fn the_command_list_leaves_the_editing_keys_to_the_draft() {
        let mut s = state();
        type_in(&mut s, "/rules");
        assert!(s.picker.is_some());
        press(&mut s, KeyCode::Home, KeyModifiers::NONE);
        assert_eq!(s.input.cursor, 0);
        press(&mut s, KeyCode::Delete, KeyModifiers::NONE);
        assert_eq!(s.input.text, "rules");
        press(&mut s, KeyCode::Char('/'), KeyModifiers::NONE);
        press(&mut s, KeyCode::Char('e'), KeyModifiers::CONTROL);
        assert_eq!(s.input.cursor, s.input.len_chars());
        press(&mut s, KeyCode::Char('u'), KeyModifiers::CONTROL);
        assert_eq!(s.input.text, "");
    }

    /// **Every field edits the way the draft does.** `Ctrl+K` and `Ctrl+Y` were mapped in the
    /// GitHub screen and the new-project form and then dropped by `apply`, and `Ctrl+U` wiped the
    /// whole token where everywhere else it keeps what is ahead of the cursor (D3).
    #[test]
    fn the_forms_answer_the_same_editing_keys_as_the_draft() {
        let ctrl = KeyModifiers::CONTROL;
        let mut s = state();
        s.new_project = Some(crate::newproject::Form::new());
        type_in(&mut s, "alpha beta");
        for _ in 0..4 {
            press(&mut s, KeyCode::Left, KeyModifiers::NONE);
        }
        press(&mut s, KeyCode::Char('k'), ctrl);
        assert_eq!(s.new_project.as_ref().unwrap().name.text, "alpha ");
        press(&mut s, KeyCode::Char('u'), ctrl);
        press(&mut s, KeyCode::Char('y'), ctrl);
        assert_eq!(s.new_project.as_ref().unwrap().name.text, "alpha ");

        let mut s = state();
        s.github_form = Some(crate::githubform::Form::default());
        press(&mut s, KeyCode::Down, KeyModifiers::NONE);
        type_in(&mut s, "ghp_old");
        for _ in 0..3 {
            press(&mut s, KeyCode::Left, KeyModifiers::NONE);
        }
        press(&mut s, KeyCode::Char('u'), ctrl);
        let token = |s: &mut State| s.github_form.as_mut().unwrap().typing().unwrap().text.clone();
        assert_eq!(token(&mut s), "old", "Ctrl+U keeps what is ahead of the cursor");
        press(&mut s, KeyCode::Char('k'), ctrl);
        assert_eq!(token(&mut s), "");
        press(&mut s, KeyCode::Char('y'), ctrl);
        assert_eq!(token(&mut s), "old");
        assert!(s.input.text.is_empty(), "it leaked into the draft: {:?}", s.input.text);
    }

    /// **An `@` that matches nothing is not a list.** The empty box ate Enter, so `ping @bob`
    /// could not be sent (C23).
    #[test]
    fn a_file_reference_matching_nothing_closes_the_list() {
        let mut s = state();
        s.files = vec!["src/app.rs".into()];
        type_in(&mut s, "ping @bob");
        assert!(s.picker.is_none(), "an empty file list is up");
        assert_eq!(
            on_key(&s, key(KeyCode::Enter, KeyModifiers::NONE)),
            vec![Action::Submit("ping @bob".into())]
        );
    }

    /// **A walk that found nothing does not leave "loading" up for ever** (C23).
    #[test]
    fn an_empty_walk_closes_the_loading_list() {
        let mut s = state();
        type_in(&mut s, "@");
        assert!(s.picker.as_ref().is_some_and(|p| p.loading));
        apply(&mut s, &Action::Frame(Frame::Files(vec![])));
        assert!(s.picker.is_none());
    }

    /// **A stop that did not reach the server says so, and stops saying "Stopping…".** The
    /// failure was thrown away and the line claimed a stop over a turn that carried on (C10).
    #[test]
    fn a_stop_that_failed_is_said_and_released() {
        let mut s = state();
        s.running = true;
        apply(&mut s, &Action::Cancel);
        assert!(s.stopping);
        apply(&mut s, &Action::Frame(Frame::StopFailed("scope missing".into())));
        assert!(!s.stopping, "still claims to be stopping");
        assert_eq!(s.status_severity(), Severity::Error);
        assert!(s.status().is_some_and(|t| t.contains("scope missing")));
    }

    /// **Esc stops a turn on the first press, highlight or not** (C25). The highlight goes with it.
    #[test]
    fn esc_stops_a_turn_even_with_a_highlight_up() {
        let mut s = state();
        s.running = true;
        s.selection = Some("copied".into());
        let actions = on_key(&s, key(KeyCode::Esc, KeyModifiers::NONE));
        assert_eq!(actions, vec![Action::Cancel]);
        apply(&mut s, &Action::Cancel);
        assert!(s.selection.is_none());
    }

    /// **Esc clears a highlight that copied nothing.** A drag over blank cells is drawn but leaves
    /// no text, and Esc asked only about the text (D9).
    #[test]
    fn esc_clears_a_highlight_over_blank_cells() {
        let mut s = state();
        s.drag = Some(crate::selection::Drag::new((0, 0)));
        assert!(s.selection.is_none());
        press(&mut s, KeyCode::Esc, KeyModifiers::NONE);
        assert!(s.drag.is_none(), "the highlight is still drawn");
    }

    /// **Only the very next key confirms a quit.** Ctrl+C, some typing, Ctrl+C used to quit (C25).
    #[test]
    fn any_other_key_disarms_the_quit() {
        let mut s = state();
        press(&mut s, KeyCode::Char('c'), KeyModifiers::CONTROL);
        assert!(s.quit_pending());
        // A key that types nothing: with a draft, Ctrl+C would wipe it instead (2026-12-05).
        press(&mut s, KeyCode::Left, KeyModifiers::NONE);
        assert!(!s.quit_pending(), "a key did not disarm it");
        assert_eq!(
            on_key(&s, key(KeyCode::Char('c'), KeyModifiers::CONTROL)),
            vec![Action::ArmQuit]
        );
        // The server's news is not somebody changing their mind.
        press(&mut s, KeyCode::Char('c'), KeyModifiers::CONTROL);
        apply(&mut s, &Action::Frame(Frame::Status { running: false }));
        assert!(s.quit_pending());
    }

    /// **The armed quit says what leaving takes with it** — background work that dies with the
    /// app, and words that were never sent (C19).
    #[test]
    fn the_armed_quit_names_what_it_would_lose() {
        let mut s = state();
        s.lang = crate::lang::Lang::En;
        s.jobs.push(JobRow {
            id: "b1".into(),
            label: "cargo build".into(),
            since: Instant::now(),
            session: None,
        });
        // A typed draft is wiped by Ctrl+C before any quit (2026-12-05); a held one is not.
        s.queued.push("half a thought".into());
        press(&mut s, KeyCode::Char('c'), KeyModifiers::CONTROL);
        let (_, text, _) = crate::widgets::activity::parts(&s);
        assert!(text.contains("1 running job"), "{text}");
        assert!(text.contains("1 unsent"), "{text}");
    }

    /// **"Esc stops" is not offered beside a question**, where Esc belongs to the card (C25).
    #[test]
    fn a_question_waiting_is_what_the_activity_line_says() {
        let mut s = state();
        s.running = true;
        apply(&mut s, &question_frame(3));
        let (_, text, hint) = crate::widgets::activity::parts(&s);
        assert_eq!(text, s.lang.waiting_answer());
        assert_ne!(hint, s.lang.esc_stops());
    }

    /// **`/update` does not close the screen over a message being written** (C20). The release is
    /// said, and the next `/update` goes straight out.
    #[test]
    fn a_release_found_while_writing_waits_to_be_asked_again() {
        let mut s = state();
        run_command(&mut s, "/update");
        type_in(&mut s, "쓰는 중인 긴 메시지");
        apply(&mut s, &Action::Frame(Frame::UpdateChecked(Some("v9.9.9".into()))));
        assert!(!s.update_wanted, "the screen closed mid-sentence");
        assert_eq!(s.update_tag.as_deref(), Some("v9.9.9"));
        run_command(&mut s, "/update");
        assert!(s.update_wanted, "asked again, it still waits");
    }

    /// **A dropped connection takes the running call with it** — its end would never come, and
    /// "working" would stay (C29).
    #[test]
    fn a_drop_ends_the_running_call() {
        let mut s = state();
        s.running_tool = Some((1, "exec".into(), Instant::now()));
        apply(&mut s, &Action::Frame(Frame::Disconnected("reset".into())));
        assert!(s.running_tool.is_none());
    }

    /// **An MCP server that did not start is an error, not news** (C26).
    #[test]
    fn a_problem_is_painted_as_an_error() {
        let mut s = state();
        apply(&mut s, &Action::Frame(Frame::Problem("MCP server 'x' did not start".into())));
        assert_eq!(s.status_severity(), Severity::Error);
    }

    fn threads(project: &str, ids: &[&str]) -> crate::picker::Picker {
        let items = ids
            .iter()
            .map(|id| {
                (id.to_string(), format!("thread {id}"), crate::picker::ThreadStatus::Unknown)
            })
            .collect();
        crate::picker::Picker::sessions(
            project.into(),
            project.into(),
            items,
            crate::lang::Lang::En,
        )
    }

    fn listed(picker: crate::picker::Picker) -> Action {
        Action::Frame(Frame::Picker { picker, thread_was_running: None })
    }

    /// **A refresh keeps the cursor on the row it was on**, not on its number — reordered threads
    /// put an index-kept cursor on another one, and Enter opened it (C15).
    #[test]
    fn a_refresh_keeps_the_cursor_on_the_same_thread() {
        let mut s = state();
        s.picker = Some(threads("p", &["a", "b", "c"]));
        apply(&mut s, &Action::PickDown);
        apply(&mut s, &Action::PickDown); // on "b" (row 0 is "new thread")
        apply(&mut s, &listed(threads("p", &["c", "a", "b"])));
        let p = s.picker.as_ref().unwrap();
        assert_eq!(p.rows[p.cursor].id.as_deref(), Some("b"), "the cursor moved to another thread");
    }

    /// **Another project's thread list does not land on this one** (C15).
    #[test]
    fn another_projects_threads_are_not_taken_for_this_ones() {
        let mut s = state();
        s.picker = Some(crate::picker::Picker::loading_sessions("y".into(), "y".into()));
        apply(&mut s, &listed(threads("x", &["from-x"])));
        let p = s.picker.as_ref().unwrap();
        assert!(p.loading && p.rows.is_empty(), "X's threads landed under Y");
    }

    /// Recall belongs to the thread on screen: its own messages come back from the history, and
    /// the last thread's do not (C30).
    #[test]
    fn recall_follows_the_thread_on_screen() {
        let mut s = state();
        s.remember_sent("from the thread before");
        let past = Past {
            cursor: 1,
            entry: Some(Entry {
                id: None,
                seq: 1,
                kind: EntryKind::User("from this thread".into()),
            }),
            todo: None,
            plan: None,
        };
        apply(&mut s, &Action::Frame(Frame::History { entries: vec![past] }));
        assert_eq!(s.sent, vec!["from this thread".to_string()]);
    }

    /// A neutral notice does not take the line from a fresh error (C26).
    #[test]
    fn a_notice_does_not_replace_a_fresh_error() {
        let mut s = state();
        s.set_error("could not send");
        s.set_status("Connected");
        assert_eq!(s.status(), Some("could not send"));
    }

    /// A thread whose history could not be read leaves the screen of the thread it replaced
    /// (C14): the session already moved, so showing the old one told the wrong story.
    #[test]
    fn a_failed_history_does_not_leave_the_old_thread_on_screen() {
        let mut s = state();
        s.timeline.say("old thread");
        s.loading_history = true;
        let failed = Frame::PickerFailed { why: "timed out".into(), for_list: None };
        apply(&mut s, &Action::Frame(failed));
        assert!(!s.loading_history);
        assert!(s.timeline.items().is_empty(), "the old thread stayed under the new session");
        assert!(s.status().is_some());
    }

    /// **A list failing closes only itself.** The history search the person moved on to stayed
    /// shut under them, with a red line about a list no longer on screen (C16).
    #[test]
    fn a_failed_list_leaves_other_lists_alone() {
        let mut s = state();
        s.sent = vec!["hi".into()];
        apply(&mut s, &Action::OpenHistory);
        let failed = Frame::PickerFailed {
            why: "timed out".into(),
            for_list: Some(crate::picker::Level::Sessions {
                project_id: "p".into(),
                project_name: "p".into(),
            }),
        };
        apply(&mut s, &Action::Frame(failed.clone()));
        assert!(s.picker.is_some(), "the history search was closed");
        assert!(s.status().is_none(), "news about a list nobody is looking at");

        // A refresh of the list on screen that fails keeps what it shows.
        s.picker = Some(threads("p", &["a"]));
        apply(&mut s, &Action::Frame(failed.clone()));
        assert_eq!(s.picker.as_ref().map(|p| p.rows.len()), Some(2), "the rows were thrown away");

        // Still loading, it closes and says why.
        s.picker = Some(crate::picker::Picker::loading_sessions("p".into(), "p".into()));
        apply(&mut s, &Action::Frame(failed));
        assert!(s.picker.is_none());
        assert_eq!(s.status_severity(), Severity::Error);
    }

    /// A two-step question, for walking back through.
    fn two_steps(seq: i64) -> Action {
        let step = |q: &str| crate::question::Step {
            header: None,
            question: q.into(),
            multi: false,
            options: vec![crate::question::Opt { label: "yes".into(), description: None }],
        };
        Action::Frame(Frame::Event {
            cursor: seq,
            entry: Some(crate::event::Entry {
                id: None,
                seq,
                kind: EntryKind::Question {
                    steps: vec![step("one?"), step("two?")],
                    answered: false,
                },
            }),
            todo: None,
            plan: None,
        })
    }

    /// **Esc past the first question goes back one**, rather than dropping every answer (C12).
    #[test]
    fn esc_on_a_later_step_goes_back_rather_than_discarding() {
        let mut s = state();
        apply(&mut s, &two_steps(3));
        apply(&mut s, &Action::AskConfirm); // pick "yes"
        apply(&mut s, &Action::AskDown);
        apply(&mut s, &Action::AskDown);
        apply(&mut s, &Action::AskConfirm); // next
        assert_eq!(s.asking.as_ref().map(|(_, a)| a.step), Some(1));
        press(&mut s, KeyCode::Esc, KeyModifiers::NONE);
        let (_, a) = s.asking.as_ref().expect("the card went away with its answers");
        assert_eq!(a.step, 0);
        assert!(a.is_chosen(0), "the first answer was lost");
    }

    /// **A question put away stays away** when its own frame comes round again (C12).
    #[test]
    fn a_dismissed_question_does_not_come_back_on_its_own() {
        let mut s = state();
        apply(&mut s, &question_frame(3));
        press(&mut s, KeyCode::Esc, KeyModifiers::NONE);
        assert!(s.asking.is_none());
        apply(&mut s, &question_frame(3));
        assert!(s.asking.is_none(), "the dismissed card took the keys back");
        // A newer question is a new question.
        apply(&mut s, &question_frame(8));
        assert!(s.asking.is_some());
    }

    /// **The free answer takes the editing keys every other field does** (C12).
    #[test]
    fn a_free_answer_takes_the_editing_keys() {
        let mut s = state();
        apply(&mut s, &question_frame(3));
        // The free row sits after the two options.
        apply(&mut s, &Action::AskDown);
        apply(&mut s, &Action::AskDown);
        apply(&mut s, &Action::AskConfirm);
        assert!(s.asking.as_ref().is_some_and(|(_, a)| a.typing));
        type_in(&mut s, "abc");
        press(&mut s, KeyCode::Home, KeyModifiers::NONE);
        press(&mut s, KeyCode::Delete, KeyModifiers::NONE);
        let typed = &s.asking.as_ref().unwrap().1.input;
        assert_eq!(typed.text, "bc");
        assert_eq!(s.input.text, "", "the keys went to the draft behind the card");
    }

    /// **The press that focused the window does not act on the card** — a row there can be
    /// Submit or Reject (C27).
    #[test]
    fn the_activating_click_does_not_answer_a_question() {
        let mut s = state();
        apply(&mut s, &question_frame(3));
        s.ask_area = Some(ratatui::layout::Rect::new(0, 10, 80, 8));
        let before = s.asking.as_ref().map(|(_, a)| a.cursor);
        for y in 10..18 {
            apply(&mut s, &Action::ActivatingPress(2, y));
            apply(&mut s, &Action::Release);
        }
        assert_eq!(s.asking.as_ref().map(|(_, a)| a.cursor), before);
        assert!(s.asking.as_ref().is_some_and(|(_, a)| !a.is_chosen(0) && !a.is_chosen(1)));
    }

    /// **A line that was not a command comes back to be fixed.** `/tmp is full` or a typo used to
    /// vanish into "unknown command" with the draft gone (C22).
    #[test]
    fn a_line_that_is_no_command_comes_back() {
        let mut s = state();
        apply(&mut s, &Action::Submit("/tmp is full".into()));
        let text = s.command_out.take().expect("taken as a command");
        run_command(&mut s, &text);
        assert_eq!(s.input.text, "/tmp is full");
        assert!(s.outbox.is_none(), "an unknown word went to the agent");
    }

    /// **`//` sends it as written, one slash off** (C22).
    #[test]
    fn a_double_slash_line_is_sent() {
        let mut s = state();
        apply(&mut s, &Action::Submit("//tmp is full".into()));
        assert!(s.command_out.is_none());
        assert_eq!(s.outbox.as_deref(), Some("/tmp is full"));
    }

    /// **A plugin command's arguments ride along with its prompt** (C22).
    #[test]
    fn a_plugin_command_keeps_its_arguments() {
        let mut s = state();
        s.plugin_commands.push(crate::plugin::PluginCommand {
            name: "review".into(),
            description: String::new(),
            prompt: "Review the pull request.".into(),
            plugin: "p".into(),
        });
        run_command(&mut s, "/review 123");
        assert_eq!(s.outbox.as_deref(), Some("Review the pull request.\n\n123"));
    }

    /// **The enrolment countdown asks for a frame when its second changes, not on every tick**
    /// (C31). Two reads within one second agree, so the tick between them draws nothing.
    #[test]
    fn the_enrolment_countdown_moves_by_the_second() {
        let mut s = state();
        assert_eq!(enroll_second(&s), None);
        s.enroll = Some(EnrollView {
            code: "ABCD".into(),
            uri: "https://example.com".into(),
            expires_at: Instant::now() + Duration::from_millis(90_500),
            phase: EnrollPhase::Waiting,
        });
        let first = enroll_second(&s);
        assert_eq!(first, Some(90));
        assert_eq!(enroll_second(&s), first, "a tick inside the same second would redraw");
    }

    /// **Why the connection dropped stays said while it is down** — it used to go by in six
    /// seconds and leave "Connecting…" alone for as long as the outage lasted (C17).
    #[test]
    fn the_reason_for_a_drop_outlives_its_notice() {
        let mut s = state();
        s.lang = crate::lang::Lang::En;
        apply(&mut s, &Action::Frame(Frame::Disconnected("connection refused".into())));
        let later = Instant::now() + STATUS_WINDOW + Duration::from_secs(1);
        let (_, text, _) = crate::widgets::activity::parts_at(&s, later);
        assert!(text.contains("connection refused"), "{text}");

        // A drop somebody asked for is not a failure, and has no reason to keep saying.
        let mut s = state();
        s.reconnecting = true;
        apply(&mut s, &Action::Frame(Frame::Disconnected("reconnect requested".into())));
        assert!(s.dropped_because.is_none());
    }
}
