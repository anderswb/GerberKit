//! Auto-save session lifecycle state and dirty-close guard types (§3.3, §3.4).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crate::config::{UserConfig, is_path_inside_dir};
use crate::hash::session_key_for_sources;

/// Debounce delay before writing an updated auto-save `.gkproj` after a board mutation.
pub(super) const AUTOSAVE_DEBOUNCE: Duration = Duration::from_secs(2);

/// Deferred board-replacing or app-closing action awaiting confirmation in the Unsaved Changes modal.
#[derive(Debug, Clone)]
pub(super) enum PendingBoardAction {
    CloseApp,
    NewProject,
    CloseBoard,
    OpenProjectDialog,
    OpenProject(PathBuf),
    OpenRecent(PathBuf),
    ImportFresh(Vec<PathBuf>),
    ApplyUpdate,
}

/// Result sent back by the background auto-save writer thread.
pub(super) struct CompletedAutosave {
    pub path: PathBuf,
    pub board_name: String,
    pub board_gen: u64,
    pub autosave_gen: u64,
}

/// Runtime state for auto-save sessions and dirty-close confirmation.
pub(super) struct SessionState {
    /// Path to the active board's auto-save `.gkproj` inside `sessions_dir`, if auto-saved.
    pub autosave_path: Option<PathBuf>,
    /// Timestamp of the most recent mutation while in auto-save mode (cleared after flush/write).
    pub autosave_dirty_since: Option<Instant>,
    /// In-flight background auto-save write.
    pub pending_autosave: Option<Receiver<Result<CompletedAutosave, String>>>,
    /// Monotonic generation incremented whenever auto-save state is invalidated or restarted.
    pub autosave_gen: u64,
    /// Cooperative cancel token passed to the currently active background auto-save worker.
    pub autosave_cancel: Arc<AtomicBool>,
    /// Action paused behind the "Unsaved Changes" confirmation modal.
    pub pending_unsaved_action: Option<PendingBoardAction>,
    /// Set to `true` after Save/Discard confirms `CloseApp` so the next `ViewportCommand::Close` exits.
    pub allow_close_confirmed: bool,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            autosave_path: None,
            autosave_dirty_since: None,
            pending_autosave: None,
            autosave_gen: 0,
            autosave_cancel: Arc::new(AtomicBool::new(false)),
            pending_unsaved_action: None,
            allow_close_confirmed: false,
        }
    }
}

impl SessionState {
    /// Cancel any in-flight auto-save worker, bump `autosave_gen`, and drop its receiver.
    pub(super) fn cancel_pending_autosave(&mut self) {
        self.autosave_gen = self.autosave_gen.wrapping_add(1);
        self.autosave_cancel.store(true, Ordering::Release);
        self.autosave_cancel = Arc::new(AtomicBool::new(false));
        self.pending_autosave = None;
    }

    /// Cancel any in-flight auto-save, clear dirty tracking, and forget `autosave_path`.
    pub(super) fn clear_autosave_state(&mut self) {
        self.cancel_pending_autosave();
        self.autosave_path = None;
        self.autosave_dirty_since = None;
    }
}

/// Compute the deterministic auto-save path `<sessions_dir>/<session_key_16>.gkproj`
/// from canonicalized sorted `source_roots`.
pub(super) fn autosave_path_for_sources(
    sessions_dir: &Path,
    source_roots: &[PathBuf],
) -> Option<PathBuf> {
    if source_roots.is_empty() {
        return None;
    }
    let key = session_key_for_sources(source_roots);
    Some(sessions_dir.join(format!("{key}.gkproj")))
}

/// Safely delete an auto-save `.gkproj` file only if it resides inside `sessions_dir`.
pub(super) fn delete_autosave_file_in(path: &Path, sessions_dir: Option<&Path>) -> bool {
    let Some(dir) = sessions_dir else {
        return false;
    };
    if !is_path_inside_dir(path, dir) || !path.is_file() {
        return false;
    }
    std::fs::remove_file(path).is_ok()
}

