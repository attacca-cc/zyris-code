//! The right-hand column: subagents, the goal and its milestones, the artifacts — whichever have
//! something in them, in that order (`sidebar::Sidebar::sections`).
//!
//! **An artifact row is a link** (`artifact:<id>`), recorded in `screen_links` like any other, so
//! a click on it goes the way every click on a link goes (`app::open_link`).

use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Paragraph};
use ratatui::Frame;
use zyris_attacca::ZMilestoneState;

use crate::app::{ScreenLink, State};
use crate::event::SubagentStatus;
use crate::markdown::{display_width, truncate_to};
use crate::sidebar::{Section, Subagent};
use crate::theme;

/// How wide the column is: a blank cell, the border, then the column itself.
pub const WIDTH: u16 = 33;
/// Narrower than this and the conversation needs every column.
pub const MIN_SCREEN: u16 = 100;
/// The most lines the goal's own words take.
const GOAL_LINES: usize = 3;

/// The scheme an artifact row's link uses. `app::open_link` reads it back.
pub const SCHEME: &str = "artifact:";

/// Whether the column is drawn on a screen this wide, with this much to show.
pub fn shown(state: &mut State, width: u16) -> bool {
    width >= MIN_SCREEN && !sections(state).0.is_empty()
}

fn sections(state: &mut State) -> (Vec<Section>, Vec<Subagent>) {
    let subagents = crate::sidebar::subagents(state.timeline.items());
    (state.sidebar.sections(&subagents), subagents)
}

