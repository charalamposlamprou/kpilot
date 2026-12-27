//! The sidebar: three stacked panels left of the main view. The context
//! (name, cluster, k8s version), the resources (a fixed list, then the custom
//! ones the cluster serves) with the top view's kind marked, and the
//! namespaces on 0-9.

use ratatui::buffer::Buffer;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Widget};
use unicode_width::UnicodeWidthStr;

use super::pulses::fit;
use super::theme;
use crate::app::{App, ServerVersion, TableMode, TextKind, View};
use crate::config::SidebarMode;
use crate::model::registry::ResourceKind;
use crate::model::row::Health;

/// The sidebar's width when it shows.
const WIDTH: u16 = 30;
/// What the Resources panel keeps before the namespaces get any: its fixed
/// rows and the border.
const RESOURCES_MIN: u16 = RESOURCES.len() as u16 + 2;
/// The Context panel: three rows and the border.
const CONTEXT_ROWS: u16 = 5;

/// The resources, as listed: the plural name that picks them, and the label.
const RESOURCES: [(&str, &str); 12] = [
    ("pulses", "Pulses"),
    ("pods", "Pods"),
    ("deployments", "Deployments"),
    ("statefulsets", "StatefulSets"),
    ("daemonsets", "DaemonSets"),
    ("jobs", "Jobs"),
    ("cronjobs", "CronJobs"),
    ("services", "Services"),
    ("configmaps", "ConfigMaps"),
    ("secrets", "Secrets"),
    ("nodes", "Nodes"),
    ("events", "Events"),
];

/// 30 columns when the sidebar shows, else 0. `auto` wants 150 columns,
/// `always` 100; compact and fullscreen never show it.
pub fn width_for(mode: SidebarMode, area_width: u16, compact: bool, fullscreen: bool) -> u16 {
    if compact || fullscreen {
        return 0;
    }
    let least = match mode {
        SidebarMode::Auto => 150,
        SidebarMode::Always => 100,
        SidebarMode::Never => return 0,
    };
    if area_width >= least { WIDTH } else { 0 }
}

/// Rows in the loaded, unfiltered table of the kind that `is` picks, for
/// the app's current namespace scope, in the view stack.
pub(super) fn resource_count(app: &App, is: impl Fn(&ResourceKind) -> bool) -> Option<usize> {
    app.views.iter().rev().find_map(|v| match v {
        View::Table(t)
            if t.mode == TableMode::Resource
                && t.parent.is_none()
                && is(&t.kind)
                && t.label_filter.is_none()
                && t.selector.is_none()
                && t.field_selector.is_none()
                && (!t.kind.namespaced || t.namespace == app.namespace)
                && t.model.loaded() =>
        {
            Some(t.model.total())
        }
        _ => None,
    })
}

/// What a row of the Resources panel stands for.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Item<'a> {
    Pulses,
    /// One of Kubernetes' own, by its plural.
    Builtin(&'a str),
    /// By its full name's parts, as plurals repeat across groups.
    Custom {
        group: &'a str,
        plural: &'a str,
    },
}

impl<'a> Item<'a> {
    fn of(kind: &'a ResourceKind) -> Self {
        if kind.is_custom() {
            Item::Custom { group: &kind.group, plural: &kind.plural }
        } else {
            Item::Builtin(&kind.plural)
        }
    }
}

/// What the top view shows, whether or not the panel lists it.
fn top_item(app: &App) -> Option<Item<'_>> {
    match app.top()? {
        View::Pulses(_) => Some(Item::Pulses),
        View::Table(t) if t.mode == TableMode::Resource && t.parent.is_none() => Some(Item::of(&t.kind)),
        View::Text(t) if matches!(t.what, TextKind::Describe { .. } | TextKind::Yaml { .. }) => {
            Some(Item::of(&t.target.kind))
        }
        View::Logs(_) => Some(Item::Builtin("pods")),
        _ => None,
    }
}

