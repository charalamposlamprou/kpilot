//! Feeds a workload's log view: follows its pods with a watch, and keeps a
//! stream open for each of their containers, [`MAX_STREAMS`] at most.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use futures::stream::{self, BoxStream};
use kube::core::DynamicObject;
use tokio::sync::Notify;
use tokio::sync::mpsc::UnboundedSender;
use tokio::task::{AbortHandle, JoinSet};

use super::logstream::{self, LastLine, Sink, Source};
use crate::app::workload_logs::{Workload, WorkloadEvent};
use crate::app::{AppEvent, LogEvent, ViewId};
use crate::cluster::{Cluster, LogOpts, LogTarget, WatchEvent, WatchParams};
use crate::model::log_pods::{LogPod, MAX_STREAMS, choose, short_name};
use crate::model::registry::Registry;
use crate::model::revisions::rollout_state;

/// A deleted pod's streams end by themselves with its last lines; one that
/// hasn't by then is stopped.
const LAST_LINES: Duration = Duration::from_secs(5);
/// The pods that can't start are named after the others' first lines, which
/// would push that off the screen.
const FIRST_LINES: Duration = Duration::from_secs(1);

/// Runs until aborted, which stops the watches and every stream with it.
pub async fn run(
    view: ViewId,
    cluster: Arc<dyn Cluster>,
    workload: Workload,
    opts: LogOpts,
    tx: UnboundedSender<AppEvent>,
) {
    let target = &workload.target;
    let namespace = target.namespace.clone();
    let pods = Registry::builtin().lookup("pods").cloned().expect("builtin");
    let params = |label: Option<String>, field: Option<String>| WatchParams {
        namespace: namespace.clone(),
        label_selector: label,
        field_selector: field,
    };
    let mut pod_events = cluster.watch(&pods, &params(Some(workload.selector.clone()), None));
    let has_roles = target.kind.is("argoproj.io", "rollouts");
    let mut rollout_events: BoxStream<'static, WatchEvent> = if has_roles {
        cluster.watch(&target.kind, &params(None, Some(format!("metadata.name={}", target.name))))
    } else {
        stream::pending().boxed()
    };
    let mut f = Follower {
        view,
        cluster: cluster.clone(),
        namespace: namespace.clone().unwrap_or_default(),
        opts,
        tx,
        pods: BTreeMap::new(),
        relisted: None,
        listed: false,
        rollout: None,
        roles_known: !has_roles,
        streams: JoinSet::new(),
        next_source: 0,
        counted: (0, 0),
        told: HashSet::new(),
        first_lines_in: false,
    };
    f.say(WorkloadEvent::Started);
    let first_lines = tokio::time::sleep(FIRST_LINES);
    tokio::pin!(first_lines);
    loop {
        tokio::select! {
            event = pod_events.next() => match event {
                Some(event) => f.pod_event(event),
                None => pod_events = stream::pending().boxed(),
            },
            event = rollout_events.next() => match event {
                Some(event) => f.rollout_event(event),
                None => rollout_events = stream::pending().boxed(),
            },
            () = &mut first_lines, if !f.first_lines_in => f.first_lines_in = true,
            Some(ended) = f.streams.join_next_with_id() => {
                // One that was aborted is forgotten already.
                if let Ok((id, (uid, container))) = ended {
                    f.stream_ended(id, &uid, container);
                }
            }
        }
        if f.listed && f.roles_known {
            f.open_and_close();
        }
    }
}

struct Follower {
    view: ViewId,
    cluster: Arc<dyn Cluster>,
    namespace: String,
    opts: LogOpts,
    tx: UnboundedSender<AppEvent>,
    /// By uid.
    pods: BTreeMap<String, Pod>,
    /// The pods named so far by a list on its way.
    relisted: Option<HashSet<String>>,
    /// The first list is complete: pods from now on are new.
    listed: bool,
    rollout: Option<DynamicObject>,
    /// The Rollout was read, or can't be: until then pods have to wait, as
    /// their first lines would come without a role.
    roles_known: bool,
    /// Each ends as its pod's uid and its container.
    streams: JoinSet<(String, String)>,
    next_source: u16,
    counted: (usize, usize),
    /// The notes said, so as not to repeat one with every event.
    told: HashSet<String>,
    /// [`FIRST_LINES`] have passed.
    first_lines_in: bool,
}

