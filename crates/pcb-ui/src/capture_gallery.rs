//! Generates `README.md` and the offline mobile-friendly `index.html` viewer
//! for headless UI screenshot captures (`--capture-ui`).

use std::fmt::Write as _;
use std::path::Path;

use serde::Serialize;

use crate::capture::CaptureEntry;

const GALLERY_HTML_TEMPLATE: &str = include_str!("../assets/gallery_viewer.html");
const GALLERY_DATA_PLACEHOLDER: &str = "__GALLERY_DATA_JSON__";

/// Metadata describing a completed `--capture-ui` run.
pub(crate) struct GalleryMeta<'a> {
    pub(crate) capture_w: u32,
    pub(crate) capture_h: u32,
    pub(crate) logical_w: f32,
    pub(crate) logical_h: f32,
    pub(crate) pixels_per_point: f32,
    pub(crate) gpu_name: &'a str,
    pub(crate) gpu_backend: String,
    pub(crate) board_path: Option<&'a Path>,
    pub(crate) diff_new_path: Option<&'a Path>,
    pub(crate) theme_dirs: &'a [&'a str],
}

#[derive(Serialize)]
struct GalleryData<'a> {
    resolution: String,
    logical_size: String,
    pixels_per_point: f32,
    gpu_name: &'a str,
    gpu_backend: &'a str,
    board_sample: Option<String>,
    diff_new_sample: Option<String>,
    themes: &'a [&'a str],
    entries: Vec<GalleryEntryData<'a>>,
}

#[derive(Serialize)]
struct GalleryEntryData<'a> {
    filename: &'a str,
    section: &'a str,
    title: &'a str,
    description: &'a str,
}

/// Write both `README.md` and `index.html` into `out_dir`.
pub(crate) fn write_gallery_outputs(
    out_dir: &Path,
    meta: &GalleryMeta<'_>,
    manifest: &[CaptureEntry],
) -> Result<(), String> {
    write_gallery_markdown(out_dir, meta, manifest)?;
    write_gallery_html(out_dir, meta, manifest)?;
    Ok(())
}

/// Write a Markdown index (`README.md`) describing every captured view.
pub(crate) fn write_gallery_markdown(
    out_dir: &Path,
    meta: &GalleryMeta<'_>,
    manifest: &[CaptureEntry],
) -> Result<(), String> {
    let mut md = String::new();
    let _ = writeln!(md, "# GerberKit UI Screenshot Gallery\n");
    let _ = writeln!(
        md,
        "- **Resolution:** `{}×{}` (`{:.0}×{:.0}` logical @ `{:.0}x` HiDPI)",
        meta.capture_w, meta.capture_h, meta.logical_w, meta.logical_h, meta.pixels_per_point
    );
    let _ = writeln!(
        md,
        "- **GPU Adapter:** `{}` (`{}`)",
        meta.gpu_name, meta.gpu_backend
    );
    if let Some(bp) = meta.board_path {
        let _ = writeln!(md, "- **Board Sample:** `{}`", bp.display());
    }
    if let Some(np) = meta.diff_new_path {
        let _ = writeln!(md, "- **Diff New Sample:** `{}`", np.display());
    }
    let _ = writeln!(
        md,
        "- **Views Captured:** {} views × {} theme(s) (`{}`) = {} PNGs\n",
        manifest.len(),
        meta.theme_dirs.len(),
        meta.theme_dirs.join("`, `"),
        manifest.len() * meta.theme_dirs.len()
    );

    let has_dark = meta.theme_dirs.contains(&"dark");
    let has_light = meta.theme_dirs.contains(&"light");
    let mut current_section = "";
    for entry in manifest {
        if entry.section != current_section {
            current_section = entry.section;
            let _ = writeln!(md, "## {current_section}\n");
            let _ = writeln!(md, "| File | View | Dark | Light | What Is Shown |");
            let _ = writeln!(md, "| :--- | :--- | :---: | :---: | :--- |");
        }
        let dark_cell = if has_dark {
            format!("[Dark](dark/{})", entry.filename)
        } else {
            "—".to_string()
        };
        let light_cell = if has_light {
            format!("[Light](light/{})", entry.filename)
        } else {
            "—".to_string()
        };
        let _ = writeln!(
            md,
            "| `{}` | **{}** | {} | {} | {} |",
            entry.filename, entry.title, dark_cell, light_cell, entry.description
        );
    }

    let readme_path = out_dir.join("README.md");
    std::fs::write(&readme_path, md)
        .map_err(|e| format!("failed writing {}: {e}", readme_path.display()))?;
    println!("Saved {}", readme_path.display());
    Ok(())
}