pub fn draw(frame: &mut Frame, area: Rect, state: &mut State) {
    let (sections, subagents) = sections(state);
    // **One blank cell before the border.** A terminal that draws an Ambiguous character wide
    // pushes the rest of a conversation row one cell right; the blank takes that push instead of
    // the border (reported 2026-12-05).
    let area = Rect { x: area.x + 1, width: area.width.saturating_sub(1), ..area };
    let block = Block::default()
        .borders(Borders::LEFT)
        .border_style(Style::default().fg(theme::border_light()));
    let inner = block.inner(area);
    frame.render_widget(block, area);
    let inner = Rect { x: inner.x + 1, width: inner.width.saturating_sub(1), ..inner };
    let width = inner.width as usize;

    let lang = state.lang;
    let heading = |text: &'static str| {
        Line::from(Span::styled(
            text,
            Style::default().fg(theme::text_muted()).add_modifier(Modifier::BOLD),
        ))
    };
    let mut lines: Vec<Line<'static>> = Vec::new();
    // Which line each artifact is on, to record the click targets once the rows are placed.
    let mut links: Vec<(usize, usize, String)> = Vec::new();
    for section in sections {
        if !lines.is_empty() {
            lines.push(Line::default());
        }
        match section {
            Section::Subagents => {
                lines.push(heading(lang.sidebar_subagents()));
                for s in &subagents {
                    let color = match s.status {
                        SubagentStatus::Running => theme::tool(),
                        SubagentStatus::Completed => theme::success(),
                        SubagentStatus::Failed => theme::danger(),
                    };
                    lines.push(Line::from(vec![
                        Span::styled("● ", Style::default().fg(color)),
                        Span::styled(
                            truncate_to(first_line(&s.summary), width.saturating_sub(2)),
                            Style::default().fg(theme::text()),
                        ),
                    ]));
                }
            }
            Section::Goal => {
                lines.push(heading(lang.sidebar_goal()));
                let goal = state.sidebar.goal.clone().unwrap_or_else(|| crate::sidebar::GoalView {
                    goal: None,
                    milestones: Vec::new(),
                });
                if let Some(text) = &goal.goal {
                    let mut wrapped = crate::wrap::words(text, width);
                    if wrapped.len() > GOAL_LINES {
                        wrapped.truncate(GOAL_LINES);
                        let last = wrapped.pop().unwrap_or_default();
                        wrapped.push(truncate_to(&format!("{last}…"), width));
                    }
                    for line in wrapped {
                        lines.push(Line::from(Span::styled(
                            line,
                            Style::default().fg(theme::text()),
                        )));
                    }
                }
                for (title, state) in &goal.milestones {
                    let (mark, color) = match state {
                        ZMilestoneState::Done => ("✓ ", theme::success()),
                        ZMilestoneState::Active => ("▸ ", theme::tool()),
                        ZMilestoneState::Blocked => ("! ", theme::danger()),
                        ZMilestoneState::Pending => ("∙ ", theme::text_muted()),
                    };
                    lines.push(Line::from(vec![
                        Span::styled(mark, Style::default().fg(color)),
                        Span::styled(
                            truncate_to(title, width.saturating_sub(2)),
                            Style::default().fg(theme::text()),
                        ),
                    ]));
                }
            }
            Section::Artifacts => {
                lines.push(heading(lang.sidebar_artifacts()));
                for a in &state.sidebar.artifacts {
                    let name =
                        a.title.as_deref().filter(|t| !t.trim().is_empty()).unwrap_or(&a.name);
                    let shown = truncate_to(name, width.saturating_sub(2));
                    links.push((lines.len(), 2 + display_width(&shown), a.id.clone()));
                    lines.push(Line::from(vec![
                        Span::styled("  ", Style::default()),
                        Span::styled(
                            shown,
                            Style::default().fg(theme::accent()).add_modifier(Modifier::UNDERLINED),
                        ),
                    ]));
                }
            }
        }
    }
    for (row, len, id) in links {
        if row < inner.height as usize {
            state.screen_links.push(ScreenLink {
                row: inner.y + row as u16,
                start: inner.x,
                end: inner.x + len as u16,
                url: format!("{SCHEME}{id}"),
            });
        }
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidebar::Sidebar;

    fn artifact(id: &str, title: &str) -> zyris_attacca::ZArtifact {
        zyris_attacca::ZArtifact {
            id: id.into(),
            name: format!("{id}.md"),
            title: Some(title.into()),
            content_type: "text/markdown".into(),
            size: 1,
            version: 1,
            session_id: None,
            created_at: None,
        }
    }

    fn screen(state: &mut State, width: u16) -> Vec<String> {
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(width, 20)).unwrap();
        terminal.draw(|frame| crate::widgets::draw(frame, state)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..20).map(|y| (0..width).map(|x| buffer[(x, y)].symbol().to_string()).collect()).collect()
    }

    fn with_subagent_and_artifact() -> State {
        let mut s = State::new();
        s.lang = crate::lang::Lang::En;
        s.timeline.upsert(crate::event::Entry {
            id: Some("e1".into()),
            seq: 1,
            kind: crate::event::EntryKind::Subagent {
                status: SubagentStatus::Running,
                summary: "reading the logs".into(),
            },
        });
        s.sidebar = Sidebar { goal: None, artifacts: vec![artifact("a1", "Release notes")] };
        s
    }

    #[test]
    fn the_sidebar_draws_only_filled_sections_in_order() {
        let mut s = with_subagent_and_artifact();
        let rows = screen(&mut s, 120);
        let at = |word: &str| rows.iter().position(|r| r.contains(word));
        let (subagents, artifacts) = (at("Subagents").unwrap(), at("Artifacts").unwrap());
        assert!(subagents < artifacts, "{rows:#?}");
        assert_eq!(at("Goal"), None, "an empty goal was drawn: {rows:#?}");
        assert!(rows.iter().any(|r| r.contains("Release notes")), "{rows:#?}");
    }

    /// The artifact row is clickable, and the click says which artifact.
    #[test]
    fn an_artifact_row_is_a_link() {
        let mut s = with_subagent_and_artifact();
        let rows = screen(&mut s, 120);
        let y = rows.iter().position(|r| r.contains("Release notes")).unwrap() as u16;
        let x = rows[y as usize].find("Release").map(|b| rows[y as usize][..b].chars().count());
        assert_eq!(s.link_at(x.unwrap() as u16, y).as_deref(), Some("artifact:a1"));
    }

    /// The conversation stops a blank cell short of the border.
    #[test]
    fn a_blank_cell_stands_between_the_conversation_and_the_border() {
        let mut s = with_subagent_and_artifact();
        let rows = screen(&mut s, 120);
        let row: Vec<char> = rows[0].chars().collect();
        let border = row.iter().position(|c| *c == '│').expect("no border");
        assert_eq!(border, (120 - WIDTH + 1) as usize, "{rows:#?}");
        assert_eq!(row[border - 1], ' ');
    }

    /// A drag across a row takes the conversation's text and none of the sidebar's.
    #[test]
    fn a_drag_does_not_reach_into_the_sidebar() {
        let mut s = with_subagent_and_artifact();
        let drawn = screen(&mut s, 120);
        assert!(drawn.iter().any(|r| r.contains("Subagents")), "{drawn:#?}");
        assert!(s.screen.iter().all(|r| !r.contains("Subagents")), "{:#?}", s.screen);
    }

    #[test]
    fn a_narrow_terminal_has_no_sidebar() {
        let mut s = with_subagent_and_artifact();
        let rows = screen(&mut s, MIN_SCREEN - 1);
        assert!(!rows.iter().any(|r| r.contains("Artifacts")), "{rows:#?}");
    }

    #[test]
    fn nothing_to_show_means_no_column() {
        let mut s = State::new();
        assert!(!shown(&mut s, 200));
    }
}
