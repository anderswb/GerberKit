//! Virtual filesystem (`OdbVfs`) for ODB++ archives and unpacked directories.
//!
//! Supports:
//! - Unpacked ODB++ directories (direct or nested)
//! - `.zip` / `.odb.zip` archives (including nested `.tgz` / `.tar.gz` / `.tar` / `.zip` inside `.zip`)
//! - `.tgz` / `.tar.gz` / `.tar` archives
//! - Automatic root detection via `matrix/matrix`
//! - Transparent `.Z` (LZW) and `.gz` (gzip) decompression on read

use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read};
use std::path::Path;

use flate2::read::GzDecoder;
use zip::ZipArchive;

use super::OdbError;
use super::lzw::{Z_MAGIC, decompress_z};

const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];
const ZIP_MAGIC: [u8; 2] = [0x50, 0x4b];

/// Maximum nesting depth when unwrapping an archive inside another archive.
const MAX_NESTED_ARCHIVE_DEPTH: usize = 2;

/// In-memory virtual filesystem rooted at the ODB++ product model directory
/// (the directory containing `matrix/matrix`).
#[derive(Debug, Clone)]
pub struct OdbVfs {
    /// Lowercased, forward-slash-normalized paths relative to the ODB++ root.
    files: BTreeMap<String, Vec<u8>>,
    /// Optional human-readable root directory or archive name.
    root_name: Option<String>,
}