struct Pod {
    info: LogPod,
    role: Option<&'static str>,
    new: bool,
    open: HashMap<String, Stream>,
    /// Containers that log no more.
    done: HashSet<String>,
    sources: HashMap<String, u16>,
    /// Each container's last line: closed for newer pods, it goes on from
    /// there. By the node's clock, as this machine's may be off.
    last: HashMap<String, LastLine>,
}

struct Stream {
    abort: AbortHandle,
    /// The pod was deleted.
    gone: Arc<Notify>,
}

impl Follower {
    fn say(&self, event: WorkloadEvent) {
        // Without anyone to hear it, this task is about to be aborted.
        let _ = self.tx.send(AppEvent::WorkloadLog { view: self.view, event });
    }

    /// Says `text` unless something was said `about` that already.
    fn note_once(&mut self, about: String, text: String) {
        if self.told.insert(about) {
            self.say(WorkloadEvent::Note(text));
        }
    }

    /// Names the containers that can't start, of every pod: one left out
    /// isn't seen otherwise.
    fn name_stuck(&mut self) {
        let mut stuck = Vec::new();
        for pod in self.pods.values() {
            let several = pod.info.containers.len() > 1;
            for c in &pod.info.containers {
                let Some(reason) = &c.stuck else { continue };
                // The kubelet goes back and forth between these two.
                let cause = if reason == "ErrImagePull" { "ImagePullBackOff" } else { reason };
                let container = if several { format!("/{}", c.name) } else { String::new() };
                let text = format!("{}{container} can't start: {reason}", short_name(&pod.info.name));
                stuck.push((format!("{} {} {cause}", pod.info.uid, c.name), text));
            }
        }
        stuck.into_iter().for_each(|(about, text)| self.note_once(about, text));
    }

    fn pod_event(&mut self, event: WatchEvent) {
        match event {
            WatchEvent::Init => self.relisted = Some(HashSet::new()),
            WatchEvent::InitApply(o) | WatchEvent::Apply(o) => {
                let info = LogPod::of(&o);
                if let Some(seen) = &mut self.relisted {
                    seen.insert(info.uid.clone());
                }
                self.put(info);
            }
            WatchEvent::InitDone => {
                if let Some(seen) = self.relisted.take() {
                    let gone: Vec<String> = self.pods.keys().filter(|uid| !seen.contains(*uid)).cloned().collect();
                    gone.iter().for_each(|uid| self.remove(uid));
                }
                self.listed = true;
            }
            WatchEvent::Delete(o) => self.remove(&LogPod::of(&o).uid),
            WatchEvent::Error(e) | WatchEvent::Forbidden(e) => {
                let text = format!("new pods may be missing: {e}");
                self.note_once(text.clone(), text);
            }
        }
    }

    fn put(&mut self, info: LogPod) {
        if let Some(pod) = self.pods.get_mut(&info.uid) {
            pod.info = info;
            return;
        }
        let new = self.listed;
        // A new revision's pod may come before the Rollout tells of it:
        // that isn't an old one, but one whose role isn't known yet.
        let role = self.role_of(&info).filter(|r| !(new && *r == "old"));
        let pod = Pod {
            info,
            role,
            new,
            open: HashMap::new(),
            done: HashSet::new(),
            sources: HashMap::new(),
            last: HashMap::new(),
        };
        self.pods.insert(pod.info.uid.clone(), pod);
    }

    fn remove(&mut self, uid: &str) {
        if let Some(pod) = self.pods.remove(uid) {
            pod.open.values().for_each(|s| s.gone.notify_one());
        }
    }

