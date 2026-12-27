//! A log view. Only the lines that fit are laid out; with wrapping on,
//! lines are measured from the bottom up while following. In an
//! all-containers view each container's lines start with its name, padded
//! to the longest, in its own colour.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget, Wrap};

use unicode_width::UnicodeWidthStr;

use super::theme;
use crate::app::views::{Severity, severity};
use crate::app::{LogLine, LogView};

/// The widest the message column of pretty JSON gets; a longer message
/// pushes its details right.
const MESSAGE_MAX: usize = 40;

/// Draws `view`; `now` (Unix seconds) says which lines are today's.
pub fn draw(buf: &mut Buffer, area: Rect, view: &mut LogView, now: i64) {
    // The tab row holds the switches too, where it has room for them.
    let row = tab_row(view, (area.width as usize).saturating_sub(2)).filter(|_| area.height > 3);
    let switches_in_row = row.as_ref().is_some_and(|(_, switches)| *switches);
    // What changes the lines shown comes first, so a narrow title keeps
    // it; the plain switches go last, and the name gives way to the state.
    let mut title: Vec<Span> = Vec::new();
    // An ended stream has nothing more to follow: neither paused nor
    // following says anything then.
    let ended = view.ended.is_some();
    if !view.follow && !ended {
        title.push(Span::styled("paused · G to follow ", theme::warn()));
        let new = view.new_lines();
        if new > 0 {
            title.push(Span::styled(format!("+{new} new "), theme::warn()));
        }
    }
    if let Some(secs) = view.window.filter(|_| !switches_in_row) {
        title.push(Span::styled(format!("last {} ", LogView::window_label(secs)), theme::filter()));
    }
    if let Some(pods) = view.left_out() {
        title.push(Span::styled(format!("{pods} "), theme::warn()));
    }
    if view.severe {
        title.push(Span::styled("warn+ ", theme::filter()));
    }
    if let Some(f) = &view.filter {
        title.push(Span::styled(format!("</{}> ", f.raw), theme::filter()));
    }
    let state: usize = title.iter().map(|s| s.content.chars().count()).sum();
    // Inside the corners, with a space either side of the name.
    let status = status(view, ended);
    let status_w: usize = status.as_ref().map_or(0, Line::width);
    // The switches below take about 30 columns; a status that would crowd
    // out what changes the lines shown is left off.
    let status = status.filter(|_| area.width as usize >= 2 + state + 2 + 12 + 30 + status_w);
    let status_w = if status.is_some() { status_w } else { 0 };
    let room = (area.width as usize).saturating_sub(2 + state + 2 + status_w).max(12);
    // "logs shop/web-1:app" is the breadcrumb's; here the kind of view stands apart.
    // Which pods are missing comes with the state, which is never cut.
    let name = if view.workload.is_some() { view.workload_title(false) } else { view.title() };
    let name = fit(name.strip_prefix("logs ").unwrap_or(&name), room.saturating_sub(7));
    title.splice(
        0..0,
        [
            Span::styled(" Logs", theme::title()),
            Span::styled(" · ", theme::label()),
            Span::styled(format!("{name} "), theme::title_name()),
        ],
    );
    if !switches_in_row {
        title.extend(switches(view).into_iter().skip(1).flat_map(|s| s.spans(" ")));
    }
    let block = super::frame::main_block(Line::from(title), status);
    let mut inner = block.inner(area);
    block.render(area, buf);
    // The tabs take the first row; the lines start below.
    if let Some((row, _)) = row {
        Paragraph::new(row).render(Rect { height: 1, ..inner }, buf);
        inner.y += 1;
        inner.height -= 1;
    }
    let height = inner.height as usize;
    view.height = height;
    view.width = inner.width as usize;
    if height == 0 {
        return;
    }

    let visible: Vec<(usize, &LogLine)> = view.lines.iter().enumerate().filter(|(_, l)| view.visible(l)).collect();
    // The container's name and two spaces, before its lines; in a
    // workload's logs the pod's, after its role.
    let (labels, roles) = view.prefix_widths();
    let names = view.name_width().max(labels + if roles > 0 { roles + 1 } else { 0 });
    // A workload's notes name their pod themselves.
    let of_pod = |l: &LogLine| view.prefix(l).filter(|_| !LogView::is_mark(l));
    let of_container = |l: &LogLine| view.container(l.source).is_some() && !l.named;
    let prefix = |l: &LogLine| if of_container(l) || of_pod(l).is_some() { names + 2 } else { 0 };
    let mut end_note = view.ended.as_ref().map(|e| match e {
        Some(err) => (format!("— stream ended: {err} —"), theme::error()),
        None => ("— end of log —".to_owned(), theme::label()),
    });
    let room = height - usize::from(end_note.is_some());
    let width = inner.width.max(1) as usize;
    let rows_of = |chars: usize| if view.wrap { chars.max(1).div_ceil(width) } else { 1 };
    // `08:21:44.102  `, when timestamps are on and the line has one.
    let clock = |l: &str| {
        let ts = LogView::timestamp(l).filter(|_| view.timestamps)?;
        Some(format!("{}  ", LogView::clock(ts, now)))
    };
    // One time a line: a JSON line's own only where kubelet's is missing.
    let own_time = |l: &str| view.timestamps && LogView::timestamp(l).is_none();
    // Characters a line draws: pretty JSON, or the text as it is.
    let chars = |(i, l): (usize, &LogLine)| {
        prefix(l)
            + match view.pretty(i, l) {
                Some(p) => clock(l).map_or(0, |t| t.len()) + p.width(own_time(l)),
                None if LogView::is_mark(l) => l.chars().count(),
                None => clock(l).map_or(0, |t| t.len()) + LogView::message(l).chars().count(),
            }
    };

    let start = if view.follow {
        // From the bottom up, as many as fit.
        let (mut start, mut used) = (visible.len(), 0);
        while start > 0 && used + rows_of(chars(visible[start - 1])) <= room {
            start -= 1;
            used += rows_of(chars(visible[start]));
        }
        // A line taller than the view still shows, from its top.
        if start == visible.len() && start > 0 {
            start -= 1;
        }
        start
    } else {
        view.top.min(visible.len().saturating_sub(1))
    };

    if visible.is_empty() && view.ended.is_none() {
        if view.follow {
            view.top = start;
        }
        let what =
            if view.filter.is_some() || view.severe { "no line matches the filter" } else { "waiting for logs…" };
        buf.set_stringn(inner.x, inner.y, what, inner.width as usize, theme::label());
        return;
    }
    // Scrolled up from the end: the end note waits below the last line.
    let room = if end_note.is_some() && !view.follow && start + room < visible.len() {
        end_note = None;
        height
    } else {
        room
    };
    // Which of the lines drawn are errors: their rows are tinted whole.
    let errors: Vec<bool> = visible[start..]
        .iter()
        .take(room)
        .map(|(_, l)| l.level == Severity::Error && LogView::mark_text(l).is_none())
        .collect();
    // Pretty JSON's details line up after the messages. In steps of eight,
    // so the column rarely moves as lines come and go.
    let message_w = visible[start..]
        .iter()
        .take(room)
        .filter_map(|&(i, l)| view.pretty(i, l))
        .filter(|p| !p.details.is_empty())
        .map(|p| p.message.width())
        .filter(|w| *w <= MESSAGE_MAX)
        .max()
        .map_or(0, |w| w.next_multiple_of(8));
    let mut lines: Vec<Line> = visible[start..]
        .iter()
        .take(room)
        .map(|&(i, raw)| {
            let l = raw.as_str();
            let mut line = if let Some(mark) = LogView::mark_text(l) {
                Line::styled(format!("— {mark} —"), theme::label())
            } else if let Some(p) = view.pretty(i, l) {
                let mut spans = Vec::new();
                spans.extend(clock(l).map(|t| Span::styled(t, theme::label())));
                if let Some(ts) = p.ts.as_ref().filter(|_| own_time(l)) {
                    spans.extend([Span::styled(ts.clone(), theme::label()), Span::raw(" ")]);
                }
                let mut message = Style::new();
                if let Some((level, severity)) = &p.level {
                    let style = match severity {
                        Severity::Error => theme::error(),
                        Severity::Warn => theme::warn(),
                        Severity::Other if level == "INFO" => theme::ok(),
                        Severity::Other => theme::label(),
                    };
                    if *severity == Severity::Error {
                        message = style;
                    }
                    spans.extend([Span::styled(format!("{level:<5}"), style), Span::raw(" ")]);
                }
                if !p.message.is_empty() {
                    spans.push(Span::styled(p.message.clone(), message));
                    if !p.details.is_empty() {
                        // Never so far that the line wraps for it: its rows
                        // were counted without.
                        let pad = message_w.saturating_sub(p.message.width());
                        let pad = if view.wrap && chars((i, raw)) + pad > width { 0 } else { pad };
                        spans.push(Span::raw(" ".repeat(pad + 1)));
                    }
                }
                spans.push(Span::styled(p.details.clone(), theme::sub()));
                Line::from(spans)
            } else {
                let message = LogView::message(l);
                let mut spans: Vec<Span> = clock(l).map(|t| Span::styled(t, theme::label())).into_iter().collect();
                spans.push(Span::styled(message, severity_style(message)));
                Line::from(spans)
            };
            if let (Some(name), Some(source), false) = (view.container(raw.source), raw.source, raw.named) {
                let name = Span::styled(format!("{name:<names$}"), theme::container(source));
                line.spans.splice(0..0, [name, Span::raw("  ")]);
            }
            if let Some(p) = of_pod(raw) {
                let role = p.role.unwrap_or_default();
                let new = ["canary", "preview"].contains(&role);
                let mut spans = Vec::new();
                if roles > 0 {
                    let style = if new { theme::filter() } else { theme::label() };
                    spans.push(Span::styled(format!("{role:<roles$} "), style));
                }
                spans.push(Span::styled(format!("{:<labels$}  ", p.label), theme::container(p.color)));
                line.spans.splice(0..0, spans);
            }
            // The last error, jumped to: in the error colour until a key.
            if view.highlight == Some(i) { line.style(theme::error()) } else { line }
        })
        .collect();
    if view.follow {
        view.top = start;
    }
    if let Some((note, style)) = end_note {
        lines.push(Line::styled(note, style));
    }
    let tint = theme::error_line().bg.filter(|_| errors.contains(&true));
    let rows: Vec<usize> = match tint {
        // The rows a line takes, as the paragraph wraps it.
        Some(_) if view.wrap => {
            lines.iter().map(|l| Paragraph::new(l.clone()).wrap(Wrap { trim: false }).line_count(inner.width)).collect()
        }
        _ => vec![1; lines.len()],
    };
    let mut p = Paragraph::new(lines);
    if view.wrap {
        p = p.wrap(Wrap { trim: false });
    }
    p.render(inner, buf);
    if let Some(bg) = tint {
        let mut row = 0;
        for (&error, &n) in errors.iter().zip(&rows) {
            if error && row < height {
                let area = Rect { y: inner.y + row as u16, height: n.min(height - row) as u16, ..inner };
                buf.set_style(area, Style::new().bg(bg));
            }
            row += n;
        }
    }
}

