//! The pods a workload's log view streams from: which of their containers
//! have logs yet, which pods to open when there are too many, and the short
//! names their lines start with.

use std::collections::{HashMap, HashSet};

use kube::core::DynamicObject;
use serde_json::Value;

use crate::model::argo::rollout_rs_hash;
use crate::model::registry::ResourceKind;

/// A workload's log view holds at most this many streams open.
pub const MAX_STREAMS: usize = 20;
/// The longest label a line starts with: with a role in front, a third of
/// 80 columns.
const LABEL_MAX: usize = 19;

/// Whether `l` opens the logs of all of a `kind`'s pods.
pub fn is_workload(kind: &ResourceKind) -> bool {
    let apps = ["deployments", "statefulsets", "daemonsets", "replicasets"];
    apps.iter().any(|p| kind.is("apps", p))
        || kind.is("batch", "jobs")
        || kind.is("argoproj.io", "rollouts")
        || kind.is("", "services")
}

/// A container of a [`LogPod`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogContainer {
    pub name: String,
    /// It has run: it has logs, or had some.
    pub started: bool,
    /// Why it can't start (`ImagePullBackOff`), when that isn't just early.
    pub stuck: Option<String>,
}

/// What a workload's log view needs of a pod.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogPod {
    pub uid: String,
    pub name: String,
    pub created: Option<i64>,
    /// Regular ones and sidecars. An init container's logs are the pod's own.
    pub containers: Vec<LogContainer>,
    /// The Argo Rollouts pod template hash: which ReplicaSet it is of.
    pub hash: Option<String>,
}

impl LogPod {
    pub fn of(pod: &DynamicObject) -> Self {
        let list = |at: &str| pod.data.pointer(at).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
        let sidecars = list("/spec/initContainers").iter().filter(|c| c["restartPolicy"] == "Always");
        let regular = list("/spec/containers").iter().map(|c| (c, "/status/containerStatuses"));
        let containers = regular.chain(sidecars.map(|c| (c, "/status/initContainerStatuses")));
        let containers = containers.filter_map(|(c, statuses)| {
            let name = c["name"].as_str()?;
            let status = list(statuses).iter().find(|s| s["name"] == name);
            let has = |at: &str| status.is_some_and(|s| s.pointer(at).is_some());
            let started = has("/state/running") || has("/state/terminated") || has("/lastState/terminated");
            let waiting = status.and_then(|s| s.pointer("/state/waiting/reason")?.as_str());
            let stuck = waiting.filter(|r| !started && !["ContainerCreating", "PodInitializing"].contains(r));
            Some(LogContainer { name: name.to_owned(), started, stuck: stuck.map(str::to_owned) })
        });
        let meta = &pod.metadata;
        Self {
            // A pod always has a uid; its name stands in for a test's.
            uid: meta.uid.clone().or_else(|| meta.name.clone()).unwrap_or_default(),
            name: meta.name.clone().unwrap_or_default(),
            created: meta.creation_timestamp.as_ref().map(|t| t.0.as_second()),
            containers: containers.collect(),
            hash: rollout_rs_hash(pod).map(str::to_owned),
        }
    }

    /// It has logs to show.
    fn started(&self) -> bool {
        self.containers.iter().any(|c| c.started)
    }

    /// The streams it takes.
    pub fn streams(&self) -> usize {
        self.containers.len().clamp(1, MAX_STREAMS)
    }
}