impl OdbVfs {
    /// Open an ODB++ container from a filesystem path (unpacked directory, `.zip`, `.tgz`, `.tar.gz`, or `.tar`).
    pub fn from_path(path: &Path) -> Result<Self, OdbError> {
        let root_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .map(ToOwned::to_owned);

        if path.is_dir() {
            let mut entries = Vec::new();
            collect_dir_entries(path, path, &mut entries)?;
            return Self::from_entries_with_depth(entries, root_name, 0);
        }

        let bytes = fs::read(path).map_err(|source| OdbError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let lower_name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();

        Self::from_archive_bytes(&bytes, &lower_name, root_name, 0)
    }

    /// Open an ODB++ container from in-memory `.zip` bytes.
    pub fn from_zip_bytes(bytes: &[u8]) -> Result<Self, OdbError> {
        Self::from_zip_bytes_inner(bytes, None, 0)
    }

    /// Open an ODB++ container from in-memory `.tgz` / `.tar.gz` bytes.
    pub fn from_targz_bytes(bytes: &[u8]) -> Result<Self, OdbError> {
        Self::from_targz_bytes_inner(bytes, None, 0)
    }

    /// Open an ODB++ container from in-memory uncompressed `.tar` bytes.
    pub fn from_tar_bytes(bytes: &[u8]) -> Result<Self, OdbError> {
        Self::from_tar_bytes_inner(bytes, None, 0)
    }

    /// Build an `OdbVfs` directly from `(relative_path, bytes)` entries (primarily for tests).
    pub fn from_entries(entries: Vec<(String, Vec<u8>)>) -> Result<Self, OdbError> {
        Self::from_entries_with_depth(entries, None, 0)
    }

    fn from_archive_bytes(
        bytes: &[u8],
        lower_name: &str,
        root_name: Option<String>,
        depth: usize,
    ) -> Result<Self, OdbError> {
        if bytes.starts_with(&ZIP_MAGIC) || lower_name.ends_with(".zip") {
            return Self::from_zip_bytes_inner(bytes, root_name, depth);
        }
        if bytes.starts_with(&GZIP_MAGIC)
            || lower_name.ends_with(".tgz")
            || lower_name.ends_with(".tar.gz")
        {
            return Self::from_targz_bytes_inner(bytes, root_name, depth);
        }
        if lower_name.ends_with(".tar") {
            return Self::from_tar_bytes_inner(bytes, root_name, depth);
        }
        Err(OdbError::UnsupportedContainer(
            root_name.unwrap_or_else(|| lower_name.to_string()),
        ))
    }

    fn from_zip_bytes_inner(
        bytes: &[u8],
        root_name: Option<String>,
        depth: usize,
    ) -> Result<Self, OdbError> {
        let mut archive = ZipArchive::new(Cursor::new(bytes))?;
        let mut entries = Vec::with_capacity(archive.len());
        for i in 0..archive.len() {
            let mut file = archive.by_index(i)?;
            if file.is_dir() {
                continue;
            }
            let name = file.name()?.into_owned();
            let mut buf = Vec::with_capacity(file.size().min(16 * 1024 * 1024) as usize);
            file.read_to_end(&mut buf).map_err(|source| OdbError::Io {
                path: name.clone(),
                source,
            })?;
            entries.push((name, buf));
        }
        Self::from_entries_with_depth(entries, root_name, depth)
    }

    fn from_targz_bytes_inner(
        bytes: &[u8],
        root_name: Option<String>,
        depth: usize,
    ) -> Result<Self, OdbError> {
        let decoder = GzDecoder::new(Cursor::new(bytes));
        let mut archive = tar::Archive::new(decoder);
        read_tar_entries(&mut archive, root_name, depth)
    }

    fn from_tar_bytes_inner(
        bytes: &[u8],
        root_name: Option<String>,
        depth: usize,
    ) -> Result<Self, OdbError> {
        let mut archive = tar::Archive::new(Cursor::new(bytes));
        read_tar_entries(&mut archive, root_name, depth)
    }

    fn from_entries_with_depth(
        entries: Vec<(String, Vec<u8>)>,
        root_name: Option<String>,
        depth: usize,
    ) -> Result<Self, OdbError> {
        let normalized: Vec<(String, Vec<u8>)> = entries
            .into_iter()
            .filter_map(|(raw_path, data)| {
                let norm = normalize_rel_path(&raw_path);
                if norm.is_empty() {
                    None
                } else {
                    Some((norm, data))
                }
            })
            .collect();

        if let Some(prefix) = find_odb_root_prefix(&normalized) {
            let mut files = BTreeMap::new();
            for (path, data) in normalized {
                if prefix.is_empty() {
                    files.insert(path, data);
                } else if let Some(stripped) = path.strip_prefix(&prefix)
                    && !stripped.is_empty()
                {
                    files.insert(stripped.to_string(), data);
                }
            }
            let derived_root = if !prefix.is_empty() {
                prefix
                    .trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .map(ToOwned::to_owned)
            } else {
                root_name
            };
            return Ok(Self {
                files,
                root_name: derived_root,
            });
        }

        // No direct `matrix/matrix` found: check for a nested archive (`.tgz`, `.tar.gz`, `.tar`, `.zip`)
        // such as vendor bundles wrapping an ODB++ `.tgz` inside a `.zip`.
        if depth < MAX_NESTED_ARCHIVE_DEPTH {
            let mut candidates: Vec<&(String, Vec<u8>)> = normalized
                .iter()
                .filter(|(p, data)| is_nested_archive_candidate(p, data))
                .collect();
            // Prefer candidates whose filename mentions "odb" or is a `.tgz`/`.tar.gz`.
            candidates.sort_by_key(|(p, _)| {
                let has_odb = p.contains("odb");
                let is_tgz = p.ends_with(".tgz") || p.ends_with(".tar.gz");
                (!has_odb, !is_tgz, p.len())
            });
            for (cand_path, cand_bytes) in candidates {
                let cand_name = cand_path
                    .rsplit('/')
                    .next()
                    .map(ToOwned::to_owned)
                    .or_else(|| root_name.clone());
                if let Ok(vfs) =
                    Self::from_archive_bytes(cand_bytes, cand_path, cand_name, depth + 1)
                {
                    return Ok(vfs);
                }
            }
        }

        Err(OdbError::MissingMatrix)
    }

    /// Optional root folder or archive name.
    pub fn root_name(&self) -> Option<&str> {
        self.root_name.as_deref()
    }

    /// Total number of raw entries stored under the ODB++ root.
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Iterate over all raw normalized file paths (including `.z`/`.gz` suffixes as stored).
    pub fn list_files(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    /// List direct child entry names under `rel_dir` (e.g. `"steps"` → `["pcb"]`),
    /// sorted and deduplicated.
    pub fn list_dir(&self, rel_dir: &str) -> Vec<String> {
        let prefix = normalize_rel_path(rel_dir);
        let prefix_slash = if prefix.is_empty() {
            String::new()
        } else {
            format!("{prefix}/")
        };
        let mut children = Vec::new();
        for key in self.files.keys() {
            let rest = if prefix_slash.is_empty() {
                key.as_str()
            } else if let Some(r) = key.strip_prefix(&prefix_slash) {
                r
            } else {
                continue;
            };
            let child = rest.split('/').next().unwrap_or("");
            if !child.is_empty() && children.last().map(String::as_str) != Some(child) {
                children.push(child.to_string());
            }
        }
        children
    }

    /// Returns `true` if `rel_path`, `<rel_path>.Z`, or `<rel_path>.gz` exists in the VFS.
    pub fn exists(&self, rel_path: &str) -> bool {
        let norm = normalize_rel_path(rel_path);
        self.files.contains_key(&norm)
            || self.files.contains_key(&format!("{norm}.z"))
            || self.files.contains_key(&format!("{norm}.gz"))
    }

    /// Read raw bytes for `rel_path`, transparently decompressing `<rel_path>.Z` (LZW)
    /// or `<rel_path>.gz` (gzip) if the uncompressed path is absent.
    pub fn read_bytes(&self, rel_path: &str) -> Result<Option<Vec<u8>>, OdbError> {
        let norm = normalize_rel_path(rel_path);
        if let Some(raw) = self.files.get(&norm) {
            return Ok(Some(maybe_decompress_raw(raw, &norm)?));
        }

        let z_key = format!("{norm}.z");
        if let Some(raw) = self.files.get(&z_key) {
            let decoded = decompress_z(raw).map_err(|source| OdbError::Lzw {
                path: z_key,
                source,
            })?;
            return Ok(Some(decoded));
        }

        let gz_key = format!("{norm}.gz");
        if let Some(raw) = self.files.get(&gz_key) {
            let decoded = decompress_gz(raw, &gz_key)?;
            return Ok(Some(decoded));
        }

        Ok(None)
    }

    /// Read a text file from the VFS, transparently decompressing `.Z`/`.gz` and
    /// falling back to lossless ISO-8859-1 byte-to-char decoding for non-UTF-8 bytes.
    pub fn read_text(&self, rel_path: &str) -> Result<Option<String>, OdbError> {
        let Some(bytes) = self.read_bytes(rel_path)? else {
            return Ok(None);
        };
        let text = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(err) => err.into_bytes().into_iter().map(|b| b as char).collect(),
        };
        Ok(Some(text))
    }
}

fn read_tar_entries<R: Read>(
    archive: &mut tar::Archive<R>,
    root_name: Option<String>,
    depth: usize,
) -> Result<OdbVfs, OdbError> {
    let mut entries = Vec::new();
    let iter = archive.entries().map_err(|source| OdbError::Io {
        path: root_name.clone().unwrap_or_else(|| "<tar>".to_string()),
        source,
    })?;
    for entry_res in iter {
        let mut entry = entry_res.map_err(|source| OdbError::Io {
            path: root_name.clone().unwrap_or_else(|| "<tar>".to_string()),
            source,
        })?;
        if !entry.header().entry_type().is_file() {
            continue;
        }
        let path_str = entry
            .path()
            .map_err(|source| OdbError::Io {
                path: "<tar-entry>".to_string(),
                source,
            })?
            .to_string_lossy()
            .into_owned();
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf).map_err(|source| OdbError::Io {
            path: path_str.clone(),
            source,
        })?;
        entries.push((path_str, buf));
    }
    OdbVfs::from_entries_with_depth(entries, root_name, depth)
}

