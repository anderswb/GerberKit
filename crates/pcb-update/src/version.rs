//! Lightweight `vX.Y.Z` release version parsing and ordering.

use std::fmt;
use std::str::FromStr;

use crate::error::UpdateError;

/// Semantic release version (`major.minor.patch`) matching GerberKit's `vX.Y.Z` release tags.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ReleaseVersion {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl ReleaseVersion {
    /// Construct a new release version.
    #[inline]
    pub const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Parse a version string with an optional leading `v` or `V` (e.g. `"v0.2.0"` or `"0.2.0"`).
    ///
    /// Rejects pre-release suffixes (`-alpha`, `-rc.1`) and build metadata so only stable
    /// `X.Y.Z` releases are accepted.
    pub fn parse(raw: &str) -> Result<Self, UpdateError> {
        let trimmed = raw.trim();
        let stripped = trimmed
            .strip_prefix('v')
            .or_else(|| trimmed.strip_prefix('V'))
            .unwrap_or(trimmed);

        let mut parts = stripped.split('.');
        let major_s = parts
            .next()
            .ok_or_else(|| UpdateError::InvalidVersion(raw.to_owned()))?;
        let minor_s = parts
            .next()
            .ok_or_else(|| UpdateError::InvalidVersion(raw.to_owned()))?;
        let patch_s = parts
            .next()
            .ok_or_else(|| UpdateError::InvalidVersion(raw.to_owned()))?;

        if parts.next().is_some() {
            return Err(UpdateError::InvalidVersion(raw.to_owned()));
        }

        let parse_part = |s: &str| -> Result<u32, UpdateError> {
            if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
                return Err(UpdateError::InvalidVersion(raw.to_owned()));
            }
            s.parse::<u32>()
                .map_err(|_| UpdateError::InvalidVersion(raw.to_owned()))
        };

        Ok(Self {
            major: parse_part(major_s)?,
            minor: parse_part(minor_s)?,
            patch: parse_part(patch_s)?,
        })
    }

    /// Format as a Git tag (`vX.Y.Z`).
    pub fn tag_name(self) -> String {
        format!("v{self}")
    }
}

impl fmt::Display for ReleaseVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

impl FromStr for ReleaseVersion {
    type Err = UpdateError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_with_and_without_v_prefix() {
        assert_eq!(
            ReleaseVersion::parse("v0.1.3").unwrap(),
            ReleaseVersion::new(0, 1, 3)
        );
        assert_eq!(
            ReleaseVersion::parse("0.1.10").unwrap(),
            ReleaseVersion::new(0, 1, 10)
        );
        assert_eq!(
            ReleaseVersion::parse(" V1.2.3 ").unwrap(),
            ReleaseVersion::new(1, 2, 3)
        );
        assert_eq!(ReleaseVersion::new(0, 2, 0).tag_name(), "v0.2.0");
    }

    #[test]
    fn ordering_is_numeric_not_lexicographic() {
        let v013 = ReleaseVersion::parse("v0.1.3").unwrap();
        let v0110 = ReleaseVersion::parse("v0.1.10").unwrap();
        let v020 = ReleaseVersion::parse("v0.2.0").unwrap();
        let v100 = ReleaseVersion::parse("v1.0.0").unwrap();
        assert!(v013 < v0110);
        assert!(v0110 < v020);
        assert!(v020 < v100);
    }

    #[test]
    fn rejects_invalid_and_prerelease_tags() {
        for bad in [
            "",
            "v0.1",
            "0.1.2.3",
            "v0.2.0-rc.1",
            "v0.2.0+build1",
            "v0.-1.0",
            "latest",
        ] {
            assert!(
                ReleaseVersion::parse(bad).is_err(),
                "expected '{bad}' to fail parsing"
            );
        }
    }
}