/// The pods to stream (by uid) within `limit` streams: the newest, taking
/// turns between the roles, so that many new canaries can't hide the
/// stable pods. Those that haven't started only get what the others leave:
/// they have nothing to show yet, and may never have.
pub fn choose(pods: &[(&LogPod, Option<&str>)], limit: usize) -> HashSet<String> {
    let mut sorted = pods.to_vec();
    sorted.sort_by(|(a, _), (b, _)| b.created.cmp(&a.created).then_with(|| a.name.cmp(&b.name)));
    // How many of its role are newer: the newest of each role come first.
    let mut seen: HashMap<(bool, Option<&str>), usize> = HashMap::new();
    let mut turns: Vec<((bool, usize), &LogPod)> = Vec::new();
    for (pod, role) in sorted {
        let turn = seen.entry((pod.started(), role)).or_default();
        turns.push(((!pod.started(), *turn), pod));
        *turn += 1;
    }
    turns.sort_by_key(|(turn, _)| *turn);
    let mut left = limit;
    let mut chosen = HashSet::new();
    for (_, pod) in turns {
        if let Some(rest) = left.checked_sub(pod.streams()) {
            left = rest;
            chosen.insert(pod.uid.clone());
        }
    }
    chosen
}

/// `web-7d9f8b6c5-x2k4p` as `x2k4p`; a name without such a suffix
/// (`db-0`) in full.
pub fn short_name(pod: &str) -> &str {
    // The letters and digits Kubernetes makes suffixes of: no vowels.
    let generated = |s: &str| s.len() == 5 && s.bytes().all(|b| b"bcdfghjklmnpqrstvwxz2456789".contains(&b));
    pod.rsplit_once('-').map(|(_, last)| last).filter(|s| generated(s)).unwrap_or(pod)
}

