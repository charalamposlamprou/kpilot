//! `helm rollback`, for `ctrl-l` on a release's revision: the only `helm`
//! kpilot runs. Helm does it better than we could: hooks, history, waiting.
//!
//! It gets the kubeconfig and context by name, so before anything is asked
//! [`ready`] checks that they still lead to the cluster we are connected to.

use std::fs::{File, OpenOptions};
use std::io::Read as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use super::kubeconfig_edit::Source;

/// What to roll back, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rollback {
    pub context: String,
    pub namespace: String,
    pub release: String,
    /// The revision to go back to.
    pub revision: i64,
    /// The release's records are Secrets, not ConfigMaps.
    pub secret: bool,
}

impl std::fmt::Display for Rollback {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "release {}/{}", self.namespace, self.release)
    }
}

/// What would lead `helm` elsewhere than the context it is given.
const OVERRIDES: [&str; 7] = [
    "HELM_KUBEAPISERVER",
    "HELM_KUBETOKEN",
    "HELM_KUBECAFILE",
    "HELM_KUBETLS_SERVER_NAME",
    "HELM_KUBEINSECURE_SKIP_TLS_VERIFY",
    "HELM_KUBEASUSER",
    "HELM_KUBEASGROUPS",
];

/// `helm`, if it is there and `context` of the kubeconfig is on `server`.
pub fn ready(source: &Source, context: &str, server: &str) -> Result<PathBuf, String> {
    let helm = source.program("helm").ok_or("helm isn't installed (not on the PATH)")?;
    let kubeconfig = source.read()?;
    let found = kubeconfig.contexts.iter().find(|c| c.name == context).and_then(|c| c.context.as_ref());
    let Some(found) = found else {
        return Err(format!("helm needs a context, and the kubeconfig has none named {context}"));
    };
    let cluster = kubeconfig.clusters.iter().find(|c| c.name == found.cluster).and_then(|c| c.cluster.as_ref());
    let now = cluster.and_then(|c| c.server.as_deref()).unwrap_or_default();
    if now.trim_end_matches('/') != server.trim_end_matches('/') {
        return Err(format!("the kubeconfig's {context} is on another server now ({now})"));
    }
    Ok(helm)
}

/// A `helm` that was started, and where it writes its errors.
struct Running {
    child: Child,
    said: File,
}

/// A file with no name for `helm`'s stderr, to write and to read. Not a
/// pipe: when kpilot quits, `helm` would be killed by the next warning it
/// prints, and the release would stay locked.
fn unnamed_file() -> std::io::Result<(File, File)> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let name = format!("kpilot-helm-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed));
    let path = std::env::temp_dir().join(name);
    let write = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
    let read = File::open(&path);
    // Open, it stays until both are closed.
    std::fs::remove_file(&path)?;
    Ok((write, read?))
}

fn start(source: &Source, helm: &Path, r: &Rollback) -> Result<Running, String> {
    let (write, said) = unnamed_file().map_err(|e| format!("helm: a file for what it says: {e}"))?;
    let mut cmd = Command::new(helm);
    cmd.args(["rollback", "--kube-context", &r.context, "--namespace", &r.namespace]);
    source.apply(&mut cmd);
    cmd.arg("--").arg(&r.release).arg(r.revision.to_string());
    OVERRIDES.iter().for_each(|name| _ = cmd.env_remove(name));
    cmd.env("HELM_DRIVER", if r.secret { "secret" } else { "configmap" });
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(write);
    // Its own group: closing the terminal doesn't stop it.
    cmd.process_group(0);
    let child = cmd.spawn().map_err(|e| format!("helm: {e}"))?;
    Ok(Running { child, said })
}

