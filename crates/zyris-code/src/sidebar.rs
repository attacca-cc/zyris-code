//! What the right-hand column shows: the subagents at work, the goal and its milestones, and the
//! artifacts this conversation made — in that order, and only the ones that have something in them
//! (user decision, 2026-12-05). Nothing to show, no column.
//!
//! Pure. The subagents come from the timeline, where each one is already a single row updated in
//! place (`Item::Subagent`); the goal and the artifacts come from attacca on the poll
//! (`Frame::Sidebar`). Drawing is `widgets::sidebar`.

use zyris_attacca::{ZArtifact, ZGoalDetail, ZMilestoneState};

use crate::event::SubagentStatus;
use crate::timeline::Item;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subagent {
    pub summary: String,
    pub status: SubagentStatus,
    /// Its chat's title; empty when there is none yet.
    pub title: String,
    /// Its chat's id, which a click opens; empty from a server that sent none.
    pub child: String,
}

/// The title attacca gives a chat before it is named (`DEFAULT_SESSION_TITLE`).
const UNNAMED: &str = "New chat";

impl Subagent {
    /// What the sidebar calls it: its chat's title (user decision, 2026-12-05), or the first line
    /// of what it last said while it has none.
    pub fn name(&self) -> &str {
        let title = self.title.trim();
        if title.is_empty() || title == UNNAMED {
            self.summary.lines().next().unwrap_or_default()
        } else {
            title
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GoalView {
    pub goal: Option<String>,
    /// In the plan's order.
    pub milestones: Vec<(String, ZMilestoneState)>,
}

impl GoalView {
    pub fn from_detail(detail: &ZGoalDetail) -> GoalView {
        let mut milestones: Vec<_> = detail.milestones.iter().collect();
        milestones.sort_by_key(|m| m.position);
        GoalView {
            goal: detail.goal.goal.clone().filter(|g| !g.trim().is_empty()),
            milestones: milestones.into_iter().map(|m| (m.title.clone(), m.state)).collect(),
        }
    }

    fn is_empty(&self) -> bool {
        self.goal.is_none() && self.milestones.is_empty()
    }
}

/// What attacca said, as of the last poll. Cleared when the conversation on screen changes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Sidebar {
    pub goal: Option<GoalView>,
    pub artifacts: Vec<ZArtifact>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    Subagents,
    Goal,
    /// The session's todo list (user decision, 2026-12-05: moved here from under the conversation).
    Todos,
    Artifacts,
}

/// One answer from the poll. `None` means that half was not asked or did not answer, and the
/// last one stays: a dropped call must not blank the column.
#[derive(Debug, Clone, PartialEq)]
pub struct Fetched {
    pub goal: Option<GoalView>,
    pub artifacts: Option<Vec<ZArtifact>>,
}

impl Sidebar {
    pub fn take(&mut self, fetched: Fetched) {
        if let Some(goal) = fetched.goal {
            self.goal = Some(goal);
        }
        if let Some(artifacts) = fetched.artifacts {
            self.artifacts = artifacts;
        }
    }

    /// The sections with something in them, in the order they are drawn.
    pub fn sections(&self, subagents: &[Subagent], todos: bool) -> Vec<Section> {
        let mut out = Vec::new();
        if !subagents.is_empty() {
            out.push(Section::Subagents);
        }
        if self.goal.as_ref().is_some_and(|g| !g.is_empty()) {
            out.push(Section::Goal);
        }
        if todos {
            out.push(Section::Todos);
        }
        if !self.artifacts.is_empty() {
            out.push(Section::Artifacts);
        }
        out
    }
}

/// The subagents in this conversation, in the order they started.
pub fn subagents(items: &[Item]) -> Vec<Subagent> {
    items
        .iter()
        .filter_map(|item| match item {
            Item::Subagent { status, summary, title, child, .. } => Some(Subagent {
                summary: summary.clone(),
                status: *status,
                title: title.clone(),
                child: child.clone(),
            }),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifact(id: &str) -> ZArtifact {
        ZArtifact {
            id: id.into(),
            name: format!("{id}.md"),
            title: None,
            content_type: "text/markdown".into(),
            size: 1,
            version: 1,
            session_id: None,
            created_at: None,
        }
    }

    fn running() -> Vec<Subagent> {
        vec![Subagent {
            summary: "look".into(),
            status: SubagentStatus::Running,
            title: String::new(),
            child: String::new(),
        }]
    }

    #[test]
    fn sections_keep_their_order() {
        let s = Sidebar {
            goal: Some(GoalView { goal: Some("ship".into()), milestones: vec![] }),
            artifacts: vec![artifact("a")],
        };
        assert_eq!(
            s.sections(&running(), true),
            [Section::Subagents, Section::Goal, Section::Todos, Section::Artifacts]
        );
    }

    #[test]
    fn an_empty_section_is_not_listed() {
        let s = Sidebar {
            goal: Some(GoalView { goal: None, milestones: vec![] }),
            artifacts: vec![artifact("a")],
        };
        assert_eq!(s.sections(&[], false), [Section::Artifacts]);
    }

    #[test]
    fn nothing_means_no_sidebar() {
        assert!(Sidebar::default().sections(&[], false).is_empty());
    }

    /// attacca updates a subagent's event in place, so the timeline holds one row per subagent
    /// with its latest status — and so does the column.
    #[test]
    fn a_subagent_shows_its_latest_status_once() {
        let mut t = crate::timeline::Timeline::default();
        let entry = |status| crate::event::Entry {
            id: Some("e1".into()),
            seq: 3,
            kind: crate::event::EntryKind::Subagent {
                status,
                summary: "look".into(),
                title: String::new(),
                child: String::new(),
            },
        };
        t.upsert(entry(SubagentStatus::Running));
        t.upsert(entry(SubagentStatus::Completed));
        assert_eq!(
            subagents(t.items()),
            [Subagent {
                summary: "look".into(),
                status: SubagentStatus::Completed,
                title: String::new(),
                child: String::new(),
            }]
        );
    }

    /// The chat's title names a subagent; before it has one, its first line does.
    #[test]
    fn a_subagent_is_named_by_its_chat() {
        let s = |title: &str| Subagent {
            summary: "## Bottom line\nmore".into(),
            status: SubagentStatus::Running,
            title: title.into(),
            child: String::new(),
        };
        assert_eq!(s("Sub-agent: research the vendor").name(), "Sub-agent: research the vendor");
        assert_eq!(s("").name(), "## Bottom line");
        assert_eq!(s("New chat").name(), "## Bottom line");
    }

    /// A poll that did not answer keeps what was there.
    #[test]
    fn a_missing_answer_keeps_the_last_one() {
        let mut s = Sidebar { goal: None, artifacts: vec![artifact("a")] };
        s.take(Fetched { goal: None, artifacts: None });
        assert_eq!(s.artifacts.len(), 1);
        s.take(Fetched { goal: None, artifacts: Some(vec![]) });
        assert!(s.artifacts.is_empty());
    }
}
