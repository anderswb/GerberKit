//! `.zip`, recursive directory, and multi-file source discovery.

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

use pcb_ir::{FilePolarity, LayerRole};

use crate::{
    classify, DetectedFileKind, DetectionSource, ImportError, ImportPlan, RawSourceFile, StagedFile,
};

pub fn stage_paths(paths: &[PathBuf]) -> Result<ImportPlan, ImportError> {
    let mut raw_files = Vec::new();
    let mut board_name = String::from("Untitled Board");

    for path in paths {
        if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
            && board_name == "Untitled Board"
        {
            board_name = stem.to_owned();
        }
        if path.is_dir() {
            collect_dir(path, path, &mut raw_files)?;
        } else if is_zip(path) {
            collect_zip(path, &mut raw_files)?;
        } else if path.is_file() {
            let bytes = fs::read(path).map_err(|source| ImportError::Io {
                path: path.clone(),
                source,
            })?;
            let relative_path = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("file")
                .to_owned();
            raw_files.push(RawSourceFile {
                relative_path,
                bytes,
            });
        }
    }

    if raw_files.is_empty() {
        return Err(ImportError::EmptyInput);
    }

    let files = raw_files
        .into_iter()
        .map(|rf| {
            let kind = classify::detect_file_kind(&rf.relative_path, &rf.bytes);
            let include = matches!(
                kind,
                DetectedFileKind::Gerber | DetectedFileKind::NcDrill | DetectedFileKind::NcRout
            );
            let (role, polarity, detection_source) = match kind {
                DetectedFileKind::Gerber
                | DetectedFileKind::NcDrill
                | DetectedFileKind::NcRout => {
                    classify::classify_filename(&rf.relative_path, kind)
                }
                _ => (
                    LayerRole::Unknown,
                    FilePolarity::Positive,
                    DetectionSource::Filename,
                ),
            };
            StagedFile {
                include,
                relative_path: rf.relative_path,
                kind,
                role,
                polarity,
                format: None,
                detection_source,
                bytes: rf.bytes,
            }
        })
        .collect();

    Ok(ImportPlan {
        board_name,
        files,
        warnings: Vec::new(),
    })
}

fn is_zip(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

fn collect_dir(root: &Path, dir: &Path, out: &mut Vec<RawSourceFile>) -> Result<(), ImportError> {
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

fn collect_zip(path: &Path, out: &mut Vec<RawSourceFile>) -> Result<(), ImportError> {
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
        let mut bytes = Vec::with_capacity(entry.size() as usize);
        entry.read_to_end(&mut bytes).map_err(|source| ImportError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        out.push(RawSourceFile {
            relative_path: entry.name().replace('\\', "/"),
            bytes,
        });
    }
    Ok(())
}
