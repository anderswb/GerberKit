//! Clean-room pure-Rust FIPS 180-4 SHA-256 streaming hasher (re-exported from `pcb-update`)
//! plus deterministic session-key derivation for `.gkproj` auto-saves.

use std::fs;
use std::path::PathBuf;

pub use pcb_update::sha256::{Sha256, hash_file};

/// Hash canonicalized (or original on canonicalize failure), sorted source root paths
/// into a 16-char lowercase hex session key.
pub fn session_key_for_sources(paths: &[PathBuf]) -> String {
    let mut normalized: Vec<String> = paths
        .iter()
        .map(|p| {
            let resolved = fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
            resolved.to_string_lossy().into_owned()
        })
        .collect();
    normalized.sort();
    normalized.dedup();

    let mut hasher = Sha256::new();
    for entry in &normalized {
        let bytes = entry.as_bytes();
        hasher.update(&(bytes.len() as u64).to_be_bytes());
        hasher.update(bytes);
        hasher.update(&[0u8]);
    }
    let hex = hasher.finalize_hex();
    hex[..16].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_file_streams_temp_file() {
        use pcb_update::sha256::hash_bytes;
        let dir = std::env::temp_dir().join(format!("gk_hash_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let file_path = dir.join("sample.bin");
        let payload = vec![b'z'; 150_000];
        fs::write(&file_path, &payload).unwrap();

        let (size, digest) = hash_file(&file_path).unwrap();
        assert_eq!(size, payload.len() as u64);
        assert_eq!(digest, hash_bytes(&payload));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn session_key_is_order_independent_and_collision_resistant() {
        let a = PathBuf::from("alpha/top.gbr");
        let b = PathBuf::from("beta/bot.gbr");
        let k1 = session_key_for_sources(&[a.clone(), b.clone()]);
        let k2 = session_key_for_sources(&[b, a]);
        assert_eq!(k1.len(), 16);
        assert!(
            k1.chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_eq!(k1, k2);

        // Length prefix + NUL separator prevents ("ab", "c") == ("a", "bc")
        let k_ab_c = session_key_for_sources(&[PathBuf::from("ab"), PathBuf::from("c")]);
        let k_a_bc = session_key_for_sources(&[PathBuf::from("a"), PathBuf::from("bc")]);
        assert_ne!(k_ab_c, k_a_bc);
    }
}
