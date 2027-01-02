//! GitHub Releases API client for discovering the latest stable GerberKit release.

use std::sync::Once;
use std::time::Duration;

use serde::Deserialize;
use ureq::tls::{TlsConfig, TlsProvider};

use crate::error::UpdateError;
use crate::version::ReleaseVersion;

/// GitHub REST API endpoint for the latest published release.
pub const GITHUB_LATEST_RELEASE_URL: &str =
    "https://api.github.com/repos/anderswb/GerberKit/releases/latest";

/// Public GitHub Releases page URL (used as browser fallback).
pub const GITHUB_RELEASES_PAGE_URL: &str = "https://github.com/anderswb/GerberKit/releases";

/// A single downloadable file attached to a GitHub Release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub browser_download_url: String,
    pub size: u64,
}

/// Metadata for a stable published GitHub Release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: ReleaseVersion,
    pub tag_name: String,
    pub html_url: String,
    pub body: String,
    pub assets: Vec<ReleaseAsset>,
}

impl ReleaseInfo {
    /// Locate an attached asset by exact filename.
    pub fn find_asset(&self, name: &str) -> Option<&ReleaseAsset> {
        self.assets.iter().find(|a| a.name == name)
    }
}

#[derive(Debug, Deserialize)]
struct GitHubReleaseDto {
    tag_name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAssetDto>,
}

#[derive(Debug, Deserialize)]
struct GitHubAssetDto {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

/// Parse a GitHub Release JSON object, returning `Ok(None)` for drafts or prereleases.
pub fn parse_github_release_json(json: &str) -> Result<Option<ReleaseInfo>, UpdateError> {
    let dto: GitHubReleaseDto = serde_json::from_str(json)?;
    if dto.draft || dto.prerelease {
        return Ok(None);
    }
    let version = ReleaseVersion::parse(&dto.tag_name)?;
    let html_url = if dto.html_url.trim().is_empty() {
        format!("{}/tag/{}", GITHUB_RELEASES_PAGE_URL, version.tag_name())
    } else {
        dto.html_url
    };
    let assets = dto
        .assets
        .into_iter()
        .map(|a| ReleaseAsset {
            name: a.name,
            browser_download_url: a.browser_download_url,
            size: a.size,
        })
        .collect();
    Ok(Some(ReleaseInfo {
        version,
        tag_name: dto.tag_name,
        html_url,
        body: dto.body.unwrap_or_default(),
        assets,
    }))
}

static INSTALL_TLS_PROVIDER: Once = Once::new();

/// Install `rustls`'s `ring` crypto provider once for `ureq`'s `rustls-no-provider` mode.
#[allow(deprecated)]
pub(crate) fn ensure_tls_provider() {
    INSTALL_TLS_PROVIDER.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

pub(crate) fn metadata_agent() -> ureq::Agent {
    ensure_tls_provider();
    let tls = TlsConfig::builder().provider(TlsProvider::Rustls).build();
    let config = ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_recv_response(Some(Duration::from_secs(10)))
        .timeout_recv_body(Some(Duration::from_secs(10)))
        .build();
    ureq::Agent::new_with_config(config)
}

/// Format the standard `User-Agent` header value for GerberKit HTTP requests.
pub fn user_agent(current_version: &str) -> String {
    format!("GerberKit/{current_version}")
}

/// Query GitHub Releases for the latest stable release.
///
/// Returns `Ok(None)` if the latest release is marked `draft` or `prerelease`.
pub fn fetch_latest_release(current_version: &str) -> Result<Option<ReleaseInfo>, UpdateError> {
    let agent = metadata_agent();
    let mut resp = agent
        .get(GITHUB_LATEST_RELEASE_URL)
        .header("Accept", "application/vnd.github+json")
        .header("User-Agent", &user_agent(current_version))
        .call()
        .map_err(|e| UpdateError::Http(e.to_string()))?;

    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| UpdateError::Http(e.to_string()))?;

    parse_github_release_json(&body)
}

/// Check GitHub Releases and return `Ok(Some(release))` only when `latest > current`.
pub fn check_for_update(current_version: &str) -> Result<Option<ReleaseInfo>, UpdateError> {
    let current = ReleaseVersion::parse(current_version)?;
    let Some(latest) = fetch_latest_release(current_version)? else {
        return Ok(None);
    };
    if latest.version > current {
        Ok(Some(latest))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_stable_release_and_ignores_draft_and_prerelease() {
        let stable_json = r#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/anderswb/GerberKit/releases/tag/v0.2.0",
            "body": "Release notes",
            "draft": false,
            "prerelease": false,
            "assets": [
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://example.invalid/SHA256SUMS.txt",
                    "size": 1024
                }
            ]
        }"#;
        let info = parse_github_release_json(stable_json)
            .unwrap()
            .expect("stable release");
        assert_eq!(info.version, ReleaseVersion::new(0, 2, 0));
        assert!(info.find_asset("SHA256SUMS.txt").is_some());

        let draft_json = stable_json.replace("\"draft\": false", "\"draft\": true");
        assert!(parse_github_release_json(&draft_json).unwrap().is_none());

        let pre_json = stable_json.replace("\"prerelease\": false", "\"prerelease\": true");
        assert!(parse_github_release_json(&pre_json).unwrap().is_none());
    }
}
