//! The logs of all of a workload's pods in one view: which pod and container
//! each line came from, the Rollout roles, and what `c` shows of them.

use std::collections::HashSet;

use crate::app::views::{LogLine, LogView, ObjectRef};
use crate::app::{LogEvent, ViewId};
use crate::cluster::LogTarget;
use crate::model::log_pods::{label, short_name};

/// A workload whose pods' logs are shown, and how its pods are found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Workload {
    pub target: ObjectRef,
    /// Never empty: that would be every pod of the namespace.
    pub selector: String,
}

/// What the task behind a workload's log view says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WorkloadEvent {
    /// It starts from nothing (again, after a reconnect).
    Started,
    /// `source` stands for this container from now on; `new`: its pod came
    /// while the view was open.
    Joined {
        source: u16,
        pod: String,
        container: String,
        role: Option<&'static str>,
        new: bool,
    },
    Log {
        source: u16,
        event: LogEvent,
    },
    /// The Rollout moved on: `pod` has another role now.
    Role {
        pod: String,
        role: &'static str,
    },
    /// Its streams were closed to make room for newer pods.
    Closed {
        pod: String,
    },
    /// Of the workload's `total` pods, `open` are shown.
    Count {
        open: usize,
        total: usize,
    },
    Note(String),
}

/// A container whose lines are in the view.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Source {
    pod: String,
    container: String,
    label: String,
    role: Option<&'static str>,
    /// Which of the view's pods it is of, for the colour.
    nth: u16,
    live: bool,
}

/// `c`: what is shown of a workload's logs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
enum Show {
    #[default]
    All,
    Role(&'static str),
    Pod(String),
}

/// What makes a [`LogView`] one of a workload.
#[derive(Debug)]
pub struct WorkloadLogs {
    pub workload: Workload,
    sources: Vec<Source>,
    show: Show,
    open: usize,
    total: usize,
}

/// What a line starts with.
#[derive(Debug, PartialEq, Eq)]
pub struct Prefix<'a> {
    pub role: Option<&'static str>,
    pub label: &'a str,
    pub color: u16,
}

/// The roles in the order `c` goes through them.
const ROLES: [&str; 6] = ["stable", "canary", "active", "preview", "aborted", "old"];

impl LogView {
    pub fn of_workload(id: ViewId, workload: Workload) -> Self {
        let namespace = workload.target.namespace.clone().unwrap_or_default();
        let target = LogTarget { namespace, pod: workload.target.name.clone(), container: None };
        let logs = WorkloadLogs { workload, sources: Vec::new(), show: Show::All, open: 0, total: 0 };
        let mut view = Self::new(id, target, false);
        view.workload = Some(logs);
        view
    }

    pub fn workload_event(&mut self, event: WorkloadEvent) {
        let Some(w) = &mut self.workload else { return };
        match event {
            WorkloadEvent::Started => {
                w.sources.clear();
                (w.open, w.total) = (0, 0);
                self.reopen(self.id, self.window);
            }
            WorkloadEvent::Joined { source, pod, container, role, new } => {
                let known = w.sources.iter().any(|s| s.pod == pod);
                let said = match w.sources.get_mut(usize::from(source)) {
                    Some(s) => {
                        (s.live, s.role) = (true, role);
                        Some("reopened")
                    }
                    None => {
                        w.join(pod.clone(), container, role);
                        (new && !known).then_some("joined")
                    }
                };
                if let Some(said) = said {
                    self.note(Some(source), &format!("{} {said}", short_name(&pod)));
                }
            }
            WorkloadEvent::Log { source, event } => match event {
                LogEvent::Lines(lines) => self.push_from(source, lines),
                LogEvent::Resumed => self.mark_from(Some(source), Self::MARK),
                LogEvent::Notice(text) => self.source_note(source, &format!(": {text}")),
                LogEvent::Ended { how, .. } => {
                    if let Some(s) = w.sources.get_mut(usize::from(source)) {
                        s.live = false;
                    }
                    self.source_note(source, &format!(" ended{how}"));
                }
            },
            WorkloadEvent::Role { pod, role } => {
                let mut before = None;
                let mut at = None;
                for (i, s) in w.sources.iter_mut().enumerate().filter(|(_, s)| s.pod == pod) {
                    before = s.role.replace(role);
                    at = u16::try_from(i).ok();
                }
                if before.is_some_and(|b| b != role) {
                    self.note(at, &format!("{} is now {role}", short_name(&pod)));
                }
            }
            WorkloadEvent::Closed { pod } => {
                let mut at = None;
                for (i, s) in w.sources.iter_mut().enumerate().filter(|(_, s)| s.pod == pod) {
                    s.live = false;
                    at = u16::try_from(i).ok();
                }
                self.note(at, &format!("{} closed to make room for newer pods", short_name(&pod)));
            }
            WorkloadEvent::Count { open, total } => (w.open, w.total) = (open, total),
            WorkloadEvent::Note(text) => self.note(None, &text),
        }
    }

