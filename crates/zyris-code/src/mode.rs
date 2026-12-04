//! Mode — what the next message opens on attacca.
//!
//! **It is not sent to the server and it does not gate tools.** It decides one thing: where the
//! first message of a conversation goes. Once a conversation is open its mode is fixed, and every
//! message after the first appends to it (the lock is in `app.rs`).
//!
//! ```text
//!         Route                          on attacca
//! Work    create_job                    → a job        ← default
//! Goal    create_thread                 → a thread, its goal planned by a planner session
//! Ghost   create_job { ghost: true }    → a job that keeps no memory
//! ```
//!
//! **Three, and their names are not translated** (user decision, 2026-12-05). The four before —
//! normal, plan, work (일) and job (작업) — are gone: a plain session and plan mode with it, and
//! attacca's `create_work` in favour of threads. A mode saved by 0.5 (`Normal`, `Plan`, `Job`)
//! still loads, as Work.

use ratatui::style::Color;

use serde::{Deserialize, Serialize};

use crate::theme;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Mode {
    /// Hands the message off as one job. The default.
    #[default]
    #[serde(alias = "Normal", alias = "Plan", alias = "Job")]
    Work,
    /// Opens a thread whose goal the message becomes; attacca plans it into milestones.
    Goal,
    /// A job that keeps no memory of what it saw.
    Ghost,
}

/// What the first message opens. All of them end in a **plain session id** (`ZJob::session_id`,
/// `ZGoal::planner_session_id`), so the screen, timeline and folding never need to know which.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// `create_job`. The first message becomes the task.
    Job { ghost: bool },
    /// `create_thread`. The first message becomes the goal.
    Thread,
}

impl Mode {
    /// The name shown on screen. The same in every language.
    pub fn label(self) -> &'static str {
        match self {
            Mode::Work => "Work",
            Mode::Goal => "Goal",
            Mode::Ghost => "Ghost",
        }
    }

    /// The mode color in the bottom bar.
    ///
    /// **All three have colors**, far apart from each other: the mode is the only coloured thing
    /// on that line, so it is what the eye grabs. Ghost is the quiet one on purpose.
    pub fn color(self) -> Color {
        match self {
            Mode::Work => theme::success(),
            Mode::Goal => theme::mode_plan(),
            Mode::Ghost => theme::text_muted(),
        }
    }

    pub fn route(self) -> Route {
        match self {
            Mode::Work => Route::Job { ghost: false },
            Mode::Goal => Route::Thread,
            Mode::Ghost => Route::Job { ghost: true },
        }
    }

    /// The order Shift+Tab cycles through.
    pub fn next(self) -> Mode {
        match self {
            Mode::Work => Mode::Goal,
            Mode::Goal => Mode::Ghost,
            Mode::Ghost => Mode::Work,
        }
    }

    /// All of them. Used by tests and the `/mode` listing — **counted in one place so no mode gets missed.**
    pub const ALL: [Mode; 3] = [Mode::Work, Mode::Goal, Mode::Ghost];
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_mode_is_work() {
        assert_eq!(Mode::default(), Mode::Work);
        assert_eq!(Mode::default().route(), Route::Job { ghost: false });
    }

    #[test]
    fn one_lap_of_three_comes_back() {
        let lap: Vec<Mode> =
            std::iter::successors(Some(Mode::Work), |m| Some(m.next())).take(4).collect();
        assert_eq!(lap, [Mode::Work, Mode::Goal, Mode::Ghost, Mode::Work]);
    }

    #[test]
    fn ghost_is_a_job_without_memory() {
        assert_eq!(Mode::Ghost.route(), Route::Job { ghost: true });
    }

    #[test]
    fn goal_opens_a_thread() {
        assert_eq!(Mode::Goal.route(), Route::Thread);
    }

    #[test]
    fn labels_are_english_whatever_the_language() {
        let labels: Vec<&str> = Mode::ALL.iter().map(|m| m.label()).collect();
        assert_eq!(labels, ["Work", "Goal", "Ghost"]);
    }

    /// A `default_mode` written to `config.json` by 0.5 must not stop the settings loading.
    #[test]
    fn modes_saved_by_0_5_still_load() {
        for old in ["Normal", "Plan", "Job", "Work"] {
            let mode: Mode = serde_json::from_str(&format!("\"{old}\"")).unwrap();
            assert_eq!(mode, Mode::Work, "{old}");
        }
    }

    /// If colors collide, the bottom bar alone doesn't tell which mode it is.
    #[test]
    fn no_two_modes_share_a_colour() {
        for (i, a) in Mode::ALL.iter().enumerate() {
            for b in &Mode::ALL[i + 1..] {
                assert_ne!(a.color(), b.color(), "{a:?} and {b:?} share a colour");
            }
        }
    }
}
