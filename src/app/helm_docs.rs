//! `m`, `n`, `v` and `D` on a Helm release's revision: its manifest, notes
//! and values, and what changed between two revisions, as document views.
//! `ctrl-l` rolls the release back to one, by running `helm`: the only
//! thing here that changes the cluster.
//!
//! A view's revisions are read (one get each) when it opens and on `r`,
//! kept in that view only and dropped with it. Each document is made when
//! they arrive and when `x` or `a` changes how it is shown, never per
//! frame; values are masked until `x`, and again once the view is left.

use super::confirmation;
use super::overlay::{Confirm, Overlay, Pending};
use super::{App, Effect, HelmDoc, HelmText, ObjectRef, TableMode, TextKind, TextView, View, ViewId};
use crate::cluster::helm_cli::Rollback;
use crate::config::GuardAction;
use crate::model::guardrail::{Verdict, evaluate};
use crate::model::helm::{self, ReleaseDetail};
use crate::model::row::Row;

/// A release to roll back, as `ctrl-l` in its history asks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelmRollback {
    pub what: Rollback,
    /// The newest revision when it was asked, its status, and its record.
    pub newest: i64,
    pub status: String,
    pub newest_record: ObjectRef,
    /// The record of the revision to go back to.
    pub record: ObjectRef,
    /// Their charts, with the version.
    pub charts: (String, String),
}

/// A revision row's revision (its name).
fn revision(row: &Row) -> i64 {
    row.name.parse().unwrap_or_default()
}

impl App {
    /// `m`, `n`, `v` or `D` (`Compare`) in a release's history: the
    /// document view of the selected revision; `D` compares it with the
    /// one before it, or the two revisions marked with each other.
    pub(super) fn open_helm_doc(&mut self, doc: HelmDoc) -> Vec<Effect> {
        let Some((t, row)) = self.selected() else { return Vec::new() };
        let TableMode::ReleaseHistory { namespace, name } = t.mode.clone() else { return Vec::new() };
        // Two marked compare those: each is checked for its record below.
        let two_marked = doc == HelmDoc::Compare && t.model.marked_count() == 2;
        if row.record.is_none() && !two_marked {
            self.flash_info(format!("revision {}'s record isn't known yet", row.name));
            return Vec::new();
        }
        let mut rows = vec![row.clone()];
        if doc == HelmDoc::Compare {
            let mut marked = t.model.marked_rows();
            match marked.len() {
                0 => {
                    let at = revision(&row);
                    let before = t.model.rows().iter().filter(|r| revision(r) < at).max_by_key(|r| revision(r));
                    match before {
                        Some(before) => rows.insert(0, before.clone()),
                        None => {
                            self.flash_info(helm::no_previous(&name, at));
                            return Vec::new();
                        }
                    }
                }
                2 => {
                    marked.sort_by_key(|r| revision(r));
                    rows = marked;
                }
                n => {
                    self.flash_info(format!("space marks two revisions to compare: {n} marked"));
                    return Vec::new();
                }
            }
        }
        let (secrets, configmaps) = self.helm_kinds();
        let mut records = Vec::new();
        for r in &rows {
            let Some(record) = &r.record else {
                self.flash_info(format!("revision {}'s record isn't known yet", r.name));
                return Vec::new();
            };
            let kind = if record.secret { secrets.clone() } else { configmaps.clone() };
            records.push(ObjectRef { kind, namespace: Some(namespace.clone()), name: record.name.clone() });
        }
        let id = self.next_id();
        let helm = HelmText {
            doc,
            release: name,
            revisions: rows.iter().map(|r| revision(r)).collect(),
            records: records.clone(),
            details: Vec::new(),
            reveal: false,
            computed: false,
            mode: self.settings.helm_values,
        };
        self.views.push(View::Text(TextView {
            id,
            target: records.last().cloned().expect("a record"),
            app: None,
            what: TextKind::Helm(doc),
            lines: Vec::new(),
            loading: true,
            error: None,
            top: 0,
            height: 20,
            wrap: false,
            search: None,
            reveal_match: false,
            described: None,
            helm: Some(Box::new(helm)),
        }));
        vec![Effect::FetchRelease { view: id, records }]
    }

