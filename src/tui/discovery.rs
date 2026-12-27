//! What the server serves: read on connecting (after what the disk cache
//! remembers), then again whenever the cluster's CRDs change. Only their
//! names and generations are watched: a CRD's schema can be large.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use tokio::sync::mpsc::UnboundedSender;

use crate::app::AppEvent;
use crate::cluster::{Cluster, CrdWatch, cache};
use crate::model::registry::ResourceKind;

/// Quiet time after a change before reading again: an operator's install
/// adds many CRDs, and a new one takes a moment to be served.
const SETTLE: Duration = Duration::from_secs(1);
/// The longest a steady run of changes puts the reading off.
const SETTLE_MAX: Duration = Duration::from_secs(10);
/// Waits before reading again while the answer doesn't match the CRDs yet.
/// Then it is left at that: a CRD can serve nothing at all.
const RETRIES: [Duration; 3] = [Duration::from_secs(2), Duration::from_secs(4), Duration::from_secs(8)];

/// Runs until aborted, or until the CRDs turn out not to be listable.
pub(super) async fn run(cluster: Arc<dyn Cluster>, cached_at: Option<PathBuf>, tx: UnboundedSender<AppEvent>) {
    let cached = cached_at.as_ref().and_then(cache::load);
    let had_cache = cached.is_some();
    if let Some(kinds) = cached {
        let _ = tx.send(AppEvent::Discovered { kinds, fresh: false });
    }
    let mut follower = Follower { cluster, cached_at, tx, known: Vec::new() };
    if let Err(error) = follower.read(true).await {
        // With a cache, completion still works: no flash, but a start
        // resource it lacks still needs resolving.
        let _ = follower.tx.send(AppEvent::DiscoveryFailed { error, quiet: had_cache });
    }
    follower.follow().await;
}

struct Follower {
    cluster: Arc<dyn Cluster>,
    cached_at: Option<PathBuf>,
    tx: UnboundedSender<AppEvent>,
    /// The kinds last read.
    known: Vec<ResourceKind>,
}

impl Follower {
    /// Reads the kinds, and sends them if they changed (or `always`).
    async fn read(&mut self, always: bool) -> Result<(), String> {
        let started = Instant::now();
        let kinds = self.cluster.discover().await.map_err(|e| {
            tracing::warn!("discovery: {e}");
            e.to_string()
        })?;
        tracing::info!(kinds = kinds.len(), took = ?started.elapsed(), "discovery");
        if always || kinds != self.known {
            if let Some(path) = &self.cached_at {
                cache::save(path, &kinds);
            }
            self.known.clone_from(&kinds);
            let _ = self.tx.send(AppEvent::Discovered { kinds, fresh: true });
        }
        Ok(())
    }

    /// Whether the kinds read have all of `crds` and none of `gone`.
    fn matches(&self, crds: &BTreeMap<String, i64>, gone: &[String]) -> bool {
        let known: BTreeSet<String> = self.known.iter().map(ResourceKind::full_name).collect();
        crds.keys().all(|c| known.contains(c)) && !gone.iter().any(|c| known.contains(c))
    }

    async fn follow(&mut self) {
        let mut watch = self.cluster.watch_crds();
        let mut seen: Option<BTreeMap<String, i64>> = None;
        while let Some(event) = watch.next().await {
            let mut crds = match event {
                CrdWatch::Crds(crds) => crds,
                CrdWatch::Forbidden => {
                    let _ = self.tx.send(AppEvent::CrdsUnwatched);
                    return;
                }
            };
            // The first list, which discovery normally covered already.
            let covered = seen.is_none() && self.matches(&crds, &[]);
            if covered || seen.as_ref() == Some(&crds) {
                seen = Some(crds);
                continue;
            }
            let deadline = tokio::time::Instant::now() + SETTLE_MAX;
            while tokio::time::Instant::now() < deadline {
                match tokio::time::timeout(SETTLE, watch.next()).await {
                    Ok(Some(CrdWatch::Crds(newer))) => crds = newer,
                    _ => break,
                }
            }
            let gone: Vec<String> =
                seen.iter().flat_map(BTreeMap::keys).filter(|c| !crds.contains_key(*c)).cloned().collect();
            let _ = self.read(false).await;
            for wait in RETRIES {
                if self.matches(&crds, &gone) {
                    break;
                }
                tokio::time::sleep(wait).await;
                let _ = self.read(false).await;
            }
            seen = Some(crds);
        }
    }
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc;

    use super::*;
    use crate::cluster::fake::FakeCluster;
    use crate::model::registry::Registry;