    fn note(&mut self, source: Option<u16>, text: &str) {
        self.mark_from(source, &Self::notice(text));
    }

    /// `text` after the name of `source`'s container.
    fn source_note(&mut self, source: u16, text: &str) {
        let label = self.workload.as_ref().and_then(|w| w.source(Some(source))).map(|s| s.label.clone());
        self.note(Some(source), &format!("{}{text}", label.unwrap_or_default()));
    }

    /// `c`: all, then each role, then each pod, then all again.
    pub fn cycle_shown(&mut self) {
        let Some(w) = &self.workload else { return };
        let mut order = vec![Show::All];
        order.extend(ROLES.into_iter().filter(|r| self.has_role(w, r)).map(Show::Role));
        order.extend(self.pods_shown(w).into_iter().map(|p| Show::Pod(p.to_owned())));
        let at = order.iter().position(|s| *s == w.show).map_or(0, |i| (i + 1) % order.len());
        let next = order.swap_remove(at);
        self.refilter(|l| {
            if let Some(w) = &mut l.workload {
                w.show = next;
            }
        });
    }

    fn has_role(&self, w: &WorkloadLogs, role: &str) -> bool {
        w.sources.iter().any(|s| s.live && s.role == Some(role)) || self.lines.iter().any(|l| l.role == Some(role))
    }

    /// The pods with a stream, or with lines still held, as they came.
    fn pods_shown<'a>(&self, w: &'a WorkloadLogs) -> Vec<&'a str> {
        let held: HashSet<u16> = self.lines.iter().filter(|l| !Self::is_mark(l)).filter_map(|l| l.source).collect();
        let mut pods: Vec<&str> = Vec::new();
        for (i, s) in w.sources.iter().enumerate() {
            let held = u16::try_from(i).is_ok_and(|i| held.contains(&i));
            if (s.live || held) && !pods.contains(&s.pod.as_str()) {
                pods.push(&s.pod);
            }
        }
        pods
    }

    pub fn prefix(&self, line: &LogLine) -> Option<Prefix<'_>> {
        let s = self.workload.as_ref()?.source(line.source)?;
        Some(Prefix { role: line.role, label: &s.label, color: s.nth })
    }

    /// The widest label and role among the lines' prefixes.
    pub fn prefix_widths(&self) -> (usize, usize) {
        let sources = self.workload.iter().flat_map(|w| &w.sources);
        sources
            .fold((0, 0), |(label, role), s| (label.max(s.label.chars().count()), role.max(s.role.map_or(0, str::len))))
    }

    /// "20 of 34 pods", when some are left out.
    pub fn left_out(&self) -> Option<String> {
        let w = self.workload.as_ref().filter(|w| w.open < w.total)?;
        Some(format!("{} of {} pods", w.open, w.total))
    }

    /// What `c` shows, for the title; `left_out`: with the pods that aren't.
    pub(super) fn shown(&self, left_out: bool) -> String {
        let Some(w) = &self.workload else { return String::new() };
        let pods = |n: usize| if n == 1 { "pod" } else { "pods" };
        let left = w.total.saturating_sub(w.open);
        let rest = if left_out && left > 0 { format!(", {left} left out") } else { String::new() };
        match &w.show {
            Show::All if w.total == 0 || (left > 0 && !left_out) => String::new(),
            Show::All => self.left_out().unwrap_or_else(|| format!("{} {}", w.total, pods(w.total))),
            Show::Role(role) => {
                let of: HashSet<&str> =
                    w.sources.iter().filter(|s| s.live && s.role == Some(role)).map(|s| s.pod.as_str()).collect();
                format!("{role} · {} of {} {}{rest}", of.len(), w.total, pods(w.total))
            }
            Show::Pod(pod) => {
                let shown = self.pods_shown(w);
                let at = shown.iter().position(|p| p == pod).map_or(0, |i| i + 1);
                format!("{} ({at} of {}){rest}", short_name(pod), shown.len())
            }
        }
    }

    /// Whether `c` shows `line`; the view's own notes always.
    pub(super) fn workload_shows(&self, line: &LogLine) -> bool {
        let Some(w) = &self.workload else { return true };
        match (&w.show, w.source(line.source)) {
            (Show::All, _) | (_, None) => true,
            (Show::Role(role), _) => line.role == Some(role),
            (Show::Pod(pod), Some(s)) => s.pod == *pod,
        }
    }

    /// What `/` matches beside the message: the pod, its container and role.
    pub(super) fn workload_names(&self, line: &LogLine) -> impl Iterator<Item = &str> {
        let source = self.workload.as_ref().and_then(|w| w.source(line.source));
        source.map(|s| [s.pod.as_str(), s.container.as_str()]).into_iter().flatten().chain(line.role)
    }
}

