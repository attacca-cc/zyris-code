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
/// The most rows the todo list takes; past it the rest are counted (`todos::lines`).
const TODO_LINES: usize = 10;

/// The scheme an artifact row's link uses. `app::open_link` reads it back.
pub const SCHEME: &str = "artifact:";
/// The scheme a subagent row's link uses: its chat, opened in a window (`app::open_target`).
pub const SUBAGENT_SCHEME: &str = "subagent:";
/// What a click on the todo list is: it opens the list whole, or closes it (`app::open_target`).
pub const TODOS_LINK: &str = "todos:";

/// Whether the column is drawn on a screen this wide, with this much to show.
pub fn shown(state: &mut State, width: u16) -> bool {
    width >= MIN_SCREEN && !sections(state).0.is_empty()
}

fn sections(state: &mut State) -> (Vec<Section>, Vec<Subagent>) {
    let subagents = crate::sidebar::subagents(state.timeline.items());
    let todos = !state.todos.is_empty();
    (state.sidebar.sections(&subagents, todos), subagents)
}

pub fn draw(frame: &mut Frame, area: Rect, state: &mut State) {
    let (sections, subagents) = sections(state);
    // **One blank cell before the column.** A terminal that draws an Ambiguous character wide
    // pushes the rest of a conversation row one cell right; the blank takes that push instead of
    // the border (reported 2026-12-05).
    let area = Rect { x: area.x + 1, width: area.width.saturating_sub(1), ..area };
    // **A ground of its own sets the column apart**, now that no line divides it from the
    // conversation (user decision, 2026-12-05). The blank cell before it stays the conversation's.
    frame.render_widget(Block::default().style(Style::default().bg(theme::sidebar_bg())), area);
    // **Each section is a box with its name in the top border** (user decision, 2026-12-05:
    // `┌─ 아티팩트 ─┐`, never a rule with the name under it), with one blank inside each wall.
    let width = area.width.saturating_sub(4) as usize;
    let lang = state.lang;
    let mut y = area.y;
    for section in sections {
        let room = area.bottom().saturating_sub(y);
        if room < 3 {
            break;
        }
        let mut lines: Vec<Line<'static>> = Vec::new();
        // Which line each artifact is on, to record the click targets once the box is placed.
        let mut links: Vec<(usize, usize, String)> = Vec::new();
        let title = match section {
            Section::Subagents => {
                // **Orange and blinking while it works, green once done, red if it failed**
                // (user decision, 2026-12-05).
                let lit = crate::widgets::activity::blink_on(state.blink_ms());
                for s in &subagents {
                    let color = match s.status {
                        SubagentStatus::Running if lit => theme::accent(),
                        SubagentStatus::Running => theme::border_light(),
                        SubagentStatus::Completed => theme::success(),
                        SubagentStatus::Failed => theme::danger(),
                    };
                    let name = truncate_to(s.name(), width.saturating_sub(2));
                    // **A click opens its chat** (user decision, 2026-12-05).
                    if !s.child.is_empty() {
                        let url = format!("{SUBAGENT_SCHEME}{}", s.child);
                        links.push((lines.len(), 2 + display_width(&name), url));
                    }
                    lines.push(Line::from(vec![
                        Span::styled("● ", Style::default().fg(color)),
                        Span::styled(name, Style::default().fg(theme::text())),
                    ]));
                }
                lang.sidebar_subagents().to_string()
            }
            Section::Goal => {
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
                            Style::default().fg(theme::text()).add_modifier(Modifier::BOLD),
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
                lang.sidebar_goal().to_string()
            }
            Section::Todos => {
                lines.extend(crate::widgets::todos::lines(
                    state.todos.items(),
                    lang,
                    width,
                    TODO_LINES,
                    state.todos_open,
                ));
                // **A click anywhere on the list opens it whole, or closes it** (user decision,
                // 2026-12-05).
                links.extend((0..lines.len()).map(|row| (row, width, TODOS_LINK.to_string())));
                let (done, total) = state.todos.counts();
                format!("{} {done}/{total}", lang.sidebar_todos())
            }
            Section::Artifacts => {
                for a in &state.sidebar.artifacts {
                    let name =
                        a.title.as_deref().filter(|t| !t.trim().is_empty()).unwrap_or(&a.name);
                    let shown = truncate_to(name, width);
                    links.push((lines.len(), display_width(&shown), format!("{SCHEME}{}", a.id)));
                    lines.push(Line::from(Span::styled(
                        shown,
                        Style::default().fg(theme::accent()).add_modifier(Modifier::UNDERLINED),
                    )));
                }
                lang.sidebar_artifacts().to_string()
            }
        };
        let h = (lines.len() as u16 + 2).min(room);
        let boxed = Rect { y, height: h, ..area };
        let border = Style::default().fg(theme::border_light());
        let block =
            Block::default().borders(Borders::ALL).border_style(border).title(Line::from(vec![
                Span::styled("─ ", border),
                Span::styled(
                    title,
                    Style::default().fg(theme::text_heading()).add_modifier(Modifier::BOLD),
                ),
                Span::raw(" "),
            ]));
        let inner = block.inner(boxed);
        frame.render_widget(block, boxed);
        let inner = Rect { x: inner.x + 1, width: inner.width.saturating_sub(2), ..inner };
        for (row, len, url) in links {
            if row < inner.height as usize {
                state.screen_links.push(ScreenLink {
                    row: inner.y + row as u16,
                    start: inner.x,
                    end: inner.x + len as u16,
                    url,
                });
            }
        }
        frame.render_widget(Paragraph::new(lines), inner);
        y += h;
    }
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
                title: String::new(),
                child: "c1".into(),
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

    /// **A subagent row opens its chat**, and its dot is orange while it works.
    #[test]
    fn a_subagent_row_is_a_link_to_its_chat() {
        let mut s = with_subagent_and_artifact();
        let rows = screen(&mut s, 120);
        // The sidebar's copy, not the conversation's card with the same words.
        let y = rows.iter().position(|r| r.contains("● reading the logs")).unwrap() as u16;
        let x = rows[y as usize].rfind("reading").map(|b| rows[y as usize][..b].chars().count());
        assert!(x.unwrap() as u16 > 120 - WIDTH, "{rows:#?}");
        assert_eq!(s.link_at(x.unwrap() as u16, y).as_deref(), Some("subagent:c1"));
    }

    /// **The todos are a section of the sidebar**, named with how far along they are.
    #[test]
    fn the_todos_are_a_sidebar_section() {
        let mut s = with_subagent_and_artifact();
        use crate::todos::{Change, Status, Todo};
        let todo =
            |id: &str, title: &str, status| Todo { id: id.into(), title: title.into(), status };
        s.todos.note(
            1,
            Change::All(vec![
                todo("1", "read the test", Status::Done),
                todo("2", "fix it", Status::Doing),
            ]),
        );
        let rows = screen(&mut s, 120);
        assert!(rows.iter().any(|r| r.contains("┌─ Todos 1/2 ─")), "{rows:#?}");
        assert!(rows.iter().any(|r| r.contains("│ ● 2. fix it")), "{rows:#?}");
        // Each of its rows is the click that opens the list whole.
        let y = rows.iter().position(|r| r.contains("2. fix it")).unwrap() as u16;
        assert!(
            s.screen_links.iter().any(|l| l.row == y && l.url == TODOS_LINK),
            "{:?}",
            s.screen_links
        );
    }

    /// The conversation stops a blank cell short of the border.
    #[test]
    fn a_blank_cell_stands_between_the_conversation_and_the_border() {
        let mut s = with_subagent_and_artifact();
        let rows = screen(&mut s, 120);
        let row: Vec<char> = rows[0].chars().collect();
        let border = row.iter().position(|c| *c == '┌').expect("no border");
        assert_eq!(border, (120 - WIDTH + 1) as usize, "{rows:#?}");
        assert_eq!(row[border - 1], ' ');
    }

    /// **The column has a ground of its own**, from its first cell to the edge, and the blank
    /// before it stays the conversation's.
    #[test]
    fn the_sidebar_has_its_own_ground() {
        let mut s = with_subagent_and_artifact();
        let mut terminal =
            ratatui::Terminal::new(ratatui::backend::TestBackend::new(120, 20)).unwrap();
        terminal.draw(|frame| crate::widgets::draw(frame, &mut s)).unwrap();
        let buf = terminal.backend().buffer().clone();
        let edge = 120 - WIDTH + 1;
        for y in [0, 3, 6] {
            assert_eq!(buf[(edge, y)].bg, theme::sidebar_bg(), "row {y}");
            assert_eq!(buf[(119, y)].bg, theme::sidebar_bg(), "row {y}");
            assert_ne!(buf[(edge - 1, y)].bg, theme::sidebar_bg(), "row {y}");
        }
    }

    /// **Each section is a box named in its top border**, with a blank inside each wall
    /// (user decision, 2026-12-05).
    #[test]
    fn each_section_is_a_box_named_in_its_top_border() {
        let mut s = with_subagent_and_artifact();
        let rows = screen(&mut s, 120);
        let col = |r: &String| r.chars().skip((120 - WIDTH + 1) as usize).collect::<String>();
        let side: Vec<String> = rows.iter().map(col).collect();
        assert!(side[0].starts_with("┌─ Subagents ─") && side[0].ends_with('┐'), "{side:#?}");
        assert!(side[1].starts_with("│ ● ") && side[1].ends_with(" │"), "{side:#?}");
        assert!(side[2].starts_with('└') && side[2].ends_with('┘'), "{side:#?}");
        assert!(side[3].starts_with("┌─ Artifacts ─"), "{side:#?}");
        assert!(side[4].starts_with("│ Release notes"), "{side:#?}");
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