/// The custom kinds to list in `room` rows, and how many are left out. All
/// of them by name; when they don't fit, those opened last come first.
fn custom_kinds(app: &App, room: usize) -> (Vec<&ResourceKind>, usize) {
    let mut kinds: Vec<&ResourceKind> = app.registry.kinds().iter().filter(|k| k.is_custom()).collect();
    kinds.sort_by(|a, b| (&a.plural, &a.group).cmp(&(&b.plural, &b.group)));
    let left_out = kinds.len().saturating_sub(room);
    if left_out > 0 {
        let recent = |k: &ResourceKind| {
            let name = k.full_name();
            app.recent_custom.iter().position(|r| *r == name).unwrap_or(usize::MAX)
        };
        kinds.sort_by_cached_key(|k| recent(k));
        kinds.truncate(room);
    }
    (kinds, left_out)
}

pub fn draw(buf: &mut Buffer, area: Rect, app: &App) {
    let spare = area.height.saturating_sub(CONTEXT_ROWS + RESOURCES_MIN);
    let want = app.favorites.len() as u16 + 3 + u16::from(app.namespaces_without_key() > 0);
    let ns_h = if spare >= 3 { want.min(spare) } else { 0 };
    let [context, resources, namespaces] =
        Layout::vertical([Constraint::Length(CONTEXT_ROWS), Constraint::Min(0), Constraint::Length(ns_h)]).areas(area);
    draw_context(buf, context, app);
    draw_resources(buf, resources, app);
    if ns_h > 0 {
        draw_namespaces(buf, namespaces, app);
    }
}

/// A rounded panel in the inactive border, its title in `sub`; the inside.
fn panel(buf: &mut Buffer, area: Rect, title: &'static str) -> Rect {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(theme::border())
        .title(Line::styled(title, theme::sub()));
    let inner = block.inner(area);
    block.render(area, buf);
    inner
}

fn draw_context(buf: &mut Buffer, area: Rect, app: &App) {
    use crate::model::identity::{self, short_name};
    let inner = panel(buf, area, " Context ");
    const LABEL: usize = 9;
    let room = (inner.width as usize).saturating_sub(2 + LABEL);
    let k8s = match &app.server_version {
        ServerVersion::Known(v) => v.trim_start_matches('v').split(['-', '+']).next().unwrap_or_default().to_owned(),
        _ => "-".to_owned(),
    };
    let lines = [
        ("context", identity::alias(&app.info.context, &app.settings), theme::value()),
        ("cluster", short_name(&app.info.cluster), Style::new()),
        ("k8s", k8s, Style::new()),
    ];
    for (i, (label, text, style)) in lines.into_iter().enumerate() {
        let row = Rect { y: inner.y + i as u16, height: 1, ..inner };
        if row.y >= inner.bottom() {
            break;
        }
        Line::from(vec![
            Span::styled(format!(" {label:<LABEL$}"), theme::label()),
            Span::styled(fit(&text, room), style),
        ])
        .render(row, buf);
    }
}