impl WorkloadLogs {
    fn source(&self, source: Option<u16>) -> Option<&Source> {
        self.sources.get(usize::from(source?))
    }

    pub(super) fn role(&self, source: Option<u16>) -> Option<&'static str> {
        self.source(source)?.role
    }

    fn join(&mut self, pod: String, container: String, role: Option<&'static str>) {
        let same = self.sources.iter().find(|s| s.pod == pod).map(|s| s.nth);
        let nth = same.unwrap_or_else(|| self.sources.iter().map(|s| s.nth + 1).max().unwrap_or(0));
        self.sources.push(Source { pod, container, label: String::new(), role, nth, live: true });
        let mut pods = HashSet::new();
        let several = !self.sources.iter().all(|s| pods.insert(s.pod.as_str()));
        for s in &mut self.sources {
            s.label = label(&s.pod, &s.container, several);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::registry::Registry;

    fn view() -> LogView {
        let kind = Registry::builtin().lookup("deploy").unwrap().clone();
        let target = ObjectRef { kind, namespace: Some("shop".into()), name: "web".into() };
        LogView::of_workload(1, Workload { target, selector: "app=web".into() })
    }

    fn joined(source: u16, pod: &str, role: Option<&'static str>, new: bool) -> WorkloadEvent {
        WorkloadEvent::Joined { source, pod: format!("web-7d9f8b6c5-{pod}"), container: "app".into(), role, new }
    }

    fn lines(source: u16, at: &[(u32, &str)]) -> WorkloadEvent {
        let lines = at.iter().map(|(s, l)| format!("2026-01-01T00:00:{s:02}.000000000Z {l}")).collect();
        WorkloadEvent::Log { source, event: LogEvent::Lines(lines) }
    }

    /// The lines shown, as `role label message`.
    fn shown(v: &LogView) -> Vec<String> {
        let line = |l: &LogLine| match (LogView::mark_text(l), v.prefix(l)) {
            (Some(mark), _) => format!("— {mark} —"),
            (None, Some(p)) => {
                [p.role.unwrap_or_default(), p.label, LogView::message(l)].join(" ").trim_start().to_owned()
            }
            (None, None) => LogView::message(l).to_owned(),
        };
        v.lines.iter().filter(|l| v.visible(l)).map(line).collect()
    }

    fn canary() -> LogView {
        let mut v = view();
        v.workload_event(joined(0, "x2k4p", Some("stable"), false));
        v.workload_event(joined(1, "7hq2c", Some("canary"), false));
        v.workload_event(WorkloadEvent::Count { open: 2, total: 2 });
        v.workload_event(lines(0, &[(1, "a"), (3, "c")]));
        v.workload_event(lines(1, &[(2, "b"), (4, "d")]));
        v
    }

    #[test]
    fn two_pods_merge_by_time_each_line_with_its_pod() {
        let mut v = view();
        v.workload_event(joined(0, "x2k4p", None, false));
        v.workload_event(joined(1, "9fjzq", None, false));
        v.workload_event(WorkloadEvent::Count { open: 2, total: 2 });
        v.workload_event(lines(0, &[(1, "a"), (3, "c")]));
        v.workload_event(lines(1, &[(2, "b"), (4, "d")]));
        assert_eq!(shown(&v), ["x2k4p a", "9fjzq b", "x2k4p c", "9fjzq d"]);
        assert_eq!(v.title(), "logs shop/web · 2 pods");
        assert_eq!(v.prefix_widths(), (5, 0));
        // Without roles `c` goes from all to each pod.
        let mut titles = Vec::new();
        for _ in 0..3 {
            v.cycle_shown();
            titles.push(v.title());
        }
        assert_eq!(
            titles,
            ["logs shop/web · x2k4p (1 of 2)", "logs shop/web · 9fjzq (2 of 2)", "logs shop/web · 2 pods"]
        );
    }

    #[test]
    fn the_container_shows_once_a_pod_has_several() {
        let mut v = view();
        v.workload_event(joined(0, "x2k4p", None, false));
        v.workload_event(lines(0, &[(1, "a")]));
        let WorkloadEvent::Joined { pod, .. } = joined(0, "x2k4p", None, false) else { unreachable!() };
        v.workload_event(WorkloadEvent::Joined { source: 1, pod, container: "proxy".into(), role: None, new: false });
        v.workload_event(lines(1, &[(2, "b")]));
        assert_eq!(shown(&v), ["x2k4p/app a", "x2k4p/proxy b"]);
    }

    #[test]
    fn c_goes_through_the_roles_then_the_pods() {
        let mut v = canary();
        assert_eq!(shown(&v), ["stable x2k4p a", "canary 7hq2c b", "stable x2k4p c", "canary 7hq2c d"]);
        let mut seen = Vec::new();
        for _ in 0..5 {
            v.cycle_shown();
            seen.push((v.title().replace("logs shop/web · ", ""), shown(&v).len()));
        }
        let want = [
            ("stable · 1 of 2 pods", 2),
            ("canary · 1 of 2 pods", 2),
            ("x2k4p (1 of 2)", 2),
            ("7hq2c (2 of 2)", 2),
            ("2 pods", 4),
        ];
        assert_eq!(seen, want.map(|(t, n)| (t.to_owned(), n)));
    }

    #[test]
    fn a_line_keeps_the_role_it_came_with() {
        let mut v = canary();
        let pod = "web-7d9f8b6c5-7hq2c".to_owned();
        v.workload_event(WorkloadEvent::Role { pod: pod.clone(), role: "stable" });
        v.workload_event(lines(1, &[(5, "e")]));
        assert_eq!(shown(&v)[3..], ["canary 7hq2c d", "— 7hq2c is now stable —", "stable 7hq2c e"]);
        // The same role again says nothing.
        v.workload_event(WorkloadEvent::Role { pod, role: "stable" });
        assert_eq!(shown(&v).len(), 6);
        // The canary's lines are still there to compare with.
        v.cycle_shown();
        v.cycle_shown();
        assert_eq!(shown(&v), ["canary 7hq2c b", "canary 7hq2c d"]);
    }

    #[test]
    fn a_first_role_is_not_a_change() {
        let mut v = view();
        v.workload_event(joined(0, "x2k4p", None, true));
        v.workload_event(WorkloadEvent::Role { pod: "web-7d9f8b6c5-x2k4p".into(), role: "canary" });
        assert_eq!(shown(&v), ["— x2k4p joined —"]);
    }

    #[test]
    fn the_filter_matches_the_pod_and_the_role() {
        let mut v = canary();
        for (raw, n) in [("canary", 2), ("x2k4p", 2), ("7d9f8b6c5", 4), ("^a$", 1), ("!stable", 2)] {
            v.filter = crate::model::filter::Filter::new(raw);
            assert_eq!(shown(&v).len(), n, "{raw}: {:?}", shown(&v));
        }
    }

    #[test]
    fn pods_join_end_and_give_way_with_a_note_and_the_view_goes_on() {
        let mut v = view();
        v.workload_event(joined(0, "x2k4p", None, false));
        v.workload_event(joined(1, "9fjzq", None, true));
        let ended = |source, error: Option<&str>, how: &str| WorkloadEvent::Log {
            source,
            event: LogEvent::Ended { error: error.map(Into::into), how: how.into() },
        };
        v.workload_event(ended(0, Some("pods \"x2k4p\" not found"), ""));
        v.workload_event(joined(2, "b7wmd", None, true));
        v.workload_event(ended(2, None, " (Completed, code 0)"));
        v.workload_event(WorkloadEvent::Closed { pod: "web-7d9f8b6c5-9fjzq".into() });
        v.workload_event(WorkloadEvent::Note("watching the pods: timed out".into()));
        assert_eq!(
            shown(&v),
            [
                "— 9fjzq joined —",
                "— x2k4p ended —",
                "— b7wmd joined —",
                "— b7wmd ended (Completed, code 0) —",
                "— 9fjzq closed to make room for newer pods —",
                "— watching the pods: timed out —"
            ]
        );
        assert!(v.ended.is_none());
    }

    #[test]
    fn pods_left_out_are_always_said() {
        let mut v = canary();
        assert_eq!(v.left_out(), None);
        v.workload_event(WorkloadEvent::Count { open: 20, total: 34 });
        assert_eq!(v.left_out().as_deref(), Some("20 of 34 pods"));
        assert_eq!(v.title(), "logs shop/web · 20 of 34 pods");
        v.cycle_shown();
        assert_eq!(v.title(), "logs shop/web · stable · 1 of 34 pods, 14 left out");
        v.cycle_shown();
        v.cycle_shown();
        assert_eq!(v.title(), "logs shop/web · x2k4p (1 of 2), 14 left out");
    }

    #[test]
    fn a_restart_of_the_streams_starts_the_view_over_but_keeps_what_c_shows() {
        let mut v = canary();
        v.cycle_shown();
        v.workload_event(WorkloadEvent::Started);
        assert!(v.lines.is_empty());
        v.workload_event(joined(0, "x2k4p", Some("stable"), false));
        v.workload_event(joined(1, "7hq2c", Some("canary"), false));
        v.workload_event(lines(0, &[(1, "a")]));
        v.workload_event(lines(1, &[(1, "b")]));
        assert_eq!(shown(&v), ["stable x2k4p a"]);
    }
}
