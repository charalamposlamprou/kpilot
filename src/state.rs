//! What kpilot remembers between runs: per context, the namespaces on the
//! 1-9 keys and the last one used. Our own TOML, in
//! `$XDG_STATE_HOME/kpilot/state.toml`.
//!
//! Losing it costs little, so a missing or broken file is an empty state
//! and a failed save is only logged.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

/// One context's namespaces.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Remembered {
    /// The namespaces on 1-9, in order.
    #[serde(default)]
    pub favorites: Vec<String>,
    /// The last namespace used (never "all").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    /// The favorites used, the last one first: a new namespace takes the
    /// key of the one used longest ago.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recent: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    /// By context name.
    #[serde(default)]
    pub contexts: BTreeMap<String, Remembered>,
    /// The version that last ran, such as `0.38.0`: what the notice after
    /// an upgrade compares with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_version: Option<String>,
}

/// `$XDG_STATE_HOME/kpilot/state.toml`, falling back to `~/.local/state`,
/// like the log; `None` when neither variable is set (nothing is
/// remembered then). A `state.toml` of k9s-rs is not copied here: see
/// [`migrate_state_file`].
pub fn state_path() -> Option<PathBuf> {
    let base = crate::config::base_dir(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"), ".local/state")?;
    Some(base.join("kpilot").join("state.toml"))
}

/// Where k9s-rs kept the file that is now at `new`: the same name in the
/// sibling `k9s-rs` directory.
pub(crate) fn legacy_path(new: &Path) -> Option<PathBuf> {
    Some(new.parent()?.parent()?.join("k9s-rs").join(new.file_name()?))
}

/// The path to use for the state file `new`: copies k9s-rs's file there
/// when `new` is absent and the old one exists (once: afterwards `new`
/// exists). The old one stays, as the separate app now called k9s-rs may be
/// using it. If the copy fails (a read-only directory, say) the old file
/// is the one to use, so the state isn't lost; any other case gives `new`.
pub fn migrate_state_file(old: &Path, new: &Path) -> std::io::Result<PathBuf> {
    if new.exists() || !old.exists() {
        return Ok(new.to_path_buf());
    }
    // Through a temporary file, so `new` is never there half-written.
    let tmp = with_suffix(new, &format!(".{}.tmp", std::process::id()));
    let copied = new
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::copy(old, &tmp))
        .and_then(|_| std::fs::rename(&tmp, new));
    if copied.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    match copied {
        Ok(()) => Ok(new.to_path_buf()),
        // Another process copied it first: its copy is the one.
        Err(_) if new.exists() => Ok(new.to_path_buf()),
        Err(e) => {
            tracing::warn!(old = %old.display(), new = %new.display(), "copying the state file: {e}");
            Ok(old.to_path_buf())
        }
    }
}

/// [`state_path`], with k9s-rs's `state.toml` copied to it first.
pub fn migrated_state_path() -> Option<PathBuf> {
    let new = state_path()?;
    Some(migrate_beside(&new))
}

/// `new`, or k9s-rs's own file if it couldn't be copied.
pub(crate) fn migrate_beside(new: &Path) -> PathBuf {
    match legacy_path(new) {
        Some(old) => migrate_state_file(&old, new).unwrap_or_else(|_| new.to_path_buf()),
        None => new.to_path_buf(),
    }
}

/// The state at `path`; empty if the file is missing or broken (logged).
pub fn load_state(path: &Path) -> State {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return State::default(),
        Err(e) => {
            tracing::warn!(path = %path.display(), "reading state: {e}");
            return State::default();
        }
    };
    toml::from_str(&text).unwrap_or_else(|e| {
        tracing::warn!(path = %path.display(), "ignoring a broken state file: {e}");
        State::default()
    })
}

/// How a save treats another copy's lock file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LockTimes {
    /// A lock this old was left by a copy that crashed: it's taken over.
    pub stale: Duration,
    /// How long to wait for a fresh one before skipping the save.
    pub wait: Duration,
}

