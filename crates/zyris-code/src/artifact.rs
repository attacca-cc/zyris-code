//! An artifact attacca made in a conversation: read in the app when it is markdown, handed to the
//! OS when it is a picture, and always reachable on the web.
//!
//! **The terminal shows what a terminal can.** Text, headings, lists and code render here
//! (`markdown::render`); a chart, a diagram, raw HTML or an embedded picture cannot, so each is
//! replaced by a line that says what it was and links to the web view, where it does render
//! (user decision, 2026-12-05: "markdown briefly, with charts and the rest preprocessed").

use std::path::Path;

/// What to do with an artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Read in the app.
    Markdown,
    /// Opened by the OS's own viewer.
    Image,
    /// Only the web view.
    Other,
}

impl Kind {
    pub fn of(content_type: &str, name: &str) -> Kind {
        let ty = content_type.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        let ext = Path::new(name)
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if ty.starts_with("image/") {
            Kind::Image
        } else if ty == "text/markdown" || ty == "text/plain" || ext == "md" || ext == "markdown" {
            Kind::Markdown
        } else {
            Kind::Other
        }
    }
}

/// The artifact's page on attacca's web app, from the address this node connects to.
///
/// `wss://h/…` → `https://h/artifacts/<id>`, `ws://h/…` → `http://h/artifacts/<id>`.
pub fn web_link(server_url: &str, file_id: &str) -> String {
    let (scheme, rest) = match server_url.split_once("://") {
        Some(("ws", rest)) => ("http", rest),
        Some((_, rest)) => ("https", rest),
        None => ("https", server_url),
    };
    let host = rest.split('/').next().unwrap_or(rest);
    format!("{scheme}://{host}/artifacts/{file_id}")
}

/// The web link for an artifact, from the server this process is configured for.
pub fn link_for(file_id: &str) -> String {
    web_link(&crate::runtime::RunConfig::from_env().url, file_id)
}

/// The fenced-block info strings that are pictures, not code.
const DRAWN: &[&str] = &[
    "chart",
    "mermaid",
    "vega",
    "vega-lite",
    "plotly",
    "echarts",
    "json-chart",
    "graphviz",
    "dot",
];

/// Markdown made fit for a terminal: what cannot be drawn here becomes a line pointing at
/// `web_link`.
///
/// - front matter (`---` … `---` at the very top) is dropped
/// - a fenced block whose info string is a chart or diagram becomes `> 📊 <kind> — <link>`; a
///   `chart` attacca's web app reads is drawn above that line as bars (`chart_text`)
/// - a raw HTML block becomes `> (HTML) — <link>`
/// - an image `![alt](src)` becomes a link `[🖼 alt](<link>)`
///
/// Ordinary code blocks are kept as they are, HTML-looking lines inside them included.
pub fn prepare_markdown(src: &str, web_link: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let all: Vec<&str> = src.lines().collect();
    let body = match all.first().map(|l| l.trim_end()) {
        Some("---") => match all[1..].iter().position(|l| l.trim_end() == "---") {
            Some(end) => &all[end + 2..],
            None => &all[..],
        },
        _ => &all[..],
    };

    // `Some(fence)` while inside a code block that is kept; `drawn` while reading one that is not,
    // with its kind and the lines read so far.
    let mut fence: Option<String> = None;
    let mut drawn: Option<(String, String, String)> = None;
    let mut in_html = false;
    for &line in body {
        let trimmed = line.trim_start();
        if let Some((f, kind, src)) = &mut drawn {
            if trimmed.starts_with(f.as_str()) && trimmed.trim_end().len() == f.len() {
                if let Some(drawing) = (kind == "chart").then(|| chart_text(src)).flatten() {
                    out.push_str(&drawing);
                }
                out.push_str(&format!("> 📊 {kind} ‒ {web_link}\n"));
                drawn = None;
            } else {
                src.push_str(line);
                src.push('\n');
            }
            continue;
        }
        if let Some(f) = &fence {
            out.push_str(line);
            out.push('\n');
            if trimmed.starts_with(f.as_str()) && trimmed[f.len()..].trim().is_empty() {
                fence = None;
            }
            continue;
        }
        if in_html {
            if trimmed.is_empty() {
                in_html = false;
                out.push('\n');
            }
            continue;
        }
        if let Some(mark) = fence_mark(trimmed) {
            let info = trimmed[mark.len()..].trim().to_ascii_lowercase();
            let kind = info.split_whitespace().next().unwrap_or_default();
            if DRAWN.contains(&kind) {
                drawn = Some((mark, kind.to_string(), String::new()));
            } else {
                out.push_str(line);
                out.push('\n');
                fence = Some(mark);
            }
            continue;
        }
        if is_html_block(trimmed) {
            out.push_str(&format!("> (HTML) ‒ {web_link}\n"));
            in_html = true;
            continue;
        }
        out.push_str(&images_to_links(line, web_link));
        out.push('\n');
    }
    out
}

/// The widest a bar is drawn, in cells.
const BAR: usize = 24;
/// The widest a row's label is shown.
const LABEL: usize = 20;
/// The most rows drawn; the rest are counted.
const ROWS: usize = 30;