/// A switch of the view and what it is set to.
struct Switch {
    name: &'static str,
    value: String,
    on: bool,
}

impl Switch {
    fn spans(self, gap: &'static str) -> [Span<'static>; 3] {
        let value = if self.on { theme::title_name() } else { theme::label() };
        [Span::styled(format!("{} ", self.name), theme::label()), Span::styled(self.value, value), Span::raw(gap)]
    }
}

/// The time window, then what `w`, `t` and `J` switch; `json` only while on.
fn switches(view: &LogView) -> Vec<Switch> {
    let flag = |name, on| Switch { name, value: if on { "on" } else { "off" }.to_owned(), on };
    let window = view.window.map_or_else(|| "tail".to_owned(), LogView::window_label);
    let mut all = vec![
        Switch { name: "window", value: window, on: view.window.is_some() },
        flag("wrap", view.wrap),
        flag("timestamps", view.timestamps),
    ];
    if view.json {
        all.push(flag("json", true));
    }
    all
}

/// The container tabs (each name, then `all containers`, the current one on
/// the accent) and on the right the switches; whether those fitted. `None`
/// unless the view holds more than one container.
fn tab_row(view: &LogView, width: usize) -> Option<(Line<'static>, bool)> {
    if view.containers.len() < 2 {
        return None;
    }
    let current = view.only.map_or(view.containers.len(), usize::from);
    let names = view.containers.iter().map(String::as_str).chain(["all containers"]);
    let mut spans = Vec::new();
    for (i, name) in names.enumerate() {
        let style = if i == current { theme::brand() } else { theme::tab() };
        spans.extend([Span::styled(format!(" {name} "), style), Span::raw(" ")]);
    }
    spans.extend([Span::styled("c", theme::key()), Span::styled(" next", theme::sub())]);
    let mut right: Vec<Span> = switches(view).into_iter().flat_map(|s| s.spans("  ")).collect();
    // No gap after the last.
    right.pop();
    let widths = |s: &[Span]| s.iter().map(Span::width).sum::<usize>();
    let (left_w, right_w) = (widths(&spans), widths(&right));
    let fits = left_w + 2 + right_w <= width;
    if fits {
        spans.push(Span::raw(" ".repeat(width - left_w - right_w)));
        spans.extend(right);
    }
    Some((Line::from(spans), fits))
}

