//! Where `esc` goes from the first view: what a `:` command (or `[`, `]`,
//! `-`) replaced, one step at a time.

use super::{App, Effect, MAX_HISTORY, TableMode, View};
use crate::model::filter::Filter;
use crate::model::registry::ResourceKind;
use crate::model::table::Sort;

/// A first view that was replaced: enough to open it again (its watches
/// stopped with it).
#[derive(Debug, Clone)]
pub(super) struct Place {
    at: At,
    kind: ResourceKind,
    /// The namespace scope then: a cluster-scoped table has none of its own.
    scope: Option<String>,
    filter: Option<Filter>,
    faults: bool,
    sort: Sort,
    /// Its history entry, for `[`, `]` and `-`.
    line: Option<String>,
}

/// What tells two places apart.
#[derive(Debug, Clone, PartialEq)]
struct At {
    /// Group and plural: the rest can differ between the builtin kinds and
    /// what discovery found.
    kind: (String, String),
    releases: bool,
    namespace: Option<String>,
    labels: Option<String>,
    /// Pulses was open over it, in this scope.
    pulses: Option<Option<String>>,
}

impl App {
    /// The place the first view is, if it can be opened again.
    fn place(&self) -> Option<Place> {
        let Some(View::Table(t)) = self.views.first() else { return None };
        if !matches!(t.mode, TableMode::Resource | TableMode::Releases) {
            return None;
        }
        let pulses = self.views.iter().find_map(|v| match v {
            View::Pulses(p) => Some(p.scope.clone()),
            _ => None,
        });
        Some(Place {
            at: At {
                kind: (t.kind.group.clone(), t.kind.plural.clone()),
                releases: t.mode == TableMode::Releases,
                namespace: t.namespace.clone(),
                labels: t.label_filter.clone(),
                pulses,
            },
            kind: t.kind.clone(),
            scope: self.namespace.clone(),
            filter: t.model.filter().cloned(),
            faults: t.model.faults_only(),
            sort: t.model.sort(),
            line: self.history.get(self.history_pos).cloned(),
        })
    }

    /// Remembers the first view, which a command is about to replace.
    pub(super) fn leave(&mut self) {
        let Some(place) = self.place() else { return };
        self.trail.push(place);
        if self.trail.len() > MAX_HISTORY {
            self.trail.remove(0);
        }
    }

    /// The last place left that isn't the one on screen: a command for the
    /// same view would make `esc` look dead.
    fn way_back(&self) -> Option<usize> {
        let here = self.place().map(|p| p.at);
        self.trail.iter().rposition(|p| Some(&p.at) != here.as_ref())
    }

    /// Whether `esc` leads to another view.
    pub fn can_go_back(&self) -> bool {
        self.views.len() > 1 || self.way_back().is_some()
    }

    /// Opens the last place left; nothing when there is none.
    pub(super) fn go_back(&mut self) -> Vec<Effect> {
        let Some(i) = self.way_back() else { return Vec::new() };
        self.trail.truncate(i + 1);
        let Some(Place { at, kind, scope, filter, faults, sort, line }) = self.trail.pop() else { return Vec::new() };
        // As the cluster serves it now, if discovery has answered since.
        let kind = self.registry.lookup_kind(&kind.group, &kind.kind).cloned().unwrap_or(kind);
        self.namespace = if kind.namespaced { at.namespace.clone() } else { scope };
        let mut effects = if at.releases {
            self.open_helm(None, None)
        } else {
            let mut effects = self.stop_all();
            effects.push(self.push_table(kind, at.namespace, at.labels.clone(), None));
            effects
        };
        if let Some(t) = self.top_table() {
            if !at.releases {
                // The user's selector, as `open` keeps it.
                t.selector = None;
                t.label_filter = at.labels;
            }
            t.model.set_filter_to(filter);
            t.model.set_faults_only(faults);
            t.model.set_sort(sort);
        }
        if let Some(scope) = at.pulses {
            self.namespace = scope;
            effects.extend(self.open_pulses());
        }
        if let Some(to) = line.and_then(|l| self.history.iter().rposition(|h| *h == l))
            && to != self.history_pos
        {
            self.history_prev = Some(self.history_pos);
            self.history_pos = to;
        }
        self.dirty = true;
        effects
    }
}