    fn role_of(&self, pod: &LogPod) -> Option<&'static str> {
        self.rollout.as_ref().map(|ro| rollout_state(ro, pod.hash.as_deref()))
    }

    fn rollout_event(&mut self, event: WatchEvent) {
        match event {
            WatchEvent::InitApply(ro) | WatchEvent::Apply(ro) => {
                self.rollout = Some(ro);
                let roles: Vec<_> = self.pods.iter().map(|(uid, p)| (uid.clone(), self.role_of(&p.info))).collect();
                for (uid, role) in roles {
                    let Some(pod) = self.pods.get_mut(&uid) else { continue };
                    let Some(role) = role.filter(|r| pod.role != Some(r)) else { continue };
                    pod.role = Some(role);
                    if !pod.sources.is_empty() {
                        let pod = pod.info.name.clone();
                        self.say(WorkloadEvent::Role { pod, role });
                    }
                }
            }
            WatchEvent::InitDone => self.roles_known = true,
            WatchEvent::Error(e) | WatchEvent::Forbidden(e) => {
                self.roles_known = true;
                let text = format!("the pods' roles may be out of date: {e}");
                self.note_once(text.clone(), text);
            }
            // Deleted: its pods go too, with the roles they had.
            WatchEvent::Init | WatchEvent::Delete(_) => {}
        }
    }

    fn stream_ended(&mut self, id: tokio::task::Id, uid: &str, container: String) {
        let Some(pod) = self.pods.get_mut(uid) else { return };
        if pod.open.get(&container).is_some_and(|s| s.abort.id() == id) {
            pod.open.remove(&container);
            pod.done.insert(container);
        }
    }

    /// Closes the streams of pods that have to give way, and opens those of
    /// the pods chosen, as their containers start.
    fn open_and_close(&mut self) {
        // A finished pod keeps its place: the older ones coming after it would
        // go below its lines, and push them out.
        let candidates: Vec<_> = self.pods.values().map(|p| (&p.info, p.role)).collect();
        let chosen = choose(&candidates, MAX_STREAMS);
        let mut said = Vec::new();
        for (uid, pod) in self.pods.iter_mut().filter(|(uid, _)| !chosen.contains(*uid)) {
            if pod.open.is_empty() {
                continue;
            }
            tracing::debug!(uid, "log streams closed for newer pods");
            pod.open.drain().for_each(|(_, s)| s.abort.abort());
            said.push(WorkloadEvent::Closed { pod: pod.info.name.clone() });
        }
        for uid in &chosen {
            let Some(pod) = self.pods.get_mut(uid) else { continue };
            for c in pod.info.containers.iter().take(MAX_STREAMS) {
                if pod.open.contains_key(&c.name) || pod.done.contains(&c.name) {
                    continue;
                }
                // Those just closed, or of a deleted pod, still count.
                if !c.started || self.streams.len() >= MAX_STREAMS {
                    continue;
                }
                let source = *pod.sources.entry(c.name.clone()).or_insert_with(|| {
                    let source = self.next_source;
                    self.next_source = source.saturating_add(1);
                    source
                });
                let last = pod.last.entry(c.name.clone()).or_default().clone();
                let joined = WorkloadEvent::Joined {
                    source,
                    pod: pod.info.name.clone(),
                    container: c.name.clone(),
                    role: pod.role,
                    new: pod.new,
                };
                // Before its stream can say anything.
                let _ = self.tx.send(AppEvent::WorkloadLog { view: self.view, event: joined });
                let sink = Sink { view: self.view, source: Source::Workload(source), tx: self.tx.clone() };
                let target = LogTarget {
                    namespace: self.namespace.clone(),
                    pod: pod.info.name.clone(),
                    container: Some(c.name.clone()),
                };
                let gone = Arc::new(Notify::new());
                let ends_as = (uid.clone(), c.name.clone());
                let stream = until_gone(sink, self.cluster.clone(), target, self.opts.clone(), last, gone.clone());
                let abort = self.streams.spawn(async move {
                    stream.await;
                    ends_as
                });
                pod.open.insert(c.name.clone(), Stream { abort, gone });
            }
        }
        said.into_iter().for_each(|event| self.say(event));
        if self.first_lines_in {
            self.name_stuck();
        }
        let count = (chosen.len(), self.pods.len());
        if std::mem::replace(&mut self.counted, count) != count {
            self.say(WorkloadEvent::Count { open: count.0, total: count.1 });
        }
    }
}