    /// `ctrl-l` in a release's history: asks what going back to the selected
    /// revision would change, then for a confirm.
    pub(super) fn plan_helm_rollback(&mut self) -> Vec<Effect> {
        if self.readonly {
            self.flash_warn("read-only mode: changes are disabled");
            return Vec::new();
        }
        let Some((t, row)) = self.selected() else { return Vec::new() };
        let TableMode::ReleaseHistory { namespace, name } = t.mode.clone() else { return Vec::new() };
        let Some(newest) = t.model.rows().iter().max_by_key(|r| revision(r)).cloned() else { return Vec::new() };
        if revision(&newest) == revision(&row) {
            self.flash_info(format!("revision {} is the newest: pick an older one to go back to", row.name));
            return Vec::new();
        }
        if self.guard_helm_rollback(&namespace).is_none() {
            return Vec::new();
        }
        let (secrets, configmaps) = self.helm_kinds();
        let record = |r: &Row| {
            let record = r.record.as_ref()?;
            let kind = if record.secret { secrets.clone() } else { configmaps.clone() };
            Some(ObjectRef { kind, namespace: Some(namespace.clone()), name: record.name.clone() })
        };
        let (Some(newest_record), Some(old_record)) = (record(&newest), record(&row)) else {
            self.flash_info(format!("revision {}'s record isn't known yet", row.name));
            return Vec::new();
        };
        let cell = |r: &Row, at: usize| r.cells.get(at).cloned().unwrap_or_default();
        vec![Effect::PlanHelmRollback(Box::new(HelmRollback {
            what: Rollback {
                context: self.info.context.clone(),
                namespace,
                release: name,
                revision: revision(&row),
                secret: row.record.as_ref().is_some_and(|r| r.secret),
            },
            newest: revision(&newest),
            // STATUS and CHART.
            status: cell(&newest, 2),
            charts: (cell(&newest, 3), cell(&row, 3)),
            newest_record,
            record: old_record,
        }))]
    }

    /// The guardrails' word on rolling a release in `namespace` back
    /// (`rollback` on `helm` or `releases`), as [`App::guard`].
    fn guard_helm_rollback(&mut self, namespace: &str) -> Option<bool> {
        let names = ["helm", "releases", "release"];
        let rules = &self.settings.guardrails;
        match evaluate(rules, &self.info.context, Some(namespace), &names, GuardAction::Rollback) {
            Verdict::Allow => Some(false),
            Verdict::TypeName => Some(true),
            Verdict::Deny(reason) => {
                self.flash_warn(format!("blocked by guardrail: {reason}"));
                None
            }
        }
    }

    /// The confirm for `rollback`, or why it can't be done.
    pub(super) fn helm_rollback_planned(&mut self, rollback: HelmRollback, plan: Result<Vec<String>, String>) {
        // Asked in a context since left.
        if rollback.what.context != self.info.context {
            return;
        }
        let changes = match plan {
            Ok(_) if self.busy() => return self.flash_info("rollback plan ready; press ctrl-l again"),
            Ok(changes) => changes,
            Err(e) => return self.flash_error(e),
        };
        let Some(typed) = self.guard_helm_rollback(&rollback.what.namespace) else { return };
        let (what, newest) = (&rollback.what, rollback.newest);
        let failed = if rollback.status == "deployed" { String::new() } else { format!(" ({})", rollback.status) };
        let mut lines =
            vec![format!("Roll {} back from revision {newest}{failed} to revision {}?", what, what.revision)];
        lines.push(match &rollback.charts {
            (now, then) if now == then => format!("chart {now}, the same"),
            (now, then) => format!("chart {now} → {then}"),
        });
        lines.extend(changes);
        // Not refused: it is also the way out of a release that is stuck.
        if rollback.status.starts_with("pending-") {
            let status = &rollback.status;
            lines.push(format!("Revision {newest} is {status}: helm may still be at it. Go on only if it isn't."));
        }
        lines.push(format!("Helm runs its hooks and makes it revision {}. Stored data isn't rolled back.", newest + 1));
        let typed = typed.then(|| what.release.clone());
        self.overlay = Some(Overlay::Confirm(confirmation(
            "Roll back",
            lines,
            "Roll back",
            typed,
            Pending::HelmRollback(Box::new(rollback)),
        )));
    }

