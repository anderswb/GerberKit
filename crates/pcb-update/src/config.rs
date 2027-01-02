//! Persistent `[updates]` configuration section, 24-hour startup throttle, and cache invalidation.

use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::github::{GITHUB_RELEASES_PAGE_URL, ReleaseInfo};
use crate::version::ReleaseVersion;

/// Minimum interval between automatic startup version checks (24 hours).
pub const UPDATE_CHECK_INTERVAL_SECS: u64 = 86_400;

fn default_true() -> bool {
    true
}

/// `[updates]` — automatic update check settings and 24-hour throttle cache (`config.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdatesConfig {
    /// Whether GerberKit silently checks for newer releases on startup.
    #[serde(default = "default_true")]
    pub check_on_startup: bool,
    /// Unix epoch timestamp (seconds) of the last successful version check.
    #[serde(default)]
    pub last_check_epoch_secs: u64,
    /// Cached latest version string (e.g. `"0.2.0"`) from the last check, if newer.
    #[serde(default)]
    pub cached_latest_version: String,
    /// Cached release page URL from the last check.
    #[serde(default)]
    pub cached_release_url: String,
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self {
            check_on_startup: true,
            last_check_epoch_secs: 0,
            cached_latest_version: String::new(),
            cached_release_url: String::new(),
        }
    }
}

impl UpdatesConfig {
    /// Return `true` if an automatic startup check should query the GitHub API now.
    pub fn should_check_on_startup(&self, now_epoch: u64) -> bool {
        if !self.check_on_startup {
            return false;
        }
        if self.last_check_epoch_secs == 0 {
            return true;
        }
        now_epoch.saturating_sub(self.last_check_epoch_secs) >= UPDATE_CHECK_INTERVAL_SECS
    }

    /// If the cached latest version is strictly newer than `current`, return `(version, release_url)`.
    pub fn cached_update(&self, current: ReleaseVersion) -> Option<(ReleaseVersion, String)> {
        let cached = ReleaseVersion::parse(&self.cached_latest_version).ok()?;
        if cached > current {
            let url = if self.cached_release_url.trim().is_empty() {
                format!("{}/tag/{}", GITHUB_RELEASES_PAGE_URL, cached.tag_name())
            } else {
                self.cached_release_url.clone()
            };
            Some((cached, url))
        } else {
            None
        }
    }

    /// Clear stale cache entries when the user has already upgraded (`current >= cached_latest_version`)
    /// or when the cached version string is unparseable.
    ///
    /// Returns `true` if any field was modified.
    pub fn invalidate_stale_cache(&mut self, current: ReleaseVersion) -> bool {
        if self.cached_latest_version.is_empty() && self.cached_release_url.is_empty() {
            return false;
        }
        let keep =
            ReleaseVersion::parse(&self.cached_latest_version).is_ok_and(|cached| cached > current);
        if !keep {
            self.cached_latest_version.clear();
            self.cached_release_url.clear();
            return true;
        }
        false
    }

    /// Record the outcome of a successful GitHub Releases check.
    pub fn record_check_result(
        &mut self,
        now_epoch: u64,
        current: ReleaseVersion,
        latest: Option<&ReleaseInfo>,
    ) {
        self.last_check_epoch_secs = now_epoch;
        if let Some(info) = latest
            && info.version > current
        {
            self.cached_latest_version = info.version.to_string();
            self.cached_release_url = info.html_url.clone();
        } else {
            self.cached_latest_version.clear();
            self.cached_release_url.clear();
        }
    }
}

/// Current Unix epoch time in seconds.
pub fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttle_respects_24_hour_window_and_opt_out() {
        let mut cfg = UpdatesConfig::default();
        assert!(cfg.should_check_on_startup(1_700_000_000));

        cfg.last_check_epoch_secs = 1_700_000_000;
        assert!(!cfg.should_check_on_startup(1_700_000_000 + 3_600));
        assert!(!cfg.should_check_on_startup(1_700_000_000 + UPDATE_CHECK_INTERVAL_SECS - 1));
        assert!(cfg.should_check_on_startup(1_700_000_000 + UPDATE_CHECK_INTERVAL_SECS));

        cfg.check_on_startup = false;
        assert!(!cfg.should_check_on_startup(1_700_000_000 + UPDATE_CHECK_INTERVAL_SECS * 10));
    }

    #[test]
    fn cache_returns_newer_and_invalidates_after_upgrade() {
        let v013 = ReleaseVersion::new(0, 1, 3);
        let v020 = ReleaseVersion::new(0, 2, 0);
        let mut cfg = UpdatesConfig {
            check_on_startup: true,
            last_check_epoch_secs: 1_700_000_000,
            cached_latest_version: "0.2.0".to_owned(),
            cached_release_url: "https://github.com/anderswb/GerberKit/releases/tag/v0.2.0"
                .to_owned(),
        };

        let cached = cfg
            .cached_update(v013)
            .expect("should surface cached 0.2.0");
        assert_eq!(cached.0, v020);
        assert!(cached.1.ends_with("/v0.2.0"));
        assert!(!cfg.invalidate_stale_cache(v013));

        // After upgrading to 0.2.0, cache must be cleared.
        assert!(cfg.cached_update(v020).is_none());
        assert!(cfg.invalidate_stale_cache(v020));
        assert!(cfg.cached_latest_version.is_empty());
        assert!(cfg.cached_release_url.is_empty());
        assert!(!cfg.invalidate_stale_cache(v020));
    }
}