/// Safely delete an auto-save `.gkproj` file inside the OS `UserConfig::sessions_dir()`.
pub(super) fn delete_autosave_file(path: &Path) -> bool {
    delete_autosave_file_in(path, UserConfig::sessions_dir().as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn make_temp_dir(label: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "gerberkit_session_test_{label}_{}_{id}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    #[test]
    fn autosave_path_is_deterministic_and_empty_is_none() {
        let dir = make_temp_dir("key");
        assert!(autosave_path_for_sources(&dir, &[]).is_none());

        let a = dir.join("a.gbr");
        let b = dir.join("b.gbr");
        fs::write(&a, b"A").unwrap();
        fs::write(&b, b"B").unwrap();

        let p1 = autosave_path_for_sources(&dir, &[a.clone(), b.clone()]).unwrap();
        let p2 = autosave_path_for_sources(&dir, &[b, a]).unwrap();
        assert_eq!(p1, p2);
        assert_eq!(p1.extension().and_then(|e| e.to_str()), Some("gkproj"));
        let stem = p1.file_stem().and_then(|s| s.to_str()).unwrap();
        assert_eq!(stem.len(), 16);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn delete_autosave_file_refuses_paths_outside_sessions_dir() {
        let root = make_temp_dir("del_guard");
        let sessions = root.join("sessions");
        let user_dir = root.join("user");
        fs::create_dir_all(&sessions).unwrap();
        fs::create_dir_all(&user_dir).unwrap();

        let auto_file = sessions.join("abc123.gkproj");
        let user_file = user_dir.join("board.gkproj");
        fs::write(&auto_file, b"auto").unwrap();
        fs::write(&user_file, b"user").unwrap();

        assert!(!delete_autosave_file_in(&user_file, Some(&sessions)));
        assert!(user_file.exists());
        assert!(delete_autosave_file_in(&auto_file, Some(&sessions)));
        assert!(!auto_file.exists());

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn handoff_replaces_autosave_entry_and_deletes_autosave_file() {
        let root = make_temp_dir("handoff");
        let sessions = root.join("sessions");
        let user_dir = root.join("user");
        fs::create_dir_all(&sessions).unwrap();
        fs::create_dir_all(&user_dir).unwrap();

        let auto_file = sessions.join("0123456789abcdef.gkproj");
        let user_file = user_dir.join("my_board.gkproj");
        fs::write(&auto_file, b"board_name = \"demo\"\n").unwrap();
        fs::write(&user_file, b"board_name = \"demo\"\n").unwrap();

        let mut cfg = UserConfig::default();
        cfg.record_recent_session_in("demo".into(), auto_file.clone(), true, Some(&sessions));
        assert_eq!(cfg.recent_sessions.len(), 1);
        assert!(cfg.recent_sessions[0].is_autosave);

        // Simulate Save Project As… handoff
        assert!(delete_autosave_file_in(&auto_file, Some(&sessions)));
        cfg.replace_recent_session_in(
            Some(&auto_file),
            "my_board.gkproj".into(),
            user_file.clone(),
            false,
            Some(&sessions),
        );

        assert!(!auto_file.exists());
        assert!(user_file.exists());
        assert_eq!(cfg.recent_sessions.len(), 1);
        assert_eq!(cfg.recent_sessions[0].session_path, user_file);
        assert!(!cfg.recent_sessions[0].is_autosave);
        assert_eq!(cfg.recent_sessions[0].label, "my_board.gkproj");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn cancel_pending_autosave_bumps_gen_and_signals_old_token() {
        let mut state = SessionState::default();
        let old_gen = state.autosave_gen;
        let old_cancel = Arc::clone(&state.autosave_cancel);
        assert!(!old_cancel.load(Ordering::Acquire));

        state.cancel_pending_autosave();
        assert_eq!(state.autosave_gen, old_gen.wrapping_add(1));
        assert!(old_cancel.load(Ordering::Acquire));
        assert!(!state.autosave_cancel.load(Ordering::Acquire));
        assert!(state.pending_autosave.is_none());
    }
}