impl Default for LockTimes {
    fn default() -> Self {
        Self { stale: Duration::from_secs(5), wait: Duration::from_secs(1) }
    }
}

/// `<path><ext>`, such as `state.toml.lock`.
fn with_suffix(path: &Path, ext: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(ext);
    PathBuf::from(name)
}

/// `<path>.lock`: held by the copy of kpilot that is saving.
pub(crate) fn lock_path(path: &Path) -> PathBuf {
    with_suffix(path, ".lock")
}

/// `<path>.bak`: a broken state file, kept before it's replaced.
fn backup_path(path: &Path) -> PathBuf {
    with_suffix(path, ".bak")
}

/// Sets `context`'s entry in the state file at `path`, keeping the others:
/// another kpilot may have saved its own context since we loaded. Under a
/// lock file, re-reads the file, replaces that one entry, and writes it
/// atomically (a temp file in the same directory, then a rename), so a
/// crash never leaves half a file. Blocks for up to about a second if
/// another copy is saving, so it's run off the UI thread; if that copy
/// still holds the lock, this save is skipped with an error (the next
/// change saves again). A file that doesn't parse is copied to
/// `<path>.bak` before it's replaced (a backup that fails is only logged);
/// one that can't be read at all is left alone (an error).
pub fn save_state(path: &Path, context: &str, entry: &Remembered) -> Result<(), String> {
    save_state_with(path, context, entry, LockTimes::default())
}

/// [`save_state`], with the lock's timings.
pub fn save_state_with(path: &Path, context: &str, entry: &Remembered, lock: LockTimes) -> Result<(), String> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    let _lock = Lock::take(&lock_path(path), lock.stale, lock.wait)?;
    let mut state = current(path)?;
    state.contexts.insert(context.to_owned(), entry.clone());
    write_atomic(path, dir, &state)
}

/// Records `version` as the one that last ran, keeping the rest of the
/// state file, under the same lock and atomic write as [`save_state`].
pub fn save_version(path: &Path, version: &str) -> Result<(), String> {
    save_version_with(path, version, LockTimes::default())
}

/// [`save_version`], with the lock's timings.
pub fn save_version_with(path: &Path, version: &str, lock: LockTimes) -> Result<(), String> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| format!("creating {}: {e}", dir.display()))?;
    let _lock = Lock::take(&lock_path(path), lock.stale, lock.wait)?;
    let mut state = current(path)?;
    state.last_version = Some(version.to_owned());
    write_atomic(path, dir, &state)
}

/// The state on disk, to merge into. A file that isn't UTF-8 or doesn't
/// parse is copied to `<path>.bak` and replaced; a backup that can't be
/// written is only logged, so it never blocks saving.
fn current(path: &Path) -> Result<State, String> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(State::default()),
        Err(e) => return Err(format!("reading {}: {e}", path.display())),
    };
    let parsed = String::from_utf8(bytes)
        .map_err(|e| e.to_string())
        .and_then(|text| toml::from_str::<State>(&text).map_err(|e| e.to_string()));
    match parsed {
        Ok(state) => Ok(state),
        Err(why) => {
            let bak = backup_path(path);
            match std::fs::copy(path, &bak) {
                Ok(_) => {
                    tracing::warn!(path = %path.display(), backup = %bak.display(), "replacing a broken state file: {why}")
                }
                Err(e) => tracing::warn!(
                    path = %path.display(),
                    "replacing a broken state file ({why}) without a backup: copying to {}: {e}",
                    bak.display()
                ),
            }
            Ok(State::default())
        }
    }
}

pub(crate) fn write_atomic<T: Serialize>(path: &Path, dir: &Path, state: &T) -> Result<(), String> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let text = toml::to_string(state).map_err(|e| e.to_string())?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "state.toml".into());
    let tmp = dir.join(format!(".{name}.{}.{}.tmp", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
    let write = || -> std::io::Result<()> {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    };
    write().map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("writing {}: {e}", path.display())
    })
}

/// The lock file, ours while this lives; removed on drop.
struct Lock(PathBuf);