/// A ```` ```chart ```` body (attacca-web's `lib/chart-spec.ts`: `x`, `series`, `data`, `kind`,
/// `title`) as a code block of horizontal bars, one per row and series, each with its value — and
/// its share of the whole for a pie. `None` when it does not read, and only the web link is left.
///
/// **Every kind is drawn as bars** (user decision, 2026-12-05: "show as much of a graph as a CLI
/// can"): the values are what a reader needs, and the line, the area and the slice are not.
// shortcut: axes, annotations, stacking and negative values are not drawn (a negative value is an
// empty bar beside its number); draw them if a report leans on one.
fn chart_text(body: &str) -> Option<String> {
    use crate::markdown::{display_width, truncate_to};
    use serde_json::Value;
    let spec: Value = serde_json::from_str(body).ok()?;
    let x = spec["x"].as_str().unwrap_or("label");
    let series: Vec<(&str, &str)> = spec["series"]
        .as_array()?
        .iter()
        .filter_map(|s| match s {
            Value::String(k) => Some((k.as_str(), k.as_str())),
            Value::Object(o) => {
                let key = o.get("key").or_else(|| o.get("field"))?.as_str()?;
                let label = o.get("label").and_then(Value::as_str).filter(|l| !l.is_empty());
                Some((key, label.unwrap_or(key)))
            }
            _ => None,
        })
        .collect();
    let rows = spec["data"].as_array()?;
    if series.is_empty() || rows.is_empty() {
        return None;
    }
    let num = |v: &Value| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok());
    let name = |r: &Value| match &r[x] {
        Value::String(s) => s.clone(),
        Value::Null => String::new(),
        v => v.to_string(),
    };
    let values = || rows.iter().flat_map(|r| series.iter().filter_map(|(k, _)| num(&r[*k])));
    let max = values().fold(0f64, f64::max);
    let pie = spec["kind"] == "pie";
    let total: Vec<f64> =
        series.iter().map(|(k, _)| rows.iter().filter_map(|r| num(&r[*k])).sum()).collect();

    let single = series.len() == 1;
    let labels = rows.iter().map(name).chain(series.iter().map(|(_, l)| l.to_string()));
    let width = labels.map(|l| display_width(&l)).max().unwrap_or(0).min(LABEL);
    let pad = |t: &str| {
        let t = truncate_to(t, width);
        format!("{t}{}", " ".repeat(width.saturating_sub(display_width(&t))))
    };
    let bar = |v: f64| {
        let cells =
            if max > 0.0 { (v.max(0.0) / max * BAR as f64 * 8.0).round() as usize } else { 0 };
        let mut b = "█".repeat(cells / 8);
        b.push_str(["", "▏", "▎", "▍", "▌", "▋", "▊", "▉"][cells % 8]);
        format!("{b}{}", " ".repeat(BAR - display_width(&b)))
    };
    let shown = |v: Option<f64>, i: usize| match v {
        None => "-".to_string(),
        Some(v) if pie && total[i] > 0.0 => format!("{v} ({:.0}%)", v / total[i] * 100.0),
        Some(v) => v.to_string(),
    };

    let title = spec["title"].as_str().unwrap_or("chart").replace('`', "'");
    let mut out = format!("```📊 {title}\n");
    for r in rows.iter().take(ROWS) {
        if single {
            let v = num(&r[series[0].0]);
            out.push_str(&format!(
                "{}  {} {}\n",
                pad(&name(r)),
                bar(v.unwrap_or(0.0)),
                shown(v, 0)
            ));
            continue;
        }
        out.push_str(&format!("{}\n", truncate_to(&name(r), LABEL * 2)));
        for (i, (key, label)) in series.iter().enumerate() {
            let v = num(&r[*key]);
            out.push_str(&format!("  {}  {} {}\n", pad(label), bar(v.unwrap_or(0.0)), shown(v, i)));
        }
    }
    if rows.len() > ROWS {
        out.push_str(&format!("… +{}\n", rows.len() - ROWS));
    }
    out.push_str("```\n");
    Some(out)
}

/// The fence that opens a code block (three or more backticks or tildes), if this line is one.
fn fence_mark(line: &str) -> Option<String> {
    let ch = line.chars().next().filter(|c| *c == '`' || *c == '~')?;
    let n = line.chars().take_while(|c| *c == ch).count();
    (n >= 3).then(|| ch.to_string().repeat(n))
}

fn is_html_block(line: &str) -> bool {
    let Some(rest) = line.strip_prefix('<') else { return false };
    let rest = rest.strip_prefix('/').unwrap_or(rest);
    rest.starts_with("!--") || rest.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
}

fn images_to_links(line: &str, web_link: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("![") {
        let after = &rest[at + 2..];
        let parsed = after.find("](").and_then(|close| {
            let alt = &after[..close];
            let tail = &after[close + 2..];
            tail.find(')').map(|end| (alt, &tail[end + 1..]))
        });
        match parsed {
            Some((alt, tail)) => {
                out.push_str(&rest[..at]);
                let alt = if alt.trim().is_empty() { "image" } else { alt };
                out.push_str(&format!("[🖼 {alt}]({web_link})"));
                rest = tail;
            }
            None => break,
        }
    }
    out.push_str(rest);
    out
}