/// Runs it to the end; its error is what `helm` said. After `patience` it
/// is left to run on: stopped halfway, a release stays locked.
pub fn rollback(source: &Source, helm: &Path, r: &Rollback, patience: Duration) -> Result<(), String> {
    let Running { mut child, mut said } = start(source, helm, r)?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let status = child.wait();
        let mut text = Vec::new();
        let _ = said.read_to_end(&mut text);
        let _ = tx.send((status, String::from_utf8_lossy(&text).into_owned()));
    });
    match rx.recv_timeout(patience) {
        Ok((Ok(status), _)) if status.success() => Ok(()),
        Ok((Ok(status), said)) => {
            // Past its warnings, such as on the kubeconfig's permissions.
            let error = said.lines().rev().find_map(|l| l.trim().strip_prefix("Error: "));
            let first = || said.lines().map(str::trim).find(|l| !l.is_empty());
            Err(format!("helm: {}", error.or_else(first).map_or_else(|| status.to_string(), str::to_owned)))
        }
        Ok((Err(e), _)) => Err(format!("helm: {e}")),
        Err(_) => Err("helm is still at it: the release's history shows how it ends".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cluster::exec::tests::script;

    const PATIENCE: Duration = Duration::from_secs(10);

    struct Setup {
        dir: PathBuf,
        source: Source,
    }

    impl Drop for Setup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A kubeconfig with the context `dev` and the pair `eks-a`, and a fake
    /// `helm` that runs `body`.
    fn setup(name: &str, body: &str) -> Setup {
        let dir = std::env::temp_dir().join(format!("kpilot-helm-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(
            dir.join("config"),
            "apiVersion: v1\nkind: Config\ncontexts:\n  - name: dev\n    context: { cluster: c, user: u }\n\
             clusters:\n  - name: c\n    cluster: { server: \"https://127.0.0.1:6443\" }\n\
             \x20 - name: eks-a\n    cluster: { server: \"https://a.example\" }\n\
             users:\n  - name: u\n    user: { token: k }\n  - name: eks-a\n    user: { token: a }\n",
        )
        .unwrap();
        if !body.is_empty() {
            script(&bin, "helm", body);
        }
        let source = Source {
            path: Some(dir.join("config")),
            search_path: Some(std::env::join_paths([bin, "/usr/bin".into(), "/bin".into()]).unwrap()),
            ..Source::default()
        };
        Setup { dir, source }
    }

    fn web() -> Rollback {
        Rollback { context: "dev".into(), namespace: "shop".into(), release: "web".into(), revision: 2, secret: true }
    }

    #[test]
    fn it_is_ready_only_on_the_cluster_we_are_connected_to() {
        let s = setup("ready", "exit 0");
        // A trailing slash is the same server.
        assert_eq!(ready(&s.source, "dev", "https://127.0.0.1:6443/"), Ok(s.dir.join("bin").join("helm")));
        let moved = ready(&s.source, "dev", "https://127.0.0.1:7000").unwrap_err();
        assert_eq!(moved, "the kubeconfig's dev is on another server now (https://127.0.0.1:6443)");
        let pair = ready(&s.source, "eks-a", "https://a.example").unwrap_err();
        assert_eq!(pair, "helm needs a context, and the kubeconfig has none named eks-a");
        let s = setup("missing", "");
        assert_eq!(
            ready(&s.source, "dev", "https://127.0.0.1:6443").unwrap_err(),
            "helm isn't installed (not on the PATH)"
        );
    }

    #[test]
    fn it_names_the_context_the_namespace_and_the_storage() {
        let s = setup("args", "echo \"$HELM_DRIVER [$HELM_KUBEAPISERVER] $*\" >> \"$(dirname \"$0\")/../calls\"");
        let helm = ready(&s.source, "dev", "https://127.0.0.1:6443").unwrap();
        rollback(&s.source, &helm, &web(), PATIENCE).unwrap();
        rollback(&s.source, &helm, &Rollback { secret: false, ..web() }, PATIENCE).unwrap();
        let args = format!(
            "[] rollback --kube-context dev --namespace shop --kubeconfig {} -- web 2",
            s.dir.join("config").display()
        );
        assert_eq!(std::fs::read_to_string(s.dir.join("calls")).unwrap(), format!("secret {args}\nconfigmap {args}\n"));
    }

    #[test]
    fn it_says_what_helm_said_past_its_warnings() {
        let s = setup(
            "fails",
            "echo 'WARNING: Kubernetes configuration file is group-readable' >&2; echo 'Error: release: not found' >&2; exit 1",
        );
        let helm = ready(&s.source, "dev", "https://127.0.0.1:6443").unwrap();
        assert_eq!(rollback(&s.source, &helm, &web(), PATIENCE).unwrap_err(), "helm: release: not found");
        let s = setup("silent", "exit 3");
        let helm = ready(&s.source, "dev", "https://127.0.0.1:6443").unwrap();
        assert!(rollback(&s.source, &helm, &web(), PATIENCE).unwrap_err().contains("exit status: 3"));
    }

    /// It prints warnings, hooks or not: with nobody there to read them it
    /// mustn't end before the release is unlocked.
    #[test]
    fn it_finishes_though_it_prints_after_kpilot_has_quit() {
        let s = setup(
            "quit",
            "sleep 1; echo 'W1227 would violate PodSecurity' >&2; echo done > \"$(dirname \"$0\")/../finished\"",
        );
        let helm = ready(&s.source, "dev", "https://127.0.0.1:6443").unwrap();
        // What quitting does: everything we hold of it is closed.
        drop(start(&s.source, &helm, &web()).unwrap());
        let finished = s.dir.join("finished");
        let by = std::time::Instant::now() + Duration::from_secs(8);
        while !finished.exists() && std::time::Instant::now() < by {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(finished.exists());
    }

    #[test]
    fn a_slow_one_is_left_to_finish() {
        let s = setup("slow", "sleep 1; echo done > \"$(dirname \"$0\")/../finished\"");
        let helm = ready(&s.source, "dev", "https://127.0.0.1:6443").unwrap();
        let e = rollback(&s.source, &helm, &web(), Duration::from_millis(100)).unwrap_err();
        assert_eq!(e, "helm is still at it: the release's history shows how it ends");
        let finished = s.dir.join("finished");
        let by = std::time::Instant::now() + Duration::from_secs(20);
        while !finished.exists() && std::time::Instant::now() < by {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(finished.exists(), "never stopped halfway");
    }
}
