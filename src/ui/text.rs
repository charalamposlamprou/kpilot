//! YAML, describe and the other text views.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget, Wrap};
use regex::Regex;

use super::theme;
use crate::app::{HelmDoc, TextKind, TextView};
use crate::render::describe::Tone;

pub fn draw(buf: &mut Buffer, area: Rect, view: &mut TextView) {
    let mut title = if matches!(view.what, TextKind::Describe { .. }) {
        let t = &view.target;
        let name = t.namespace.as_ref().map_or_else(|| t.name.clone(), |ns| format!("{ns}/{}", t.name));
        vec![
            Span::styled(format!(" {}", t.kind.kind), theme::title()),
            Span::styled(" · ", theme::label()),
            Span::styled(format!("{name} "), theme::value()),
        ]
    } else {
        vec![Span::styled(format!(" {} ", view.title()), theme::title())]
    };
    if let Some(s) = &view.search {
        let pos = if s.matches.is_empty() { "0/0".into() } else { format!("{}/{}", s.current + 1, s.matches.len()) };
        title.push(Span::styled(format!("</{}> {pos} ", s.raw), theme::filter()));
    }
    let title = Line::from(title);
    // The status gives way to the name on a narrow panel.
    let status = view.described.as_ref().filter(|d| !d.doc.status.is_empty()).map(|d| {
        let mut spans = vec![Span::raw(" ")];
        spans.extend(d.doc.status.iter().map(|r| Span::styled(r.text.clone(), tone(r.tone))));
        spans.push(Span::raw(" "));
        Line::from(spans)
    });
    let status = status.filter(|s| title.width() + s.width() + 3 <= area.width as usize);
    let block = super::frame::main_block(title, status);
    let inner = block.inner(area);
    block.render(area, buf);
    view.height = inner.height as usize;
    if view.loading && view.lines.is_empty() {
        buf.set_stringn(inner.x, inner.y, "loading…", inner.width as usize, theme::label());
        return;
    }
    if let Some(e) = &view.error {
        buf.set_stringn(inner.x, inner.y, e, inner.width as usize, theme::error());
        return;
    }
    view.lay_out(inner.width as usize);
    view.scroll(0);
    if std::mem::take(&mut view.reveal_match) {
        view.show_match();
    }
    let yaml = matches!(view.what, TextKind::Yaml { .. } | TextKind::Helm(HelmDoc::Manifest | HelmDoc::Values));
    let re = view.search.as_ref().map(|s| &s.re);
    let current = view.search.as_ref().and_then(|s| s.matches.get(s.current).copied());
    let lines: Vec<Line> = view
        .lines
        .iter()
        .enumerate()
        .skip(view.top)
        .take(inner.height as usize)
        .map(|(i, l)| match view.described.as_ref().and_then(|d| d.rows.get(i)) {
            Some(row) => {
                let parts = row.iter().map(|r| (r.text.as_str(), tone(r.tone))).collect();
                Line::from(highlight_parts(l, parts, re, current == Some(i)))
            }
            None => line(l, yaml, re, current == Some(i)),
        })
        .collect();
    let mut p = Paragraph::new(lines);
    // A described object is wrapped already, within its columns.
    if view.wrap && view.described.is_none() {
        p = p.wrap(Wrap { trim: false });
    }
    p.render(inner, buf);
}

/// One line: YAML keys colored, search matches highlighted.
fn line<'a>(text: &'a str, yaml: bool, re: Option<&Regex>, current: bool) -> Line<'a> {
    let base = Style::new();
    let mut spans = Vec::new();
    let mut rest = text;
    if yaml {
        let indent = rest.len() - rest.trim_start_matches([' ', '-']).len();
        if let Some(colon) = rest[indent..].find(':').map(|c| c + indent)
            && !rest[indent..colon].contains(['"', '\'', ' '])
            && rest[colon + 1..].chars().next().is_none_or(|c| c == ' ')
        {
            spans.push(Span::raw(&rest[..indent]));
            spans.extend(highlight(&rest[indent..colon], theme::yaml_key(), re, current));
            rest = &rest[colon..];
        }
    }
    spans.extend(highlight(rest, base, re, current));
    Line::from(spans)
}

/// A describe tone's style.
fn tone(t: Tone) -> Style {
    match t {
        Tone::Plain => Style::new(),
        Tone::Strong => theme::value(),
        Tone::Dim => theme::label(),
        Tone::Heading => theme::title(),
        Tone::Border => theme::border(),
        Tone::Ok => theme::ok(),
        Tone::Warn => theme::warn(),
        Tone::Error => theme::error(),
    }
}

/// `parts` (which join to `text`) with the search matches over the whole
/// line on top, so a match may cross from one style into another.
fn highlight_parts<'a>(
    text: &'a str,
    parts: Vec<(&'a str, Style)>,
    re: Option<&Regex>,
    current: bool,
) -> Vec<Span<'a>> {
    let Some(re) = re else { return parts.into_iter().map(|(t, s)| Span::styled(t, s)).collect() };
    let matches: Vec<(usize, usize)> =
        re.find_iter(text).filter(|m| !m.is_empty()).map(|m| (m.start(), m.end())).collect();
    let hit = if current { theme::match_current() } else { theme::match_other() };
    let mut out = Vec::new();
    let mut pos = 0;
    for (part, style) in parts {
        let end = pos + part.len();
        let mut at = pos;
        while at < end {
            // Inside a match, or before the next one that starts in this part.
            if let Some(&(_, e)) = matches.iter().find(|&&(s, e)| s <= at && at < e) {
                let to = e.min(end);
                out.push(Span::styled(&text[at..to], hit));
                at = to;
            } else {
                let to = matches.iter().map(|&(s, _)| s).find(|&s| s > at && s < end).unwrap_or(end);
                out.push(Span::styled(&text[at..to], style));
                at = to;
            }
        }
        pos = end;
    }
    out
}

fn highlight<'a>(text: &'a str, style: Style, re: Option<&Regex>, current: bool) -> Vec<Span<'a>> {
    let Some(re) = re else { return vec![Span::styled(text, style)] };
    let mut out = Vec::new();
    let mut last = 0;
    for m in re.find_iter(text).filter(|m| !m.is_empty()) {
        out.push(Span::styled(&text[last..m.start()], style));
        out.push(Span::styled(m.as_str(), if current { theme::match_current() } else { theme::match_other() }));
        last = m.end();
    }
    out.push(Span::styled(&text[last..], style));
    out
}
