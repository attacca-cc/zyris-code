//! Moves one `ZSessionEvent` into one screen entry.
//!
//! This only looks at **one** event. Grouping into work cards is `timeline.rs`'s job.
//!
//! `payload` is untyped JSON and `kind` is a string. The canonical copy lives in attacca's
//! `attacca-domain/src/session_event.rs`.

use serde_json::Value;
use zyris_attacca::ZSessionEvent;

/// How a subagent is getting on, as the wire says it.
///
/// The three names are attacca's (`DelegationStatus` in `attacca-domain`'s
/// `subagent_delegation.rs`), and this is a transcription of them rather than a new vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubagentStatus {
    Running,
    Completed,
    Failed,
}

impl SubagentStatus {
    /// **Anything unknown counts as running.** A status this build has never heard of is not a
    /// finished subagent, and saying "done" over work that is still going is the one mistake this
    /// value exists to prevent. A payload that says nothing about status — an older attacca — lands
    /// the same way, for the same reason.
    fn from_wire(status: Option<&str>) -> SubagentStatus {
        match status {
            Some("completed") => SubagentStatus::Completed,
            Some("failed") => SubagentStatus::Failed,
            _ => SubagentStatus::Running,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The event's id off the wire, when the server sends one. **Identity across a move.** The
    /// server re-sequences a message sent mid-turn to where the turn took it — same id, new
    /// `seq` — and this is what lets `Timeline::upsert` recognise that as a move rather than a
    /// second message.
    ///
    /// **`Box<str>` rather than `String`.** `Entry` rides inside `Frame`, which rides inside
    /// `Action` — every key press pays for the widest variant, and `String`'s spare capacity is
    /// three words nothing here ever grows into. The saved word is what keeps `Action` clear of
    /// clippy's `large_enum_variant`.
    pub id: Option<Box<str>>,
    pub seq: i64,
    pub kind: EntryKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryKind {
    User(String),
    Agent(String),
    /// Start of a work run. Empty content means the title isn't decided yet.
    WorkStart(String),
    /// One reasoning block. **`title` is the server's, not ours** — `agent_runtime.rs`'s
    /// `spawn_thought_title` labels each block with a small model and updates the event in place,
    /// so a card that opened untitled fills in by itself (the `seq`-keyed upsert is what makes that
    /// land in the same row). `None` until that lands, and forever if the side model is off.
    Thinking {
        title: Option<String>,
        text: String,
    },
    Tool {
        name: String,
        /// What was run, against what. Built by `tool_view::action`.
        action: String,
        state: crate::tool_view::ToolState,
        /// What to show when expanded, already hardened into a drawable shape.
        detail: crate::tool_view::Detail,
    },
    /// What a run came to, in the agent's own words — the `report_result` call.
    ///
    /// **A report is read, not watched.** As a tool row it was one more call among the calls, and
    /// the sentence it carries is the one thing the whole run was for. It becomes an item of its own
    /// (`timeline::Item::Report`), which is also how it reaches the conversation when a thread is
    /// reopened — it used to ride along on the frame beside the entry, and only as a popup card.
    Report {
        /// Whether the work came out.
        ok: bool,
        /// The agent's own sentence.
        summary: String,
    },
    /// What the agent asked. Picking an answer sends it back as an ordinary message.
    ///
    /// A question that already has an answer isn't shown again — `answered` is the marker for that.
    Question {
        steps: Vec<crate::question::Step>,
        answered: bool,
    },
    /// A subagent the agent handed work to. **`status` is the point of it**: attacca writes this
    /// event when the delegation starts and updates it in place when it ends, so a row that ignores
    /// the status reads the same while the subagent is still working as it does once it is done —
    /// and the person cannot tell whether anything is happening (issue #32, 2026-09-18).
    Subagent {
        status: SubagentStatus,
        summary: String,
        /// The subagent's own chat title, which attacca re-reads on every update. Empty from a
        /// server that predates it.
        title: String,
        /// The subagent's own chat (`child_session_id`), which a click on it opens.
        child: String,
    },
    Error(String),
}

/// Whether a `question` tool result means the answer actually arrived.
///
/// **A call that returned is not a question that was answered.** The waiter hands back
/// `status: "timeout"` as an ordinary *success* when nobody replied in time, and
/// `run_in_background: true` returns `{"acknowledged": true}` without waiting at all. In both the
/// question is still open and the answer is expected as the user's next message — so reading
/// "there is a result" as "it was answered" hides the one screen that can answer it, and a
/// question asked while nobody was looking becomes unanswerable for good.
///
/// So it counts as answered only when the result says so. The two ways of being wrong are not
/// alike: reopening a question that was already dealt with costs one Esc, while closing one that
/// was not costs the answer.
fn question_answered(result: Option<&Value>, failed: bool) -> bool {
    // A call that errored will not consume an answer, so there is nothing to offer.
    if failed {
        return true;
    }
    let Some(result) = result else { return false };
    match result.get("status").and_then(Value::as_str) {
        Some(status) => status == "answered",
        // A deployment that says nothing about status: fall back to whether an answer came with it.
        None => result.get("answer").is_some_and(|a| !a.is_null()),
    }
}

/// `None` when there is nothing to render.
///
/// `recall` and `chat_system` are model-only events and are deliberately dropped — drawing them
/// would show messages the user never wrote in the conversation window.
/// A chat's history as markdown to read in a window: what was asked as a quote, what the agent
/// said as it said it, each tool call as a list item, reasoning left out. **What a subagent did**,
/// opened from the sidebar (user decision, 2026-12-05).
pub fn transcript_markdown(events: &[ZSessionEvent]) -> String {
    let lang = crate::lang::current();
    let mut out = String::new();
    let mut in_list = false;
    for kind in events.iter().filter_map(entry_from).map(|e| e.kind) {
        let block = match kind {
            EntryKind::User(text) => {
                let quoted: Vec<String> = text.lines().map(|l| format!("> {l}")).collect();
                Some(quoted.join("\n"))
            }
            EntryKind::Agent(text) => Some(text),
            EntryKind::Report { summary, .. } => Some(summary),
            EntryKind::Error(message) => {
                Some(format!("**{}** {message}", lang.error_prefix().trim_end()))
            }
            EntryKind::Tool { name, action, state, .. } => {
                let mark = match state {
                    crate::tool_view::ToolState::Failed => "✗",
                    crate::tool_view::ToolState::Ok => "✓",
                    crate::tool_view::ToolState::Pending => "∙",
                };
                let short = name.rsplit("__").next().unwrap_or(&name).to_string();
                let action = crate::tool_view::one_line(&action);
                out.push_str(if in_list { "\n" } else { "\n\n" });
                out.push_str(format!("- {mark} `{short}` {action}").trim_end());
                in_list = true;
                continue;
            }
            _ => None,
        };
        if let Some(text) = block.filter(|t| !t.trim().is_empty()) {
            out.push_str("\n\n");
            out.push_str(text.trim_end());
            in_list = false;
        }
    }
    out.trim_start().to_string()
}

pub fn entry_from(event: &ZSessionEvent) -> Option<Entry> {
    let p = &event.payload;
    let kind = match event.kind.as_str() {
        "chat_user" => EntryKind::User(text(p, "content")),
        "chat_agent" => EntryKind::Agent(text(p, "content")),
        "work_summary" => EntryKind::WorkStart(text(p, "content")),
        "thinking" => EntryKind::Thinking {
            title: p
                .get("title")
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .map(str::to_string),
            text: text(p, "content"),
        },
        "error" => EntryKind::Error(text(p, "message")),
        // `todo_change` carries `{todo_item_id, from_status, to_status}` and **no text**, so there
        // is nothing to put on screen but a bare status word. Dropped until the server sends the
        // todo's own words (2026-08-10).
        "todo_change" => return None,
        "subagent_update" => EntryKind::Subagent {
            status: SubagentStatus::from_wire(p.get("status").and_then(Value::as_str)),
            summary: text(p, "summary"),
            title: text(p, "title"),
            child: text(p, "child_session_id"),
        },
        "tool_call" => {
            let name = text(p, "name");
            let failed = p.get("error").is_some_and(|e| !e.is_null());
            // Questions arrive as tool calls, but they must become a pickable screen, not a one-line summary.
            if name == "question" {
                if let Some(steps) = p.get("arguments").and_then(crate::question::parse) {
                    let answered =
                        question_answered(p.get("result").filter(|v| !v.is_null()), failed);
                    return Some(Entry {
                        id: event.id.as_deref().map(Into::into),
                        seq: event.seq,
                        kind: EntryKind::Question { steps, answered },
                    });
                }
            }
            // **The agent's own summary of what it did is not a call to watch.** It is the sentence
            // the run was for, and the timeline draws it as a row of its own.
            if let Some(report) = crate::report::of(event) {
                return Some(Entry {
                    id: event.id.as_deref().map(Into::into),
                    seq: event.seq,
                    kind: EntryKind::Report { ok: report.ok, summary: report.summary },
                });
            }
            let args = p.get("arguments");
            let result = p.get("result").filter(|v| !v.is_null());
            EntryKind::Tool {
                action: crate::tool_view::action(&name, args, result),
                detail: crate::tool_view::detail(&name, args, result, p.get("error")),
                // **Pending is `no result and no error`, not "the turn is running".** attacca
                // writes the event when the call starts and updates it in place when it returns.
                state: match (failed, result.is_some()) {
                    (true, _) => crate::tool_view::ToolState::Failed,
                    (false, true) => crate::tool_view::ToolState::Ok,
                    (false, false) => crate::tool_view::ToolState::Pending,
                },
                name,
            }
        }
        // Model-only. Never rendered.
        "recall" | "chat_system" => return None,
        // Things v1 doesn't handle, and future kinds that don't exist yet. Ignore without dying.
        _ => return None,
    };
    Some(Entry { id: event.id.as_deref().map(Into::into), seq: event.seq, kind })
}

fn text(payload: &Value, field: &str) -> String {
    payload.get(field).and_then(Value::as_str).unwrap_or_default().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(seq: i64, kind: &str, payload: serde_json::Value) -> ZSessionEvent {
        ZSessionEvent { id: None, seq, cursor: seq, kind: kind.into(), payload, created_at: None }
    }

    /// **A subagent's chat reads as a transcript**: the ask quoted, the calls listed, the answer
    /// as written, the reasoning left out — and the marker carries the chat it opens.
    #[test]
    fn a_chat_reads_as_a_transcript() {
        let events = [
            ev(1, "chat_user", json!({"content": "find the leak"})),
            ev(2, "thinking", json!({"content": "hmm"})),
            ev(
                3,
                "tool_call",
                json!({"name": "zyris__n__search__grep", "arguments": {"pattern": "leak"}, "result": {}}),
            ),
            ev(4, "chat_agent", json!({"content": "It is in **pool.rs**."})),
        ];
        let md = transcript_markdown(&events);
        assert!(md.starts_with("> find the leak\n\n- ✓ `grep`"), "{md}");
        assert!(md.ends_with("\n\nIt is in **pool.rs**."), "{md}");
        assert!(!md.contains("hmm"), "{md}");
        let marker =
            ev(5, "subagent_update", json!({"child_session_id": "c-1", "status": "running"}));
        let EntryKind::Subagent { child, .. } = entry_from(&marker).unwrap().kind else { panic!() };
        assert_eq!(child, "c-1");
    }

    /// The wire name is `zyris__{node}__{capability}__{tool}`.
    fn wire(tool: &str) -> String {
        format!("zyris__arch__terminal__{tool}")
    }

    /// **The readable path must be the one that actually reaches the screen.** If only
    /// `tool_view::detail` is right and `entry_from` doesn't call it, the person still sees raw JSON.
    ///
    /// A real `ExecOutput` is serialized in, so a drift in the upstream shape is caught here — the
    /// same seam that caught capkit v3 adding `stdout_truncated`.
    #[test]
    fn a_real_exec_result_reaches_the_tool_row_as_readable_lines() {
        let out = zyris_caps::ExecOutput {
            exit_code: 0,
            stdout: "   Compiling zyris-code\n    Finished dev\n".into(),
            stderr: String::new(),
            timed_out: false,
            stdout_truncated: false,
            stderr_truncated: false,
        };
        let e = ev(
            7,
            "tool_call",
            json!({
                "name": wire("exec"),
                "arguments": {"command": "cargo build"},
                "result": serde_json::to_value(&out).unwrap(),
            }),
        );
        let EntryKind::Tool { detail, action, state, .. } = entry_from(&e).unwrap().kind else {
            panic!("not a tool entry");
        };
        assert_eq!(action, "cargo build");
        assert_eq!(state, crate::tool_view::ToolState::Ok);
        match detail {
            crate::tool_view::Detail::Exec { exit, out, .. } => {
                assert_eq!(exit, Some(0));
                assert!(out.contains("   Compiling zyris-code\n    Finished dev"), "{out:?}");
            }
            other => panic!("expected an exec detail, got {other:?}"),
        }
    }

    /// **A call with no result yet is pending, not a success.** attacca writes the event when the
    /// call starts and updates it in place when it returns; painting that green would say a build
    /// finished the moment it began.
    #[test]
    fn a_call_that_has_not_returned_is_pending() {
        let e = ev(
            6,
            "tool_call",
            json!({"name": wire("exec"), "arguments": {"command": "cargo build"}, "result": null}),
        );
        let EntryKind::Tool { state, .. } = entry_from(&e).unwrap().kind else {
            panic!("not a tool entry");
        };
        assert_eq!(state, crate::tool_view::ToolState::Pending);
    }

    /// The server labels each reasoning block with a small model and updates the event in place.
    /// **Dropping that title is what made the client clip a mid-sentence heading of its own.**
    #[test]
    fn a_thinking_event_keeps_the_title_the_server_gave_it() {
        let e =
            ev(3, "thinking", json!({"content": "먼저 …", "title": "현재 파일 상태를 읽는 중"}));
        assert_eq!(
            entry_from(&e).unwrap().kind,
            EntryKind::Thinking {
                title: Some("현재 파일 상태를 읽는 중".into()),
                text: "먼저 …".into(),
            }
        );
    }

    /// The title lands later (or never, if the side model is off). Until then there is none —
    /// the screen falls back on its own, and the `seq` upsert swaps it in when it arrives.
    #[test]
    fn a_thinking_event_without_a_title_yet_carries_none() {
        let e = ev(3, "thinking", json!({"content": "먼저 …", "title": null}));
        let EntryKind::Thinking { title, .. } = entry_from(&e).unwrap().kind else {
            panic!("not a thinking entry");
        };
        assert_eq!(title, None);
        let blank = ev(4, "thinking", json!({"content": "먼저 …", "title": "   "}));
        let EntryKind::Thinking { title, .. } = entry_from(&blank).unwrap().kind else {
            panic!("not a thinking entry");
        };
        assert_eq!(title, None, "a blank title is no title");
    }

    /// `todo_change` carries `{todo_item_id, from_status, to_status}` and no text at all, so all it
    /// could ever draw is a bare status word. It is dropped until the server sends the words.
    #[test]
    fn a_todo_change_draws_nothing() {
        let e = ev(5, "todo_change", json!({"todo_item_id": "x", "to_status": "in_progress"}));
        assert_eq!(entry_from(&e), None);
    }

    #[test]
    fn a_user_message_becomes_a_user_entry() {
        let e = ev(1, "chat_user", json!({"kind": "chat_user", "content": "안녕"}));
        let entry = entry_from(&e).expect("a user message is rendered");
        assert_eq!(entry.seq, 1);
        assert_eq!(entry.kind, EntryKind::User("안녕".into()));
    }

    /// A model-only event. Drawing it would show messages the user never wrote in the conversation window.
    #[test]
    fn recall_and_chat_system_are_never_rendered() {
        let recall = ev(2, "recall", json!({"kind": "recall", "content": "지난주에 …"}));
        let system =
            ev(3, "chat_system", json!({"kind": "chat_system", "content": "하위 에이전트 완료"}));
        assert_eq!(entry_from(&recall), None);
        assert_eq!(entry_from(&system), None);
    }

    /// **A subagent's status is read off the wire, and anything unknown counts as running.**
    ///
    /// The same event arrives when a delegation starts and again, updated in place, when it ends —
    /// the status is the only thing on it that tells the two apart, and reading it wrong leaves a
    /// subagent that is still working looking exactly like one that has finished (issue #32,
    /// 2026-09-18).
    /// The subagent's chat title rides on the update; an older attacca sends none.
    #[test]
    fn a_subagent_update_carries_its_chat_title() {
        let title_of = |payload| match entry_from(&ev(6, "subagent_update", payload)).unwrap().kind
        {
            EntryKind::Subagent { title, .. } => title,
            other => panic!("not a subagent row: {other:?}"),
        };
        assert_eq!(
            title_of(json!({"status": "running", "title": "Sub-agent: find shops"})),
            "Sub-agent: find shops"
        );
        assert_eq!(title_of(json!({"status": "running"})), "");
    }

    #[test]
    fn a_subagent_update_carries_how_it_is_getting_on() {
        fn status_of(e: &ZSessionEvent) -> SubagentStatus {
            match entry_from(e).expect("a subagent update is rendered").kind {
                EntryKind::Subagent { status, .. } => status,
                other => panic!("not a subagent row: {other:?}"),
            }
        }

        let running = ev(6, "subagent_update", json!({"status": "running", "summary": "읽는 중"}));
        let done = ev(7, "subagent_update", json!({"status": "completed", "summary": "다 했다"}));
        let failed = ev(8, "subagent_update", json!({"status": "failed", "summary": "못 했다"}));
        // A state this build has never heard of, and a payload that says nothing about status at
        // all — an older attacca. **Neither is a finished subagent.**
        let unknown = ev(9, "subagent_update", json!({"status": "queued", "summary": ""}));
        let silent = ev(10, "subagent_update", json!({"summary": ""}));

        assert_eq!(status_of(&running), SubagentStatus::Running);
        assert_eq!(status_of(&done), SubagentStatus::Completed);
        assert_eq!(status_of(&failed), SubagentStatus::Failed);
        assert_eq!(status_of(&unknown), SubagentStatus::Running);
        assert_eq!(status_of(&silent), SubagentStatus::Running);
    }

    /// A failed tool must stand out — it must not quietly look like a success.
    #[test]
    fn a_failed_tool_call_is_marked_failed() {
        let e = ev(
            4,
            "tool_call",
            json!({
                "kind": "tool_call", "call_id": "c1", "name": "web_search",
                "arguments": {"query": "ratatui"}, "result": null, "error": "timeout"
            }),
        );
        let entry = entry_from(&e).unwrap();
        match entry.kind {
            EntryKind::Tool { name, state, .. } => {
                assert_eq!(name, "web_search");
                assert_eq!(state, crate::tool_view::ToolState::Failed);
            }
            other => panic!("it must be a tool entry: {other:?}"),
        }
    }

    /// work_summary is created with empty content at run start, and the title is filled in later.
    #[test]
    fn an_empty_work_summary_still_opens_a_card() {
        let e = ev(5, "work_summary", json!({"kind": "work_summary", "content": ""}));
        assert_eq!(entry_from(&e).unwrap().kind, EntryKind::WorkStart(String::new()));
    }

    /// A question must become a pickable screen. Let through as a one-line summary, there'd be no way to answer.
    #[test]
    fn a_question_tool_call_becomes_a_question_entry() {
        let e = ev(
            7,
            "tool_call",
            json!({
                "kind": "tool_call", "call_id": "c2", "name": "question",
                "arguments": {"questions": [
                    {"question": "어느 쪽?", "options": [{"label": "A"}, {"label": "B"}]}
                ]},
                "result": null, "error": null
            }),
        );
        match entry_from(&e).unwrap().kind {
            EntryKind::Question { steps, answered } => {
                assert_eq!(steps.len(), 1);
                assert_eq!(steps[0].options.len(), 2);
                assert!(!answered, "there is no answer yet");
            }
            other => panic!("it must be a question: {other:?}"),
        }
    }

    /// A question with a result attached is already answered, so it must not be shown again.
    #[test]
    fn an_answered_question_is_marked_answered() {
        let e = ev(
            8,
            "tool_call",
            json!({
                "kind": "tool_call", "call_id": "c3", "name": "question",
                "arguments": {"questions": [{"question": "어느 쪽?"}]},
                "result": {"status": "answered"}, "error": null
            }),
        );
        match entry_from(&e).unwrap().kind {
            EntryKind::Question { answered, .. } => assert!(answered),
            other => panic!("it must be a question: {other:?}"),
        }
    }

    /// **A returned call is not an answered question.** The waiter hands `status: "timeout"` back
    /// as an ordinary *success* when nobody replied in time, and the question is still open — the
    /// answer arrives as the user's next message. Reading "there is a result" as "it was answered"
    /// hides the one screen that can answer it.
    #[test]
    fn a_question_that_timed_out_is_still_unanswered() {
        let e = ev(
            10,
            "tool_call",
            json!({
                "kind": "tool_call", "call_id": "c4", "name": "question",
                "arguments": {"questions": [{"question": "UUID를 알려주세요"}]},
                "result": {"status": "timeout", "waited_secs": 600}, "error": null
            }),
        );
        match entry_from(&e).unwrap().kind {
            EntryKind::Question { answered, .. } => {
                assert!(!answered, "a timeout leaves the question open")
            }
            other => panic!("it must be a question: {other:?}"),
        }
    }

    /// `run_in_background: true` returns the moment it is asked. The question has not been seen,
    /// let alone answered.
    #[test]
    fn a_backgrounded_question_is_still_unanswered() {
        let e = ev(
            11,
            "tool_call",
            json!({
                "kind": "tool_call", "call_id": "c5", "name": "question",
                "arguments": {"questions": [{"question": "어느 쪽?"}]},
                "result": {"acknowledged": true}, "error": null
            }),
        );
        match entry_from(&e).unwrap().kind {
            EntryKind::Question { answered, .. } => assert!(!answered),
            other => panic!("it must be a question: {other:?}"),
        }
    }

    /// A malformed question is drawn as an ordinary tool call — it doesn't die.
    #[test]
    fn a_malformed_question_falls_back_to_a_plain_tool_row() {
        let e = ev(
            9,
            "tool_call",
            json!({
                "kind": "tool_call", "name": "question", "arguments": {}, "result": null, "error": null
            }),
        );
        assert!(matches!(entry_from(&e).unwrap().kind, EntryKind::Tool { .. }));
    }

    /// The screen side must re-read the diff carried in a tool result. If it can't, the diff won't show.
    #[test]
    fn a_code_edit_result_carries_its_diff() {
        let e = ev(
            10,
            "tool_call",
            json!({
                "kind": "tool_call", "name": "zyris__arch__code_edit__edit",
                "arguments": {"path": "src/app.rs"},
                "result": {"path": "src/app.rs", "added": 1, "removed": 1, "diff": "-옛\n+새\n"},
                "error": null
            }),
        );
        match entry_from(&e).unwrap().kind {
            EntryKind::Tool { detail: crate::tool_view::Detail::Diff(d), .. } => {
                assert_eq!((d.added, d.removed), (1, 1));
                assert_eq!(d.lines.len(), 2);
            }
            other => panic!("a diff must be attached: {other:?}"),
        }
    }

    /// **It must round-trip in the exact shape the tool actually emits.**
    ///
    /// Change one field name of `EditResult`, or let `to_unified`/`parse` drift, and the diff
    /// silently vanishes into a JSON dump — the screen tests use a hand-made `Diff`, so they can't
    /// see that drift. This test catches that seam.
    #[test]
    fn a_real_edit_result_round_trips_into_a_drawable_diff() {
        let d = crate::tools::diff::diff("a\n옛 줄\nc\n", "a\n새 줄\nc\n", "src/app.rs");
        let result = serde_json::to_value(crate::tools::edit::EditResult {
            path: d.path.clone(),
            added: d.added,
            removed: d.removed,
            diff: d.to_unified(),
            version: "0:0".into(),
            // **Empty, so the shape this test pins does not change**: `relaxed` is skipped when
            // there is nothing to say, which is the usual answer.
            relaxed: Vec::new(),
        })
        .unwrap();
        let e = ev(
            12,
            "tool_call",
            json!({
                "kind": "tool_call", "name": "zyris__arch__code_edit__edit",
                "arguments": {"path": "src/app.rs"}, "result": result, "error": null
            }),
        );
        match entry_from(&e).unwrap().kind {
            EntryKind::Tool { detail: crate::tool_view::Detail::Diff(back), .. } => {
                assert_eq!(back, d)
            }
            other => panic!("a diff must be attached: {other:?}"),
        }
    }

    /// Not the shape? It doesn't die — it falls back to a JSON dump as now.
    #[test]
    fn a_result_without_a_diff_is_still_a_plain_tool_row() {
        let e = ev(
            11,
            "tool_call",
            json!({
                "kind": "tool_call", "name": "web_search",
                "arguments": {"query": "x"}, "result": {"hits": 3}, "error": null
            }),
        );
        assert!(matches!(
            entry_from(&e).unwrap().kind,
            EntryKind::Tool { detail: crate::tool_view::Detail::Json { .. }, .. }
        ));
    }

    /// **A report becomes a row of its own, not a tool row.** As a call it read as one more thing
    /// that ran, and the sentence it carries is what the whole run was for.
    #[test]
    fn a_report_result_call_becomes_a_report_entry() {
        let e = ev(
            4,
            "tool_call",
            json!({
                "kind": "tool_call", "name": "report_result",
                "arguments": {"status": "success", "summary": "빌드가 통과했습니다."},
                "result": "ok", "error": null
            }),
        );
        assert_eq!(
            entry_from(&e).unwrap().kind,
            EntryKind::Report { ok: true, summary: "빌드가 통과했습니다.".into() }
        );
        // A node's tools arrive prefixed; the report is recognised by the tail either way.
        let prefixed = ev(
            5,
            "tool_call",
            json!({
                "kind": "tool_call", "name": wire("report_result"),
                "arguments": {"status": "failure", "summary": "테스트가 깨졌습니다."},
                "result": null, "error": null
            }),
        );
        assert_eq!(
            entry_from(&prefixed).unwrap().kind,
            EntryKind::Report { ok: false, summary: "테스트가 깨졌습니다.".into() }
        );
    }

    /// A `report_result` with no words is not a report — it falls back to an ordinary tool row
    /// rather than putting an empty line in the conversation.
    #[test]
    fn a_report_with_nothing_in_it_stays_a_tool_row() {
        let e = ev(
            6,
            "tool_call",
            json!({
                "kind": "tool_call", "name": "report_result",
                "arguments": {"status": "success"}, "result": null, "error": null
            }),
        );
        assert!(matches!(entry_from(&e).unwrap().kind, EntryKind::Tool { .. }));
    }

    /// An unknown kind must not kill the app. It must survive even when attacca adds new events.
    #[test]
    fn an_unknown_kind_is_ignored_rather_than_panicking() {
        let e = ev(6, "some_future_kind", json!({"kind": "some_future_kind"}));
        assert_eq!(entry_from(&e), None);
    }
}