impl Lock {
    /// Creates `path` exclusively. One older than `stale` is removed and
    /// retried; a fresh one is waited on for up to `wait`.
    fn take(path: &Path, stale: Duration, wait: Duration) -> Result<Lock, String> {
        let start = Instant::now();
        loop {
            match std::fs::OpenOptions::new().write(true).create_new(true).open(path) {
                Ok(_) => return Ok(Lock(path.to_owned())),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(format!("locking {}: {e}", path.display())),
            }
            // A modification time in the future (a clock that stepped back, a
            // file server running ahead) is as stale as an old one, once it is
            // further ahead than `stale`.
            let age = std::fs::metadata(path).and_then(|m| m.modified()).ok().map(|t| match t.elapsed() {
                Ok(a) => a,
                Err(e) => e.duration(),
            });
            if age.is_some_and(|a| a > stale) {
                tracing::warn!(path = %path.display(), "taking over a stale state lock");
                // Another copy may have taken it over first: then it's
                // gone, or fresh, and the next round sees which.
                let _ = std::fs::remove_file(path);
                continue;
            }
            if start.elapsed() >= wait {
                return Err(format!("{} is locked by another kpilot; not saved this time", path.display()));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kpilot-state-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn sample() -> State {
        let mut s = State::default();
        s.contexts.insert(
            "kind-x".into(),
            Remembered {
                favorites: vec!["shop".into(), "default".into()],
                namespace: Some("shop".into()),
                ..Default::default()
            },
        );
        s.contexts.insert(
            "prod".into(),
            Remembered { favorites: vec!["payments".into()], namespace: None, ..Default::default() },
        );
        s
    }

    fn save_all(path: &Path, state: &State) {
        for (context, entry) in &state.contexts {
            save_state(path, context, entry).unwrap();
        }
    }

    #[test]
    fn save_then_load_round_trips() {
        let d = dir("roundtrip");
        let path = d.join("nested").join("state.toml");
        save_all(&path, &sample());
        assert_eq!(load_state(&path), sample());
        // Saving again replaces that context's entry, and leaves no temp or
        // lock file behind.
        let mut s = sample();
        let prod =
            Remembered { favorites: vec!["ledger".into()], namespace: Some("ledger".into()), ..Default::default() };
        s.contexts.insert("prod".into(), prod.clone());
        save_state(&path, "prod", &prod).unwrap();
        assert_eq!(load_state(&path), s);
        let left: Vec<_> = std::fs::read_dir(path.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, vec![std::ffi::OsString::from("state.toml")]);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("[contexts.kind-x]"), "{text}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn missing_or_broken_files_are_empty() {
        let d = dir("broken");
        assert_eq!(load_state(&d.join("none.toml")), State::default());
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("state.toml");
        std::fs::write(&path, "contexts = 3\n[[[").unwrap();
        assert_eq!(load_state(&path), State::default());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn an_unwritable_path_is_an_error() {
        let d = dir("unwritable");
        std::fs::create_dir_all(&d).unwrap();
        // A file where the directory should be.
        let blocker = d.join("file");
        std::fs::write(&blocker, "").unwrap();
        let err = save_state(&blocker.join("state.toml"), "prod", &Remembered::default()).unwrap_err();
        assert!(err.contains("file"), "{err}");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn two_copies_saving_different_contexts_keep_both() {
        let d = dir("two-copies");
        let path = d.join("state.toml");
        // Both copies load the same (empty) file, then each saves its own
        // context: the second save doesn't drop the first one's entry.
        let (mut one, mut two) = (load_state(&path), load_state(&path));
        let dev = Remembered { favorites: vec!["shop".into()], namespace: Some("shop".into()), ..Default::default() };
        let prod = Remembered { favorites: vec!["payments".into()], namespace: None, ..Default::default() };
        one.contexts.insert("kind-dev".into(), dev.clone());
        two.contexts.insert("prod".into(), prod.clone());
        save_state(&path, "kind-dev", &one.contexts["kind-dev"]).unwrap();
        save_state(&path, "prod", &two.contexts["prod"]).unwrap();
        let both = load_state(&path);
        assert_eq!(both.contexts.len(), 2);
        assert_eq!(both.contexts["kind-dev"], dev);
        assert_eq!(both.contexts["prod"], prod);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_stale_lock_is_taken_over() {
        let d = dir("stale-lock");
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("state.toml");
        let lock = lock_path(&path);
        // Left by a copy that crashed a minute ago.
        let f = std::fs::File::create(&lock).unwrap();
        f.set_modified(std::time::SystemTime::now() - Duration::from_secs(60)).unwrap();
        drop(f);
        let entry = Remembered { favorites: vec!["shop".into()], namespace: None, ..Default::default() };
        save_state(&path, "kind-dev", &entry).unwrap();
        assert_eq!(load_state(&path).contexts["kind-dev"], entry);
        assert!(!lock.exists(), "our lock is removed");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_lock_dated_in_the_future_is_stale_too() {
        let d = dir("future-lock");
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("state.toml");
        let lock = lock_path(&path);
        let f = std::fs::File::create(&lock).unwrap();
        f.set_modified(std::time::SystemTime::now() + Duration::from_secs(3600)).unwrap();
        drop(f);
        let entry = Remembered { favorites: vec!["shop".into()], namespace: None, ..Default::default() };
        let times = LockTimes { wait: Duration::from_millis(100), ..LockTimes::default() };
        save_state_with(&path, "kind-dev", &entry, times).unwrap();
        assert_eq!(load_state(&path).contexts["kind-dev"], entry);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_fresh_lock_skips_the_save() {
        let d = dir("fresh-lock");
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("state.toml");
        let lock = lock_path(&path);
        // Another copy is saving right now.
        std::fs::File::create(&lock).unwrap();
        let entry = Remembered { favorites: vec!["shop".into()], namespace: None, ..Default::default() };
        let times = LockTimes { wait: Duration::from_millis(100), ..LockTimes::default() };
        let err = save_state_with(&path, "kind-dev", &entry, times).unwrap_err();
        assert!(err.contains("locked"), "{err}");
        assert!(lock.exists(), "the other copy's lock is left alone");
        assert!(!path.exists(), "nothing written");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_broken_file_is_backed_up_before_it_is_replaced() {
        let d = dir("backup");
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("state.toml");
        std::fs::write(&path, "contexts = 3\n[[[").unwrap();
        let entry = Remembered { favorites: vec!["shop".into()], namespace: None, ..Default::default() };
        save_state(&path, "kind-dev", &entry).unwrap();
        assert_eq!(load_state(&path).contexts["kind-dev"], entry);
        assert_eq!(std::fs::read_to_string(backup_path(&path)).unwrap(), "contexts = 3\n[[[");
        assert_eq!(backup_path(&path), d.join("state.toml.bak"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_file_that_is_not_utf8_is_backed_up_and_replaced() {
        let d = dir("not-utf8");
        std::fs::create_dir_all(&d).unwrap();
        let path = d.join("state.toml");
        std::fs::write(&path, [0xff, 0xfe, 0x00, 0x80]).unwrap();
        let entry = Remembered { favorites: vec!["shop".into()], namespace: None, ..Default::default() };
        save_state(&path, "kind-dev", &entry).unwrap();
        assert_eq!(load_state(&path).contexts["kind-dev"], entry);
        assert_eq!(std::fs::read(backup_path(&path)).unwrap(), [0xff, 0xfe, 0x00, 0x80]);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_backup_that_cannot_be_written_does_not_block_saving() {
        let d = dir("bak-blocked");
        std::fs::create_dir_all(backup_path(&d.join("state.toml"))).unwrap();
        let path = d.join("state.toml");
        std::fs::write(&path, "contexts = 3\n[[[").unwrap();
        let entry = Remembered { favorites: vec!["shop".into()], namespace: None, ..Default::default() };
        save_state(&path, "kind-dev", &entry).unwrap();
        assert_eq!(load_state(&path).contexts["kind-dev"], entry);
        assert!(backup_path(&path).is_dir());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_lock_is_removed_when_the_save_fails() {
        let d = dir("failed-save");
        // A directory where the file should be: neither read nor replaced.
        let path = d.join("state.toml");
        std::fs::create_dir_all(path.join("inside")).unwrap();
        let err = save_state(&path, "kind-dev", &Remembered::default()).unwrap_err();
        assert!(err.contains("state.toml"), "{err}");
        assert!(!lock_path(&path).exists(), "lock left behind");
        assert!(path.join("inside").is_dir(), "left alone");
        let _ = std::fs::remove_dir_all(d);
    }

    fn put(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn migrating_copies_an_old_only_file_once() {
        let d = dir("migrate-old");
        let (old, new) = (d.join("k9s-rs").join("state.toml"), d.join("kpilot").join("state.toml"));
        put(&old, "x = 1\n");
        assert_eq!(migrate_state_file(&old, &new).unwrap(), new);
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "x = 1\n");
        // The separate k9s-rs app may be using the old one.
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "x = 1\n");
        let left: Vec<_> = std::fs::read_dir(new.parent().unwrap()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["state.toml"], "no temporary file is left");
        // A second call changes nothing, whatever the old one says by then.
        put(&old, "x = 2\n");
        assert_eq!(migrate_state_file(&old, &new).unwrap(), new);
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "x = 1\n");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn migrating_leaves_both_files_alone_when_the_new_one_exists() {
        let d = dir("migrate-both");
        let (old, new) = (d.join("k9s-rs").join("state.toml"), d.join("kpilot").join("state.toml"));
        put(&old, "old\n");
        put(&new, "new\n");
        assert_eq!(migrate_state_file(&old, &new).unwrap(), new);
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "old\n");
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "new\n");
        // Neither: the new path, nothing created.
        let (o2, n2) = (d.join("a").join("s.toml"), d.join("b").join("s.toml"));
        assert_eq!(migrate_state_file(&o2, &n2).unwrap(), n2);
        assert!(!n2.exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[cfg(unix)]
    #[test]
    fn migrating_into_a_read_only_directory_keeps_using_the_old_file() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("migrate-ro");
        let (old, new) = (d.join("k9s-rs").join("state.toml"), d.join("kpilot").join("state.toml"));
        put(&old, "old\n");
        std::fs::create_dir_all(new.parent().unwrap()).unwrap();
        std::fs::set_permissions(new.parent().unwrap(), std::fs::Permissions::from_mode(0o500)).unwrap();
        let got = migrate_state_file(&old, &new);
        std::fs::set_permissions(new.parent().unwrap(), std::fs::Permissions::from_mode(0o700)).unwrap();
        if std::fs::write(d.join("kpilot").join("probe"), "").is_ok() && got.as_deref().ok() == Some(new.as_path()) {
            // Running as a user for whom permissions don't bind (root).
            let _ = std::fs::remove_dir_all(d);
            return;
        }
        assert_eq!(got.unwrap(), old);
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "old\n");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn the_old_name_sits_beside_the_new_one() {
        assert_eq!(legacy_path(Path::new("/s/kpilot/update.toml")), Some(PathBuf::from("/s/k9s-rs/update.toml")));
    }

    #[test]
    fn state_lives_next_to_the_log() {
        // The test environment has HOME.
        let path = state_path().unwrap();
        assert_eq!(path.file_name().unwrap(), "state.toml");
        assert_eq!(path.parent(), crate::logging::default_log_path().parent());
        assert!(path.ends_with("kpilot/state.toml"), "{}", path.display());
    }

    #[test]
    fn a_state_file_already_copied_by_another_process_is_the_new_one() {
        let dir = std::env::temp_dir().join(format!("kpilot-migrate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (old, new) = (dir.join("old.toml"), dir.join("new.toml"));
        std::fs::write(&new, "").unwrap();
        assert_eq!(migrate_state_file(&old, &new).unwrap(), new);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