/// One container's stream; stopped [`LAST_LINES`] after its pod was deleted
/// if it hasn't ended by then.
async fn until_gone(
    sink: Sink,
    cluster: Arc<dyn Cluster>,
    target: LogTarget,
    opts: LogOpts,
    last: LastLine,
    gone: Arc<Notify>,
) {
    let last_lines = async {
        gone.notified().await;
        tokio::time::sleep(LAST_LINES).await;
    };
    tokio::select! {
        () = logstream::stream(sink.clone(), cluster, target, opts, last) => {}
        () = last_lines => {
            sink.send(LogEvent::Ended { error: None, how: String::new() });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use kube::core::DynamicObject;
    use serde_json::json;
    use tokio::sync::mpsc::{self, UnboundedReceiver};

    use super::*;
    use crate::app::LogEvent;
    use crate::app::views::ObjectRef;
    use crate::app::workload_logs::WorkloadEvent;
    use crate::cluster::WatchEvent;
    use crate::cluster::fake::FakeCluster;
    use crate::model::log_pods::MAX_STREAMS;
    use crate::model::registry::{Registry, ResourceKind};

    fn pod(name: &str, age: u32, hash: &str) -> DynamicObject {
        serde_json::from_value(json!({
            "apiVersion": "v1", "kind": "Pod",
            "metadata": {"name": name, "namespace": "shop", "uid": format!("uid-{name}"),
                         "creationTimestamp": format!("2026-01-01T00:{:02}:{:02}Z", age / 60, age % 60),
                         "labels": {"app": "web", "rollouts-pod-template-hash": hash}},
            "spec": {"containers": [{"name": "app"}]},
            "status": {"phase": "Running", "containerStatuses": [{"name": "app", "state": {"running": {}}}]}
        }))
        .unwrap()
    }

    fn waiting(name: &str, reason: &str) -> DynamicObject {
        let mut p = pod(name, 0, "h");
        p.data["status"] = json!({"phase": "Pending", "containerStatuses": [{"name": "app", "state": {"waiting": {"reason": reason}}}]});
        p
    }

    fn rollout(stable: &str, new: &str) -> DynamicObject {
        serde_json::from_value(json!({
            "apiVersion": "argoproj.io/v1alpha1", "kind": "Rollout",
            "metadata": {"name": "web", "namespace": "shop", "uid": "ro"},
            "spec": {"strategy": {"canary": {}}}, "status": {"stableRS": stable, "currentPodHash": new}
        }))
        .unwrap()
    }

    fn workload(kind: &str) -> Workload {
        let builtin = Registry::builtin();
        let kind = builtin.lookup(kind).cloned().unwrap_or_else(|| ResourceKind {
            group: "argoproj.io".into(),
            version: "v1alpha1".into(),
            kind: "Rollout".into(),
            plural: "rollouts".into(),
            ..builtin.lookup("deploy").unwrap().clone()
        });
        let target = ObjectRef { kind, namespace: Some("shop".into()), name: "web".into() };
        Workload { target, selector: "app=web".into() }
    }

    fn cluster(pods: impl IntoIterator<Item = DynamicObject>) -> FakeCluster {
        let mut c = FakeCluster::new();
        for p in pods {
            let name = p.metadata.name.clone().unwrap();
            c.log_lines.insert(format!("shop/{name}/app"), vec![format!("2026-01-01T00:00:01.000000000Z from {name}")]);
            c.insert("pods", p);
        }
        c
    }

    struct Running {
        cluster: Arc<FakeCluster>,
        rx: UnboundedReceiver<AppEvent>,
        task: tokio::task::JoinHandle<()>,
    }

    fn start(cluster: FakeCluster, kind: &str) -> Running {
        let (tx, rx) = mpsc::unbounded_channel();
        let cluster = Arc::new(cluster);
        let task = tokio::spawn(run(1, cluster.clone(), workload(kind), crate::app::log_opts(false, None), tx));
        Running { cluster, rx, task }
    }

    impl Running {
        /// What it says until it has been quiet for a while, as short text.
        async fn said(&mut self) -> Vec<String> {
            let mut out = Vec::new();
            while let Ok(Some(event)) = tokio::time::timeout(Duration::from_millis(900), self.rx.recv()).await {
                let AppEvent::WorkloadLog { view: 1, event } = event else { panic!("{event:?}") };
                out.push(match event {
                    WorkloadEvent::Started => "started".into(),
                    WorkloadEvent::Joined { source, pod, role, new, .. } => {
                        format!("joined {source} {pod} {}{}", role.unwrap_or("-"), if new { " new" } else { "" })
                    }
                    WorkloadEvent::Log { source, event: LogEvent::Lines(l) } => {
                        format!("{source}: {}", l.iter().map(|l| &l[31..]).collect::<Vec<_>>().join(", "))
                    }
                    WorkloadEvent::Log { source, event: LogEvent::Notice(t) } => format!("{source}! {t}"),
                    WorkloadEvent::Log { source, event: LogEvent::Ended { .. } } => format!("{source} ended"),
                    WorkloadEvent::Log { source, event: LogEvent::Resumed } => format!("{source} resumed"),
                    WorkloadEvent::Role { pod, role } => format!("{pod} is {role}"),
                    WorkloadEvent::Closed { pod } => format!("closed {pod}"),
                    WorkloadEvent::Count { open, total } => format!("{open}/{total}"),
                    WorkloadEvent::Note(t) => format!("note {t}"),
                });
            }
            out
        }

        fn streams_opened(&self) -> usize {
            self.cluster.log_calls.lock().unwrap().len()
        }
    }

    fn has(said: &[String], want: &str) {
        assert!(said.iter().any(|s| s == want), "{want}: {said:#?}");
    }

    #[tokio::test(start_paused = true)]
    async fn every_pod_is_streamed_each_as_its_own_source() {
        let mut r = start(cluster([pod("a", 1, "h"), pod("b", 2, "h")]), "deploy");
        let said = r.said().await;
        assert_eq!(said[0], "started");
        for want in ["2/2", "from a", "from b"] {
            assert!(said.iter().any(|s| s.contains(want)), "{want}: {said:#?}");
        }
        assert_eq!(said.iter().filter(|s| s.starts_with("joined")).count(), 2);
        assert!(!said.iter().any(|s| s.ends_with(" new")), "they were there before: {said:#?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_pod_joins_once_it_has_started_and_one_that_goes_ends() {
        let mut r = start(cluster([pod("a", 1, "h")]), "deploy");
        r.said().await;
        r.cluster.push("pods", WatchEvent::Apply(waiting("b", "ContainerCreating")));
        assert_eq!(r.said().await, ["2/2"], "nothing to stream yet");
        let opened = r.streams_opened();
        r.cluster.push("pods", WatchEvent::Apply(waiting("b", "ImagePullBackOff")));
        r.cluster.push("pods", WatchEvent::Apply(waiting("b", "ImagePullBackOff")));
        assert_eq!(r.said().await, ["note b can't start: ImagePullBackOff"], "said once");
        // (a's own stream is asked again meanwhile, as the fake's always ends.)
        assert!(r.streams_opened() <= opened + 1);
        r.cluster.push("pods", WatchEvent::Apply(pod("b", 2, "h")));
        has(&r.said().await, "joined 1 b - new");
        r.cluster.remove_pod("shop/a");
        r.cluster.push("pods", WatchEvent::Delete(pod("a", 1, "h")));
        let mut said = r.said().await;
        for _ in 0..12 {
            said.extend(r.said().await);
        }
        has(&said, "1/1");
        has(&said, "0 ended");
    }

    #[tokio::test(start_paused = true)]
    async fn at_most_so_many_streams_and_a_newer_pod_takes_the_oldest_ones_place() {
        let many = (0..34).map(|i| pod(&format!("p{i:02}"), i, "h"));
        let mut r = start(cluster(many), "deploy");
        let said = r.said().await;
        has(&said, "20/34");
        let joined = |s: &[String]| s.iter().filter(|s| s.starts_with("joined")).count();
        assert_eq!(joined(&said), MAX_STREAMS);
        assert!(said.iter().any(|s| s.contains(" p33 ")) && !said.iter().any(|s| s.contains(" p13 ")), "{said:#?}");
        r.cluster.insert("pods", pod("p99", 99, "h"));
        r.cluster.push("pods", WatchEvent::Apply(pod("p99", 99, "h")));
        let said = r.said().await;
        has(&said, "closed p14");
        has(&said, "20/35");
        assert_eq!(joined(&said), 1, "{said:#?}");
        // One that goes makes room again: the closed pod is back.
        r.cluster.push("pods", WatchEvent::Delete(pod("p33", 33, "h")));
        let mut said = r.said().await;
        for _ in 0..12 {
            said.extend(r.said().await);
        }
        assert!(said.iter().any(|s| s.contains(" p14 ")), "{said:#?}");
        // From its last line on, by the node's clock, and not that one again.
        assert!(!said.iter().any(|s| s.contains("from p14")), "{said:#?}");
    }

    #[tokio::test(start_paused = true)]
    async fn pods_that_cannot_start_do_not_close_running_ones() {
        let mut r = start(cluster((0..60).map(|i| pod(&format!("p{i:02}"), i, "h"))), "deploy");
        r.said().await;
        for i in 0..25 {
            let mut w = waiting(&format!("n{i:02}"), "ErrImagePull");
            w.metadata.creation_timestamp = pod("x", 100 + i, "h").metadata.creation_timestamp;
            r.cluster.push("pods", WatchEvent::Apply(w.clone()));
            // The kubelet goes back and forth between the two.
            w.data["status"] = waiting("x", "ImagePullBackOff").data["status"].clone();
            r.cluster.push("pods", WatchEvent::Apply(w));
        }
        let mut said = r.said().await;
        for _ in 0..4 {
            said.extend(r.said().await);
        }
        assert_eq!(said.iter().filter(|s| s.starts_with("closed")).count(), 0, "{said:#?}");
        has(&said, "20/85");
        // Though left out, they say why, once.
        assert_eq!(said.iter().filter(|s| s.contains("n07 can't start")).count(), 1, "{said:#?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_finished_job_shows_its_newest_pods() {
        let done = |i: u32| {
            let mut p = pod(&format!("j{i:03}"), i, "h");
            p.data["spec"]["restartPolicy"] = json!("Never");
            p.data["status"] = json!({"phase": "Succeeded", "containerStatuses": [{"name": "app",
                "state": {"terminated": {"exitCode": 0, "reason": "Completed"}}}]});
            p
        };
        let mut r = start(cluster((0..100).map(done)), "job");
        let mut said = Vec::new();
        for _ in 0..10 {
            said.extend(r.said().await);
        }
        assert_eq!(r.streams_opened(), MAX_STREAMS);
        assert!(said.iter().any(|s| s.contains(" j099 ")) && !said.iter().any(|s| s.contains(" j079 ")), "{said:#?}");
        assert_eq!(said.iter().rfind(|s| s.ends_with("/100")).unwrap(), "20/100");
    }

    #[tokio::test(start_paused = true)]
    async fn a_rollouts_pods_have_roles_that_follow_it() {
        let c = cluster([pod("a", 1, "one"), pod("b", 2, "two")]);
        c.insert("rollouts", rollout("one", "two"));
        let mut r = start(c, "rollouts");
        let said = r.said().await;
        for (pod, role) in [("a", "stable"), ("b", "canary")] {
            assert!(said.iter().any(|s| s.ends_with(&format!(" {pod} {role}"))), "{said:#?}");
        }
        // A pod of a revision the Rollout hasn't told of yet isn't called old.
        r.cluster.push("pods", WatchEvent::Apply(pod("c", 3, "three")));
        assert!(r.said().await.iter().any(|s| s.ends_with(" c - new")));
        r.cluster.push("rollouts", WatchEvent::Apply(rollout("two", "three")));
        let said = r.said().await;
        for want in ["a is old", "b is stable", "c is canary"] {
            has(&said, want);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_refused_pod_says_so_once_and_the_others_go_on() {
        let c = cluster([pod("a", 1, "h"), pod("b", 2, "h")]);
        let refused = || vec![Err("pods \"a\" is forbidden: no access".to_owned())];
        c.log_sessions.lock().unwrap().insert("shop/a/app".into(), vec![refused(), refused(), refused()].into());
        let mut r = start(c, "deploy");
        let mut said = r.said().await;
        for _ in 0..3 {
            said.extend(r.said().await);
        }
        assert_eq!(said.iter().filter(|s| s.contains("forbidden")).count(), 1, "{said:#?}");
        assert!(said.iter().any(|s| s.contains("from b")), "{said:#?}");
    }

    #[tokio::test(start_paused = true)]
    async fn what_fails_at_first_is_said_after_the_others_first_lines() {
        // Said before them, their backlog would push it off the screen.
        let c = cluster([pod("a", 1, "h"), pod("b", 2, "h"), waiting("c", "ErrImagePull")]);
        let refused = || vec![Err("pods \"a\" is forbidden: no access".to_owned())];
        c.log_sessions.lock().unwrap().insert("shop/a/app".into(), vec![refused(), refused(), refused()].into());
        let mut r = start(c, "deploy");
        let mut said = r.said().await;
        said.extend(r.said().await);
        said.extend(r.said().await);
        let at = |what: &str| said.iter().position(|s| s.contains(what)).unwrap_or_else(|| panic!("{what}: {said:#?}"));
        assert!(at("from b") < at("c can't start: ErrImagePull"), "{said:#?}");
        assert!(at("from b") < at("forbidden"), "{said:#?}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_watch_that_fails_says_so_once() {
        let mut r = start(cluster([pod("a", 1, "h")]), "deploy");
        r.said().await;
        for _ in 0..2 {
            r.cluster.push("pods", WatchEvent::Error("timed out".into()));
        }
        assert_eq!(r.said().await, ["note new pods may be missing: timed out"]);
        // A new list without the pod: it went meanwhile.
        for e in [WatchEvent::Init, WatchEvent::InitApply(pod("b", 2, "h")), WatchEvent::InitDone] {
            r.cluster.push("pods", e);
        }
        let said = r.said().await;
        has(&said, "1/1");
        has(&said, "joined 1 b - new");
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_it_stops_the_streams_and_the_watch() {
        let mut r = start(cluster([pod("a", 1, "h")]), "deploy");
        r.said().await;
        r.task.abort();
        tokio::time::sleep(Duration::from_secs(1)).await;
        while r.rx.try_recv().is_ok() {}
        let opened = r.streams_opened();
        assert!(opened > 0, "it was running");
        r.cluster.push("pods", WatchEvent::Apply(pod("b", 2, "h")));
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(r.streams_opened(), opened);
        assert!(r.rx.recv().await.is_none(), "nothing holds the channel any more");
    }
}