fn collect_dir_entries(
    base: &Path,
    dir: &Path,
    out: &mut Vec<(String, Vec<u8>)>,
) -> Result<(), OdbError> {
    let read_dir = fs::read_dir(dir).map_err(|source| OdbError::Io {
        path: dir.display().to_string(),
        source,
    })?;
    for entry_res in read_dir {
        let entry = entry_res.map_err(|source| OdbError::Io {
            path: dir.display().to_string(),
            source,
        })?;
        let path = entry.path();
        if path.is_dir() {
            collect_dir_entries(base, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(base)
                .unwrap_or(&path)
                .to_string_lossy()
                .into_owned();
            let bytes = fs::read(&path).map_err(|source| OdbError::Io {
                path: path.display().to_string(),
                source,
            })?;
            out.push((rel, bytes));
        }
    }
    Ok(())
}

fn normalize_rel_path(path: &str) -> String {
    let mut parts = Vec::new();
    for seg in path.replace('\\', "/").split('/') {
        let seg = seg.trim();
        if seg.is_empty() || seg == "." {
            continue;
        }
        parts.push(seg.to_ascii_lowercase());
    }
    parts.join("/")
}

fn find_odb_root_prefix(entries: &[(String, Vec<u8>)]) -> Option<String> {
    let mut best: Option<String> = None;
    for (path, _) in entries {
        let prefix =
            if path == "matrix/matrix" || path == "matrix/matrix.z" || path == "matrix/matrix.gz" {
                Some(String::new())
            } else {
                path.strip_suffix("/matrix/matrix")
                    .or_else(|| path.strip_suffix("/matrix/matrix.z"))
                    .or_else(|| path.strip_suffix("/matrix/matrix.gz"))
                    .map(|p| format!("{p}/"))
            };

        if let Some(p) = prefix {
            let replace = best.as_ref().is_none_or(|cur| p.len() < cur.len());
            if replace {
                best = Some(p);
            }
        }
    }
    best
}

fn is_nested_archive_candidate(norm_path: &str, data: &[u8]) -> bool {
    if norm_path.ends_with(".tgz")
        || norm_path.ends_with(".tar.gz")
        || norm_path.ends_with(".tar")
        || norm_path.ends_with(".zip")
    {
        return true;
    }
    data.starts_with(&ZIP_MAGIC)
}

fn maybe_decompress_raw(raw: &[u8], path: &str) -> Result<Vec<u8>, OdbError> {
    if path.ends_with(".z") && raw.starts_with(&Z_MAGIC) {
        return decompress_z(raw).map_err(|source| OdbError::Lzw {
            path: path.to_string(),
            source,
        });
    }
    if path.ends_with(".gz") && raw.starts_with(&GZIP_MAGIC) {
        return decompress_gz(raw, path);
    }
    Ok(raw.to_vec())
}

fn decompress_gz(raw: &[u8], path: &str) -> Result<Vec<u8>, OdbError> {
    let mut decoder = GzDecoder::new(Cursor::new(raw));
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|source| OdbError::Io {
            path: path.to_string(),
            source,
        })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    use zip::write::SimpleFileOptions;

    fn make_tgz(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut tar_buf = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_buf);
            for (name, data) in files {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o644);
                header.set_cksum();
                builder.append_data(&mut header, *name, *data).unwrap();
            }
            builder.finish().unwrap();
        }
        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        gz.write_all(&tar_buf).unwrap();
        gz.finish().unwrap()
    }

    fn make_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let opts = SimpleFileOptions::default();
            for (name, data) in files {
                writer.start_file(*name, opts).unwrap();
                writer.write_all(data).unwrap();
            }
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn opens_nested_root_in_zip_and_reads_gz_transparently() {
        let mut gz_feat = GzEncoder::new(Vec::new(), Compression::default());
        gz_feat.write_all(b"UNITS=MM\n$0 r50\n").unwrap();
        let gz_bytes = gz_feat.finish().unwrap();

        let zip_bytes = make_zip(&[
            ("my_board/matrix/matrix", b"STEP {\nCOL=1\nNAME=pcb\n}\n"),
            ("my_board/steps/pcb/layers/top/features.gz", &gz_bytes),
        ]);

        let vfs = OdbVfs::from_zip_bytes(&zip_bytes).unwrap();
        assert_eq!(vfs.root_name(), Some("my_board"));
        assert!(vfs.exists("matrix/matrix"));
        assert!(vfs.exists("steps/pcb/layers/top/features"));
        assert_eq!(
            vfs.read_text("STEPS/PCB/LAYERS/TOP/FEATURES")
                .unwrap()
                .as_deref(),
            Some("UNITS=MM\n$0 r50\n")
        );
    }

    #[test]
    fn opens_tgz_wrapped_inside_zip() {
        let tgz = make_tgz(&[
            ("odb_job/matrix/matrix", b"STEP {\nCOL=1\nNAME=board\n}\n"),
            ("odb_job/misc/info", b"UNITS=MM\n"),
        ]);
        let outer_zip = make_zip(&[
            ("readme.txt", b"package readme"),
            ("sub/board_odb.tgz", &tgz),
        ]);

        let vfs = OdbVfs::from_zip_bytes(&outer_zip).unwrap();
        assert_eq!(vfs.root_name(), Some("odb_job"));
        assert_eq!(
            vfs.read_text("misc/info").unwrap().as_deref(),
            Some("UNITS=MM\n")
        );
        assert_eq!(vfs.list_dir(""), vec!["matrix", "misc"]);
    }

    #[test]
    fn reads_z_compressed_file_transparently() {
        // Valid 9-bit block-mode .Z stream encoding "A" (0x41)
        let z_a: &[u8] = &[0x1f, 0x9d, 0x90, 0x41, 0x00];
        let vfs = OdbVfs::from_entries(vec![
            (
                "matrix/matrix".into(),
                b"STEP { COL=1 NAME=pcb }\n".to_vec(),
            ),
            ("steps/pcb/layers/top/features.Z".into(), z_a.to_vec()),
        ])
        .unwrap();

        assert!(vfs.exists("steps/pcb/layers/top/features"));
        assert_eq!(
            vfs.read_text("steps/pcb/layers/top/features")
                .unwrap()
                .as_deref(),
            Some("A")
        );
    }

    #[test]
    fn returns_missing_matrix_when_absent() {
        let zip_bytes = make_zip(&[("foo/bar.txt", b"hello")]);
        assert!(matches!(
            OdbVfs::from_zip_bytes(&zip_bytes),
            Err(OdbError::MissingMatrix)
        ));
    }
}