    fn with(customs: &[&str]) -> Vec<ResourceKind> {
        let mut kinds = Registry::builtin().kinds().to_vec();
        for plural in customs {
            let k = ResourceKind { group: "example.com".into(), plural: (*plural).into(), ..kinds[0].clone() };
            kinds.push(k);
        }
        kinds
    }

    fn crds(names: &[(&str, i64)]) -> CrdWatch {
        CrdWatch::Crds(names.iter().map(|(n, g)| (format!("{n}.example.com"), *g)).collect())
    }

    /// The follower on a cluster that answers discovery with `answers` in
    /// turn (then as the last), its CRD events, and what it sends.
    fn start(
        answers: &[&[&str]],
    ) -> (Arc<FakeCluster>, mpsc::UnboundedSender<CrdWatch>, mpsc::UnboundedReceiver<AppEvent>) {
        let (events, script) = mpsc::unbounded_channel();
        let mut fake = FakeCluster::new();
        fake.kinds = with(answers.last().unwrap());
        *fake.kinds_script.lock().unwrap() = answers.iter().map(|a| with(a)).collect();
        *fake.crd_script.lock().unwrap() = Some(script);
        let fake = Arc::new(fake);
        let (tx, rx) = mpsc::unbounded_channel();
        tokio::spawn(run(fake.clone(), None, tx));
        (fake, events, rx)
    }

    async fn customs(rx: &mut mpsc::UnboundedReceiver<AppEvent>) -> Vec<String> {
        match tokio::time::timeout(Duration::from_secs(60), rx.recv()).await.expect("an event") {
            Some(AppEvent::Discovered { kinds, fresh: true }) => {
                kinds.into_iter().filter(ResourceKind::is_custom).map(|k| k.plural).collect()
            }
            e => panic!("{e:?}"),
        }
    }

    async fn quiet(rx: &mut mpsc::UnboundedReceiver<AppEvent>) {
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn an_added_and_a_deleted_crd_are_found() {
        let (_, events, mut rx) = start(&[&["as"], &["as", "bs"], &["bs"]]);
        assert_eq!(customs(&mut rx).await, ["as"]);
        events.send(crds(&[("as", 1)])).unwrap();
        quiet(&mut rx).await;
        events.send(crds(&[("as", 1), ("bs", 1)])).unwrap();
        assert_eq!(customs(&mut rx).await, ["as", "bs"]);
        events.send(crds(&[("bs", 1)])).unwrap();
        assert_eq!(customs(&mut rx).await, ["bs"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_crd_not_served_yet_is_asked_for_again() {
        let (_, events, mut rx) = start(&[&[], &[], &[], &["as"]]);
        assert!(customs(&mut rx).await.is_empty());
        events.send(crds(&[("as", 1)])).unwrap();
        assert_eq!(customs(&mut rx).await, ["as"]);
    }

    #[tokio::test(start_paused = true)]
    async fn many_changes_are_one_reading_and_the_same_list_none() {
        let (fake, events, mut rx) = start(&[&[], &["as", "bs", "cs"]]);
        customs(&mut rx).await;
        for list in [&[("as", 1)][..], &[("as", 1), ("bs", 1)], &[("as", 1), ("bs", 1), ("cs", 1)]] {
            events.send(crds(list)).unwrap();
        }
        assert_eq!(customs(&mut rx).await, ["as", "bs", "cs"]);
        assert_eq!(*fake.discoveries.lock().unwrap(), 2);
        // A watch that reconnects lists the same again.
        events.send(crds(&[("as", 1), ("bs", 1), ("cs", 1)])).unwrap();
        quiet(&mut rx).await;
        assert_eq!(*fake.discoveries.lock().unwrap(), 2);
        // An edited CRD (a new generation) is read, and told only if it matters.
        events.send(crds(&[("as", 2), ("bs", 1), ("cs", 1)])).unwrap();
        quiet(&mut rx).await;
        assert_eq!(*fake.discoveries.lock().unwrap(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn a_crd_that_is_never_served_is_given_up_on() {
        let (fake, events, mut rx) = start(&[&[]]);
        customs(&mut rx).await;
        events.send(crds(&[("as", 1)])).unwrap();
        quiet(&mut rx).await;
        assert_eq!(*fake.discoveries.lock().unwrap(), 2 + RETRIES.len());
    }

    #[tokio::test(start_paused = true)]
    async fn unlistable_crds_are_reported_once() {
        let (_, events, mut rx) = start(&[&[]]);
        customs(&mut rx).await;
        events.send(CrdWatch::Forbidden).unwrap();
        assert!(matches!(rx.recv().await, Some(AppEvent::CrdsUnwatched)));
        assert!(rx.recv().await.is_none(), "and the task ends");
    }
}