/// The right title: following (a paused view says so on the left), then
/// the errors and warnings among the lines held.
fn status(view: &LogView, ended: bool) -> Option<Line<'static>> {
    let (errors, warnings) = view.severity_counts();
    let plural = |n: usize, one: &str| if n == 1 { format!("{n} {one}") } else { format!("{n} {one}s") };
    let mut parts: Vec<Span<'static>> = Vec::new();
    if view.follow && !ended {
        parts.push(Span::styled("● following", theme::ok()));
    }
    for (n, name, style) in [(errors, "error", theme::error()), (warnings, "warning", theme::warn())] {
        if n > 0 {
            if !parts.is_empty() {
                parts.push(Span::styled(" · ", theme::label()));
            }
            parts.push(Span::styled(plural(n, name), style));
        }
    }
    if parts.is_empty() {
        return None;
    }
    parts.insert(0, Span::raw(" "));
    parts.push(Span::raw(" "));
    Some(Line::from(parts))
}

/// A plain line's colour by the rule `!` uses: errors red, warnings amber.
fn severity_style(message: &str) -> Style {
    match severity(message) {
        Severity::Error => theme::error(),
        Severity::Warn => theme::warn_text(),
        Severity::Other => Style::new(),
    }
}

/// `s` in at most `room` characters, cut with "…".
fn fit(s: &str, room: usize) -> String {
    if s.chars().count() <= room {
        return s.to_owned();
    }
    let mut cut: String = s.chars().take(room.saturating_sub(1)).collect();
    cut.push('…');
    cut
}