/// Hands `target` — a URL or a file — to the OS, which opens it with whatever the person chose
/// for it: a browser, a photo viewer. Never waits, and leaves the window to the OS.
pub fn open_with_os(target: &std::ffi::OsStr) -> std::io::Result<()> {
    use std::process::{Command, Stdio};
    let mut command = if cfg!(target_os = "macos") {
        let mut c = Command::new("open");
        c.arg(target);
        c
    } else if cfg!(target_os = "windows") {
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler").arg(target);
        c
    } else {
        let mut c = Command::new("xdg-open");
        c.arg(target);
        c
    };
    let mut child =
        command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINK: &str = "https://attacca.cc/artifacts/x";

    #[test]
    fn charts_become_a_pointer_to_the_web() {
        let out = prepare_markdown("# R\n\n```mermaid\ngraph TD\nA-->B\n```\nafter\n", LINK);
        assert!(out.contains(LINK), "{out}");
        assert!(out.contains("mermaid"), "{out}");
        assert!(!out.contains("graph TD"), "{out}");
        assert!(out.contains("after"), "what follows the chart was lost: {out}");
    }

    /// **A chart is drawn as bars, with its numbers**, and the web link stays under it.
    #[test]
    fn a_chart_is_drawn_as_bars() {
        let src = "```chart\n{\"kind\":\"pie\",\"title\":\"메모리\",\"x\":\"구분\",\
                   \"series\":[{\"key\":\"GiB\"}],\"data\":[{\"구분\":\"사용\",\"GiB\":18},\
                   {\"구분\":\"가용\",\"GiB\":6}]}\n```\nafter\n";
        let out = prepare_markdown(src, LINK);
        assert!(out.contains("```📊 메모리\n"), "{out}");
        let used = out.lines().find(|l| l.starts_with("사용")).expect("a row per slice");
        assert!(used.contains(&"█".repeat(BAR)) && used.ends_with("18 (75%)"), "{used:?}");
        let free = out.lines().find(|l| l.starts_with("가용")).unwrap();
        assert!(free.contains(&format!("{} ", "█".repeat(BAR / 3))), "{free:?}");
        assert!(free.ends_with("6 (25%)"), "{free:?}");
        assert!(out.contains(LINK) && out.contains("after"), "{out}");

        let multi = "```chart\n{\"series\":[\"a\",\"b\"],\"data\":[{\"label\":\"q1\",\"a\":1,\"b\":2}]}\n```\n";
        let out = prepare_markdown(multi, LINK);
        assert!(out.contains("q1\n  a  "), "a row, then a line per series: {out}");
        assert!(out.lines().any(|l| l.starts_with("  b  ") && l.ends_with(" 2")), "{out}");

        let broken = prepare_markdown("```chart\nnot json\n```\n", LINK);
        assert_eq!(broken, format!("> 📊 chart ‒ {LINK}\n"), "unreadable leaves the link");
    }

    #[test]
    fn ordinary_code_blocks_are_kept() {
        let src = "```rust\nfn main() {}\n<div>not html</div>\n```\n";
        assert_eq!(prepare_markdown(src, LINK), src);
    }

    #[test]
    fn front_matter_is_dropped() {
        let out = prepare_markdown("---\ntitle: x\n---\n# Body\n", LINK);
        assert_eq!(out, "# Body\n");
    }

    #[test]
    fn html_is_not_shown_raw() {
        let out =
            prepare_markdown("text\n\n<table>\n<tr><td>1</td></tr>\n</table>\n\nafter\n", LINK);
        assert!(!out.contains("<table>"), "{out}");
        assert!(out.contains("(HTML)"), "{out}");
        assert!(out.contains("after"), "{out}");
    }

    #[test]
    fn a_picture_becomes_a_link() {
        let out = prepare_markdown("see ![plot](data:image/png;base64,AAAA) here\n", LINK);
        assert_eq!(out, format!("see [🖼 plot]({LINK}) here\n"));
    }

    #[test]
    fn the_web_link_follows_the_server() {
        assert_eq!(web_link("wss://attacca.cc/zyris/v1/ws", "x"), "https://attacca.cc/artifacts/x");
        assert_eq!(
            web_link("ws://localhost:8080/zyris/v1/ws", "y"),
            "http://localhost:8080/artifacts/y"
        );
    }

    #[test]
    fn kinds_by_type() {
        assert_eq!(Kind::of("text/markdown", "a"), Kind::Markdown);
        assert_eq!(Kind::of("text/plain; charset=utf-8", "a.txt"), Kind::Markdown);
        assert_eq!(Kind::of("application/octet-stream", "notes.md"), Kind::Markdown);
        assert_eq!(Kind::of("image/png", "a.png"), Kind::Image);
        assert_eq!(Kind::of("application/pdf", "a.pdf"), Kind::Other);
    }
}
