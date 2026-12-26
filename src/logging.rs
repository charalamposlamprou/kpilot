//! File logging. Never stdout or stderr: either would corrupt the TUI.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::EnvFilter;

/// Keeps the background log writer alive; logs are flushed when it drops.
pub struct LogGuard {
    pub path: PathBuf,
    _guard: WorkerGuard,
}

/// `$XDG_STATE_HOME/kpilot/kpilot.log`, falling back to `~/.local/state`
/// (the state file's directory), then to the temp directory: unlike the
/// state, the log must go somewhere.
pub fn default_log_path() -> PathBuf {
    let state = crate::config::base_dir(std::env::var_os("XDG_STATE_HOME"), std::env::var_os("HOME"), ".local/state")
        .unwrap_or_else(std::env::temp_dir);
    state.join("kpilot").join("kpilot.log")
}

/// The log filter: `--log-level` (or `KPILOT_LOG`, which clap reads), else
/// the old `K9SRS_LOG`, else `info`.
pub fn resolve_filter(arg: Option<String>, old_env: Option<String>) -> String {
    arg.or(old_env).unwrap_or_else(|| "info".into())
}

pub fn init(path: Option<&Path>, filter: &str) -> Result<LogGuard> {
    let path = path.map(Path::to_path_buf).unwrap_or_else(default_log_path);
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(dir).with_context(|| format!("creating log directory {}", dir.display()))?;
    let file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("opening log file {}", path.display()))?;
    let (writer, guard) = tracing_appender::non_blocking(file);
    let filter = EnvFilter::try_new(filter).with_context(|| format!("invalid log filter {filter:?}"))?;
    tracing_subscriber::fmt().with_env_filter(filter).with_writer(writer).with_ansi(false).init();
    Ok(LogGuard { path, _guard: guard })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_lives_in_the_kpilot_state_directory() {
        assert!(default_log_path().ends_with("kpilot/kpilot.log"), "{}", default_log_path().display());
    }

    #[test]
    fn the_filter_comes_from_the_flag_or_kpilot_log_then_the_old_variable_then_info() {
        assert_eq!(resolve_filter(Some("debug".into()), Some("warn".into())), "debug");
        assert_eq!(resolve_filter(None, Some("warn".into())), "warn");
        assert_eq!(resolve_filter(None, None), "info");
    }
}
