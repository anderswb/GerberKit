use std::fs;
use std::io::Read;
use std::path::Path;

use crate::{ImportError, RawSourceFile};

pub(super) fn extract_drill_layer_pair(relative_path: &str) -> Option<(u16, u16)> {
    let lower = relative_path.to_ascii_lowercase();
    let basename = lower.rsplit('/').next().unwrap_or(&lower);
    let stem = basename
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(basename);
    // Match trailing `-<from>-<to>` or `_<from>_<to>` or `_<from>-<to>`
    let parts: Vec<&str> = stem.split(['-', '_']).collect();
    if parts.len() >= 3 {
        let to_s = parts[parts.len() - 1];
        let from_s = parts[parts.len() - 2];
        if !from_s.is_empty()
            && !to_s.is_empty()
            && from_s.len() <= 2
            && to_s.len() <= 2
            && from_s.bytes().all(|b| b.is_ascii_digit())
            && to_s.bytes().all(|b| b.is_ascii_digit())
        {
            let from: u16 = from_s.parse().ok()?;
            let to: u16 = to_s.parse().ok()?;
            if from >= 1 && to > from && to <= 64 {
                return Some((from, to));
            }
        }
    }
    None
}

pub(super) fn is_zip(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

pub(super) fn is_tar_archive(path: &Path) -> bool {
    let lower = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    lower.ends_with(".tgz") || lower.ends_with(".tar.gz") || lower.ends_with(".tar")
}

/// Fast O(N) check whether `raw_files` might contain an ODB++ product model
/// (`matrix/matrix[.Z|.gz]` or a nested archive that may wrap one).
pub(super) fn has_odb_candidate(raw_files: &[RawSourceFile]) -> bool {
    raw_files.iter().any(|rf| {
        let lower = rf.relative_path.replace('\\', "/").to_ascii_lowercase();
        let trimmed = lower.trim_start_matches("./").trim_start_matches('/');
        trimmed == "matrix/matrix"
            || trimmed == "matrix/matrix.z"
            || trimmed == "matrix/matrix.gz"
            || trimmed.ends_with("/matrix/matrix")
            || trimmed.ends_with("/matrix/matrix.z")
            || trimmed.ends_with("/matrix/matrix.gz")
            || trimmed.ends_with(".tgz")
            || trimmed.ends_with(".tar.gz")
            || trimmed.ends_with(".tar")
            || trimmed.ends_with(".zip")
            || rf.bytes.starts_with(&[0x1f, 0x8b])
            || rf.bytes.starts_with(&[0x50, 0x4b])
    })
}

pub(super) fn is_ignored_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

pub(super) fn is_ignored_name(name: &str) -> bool {
    name.rsplit('.')
        .next()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("pdf") && name.contains('.'))
}

pub(super) fn collect_dir(
    root: &Path,
    dir: &Path,
    out: &mut Vec<RawSourceFile>,
) -> Result<(), ImportError> {
    let entries = fs::read_dir(dir).map_err(|source| ImportError::Io {
        path: dir.to_path_buf(),
        source,
    })?;
    for entry in entries {
        let entry = entry.map_err(|source| ImportError::Io {
            path: dir.to_path_buf(),
            source,
        })?;
        let path = entry.path();
        if path.is_dir() {
            collect_dir(root, &path, out)?;
        } else if path.is_file() {
            if is_ignored_path(&path) {
                continue;
            }
            let bytes = fs::read(&path).map_err(|source| ImportError::Io {
                path: path.clone(),
                source,
            })?;
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            out.push(RawSourceFile {
                relative_path: rel,
                bytes,
            });
        }
    }
    Ok(())
}

pub(super) fn collect_zip(path: &Path, out: &mut Vec<RawSourceFile>) -> Result<(), ImportError> {
    let file = fs::File::open(path).map_err(|source| ImportError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut archive = zip::ZipArchive::new(file).map_err(|source| ImportError::Zip {
        path: path.to_path_buf(),
        source,
    })?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|source| ImportError::Zip {
            path: path.to_path_buf(),
            source,
        })?;
        if entry.is_dir() {
            continue;
        }
        // Skip macOS AppleDouble resource forks and PDF documentation files inside zip archives
        let name = entry
            .name()
            .map_err(|source| ImportError::Zip {
                path: path.to_path_buf(),
                source,
            })?
            .replace('\\', "/");
        if name.starts_with("__MACOSX/")
            || name.rsplit('/').next().is_some_and(|b| b.starts_with("._"))
            || is_ignored_name(&name)
        {
            continue;
        }
        let mut bytes = Vec::with_capacity(entry.size().min(16 * 1024 * 1024) as usize);
        entry
            .read_to_end(&mut bytes)
            .map_err(|source| ImportError::Io {
                path: path.to_path_buf(),
                source,
            })?;
        out.push(RawSourceFile {
            relative_path: name,
            bytes,
        });
    }
    Ok(())
}