fn draw_resources(buf: &mut Buffer, area: Rect, app: &App) {
    let inner = panel(buf, area, " Resources  : ");
    let top = top_item(app);
    let put = |buf: &mut Buffer, i: usize, item: Item, label: &str| {
        if i < inner.height as usize {
            let row = Rect { y: inner.y + i as u16, height: 1, ..inner };
            let count = resource_count(app, |k| Item::of(k) == item).map(|n| n.to_string()).unwrap_or_default();
            draw_item(buf, row, label, &count, top == Some(item));
        }
    };
    for (i, (plural, label)) in RESOURCES.into_iter().enumerate() {
        let item = if plural == "pulses" { Item::Pulses } else { Item::Builtin(plural) };
        put(buf, i, item, label);
    }
    // Below them a heading, the custom kinds and the CRDs themselves, where
    // at least one of the kinds fits.
    let room = (inner.height as usize).saturating_sub(RESOURCES.len() + 2);
    if room == 0 {
        return;
    }
    let (kinds, left_out) = custom_kinds(app, room);
    if kinds.is_empty() {
        return;
    }
    let heading = RESOURCES.len();
    let rule = "─".repeat((inner.width as usize).saturating_sub(" ─ Custom  ".width()));
    Line::from(vec![
        Span::styled(" ─ ", theme::border()),
        Span::styled("Custom", theme::sub()),
        Span::styled(format!(" {rule}"), theme::border()),
    ])
    .render(Rect { y: inner.y + heading as u16, height: 1, ..inner }, buf);
    let labels: Vec<String> = kinds.iter().map(|k| k.plural_label()).collect();
    for (i, (k, label)) in kinds.iter().zip(&labels).enumerate() {
        // The group only where the name alone could be another's.
        let twice = labels.iter().filter(|l| *l == label).count() > 1 || RESOURCES.iter().any(|(_, l)| l == label);
        let label = if twice { format!("{label} · {}", k.group) } else { label.clone() };
        put(buf, heading + 1 + i, Item::of(k), &label);
    }
    let last = if left_out > 0 { format!("+{left_out} more  :crd") } else { "CRDs".to_owned() };
    put(buf, heading + 1 + kinds.len(), Item::Builtin("customresourcedefinitions"), &last);
}

/// A row of the Resources panel: the label left, the count right.
fn draw_item(buf: &mut Buffer, row: Rect, label: &str, count: &str, selected: bool) {
    let (text, bar) = if selected {
        (theme::cursor(Health::Ok), theme::cursor_tint(theme::cursor_bar()))
    } else {
        (Style::new(), Style::new())
    };
    let width = row.width as usize;
    let label = fit(label, width.saturating_sub(2 + count.width() + usize::from(!count.is_empty())));
    let pad = width.saturating_sub(1 + 1 + label.width() + count.width() + 1);
    let sub = if selected { theme::cursor_tint(theme::label()) } else { theme::label() };
    Line::from(vec![
        Span::styled(if selected { "▍" } else { " " }, bar),
        Span::styled(" ", text),
        Span::styled(label, text),
        Span::styled(" ".repeat(pad), text),
        Span::styled(count.to_owned(), sub),
        Span::styled(" ", text),
    ])
    .render(row, buf);
}

fn draw_namespaces(buf: &mut Buffer, area: Rect, app: &App) {
    let inner = panel(buf, area, " Namespaces  0-9 ");
    let room = (inner.width as usize).saturating_sub(7);
    let mut rows: Vec<(String, &str, bool)> = std::iter::once(("0".to_owned(), "all", app.namespace.is_none()))
        .chain(
            app.favorites
                .iter()
                .enumerate()
                .map(|(i, ns)| ((i + 1).to_string(), ns.as_str(), app.namespace.as_deref() == Some(ns.as_str()))),
        )
        .collect();
    // The last row says how many aren't shown; the current one always is.
    let height = inner.height as usize;
    let mut left_out = app.namespaces_without_key();
    let fits = if left_out > 0 || rows.len() > height { height.saturating_sub(1).max(1) } else { height };
    if rows.len() > fits {
        left_out += rows.len() - fits;
        if let Some(at) = rows.iter().position(|(.., current)| *current).filter(|at| *at >= fits) {
            rows.swap(fits - 1, at);
        }
        rows.truncate(fits);
    }
    if left_out > 0 && rows.len() < height {
        let row = Rect { y: inner.y + rows.len() as u16, height: 1, ..inner };
        Line::styled(fit(&format!("  +{left_out} more  :ns"), inner.width as usize), theme::label()).render(row, buf);
    }
    for (i, (key, name, current)) in rows.into_iter().enumerate() {
        let row = Rect { y: inner.y + i as u16, height: 1, ..inner };
        let mark = if current { Span::styled("●", theme::ok()) } else { Span::raw(" ") };
        Line::from(vec![
            Span::raw(" "),
            Span::styled(key, theme::key()),
            Span::raw(" "),
            mark,
            Span::raw(" "),
            Span::styled(fit(name, room), if current { theme::value() } else { Style::new() }),
        ])
        .render(row, buf);
    }
}