/// What a line of `pod`'s `container` starts with; the container only
/// where pods have `several`.
pub fn label(pod: &str, container: &str, several: bool) -> String {
    let short = short_name(pod);
    // A long pod name keeps its end, where the names differ.
    let room = if several { LABEL_MAX - LABEL_MAX / 3 } else { LABEL_MAX };
    let over = short.chars().count().saturating_sub(room);
    let mut out = match over {
        0 => short.to_owned(),
        _ => std::iter::once('…').chain(short.chars().skip(over + 1)).collect(),
    };
    if several {
        out.push('/');
        let room = LABEL_MAX - out.chars().count();
        if container.chars().count() > room {
            out.extend(container.chars().take(room - 1).chain(['…']));
        } else {
            out.push_str(container);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn pod(name: &str, created: i64, containers: usize) -> LogPod {
        let container = |i| LogContainer { name: format!("c{i}"), started: true, stuck: None };
        LogPod {
            uid: name.into(),
            name: name.into(),
            created: Some(created),
            containers: (0..containers).map(container).collect(),
            hash: None,
        }
    }

    fn chosen(pods: &[(LogPod, Option<&str>)], limit: usize) -> Vec<String> {
        let pods: Vec<_> = pods.iter().map(|(p, r)| (p, *r)).collect();
        let mut out: Vec<String> = choose(&pods, limit).into_iter().collect();
        out.sort();
        out
    }

    #[test]
    fn a_pod_is_read_for_its_containers_and_whether_they_have_run() {
        let o = serde_json::from_value(json!({
            "apiVersion": "v1", "kind": "Pod",
            "metadata": {"name": "web-1", "uid": "u1", "creationTimestamp": "2026-01-01T00:00:10Z",
                         "labels": {"rollouts-pod-template-hash": "abc"}},
            "spec": {"initContainers": [{"name": "setup"}, {"name": "proxy", "restartPolicy": "Always"}],
                     "containers": [{"name": "app"}, {"name": "bad"}, {"name": "early"}, {"name": "back"}]},
            "status": {"initContainerStatuses": [{"name": "proxy", "state": {"running": {}}}],
                "containerStatuses": [
                    {"name": "app", "state": {"terminated": {"exitCode": 0}}},
                    {"name": "bad", "state": {"waiting": {"reason": "ImagePullBackOff"}}},
                    {"name": "early", "state": {"waiting": {"reason": "ContainerCreating"}}},
                    {"name": "back", "state": {"waiting": {"reason": "CrashLoopBackOff"}},
                     "lastState": {"terminated": {"exitCode": 1}}}]}
        }))
        .unwrap();
        let p = LogPod::of(&o);
        assert_eq!((p.uid.as_str(), p.name.as_str(), p.hash.as_deref()), ("u1", "web-1", Some("abc")));
        assert_eq!(p.created, Some(1_767_225_610));
        let c: Vec<_> = p.containers.iter().map(|c| (c.name.as_str(), c.started, c.stuck.as_deref())).collect();
        assert_eq!(
            c,
            [
                ("app", true, None),
                ("bad", false, Some("ImagePullBackOff")),
                ("early", false, None),
                ("back", true, None),
                ("proxy", true, None)
            ]
        );
        // Pending: nothing said of its containers yet.
        let o = serde_json::from_value(json!({"metadata": {"name": "p"}, "spec": {"containers": [{"name": "app"}]}}));
        assert!(!LogPod::of(&o.unwrap()).containers[0].started);
    }

    #[test]
    fn the_newest_pods_are_chosen_counting_their_containers() {
        let pods: Vec<_> = (0..5).map(|i| (pod(&format!("p{i}"), i, 1), None)).collect();
        assert_eq!(chosen(&pods, 9), ["p0", "p1", "p2", "p3", "p4"]);
        assert_eq!(chosen(&pods, 2), ["p3", "p4"]);
        let pods: Vec<_> = (0..5).map(|i| (pod(&format!("p{i}"), i, 2), None)).collect();
        assert_eq!(chosen(&pods, 5), ["p3", "p4"], "two streams each");
        // One that takes every stream there is still shows.
        assert_eq!(chosen(&[(pod("big", 1, 30), None)], MAX_STREAMS), ["big"]);
    }

    #[test]
    fn pods_that_have_not_started_get_what_the_others_leave() {
        let mut pods: Vec<_> = (0..4).map(|i| (pod(&format!("old{i}"), i, 1), None)).collect();
        for i in 0..3 {
            let mut p = pod(&format!("new{i}"), 100 + i, 1);
            p.containers[0].started = false;
            pods.push((p, None));
        }
        assert_eq!(chosen(&pods, 4), ["old0", "old1", "old2", "old3"]);
        assert_eq!(chosen(&pods, 5), ["new2", "old0", "old1", "old2", "old3"]);
    }

    #[test]
    fn many_canaries_never_hide_the_stable_pods() {
        let mut pods: Vec<_> = (0..4).map(|i| (pod(&format!("s{i}"), i, 1), Some("stable"))).collect();
        pods.extend((0..9).map(|i| (pod(&format!("c{i}"), 100 + i, 1), Some("canary"))));
        assert_eq!(chosen(&pods, 4), ["c7", "c8", "s2", "s3"]);
        // One role short of pods: the rest go to the other.
        assert_eq!(chosen(&pods, 10).iter().filter(|p| p.starts_with('c')).count(), 6);
    }

    #[test]
    fn labels_are_short_and_say_the_container_only_where_there_are_several() {
        assert_eq!(short_name("web-7d9f8b6c5-x2k4p"), "x2k4p");
        assert_eq!(short_name("agent-9fjzq"), "9fjzq");
        assert_eq!(short_name("db-0"), "db-0");
        // An ordinary word of five letters has vowels; the suffixes have none.
        assert_eq!(short_name("my-queue"), "my-queue");
        assert_eq!(label("web-7d9f8b6c5-x2k4p", "app", false), "x2k4p");
        assert_eq!(label("web-7d9f8b6c5-x2k4p", "app", true), "x2k4p/app");
        let long = label("web-7d9f8b6c5-x2k4p", "a-container-with-a-long-name", true);
        assert_eq!((long.as_str(), long.chars().count()), ("x2k4p/a-container-…", LABEL_MAX));
        let long = label("a-stateful-set-with-a-long-name-12", "app", false);
        assert_eq!((long.as_str(), long.chars().count()), ("…ith-a-long-name-12", LABEL_MAX));
    }
}