/// Escape serialized JSON so it can be embedded safely inside a `<script type="application/json">` tag.
fn escape_json_for_script_tag(json: &str) -> String {
    json.replace("</", r"<\/")
        .replace("<!--", r"\u003c!--")
        .replace('\u{2028}', r"\u2028")
        .replace('\u{2029}', r"\u2029")
}

/// Write a self-contained, mobile-friendly offline HTML gallery viewer (`index.html`).
pub(crate) fn write_gallery_html(
    out_dir: &Path,
    meta: &GalleryMeta<'_>,
    manifest: &[CaptureEntry],
) -> Result<(), String> {
    if !GALLERY_HTML_TEMPLATE.contains(GALLERY_DATA_PLACEHOLDER) {
        return Err(format!(
            "gallery HTML template is missing placeholder {GALLERY_DATA_PLACEHOLDER}"
        ));
    }

    let payload = GalleryData {
        resolution: format!("{}×{}", meta.capture_w, meta.capture_h),
        logical_size: format!("{:.0}×{:.0}", meta.logical_w, meta.logical_h),
        pixels_per_point: meta.pixels_per_point,
        gpu_name: meta.gpu_name,
        gpu_backend: &meta.gpu_backend,
        board_sample: meta.board_path.map(|p| p.display().to_string()),
        diff_new_sample: meta.diff_new_path.map(|p| p.display().to_string()),
        themes: meta.theme_dirs,
        entries: manifest
            .iter()
            .map(|e| GalleryEntryData {
                filename: e.filename,
                section: e.section,
                title: e.title,
                description: e.description,
            })
            .collect(),
    };

    let raw_json = serde_json::to_string(&payload)
        .map_err(|e| format!("failed serializing gallery JSON: {e}"))?;
    let safe_json = escape_json_for_script_tag(&raw_json);
    let html = GALLERY_HTML_TEMPLATE.replace(GALLERY_DATA_PLACEHOLDER, &safe_json);

    let html_path = out_dir.join("index.html");
    std::fs::write(&html_path, html)
        .map_err(|e| format!("failed writing {}: {e}", html_path.display()))?;
    println!("Saved {}", html_path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_test_dir(tag: &str) -> PathBuf {
        let id = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "gerberkit_gallery_test_{tag}_{}_{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    fn extract_embedded_json(html: &str) -> &str {
        let start_tag = r#"<script id="gallery-data" type="application/json">"#;
        let start = html
            .find(start_tag)
            .expect("gallery-data script tag present")
            + start_tag.len();
        let rest = &html[start..];
        let end = rest.find("</script>").expect("closing script tag present");
        &rest[..end]
    }

    #[test]
    fn generates_readme_and_html_for_both_themes() {
        let dir = temp_test_dir("both_themes");
        let board = Path::new("reference/samples/sample_board");
        let diff_new = Path::new("reference/samples/sample_board_new");
        let meta = GalleryMeta {
            capture_w: 2880,
            capture_h: 1800,
            logical_w: 1440.0,
            logical_h: 900.0,
            pixels_per_point: 2.0,
            gpu_name: "Test GPU",
            gpu_backend: "Vulkan".to_string(),
            board_path: Some(board),
            diff_new_path: Some(diff_new),
            theme_dirs: &["dark", "light"],
        };
        let manifest = [
            CaptureEntry {
                filename: "01_welcome.png",
                section: "Welcome & Onboarding",
                title: "Welcome Screen",
                description: "Initial landing view with recent sessions.",
            },
            CaptureEntry {
                filename: "10_cam_xray.png",
                section: "Viewport Modes",
                title: "CAM X-Ray View",
                description: "Multi-layer translucent board rendering.",
            },
        ];

        write_gallery_outputs(&dir, &meta, &manifest).expect("write gallery outputs");

        let readme = std::fs::read_to_string(dir.join("README.md")).expect("read README.md");
        assert!(readme.contains("# GerberKit UI Screenshot Gallery"));
        assert!(readme.contains("[Dark](dark/01_welcome.png)"));
        assert!(readme.contains("[Light](light/01_welcome.png)"));
        assert!(readme.contains("2 views × 2 theme(s)"));

        let html = std::fs::read_to_string(dir.join("index.html")).expect("read index.html");
        assert!(!html.contains(GALLERY_DATA_PLACEHOLDER));
        assert!(html.contains("viewport-fit=cover"));

        let embedded = extract_embedded_json(&html);
        let parsed: serde_json::Value =
            serde_json::from_str(embedded).expect("embedded JSON parses cleanly");
        assert_eq!(parsed["resolution"], "2880×1800");
        assert_eq!(parsed["logical_size"], "1440×900");
        assert_eq!(parsed["pixels_per_point"], 2.0);
        assert_eq!(parsed["gpu_name"], "Test GPU");
        assert_eq!(parsed["gpu_backend"], "Vulkan");
        assert_eq!(parsed["themes"], serde_json::json!(["dark", "light"]));

        let json_entries = parsed["entries"].as_array().expect("entries array");
        assert_eq!(json_entries.len(), 2);
        assert_eq!(json_entries[0]["filename"], "01_welcome.png");
        assert_eq!(json_entries[0]["section"], "Welcome & Onboarding");
        assert_eq!(json_entries[0]["title"], "Welcome Screen");
        assert_eq!(json_entries[1]["filename"], "10_cam_xray.png");
        assert_eq!(json_entries[1]["section"], "Viewport Modes");
        assert_eq!(json_entries[1]["title"], "CAM X-Ray View");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn generates_readme_and_html_for_single_theme() {
        let dir = temp_test_dir("single_theme");
        let meta = GalleryMeta {
            capture_w: 2880,
            capture_h: 1800,
            logical_w: 1440.0,
            logical_h: 900.0,
            pixels_per_point: 2.0,
            gpu_name: "Software Adapter",
            gpu_backend: "Dx12".to_string(),
            board_path: None,
            diff_new_path: None,
            theme_dirs: &["light"],
        };
        let manifest = [CaptureEntry {
            filename: "01_welcome.png",
            section: "Welcome",
            title: "Welcome Light Only",
            description: "Single-theme capture.",
        }];

        write_gallery_outputs(&dir, &meta, &manifest).expect("write single-theme outputs");

        let readme = std::fs::read_to_string(dir.join("README.md")).expect("read README.md");
        assert!(readme.contains(
            "| `01_welcome.png` | **Welcome Light Only** | — | [Light](light/01_welcome.png) |"
        ));

        let html = std::fs::read_to_string(dir.join("index.html")).expect("read index.html");
        let embedded = extract_embedded_json(&html);
        let parsed: serde_json::Value =
            serde_json::from_str(embedded).expect("single-theme embedded JSON parses");
        assert_eq!(parsed["themes"], serde_json::json!(["light"]));
        assert!(parsed["board_sample"].is_null());
        assert!(parsed["diff_new_sample"].is_null());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn escapes_script_tags_quotes_and_unicode_safely() {
        let dir = temp_test_dir("escaping");
        let meta = GalleryMeta {
            capture_w: 2880,
            capture_h: 1800,
            logical_w: 1440.0,
            logical_h: 900.0,
            pixels_per_point: 2.0,
            gpu_name: "GPU </script> <!-- \"quoted\" \u{2028}\u{2029} Ω",
            gpu_backend: "Metal".to_string(),
            board_path: None,
            diff_new_path: None,
            theme_dirs: &["dark"],
        };
        let manifest = [CaptureEntry {
            filename: "99_edge.png",
            section: "Edge </script> Cases",
            title: "Title with \"quotes\" & — em-dash",
            description: "Contains </script> and <!-- comment and \u{2028} line sep \u{2029} para sep.",
        }];

        write_gallery_html(&dir, &meta, &manifest).expect("write escaped html");
        let html = std::fs::read_to_string(dir.join("index.html")).expect("read index.html");
        let embedded = extract_embedded_json(&html);

        // Must never contain raw </script> or unescaped U+2028 / U+2029 inside the JSON block.
        assert!(!embedded.contains("</script>"));
        assert!(!embedded.contains("</"));
        assert!(!embedded.contains('\u{2028}'));
        assert!(!embedded.contains('\u{2029}'));
        assert!(embedded.contains(r"<\/script>"));
        assert!(embedded.contains(r"\u2028"));
        assert!(embedded.contains(r"\u2029"));

        // Must still be valid JSON that round-trips to the exact original strings.
        let parsed: serde_json::Value =
            serde_json::from_str(embedded).expect("escaped JSON must remain valid JSON");
        assert_eq!(parsed["gpu_name"], meta.gpu_name);
        assert_eq!(parsed["entries"][0]["section"], manifest[0].section);
        assert_eq!(parsed["entries"][0]["title"], manifest[0].title);
        assert_eq!(parsed["entries"][0]["description"], manifest[0].description);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