    /// A key in a Helm document view: `x` reveals (asking first) or masks,
    /// `a` in values switches between the user's and the computed ones,
    /// `r` reads the revisions again; `e` does nothing. `None`: the
    /// document's own (moving, searching, wrapping, back).
    pub(super) fn helm_doc_key(&mut self, action: super::keymap::Action) -> Option<Vec<Effect>> {
        use super::keymap::Action;
        let Some(View::Text(t)) = self.views.last_mut() else { return None };
        let h = t.helm.as_mut()?;
        match action {
            Action::Reveal if h.reveal => {
                h.reveal = false;
                t.show_helm();
            }
            Action::Reveal => {
                let revisions: Vec<String> = h.revisions.iter().map(i64::to_string).collect();
                let (id, which) = (t.id, format!("{} rev {}", h.release, revisions.join(" and ")));
                self.overlay = Some(Overlay::Confirm(Confirm {
                    title: "Reveal values".into(),
                    lines: vec![
                        format!("Show the values of {which} as they are?"),
                        "They stay on screen until you leave this view.".into(),
                    ],
                    yes: "Reveal".into(),
                    focus_yes: false,
                    typed: None,
                    input: String::new(),
                    action: Pending::Reveal { view: id },
                }));
            }
            Action::Computed if h.doc == HelmDoc::Values => {
                h.computed = !h.computed;
                t.show_helm();
            }
            Action::Computed => {
                self.flash_info("a works in values only: the user's values, or computed with the chart's");
            }
            Action::Refresh => {
                t.loading = true;
                return Some(vec![Effect::FetchRelease { view: t.id, records: h.records.clone() }]);
            }
            Action::Edit => {}
            _ => return None,
        }
        Some(Vec::new())
    }

    /// `x` confirmed in Helm document view `view`: its values as they are.
    /// Whether it was one.
    pub(super) fn helm_revealed(&mut self, view: ViewId) -> bool {
        match self.views.last_mut() {
            Some(View::Text(t)) if t.id == view && t.helm.is_some() => {
                if let Some(h) = t.helm.as_mut() {
                    h.reveal = true;
                }
                t.show_helm();
                true
            }
            _ => false,
        }
    }

    /// The revisions view `view` asked for, read (or why not).
    pub(super) fn release_read(&mut self, view: ViewId, details: Result<Vec<ReleaseDetail>, String>) {
        let Some(View::Text(t)) = self.views.iter_mut().find(|v| v.id() == view) else { return };
        let Some(h) = t.helm.as_mut() else { return };
        t.loading = false;
        match details {
            Ok(details) if details.len() == h.records.len() => {
                h.details = details;
                t.show_helm();
            }
            Ok(_) => {
                h.details.clear();
                t.lines.clear();
                t.error = Some("the revisions read are not those asked for".into());
            }
            Err(e) => {
                h.details.clear();
                t.lines.clear();
                t.error = Some(e);
            }
        }
        self.dirty = true;
    }

    /// A Helm document view no longer on top shows its values masked again.
    pub(super) fn mask_left_helm_docs(&mut self) {
        let below = self.views.len().saturating_sub(1);
        for v in &mut self.views[..below] {
            if let View::Text(t) = v
                && let Some(h) = t.helm.as_mut()
                && h.reveal
            {
                h.reveal = false;
                t.show_helm();
            }
        }
    }
}
