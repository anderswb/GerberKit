//! 5-tier layer auto-classification engine (`.gbrjob` -> X2/XNC -> Allegro G04/header -> filename -> Unknown),
//! plus canonical stackup ordering and default layer display colors.

use pcb_ir::{
    CopperSide, DrawingKind, DrillLayerKind, FilePolarity, LayerDisplay, LayerRole, LayerSpan, Side,
};

use crate::allegro::{classify_allegro_g04, parse_allegro_g04_header};
use crate::gbrjob::{
    GbrJobData, match_gbrjob_file, parse_file_function_str, parse_file_polarity_str,
};
use crate::lines::normalized_lines;
use crate::{DetectedFileKind, DetectionSource};

/// Returns `true` if `bytes` appears to be a binary file (contains NUL `0x00` or
/// `> 2%` non-printable ASCII control bytes outside `\t`, `\r`, `\n`).
pub fn is_likely_binary(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(65_536)];
    if sample.is_empty() {
        return false;
    }
    let mut ctrl_count = 0usize;
    for &b in sample {
        if b == 0x00 {
            return true;
        }
        if (b < 0x20 && !matches!(b, b'\t' | b'\r' | b'\n')) || b == 0x7F {
            ctrl_count += 1;
        }
    }
    // > 2% non-printable control bytes
    ctrl_count * 50 > sample.len()
}

/// Sniff up to 64 KB of text for Gerber RS-274X / X2 / RS-274D content (`#29`).
fn sniff_gerber_content(text: &str) -> bool {
    if text.contains("%FSLA")
        || text.contains("%FSTA")
        || text.contains("%FSLI")
        || text.contains("%FSTI")
        || text.contains("%FSDA")
        || text.contains("%FSAX")
        || text.contains("%MOIN")
        || text.contains("%MOMM")
        || text.contains("%ADD")
        || text.contains("%LPD")
        || text.contains("%LPC")
        || text.contains("%AM")
        || text.contains("%TF.")
    {
        return true;
    }
    // RS-274D fallback: presence of `D01*`/`D02*`/`D03*` + `X`/`Y` coordinate digits + `*` terminators
    let has_d_op = text.contains("D01*")
        || text.contains("D02*")
        || text.contains("D03*")
        || text.contains("D1*")
        || text.contains("D2*")
        || text.contains("D3*");
    if has_d_op && text.contains('*') {
        let bytes = text.as_bytes();
        for w in bytes.windows(2) {
            if matches!(w[0], b'X' | b'Y') && (w[1].is_ascii_digit() || matches!(w[1], b'+' | b'-'))
            {
                return true;
            }
        }
    }
    false
}

/// Sniff up to 64 KB of text for Excellon / XNC drill or rout content, including
/// files with long `;` comment banners before `M48` and header-less Excellon files
/// (`T<digits>` + `X`/`Y` coords + `%`/`M30`/`G85` without Gerber terminators).
fn sniff_excellon_content(text: &str) -> Option<bool> {
    let mut has_m48_or_xnc = false;
    let mut has_tool = false;
    let mut has_xy = false;
    let mut has_excellon_marker = false;
    let mut has_rout_marker = false;
    let mut has_gerber_marker = false;

    for raw_line in normalized_lines(text) {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(stripped) = line.strip_prefix(';') {
            let after = stripped.trim_start();
            if after.starts_with("#@! TF.FileFunction") {
                has_m48_or_xnc = true;
                if after.to_ascii_uppercase().contains("ROUT") {
                    has_rout_marker = true;
                }
            }
            continue;
        }
        let code = line.split(';').next().unwrap_or("").trim();
        if code.is_empty() {
            continue;
        }
        let upper = code.to_ascii_uppercase();
        if upper.contains("%FS")
            || upper.contains("%MO")
            || upper.contains("%AD")
            || upper.contains("D01*")
            || upper.contains("D02*")
            || upper.contains("D03*")
        {
            has_gerber_marker = true;
        }
        if upper == "M48"
            || upper
                .strip_prefix("M48")
                .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_whitespace() || c == ','))
        {
            has_m48_or_xnc = true;
        }
        if upper == "%"
            || upper == "M30"
            || upper.starts_with("M30 ")
            || upper.contains("G85")
            || upper.starts_with("G87")
        {
            has_excellon_marker = true;
        }
        if upper == "M15"
            || upper == "M14"
            || upper.starts_with("G00X")
            || upper.starts_with("G00Y")
        {
            has_rout_marker = true;
        }
        if upper.starts_with('T')
            && upper.as_bytes().get(1).is_some_and(u8::is_ascii_digit)
            && !upper.ends_with('*')
        {
            has_tool = true;
        }
        if (upper.starts_with('X') || upper.starts_with('Y'))
            && upper
                .as_bytes()
                .get(1)
                .is_some_and(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b','))
            && !upper.ends_with('*')
        {
            has_xy = true;
        }
    }

    if has_gerber_marker {
        return None;
    }
    if has_m48_or_xnc || (has_tool && has_xy && has_excellon_marker) {
        Some(has_rout_marker)
    } else {
        None
    }
}

/// Identify the high-level file format from filename and leading content bytes.
pub fn detect_file_kind(relative_path: &str, bytes: &[u8]) -> DetectedFileKind {
    let lower = relative_path.to_ascii_lowercase();
    let basename = lower.rsplit('/').next().unwrap_or(&lower);

    if is_companion_param_file(basename) {
        return DetectedFileKind::CompanionParam;
    }
    if basename.ends_with(".gbrjob") {
        return DetectedFileKind::GerberJob;
    }
    if basename.ends_with(".ipc")
        || basename.ends_with(".356")
        || basename.ends_with(".d356")
        || basename.ends_with(".ipc356")
    {
        return DetectedFileKind::NetlistIpc356;
    }

    // Binary guard (`#47`): reject binary files (e.g. Altium binary `.DRL`, PDFs, images)
    // before Gerber, Excellon, and PnP auto-detection.
    if is_likely_binary(bytes) {
        return DetectedFileKind::Unknown;
    }

    // Whole-file (up to 64 KB) scan slice for content sniffing
    let scan_slice = &bytes[..bytes.len().min(65_536)];
    let scan_text = String::from_utf8_lossy(scan_slice);
    let head_text = &scan_text[..scan_text.floor_char_boundary(4096)];
    let looks_like_gerber_content = sniff_gerber_content(&scan_text);

    if basename.ends_with(".rou") {
        return DetectedFileKind::NcRout;
    }
    if basename.ends_with(".drl")
        || basename.ends_with(".drd")
        || basename.ends_with(".xln")
        || basename.ends_with(".xnc")
        || basename.ends_with(".exc")
        || basename.ends_with(".nc")
        || basename.ends_with(".cnc")
        || basename.ends_with(".tap")
    {
        // OrCAD exports Gerber drill-drawing plots with `.drd` extension (`%FS`/`%MO`/`%AD`)
        if basename.ends_with(".drd") && looks_like_gerber_content {
            return DetectedFileKind::Gerber;
        }
        // Distinguish XNC/Excellon rout files from drill files when header/name says rout
        if basename.contains("rout") {
            return DetectedFileKind::NcRout;
        }
        return DetectedFileKind::NcDrill;
    }

    // Whole-file (up to 64 KB) Excellon/Rout sniffing inside `.pho`, `.txt`, or non-Gerber files (`#28`)
    if (basename.ends_with(".pho") || !is_gerber_extension(basename))
        && let Some(is_rout) = sniff_excellon_content(&scan_text)
    {
        if basename.contains("rout") || is_rout {
            return DetectedFileKind::NcRout;
        }
        return DetectedFileKind::NcDrill;
    }

    if is_gerber_extension(basename) {
        return DetectedFileKind::Gerber;
    }

    // Content sniffing fallback for `.txt`, `.ger`, or extensionless files
    if looks_like_gerber_content {
        return DetectedFileKind::Gerber;
    }

    // Pick-and-Place centroid tables (e.g. Allegro `pnp/*.txt`, Altium `Pick Place for *.csv/*.txt`)
    let lower_text = head_text.to_ascii_lowercase();
    if basename.starts_with("pick place")
        || basename.starts_with("pick_place")
        || basename.contains("pick_and_place")
        || basename.contains("pick-and-place")
        || lower_text.contains("pick and place data")
        || lower_text.contains("altium designer pick and place")
        || (lower_text.contains("refdes") && lower_text.contains("footprint"))
        || (lower_text.contains("designator")
            && lower_text.contains("mid x")
            && lower_text.contains("mid y"))
    {
        return DetectedFileKind::PickAndPlace;
    }

    // IPC-D-356 / 356A / 356B content sniffing fallback (for `.net`, `.txt`, or extensionless files)
    if crate::ipc356::is_ipc356_content(bytes) {
        return DetectedFileKind::NetlistIpc356;
    }

    DetectedFileKind::Unknown
}

fn is_companion_param_file(basename: &str) -> bool {
    if matches!(
        basename,
        "art_param.txt"
            | "art_aper.txt"
            | "nc_param.txt"
            | "nc_tools_auto.txt"
            | "ncroutebits_auto.txt"
            | "photoplot.log"
            | "ncdrill.log"
            | "ncroute.log"
    ) || basename.starts_with("art_param.txt")
        || basename.starts_with("nc_param.txt")
        || basename.ends_with("_art_param.txt")
        || basename.ends_with("_nc_param.txt")
        || basename.ends_with("-art_param.txt")
        || basename.ends_with("-nc_param.txt")
    {
        return true;
    }
    let Some((_, ext)) = basename.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext,
        "rep" | "lst" | "apr" | "apr_lib" | "drr" | "extrep" | "ldp" | "rul" | "log"
    )
}

fn is_gerber_extension(basename: &str) -> bool {
    let Some((_, ext)) = basename.rsplit_once('.') else {
        return false;
    };
    if matches!(
        ext,
        "gbr"
            | "gbx"
            | "grb"
            | "ger"
            | "gdo"
            | "off"
            | "art"
            | "pho"
            | "gtl"
            | "gbl"
            | "gts"
            | "gbs"
            | "gto"
            | "gbo"
            | "gtp"
            | "gbp"
            | "gko"
            | "gm"
            | "gm1"
            | "gm2"
            | "gm3"
            | "gdd"
            | "gpt"
            | "gpb"
            | "cmp"
            | "sol"
            | "stc"
            | "sts"
            | "plc"
            | "pls"
            | "crc"
            | "crs"
            | "dim"
            | "oln"
            | "gml"
            | "mil"
            | "top"
            | "bot"
            | "smt"
            | "smb"
            | "sst"
            | "ssb"
            | "spt"
            | "spb"
            | "ast"
            | "asb"
    ) {
        return true;
    }
    // Altium/Protel inner copper (`.g1`..`.g99`, `.gp1`..`.gp99`, `.gl1`..`.gl99`),
    // mechanical (`.gm1`..`.gm99`), drill drawing/guide (`.gd1`..`.gd9`, `.gg1`..`.gg9`)
    for pfx in ["gp", "gl", "gm", "gd", "gg"] {
        if let Some(rest) = ext.strip_prefix(pfx)
            && !rest.is_empty()
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            return true;
        }
    }
    if let Some(rest) = ext.strip_prefix('g') {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

/// Full 5-tier classification for a geometry file.
///
/// Priority:
/// 1. `.gbrjob` `FilesAttributes`
/// 2. Gerber `%TF.FileFunction` / XNC `; #@! TF.FileFunction`
/// 3. EDA header identification comments (Allegro `G04`, Excellon `;FILE` / `;Tnn Holesize` / `;TYPE=`)
/// 4. EDA filename & extension heuristics
/// 5. `LayerRole::Unknown`
pub fn classify_file(
    relative_path: &str,
    kind: DetectedFileKind,
    bytes: &[u8],
    gbrjob: Option<&GbrJobData>,
) -> (LayerRole, FilePolarity, DetectionSource) {
    let (role, pol, src, _) = classify_file_detailed(relative_path, kind, bytes, gbrjob);
    (role, pol, src)
}

/// Detailed variant of [`classify_file`] that also returns a human-readable explanation of which
/// metadata entry, header directive, or filename rule produced the classification.
pub fn classify_file_detailed(
    relative_path: &str,
    kind: DetectedFileKind,
    bytes: &[u8],
    gbrjob: Option<&GbrJobData>,
) -> (LayerRole, FilePolarity, DetectionSource, String) {
    // Pick-and-Place files classify directly from their header/filename into Component layers
    if kind == DetectedFileKind::PickAndPlace {
        let side = crate::pnp::detect_pnp_side(relative_path, bytes);
        let layer_index = match side {
            Side::Top => 1,
            Side::Bottom => 2,
        };
        return (
            LayerRole::Component { side, layer_index },
            FilePolarity::Positive,
            DetectionSource::Filename,
            format!("Pick-and-Place centroid table ({side:?} side)"),
        );
    }

    // Tier 1: .gbrjob FilesAttributes
    if let Some(job) = gbrjob
        && let Some(attr) = match_gbrjob_file(job, relative_path)
        && let Some(role) = attr.role
    {
        let pol = attr
            .file_polarity
            .unwrap_or_else(|| default_polarity_for_role(role));
        let pol_note = if attr.file_polarity.is_some() {
            format!("{pol:?}")
        } else {
            format!("default {pol:?}")
        };
        return (
            role,
            pol,
            DetectionSource::GbrJob,
            format!(
                ".gbrjob FilesAttributes matched '{}' (polarity: {pol_note})",
                attr.path
            ),
        );
    }

    // Tier 2: Gerber %TF.FileFunction / XNC ; #@! TF.FileFunction
    match kind {
        DetectedFileKind::Gerber => {
            if let Some((role, pol)) = scan_gerber_x2_file_attrs(bytes) {
                return (
                    role,
                    pol,
                    DetectionSource::GerberX2,
                    format!("Gerber X2 %TF.FileFunction / %TF.FilePolarity ({pol:?})"),
                );
            }
        }
        DetectedFileKind::NcDrill | DetectedFileKind::NcRout => {
            if let Some((role, pol)) = scan_xnc_file_attrs(bytes) {
                return (
                    role,
                    pol,
                    DetectionSource::XncAttribute,
                    "XNC header ; #@! TF.FileFunction attribute".into(),
                );
            }
        }
        _ => {}
    }

    // Tier 3: EDA header identification comments (Allegro G04, Excellon comments)
    match kind {
        DetectedFileKind::Gerber => {
            if let Some(hdr) = parse_allegro_g04_header(bytes)
                && let Some((role, pol)) = classify_allegro_g04(&hdr)
            {
                let mut parts = Vec::new();
                if let Some(film) = &hdr.film_name {
                    parts.push(format!("Film '{film}'"));
                }
                if !hdr.layers.is_empty() {
                    let preview: Vec<&str> =
                        hdr.layers.iter().take(2).map(String::as_str).collect();
                    let more = if hdr.layers.len() > 2 {
                        format!(" (+{} more)", hdr.layers.len() - 2)
                    } else {
                        String::new()
                    };
                    parts.push(format!("Layer: {}{more}", preview.join(", ")));
                }
                if let Some(mode) = hdr.mode {
                    if matches!(role, LayerRole::SolderMask { .. }) {
                        parts.push(format!("Mode: {mode:?} -> mask polarity {pol:?}"));
                    } else {
                        parts.push(format!("Mode: {mode:?}"));
                    }
                }
                let detail = if parts.is_empty() {
                    "Allegro G04 FILE IDENTIFICATION RECORD".into()
                } else {
                    format!("Allegro G04 ({})", parts.join(" · "))
                };
                return (role, pol, DetectionSource::AllegroG04, detail);
            }
        }
        DetectedFileKind::NcDrill | DetectedFileKind::NcRout => {
            if let Some(role) = scan_excellon_header_role(bytes, kind) {
                return (
                    role,
                    FilePolarity::Positive,
                    DetectionSource::AllegroG04,
                    "Excellon header comment (;FILE / ;TYPE= / plating header)".into(),
                );
            }
        }
        _ => {}
    }

    // Tier 4 & 5: Filename heuristics -> Unknown
    let (role, pol, src) = classify_filename(relative_path, kind);
    let basename = relative_path.rsplit('/').next().unwrap_or(relative_path);
    let detail = if role == LayerRole::Unknown {
        format!("No metadata or filename pattern matched '{basename}'")
    } else {
        format!("Filename/extension heuristic matched '{basename}' (polarity: default {pol:?})")
    };
    (role, pol, src, detail)
}

/// Quick scan of the leading bytes of a Gerber file for `%TF.FileFunction` / `%TF.FilePolarity`
/// as well as KiCad's legacy `G04 #@! TF.FileFunction,...` comment-embedded X2 attributes.
pub fn scan_gerber_x2_file_attrs(bytes: &[u8]) -> Option<(LayerRole, FilePolarity)> {
    let head = &bytes[..bytes.len().min(32_768)];
    let text = String::from_utf8_lossy(head);
    let mut role: Option<LayerRole> = None;
    let mut pol: Option<FilePolarity> = None;

    for part in text.split('%') {
        for cmd in part.split('*') {
            let c = cmd.trim();
            if let Some(val) = c.strip_prefix("TF.FileFunction,") {
                if role.is_none() {
                    role = parse_file_function_str(val);
                }
            } else if let Some(val) = c.strip_prefix("TF.FilePolarity,")
                && pol.is_none()
            {
                pol = parse_file_polarity_str(val);
            } else if let Some(g04) = c.strip_prefix("G04").or_else(|| c.strip_prefix("g04")) {
                let after = g04.trim_start();
                if let Some(attr) = after.strip_prefix("#@!") {
                    let attr = attr.trim();
                    if let Some(val) = attr.strip_prefix("TF.FileFunction,") {
                        if role.is_none() {
                            role = parse_file_function_str(val);
                        }
                    } else if let Some(val) = attr.strip_prefix("TF.FilePolarity,")
                        && pol.is_none()
                    {
                        pol = parse_file_polarity_str(val);
                    }
                }
            }
        }
    }

    let role = role?;
    let pol = pol.unwrap_or_else(|| default_polarity_for_role(role));
    Some((role, pol))
}

/// Quick scan of an XNC/Excellon file for `; #@! TF.FileFunction,...` and `; #@! TF.FilePolarity,...`.
pub fn scan_xnc_file_attrs(bytes: &[u8]) -> Option<(LayerRole, FilePolarity)> {
    let head = &bytes[..bytes.len().min(32_768)];
    let text = String::from_utf8_lossy(head);
    let mut role: Option<LayerRole> = None;
    let mut pol: Option<FilePolarity> = None;

    for line in text.lines() {
        let t = line.trim();
        let Some(after_semi) = t.strip_prefix(';') else {
            continue;
        };
        let after_ws = after_semi.trim_start();
        let Some(attr) = after_ws.strip_prefix("#@!") else {
            continue;
        };
        let attr = attr.trim();
        if let Some(val) = attr.strip_prefix("TF.FileFunction,") {
            if role.is_none() {
                role = parse_file_function_str(val);
            }
        } else if let Some(val) = attr.strip_prefix("TF.FilePolarity,")
            && pol.is_none()
        {
            pol = parse_file_polarity_str(val);
        }
    }

    let role = role?;
    let pol = pol.unwrap_or(FilePolarity::Positive);
    Some((role, pol))
}

/// Scan Excellon comments for Allegro `;Tnn Holesize ... PLATED|NON_PLATED`, `;FILE : ... layers ...`,
/// or KiCad/Eagle `;TYPE=NON_PLATED`.
fn scan_excellon_header_role(bytes: &[u8], kind: DetectedFileKind) -> Option<LayerRole> {
    let head = &bytes[..bytes.len().min(16_384)];
    let text = String::from_utf8_lossy(head);
    let mut saw_plated = false;
    let mut saw_non_plated = false;
    let mut found_hint = false;

    for line in text.lines() {
        let t = line.trim();
        if t == "%" {
            break;
        }
        let Some(comment) = t.strip_prefix(';') else {
            continue;
        };
        let upper = comment.to_ascii_uppercase();
        if upper.contains("NON_PLATED") || upper.contains("NON-PLATED") || upper.contains("NPTH") {
            saw_non_plated = true;
            found_hint = true;
        } else if upper.contains("PLATED") || upper.contains("TYPE=PLATED") {
            saw_plated = true;
            found_hint = true;
        }
    }

    if !found_hint {
        return None;
    }

    let mixed_plating = saw_plated && saw_non_plated;
    let plated = !(saw_non_plated && !saw_plated);
    let drill_kind = if kind == DetectedFileKind::NcRout {
        DrillLayerKind::Rout
    } else {
        DrillLayerKind::Drill
    };
    Some(LayerRole::Drill {
        plated,
        mixed_plating,
        span: LayerSpan::ThroughHole,
        kind: drill_kind,
    })
}

/// Tier 4 fallback filename heuristic classification (used when `.gbrjob`, X2, and Allegro `G04` are absent).
pub fn classify_filename(
    relative_path: &str,
    kind: DetectedFileKind,
) -> (LayerRole, FilePolarity, DetectionSource) {
    let lower = relative_path.to_ascii_lowercase();
    let basename = lower.rsplit('/').next().unwrap_or(&lower);
    let (stem, ext) = basename.rsplit_once('.').unwrap_or((basename, ""));

    if matches!(kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout) {
        let drill_kind = if kind == DetectedFileKind::NcRout || basename.contains("rout") {
            DrillLayerKind::Rout
        } else {
            DrillLayerKind::Drill
        };
        let explicitly_non_plated = basename.contains("npth")
            || basename.contains("-np.")
            || basename.contains("_np.")
            || basename.contains("non_plated")
            || basename.contains("non-plated");
        let explicitly_plated =
            !explicitly_non_plated && (basename.contains("pth") || basename.contains("plated"));
        let plated = if drill_kind == DrillLayerKind::Rout {
            explicitly_plated
        } else {
            !explicitly_non_plated
        };
        let span = parse_drill_span(stem).unwrap_or(LayerSpan::ThroughHole);
        return (
            LayerRole::Drill {
                plated,
                mixed_plating: false,
                span,
                kind: drill_kind,
            },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    // Gerber-format drill drawing (`.drd` when classified as Gerber rather than Excellon)
    if ext == "drd" && kind == DetectedFileKind::Gerber {
        return (
            LayerRole::Drawing(DrawingKind::DrillMap),
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    // Altium drill drawings/guides (`.gd1`..`.gd9`, `.gg1`..`.gg9`, `.gdd`)
    if ext == "gdd"
        || (ext.starts_with("gd") && ext[2..].bytes().all(|b| b.is_ascii_digit()) && ext.len() > 2)
        || (ext.starts_with("gg") && ext[2..].bytes().all(|b| b.is_ascii_digit()) && ext.len() > 2)
    {
        return (
            LayerRole::Drawing(DrawingKind::DrillMap),
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    // Altium secondary mechanical layers (`.gm`, `.gm2`..`.gm32`)
    if ext == "gm"
        || (ext.starts_with("gm")
            && ext.len() > 2
            && ext[2..].bytes().all(|b| b.is_ascii_digit())
            && ext != "gm1")
    {
        return (
            LayerRole::Drawing(DrawingKind::Mechanical),
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    // Altium Pad Master layers (`.gpt`, `.gpb`)
    if matches!(ext, "gpt" | "gpb") {
        return (
            LayerRole::Drawing(DrawingKind::Other),
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    // Mechanical / factory info drawings (must precede copper heuristics so e.g. Z-CTRL_*_L01
    // or Masterdrawing are never mistaken for copper or board outline)
    if lower.contains("z-ctrl")
        || lower.contains("zctrl")
        || basename.contains("impedance")
        || basename.contains("masterdrawing")
        || basename.contains("master_drawing")
        || basename.contains("stackup")
        || basename.contains("mech")
    {
        return (
            LayerRole::Drawing(DrawingKind::Mechanical),
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    // Drill map / drill drawing (must precede copper heuristics for e.g. `dd.pho`, `dd001024.pho`)
    if stem == "dd"
        || (stem.starts_with("dd")
            && stem.len() >= 4
            && stem[2..].bytes().all(|b| b.is_ascii_digit()))
        || basename.contains("nclegend")
        || basename.contains("drillmap")
        || basename.contains("drill_map")
        || basename.contains("drilldrawing")
        || basename.contains("drill_drawing")
        || basename.contains("drill-drawing")
        || basename.contains("drillchart")
        || basename.contains("drill_chart")
    {
        return (
            LayerRole::Drawing(DrawingKind::DrillMap),
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    // PADS default numeric photoplot layer codes:
    // 21=SolderMask Top, 28=SolderMask Bottom, 26=Silkscreen Top, 29=Silkscreen Bottom,
    // 23=Paste Top, 22=Paste Bottom (e.g. `sm001021.pho`, `sm0121.pho`, `sst001026.pho`, `smd001023.pho`)
    if ext == "pho" {
        if let Some(rest) = stem.strip_prefix("sm")
            && rest.len() >= 4
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            if rest.ends_with("21") {
                return (
                    LayerRole::SolderMask {
                        side: Side::Top,
                        index: 1,
                    },
                    FilePolarity::Negative,
                    DetectionSource::Filename,
                );
            }
            if rest.ends_with("28") {
                return (
                    LayerRole::SolderMask {
                        side: Side::Bottom,
                        index: 1,
                    },
                    FilePolarity::Negative,
                    DetectionSource::Filename,
                );
            }
        }
        if let Some(rest) = stem.strip_prefix("smd")
            && rest.len() >= 4
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            if rest.ends_with("23") {
                return (
                    LayerRole::Paste { side: Side::Top },
                    FilePolarity::Positive,
                    DetectionSource::Filename,
                );
            }
            if rest.ends_with("22") {
                return (
                    LayerRole::Paste { side: Side::Bottom },
                    FilePolarity::Positive,
                    DetectionSource::Filename,
                );
            }
        }
        if let Some(rest) = stem
            .strip_prefix("sst")
            .or_else(|| stem.strip_prefix("ssb"))
            && rest.len() >= 4
            && rest.bytes().all(|b| b.is_ascii_digit())
        {
            if rest.ends_with("26") {
                return (
                    LayerRole::Silkscreen {
                        side: Side::Top,
                        index: 1,
                    },
                    FilePolarity::Positive,
                    DetectionSource::Filename,
                );
            }
            if rest.ends_with("29") {
                return (
                    LayerRole::Silkscreen {
                        side: Side::Bottom,
                        index: 1,
                    },
                    FilePolarity::Positive,
                    DetectionSource::Filename,
                );
            }
        }
    }

    // Copper Top
    if matches!(ext, "gtl" | "cmp" | "top")
        || matches!(
            stem,
            "top"
                | "l1"
                | "l01"
                | "lay1"
                | "lay01"
                | "layer1"
                | "layer01"
                | "layer_1"
                | "layer-1"
                | "metal-01"
                | "metal_01"
                | "metal01"
                | "metal1"
                | "art01"
                | "art001"
                | "comp"
                | "primary"
        )
        || basename.contains("f_cu")
        || basename.contains("f.cu")
        || basename.contains("copper_top")
        || basename.contains("copper-top")
        || basename.contains("_01_top")
        || basename.ends_with(".front.gbr")
        || basename.ends_with("_top.art")
        || basename.ends_with("_top.gbr")
        || basename.ends_with("_top.pho")
        || basename.ends_with("-top.pho")
        || basename.ends_with("-l1.pho")
        || basename.ends_with("_l1.pho")
        || (ext == "pho"
            && stem.ends_with("-1")
            && !stem.contains("mask")
            && !stem.contains("silk")
            && !stem.contains("paste")
            && !stem.contains("stencil"))
    {
        return (
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    // Copper Bottom
    if matches!(ext, "gbl" | "sol" | "bot")
        || matches!(stem, "bottom" | "bot" | "sold" | "solder" | "secondary")
        || basename.contains("b_cu")
        || basename.contains("b.cu")
        || basename.contains("copper_bot")
        || basename.contains("copper-bot")
        || basename.ends_with(".back.gbr")
        || basename.contains("_bottom.art")
        || basename.contains("_bottom.gbr")
        || basename.contains("_bottom.pho")
        || basename.contains("-bottom.pho")
        || basename.contains("_bot.art")
        || basename.contains("_bot.pho")
        || basename.contains("-bot.pho")
    {
        return (
            LayerRole::Copper {
                index: 99,
                side: CopperSide::Bottom,
                kind: None,
            },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    // Inner Copper (.g1..gN, .gp1..gpN, .gl1..glN, in1_cu, L2..LN, lay2..layN, layer2..N, metal-02..N, art02..N)
    if let Some((idx, copper_kind)) = parse_inner_copper_index(stem, basename, ext) {
        return (
            LayerRole::Copper {
                index: idx,
                side: CopperSide::Inner,
                kind: copper_kind,
            },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    // Solder Mask
    if matches!(ext, "gts" | "stc" | "smt")
        || matches!(
            stem,
            "tm" | "smtop"
                | "sm_top"
                | "sm-top"
                | "smt"
                | "psm"
                | "tsm"
                | "sm1"
                | "sm01"
                | "sm001"
                | "topmask"
                | "top_mask"
                | "top-mask"
                | "soldermask-01"
                | "soldermask_01"
                | "soldermask1"
                | "soldermask01"
                | "sm-ns"
                | "sm_ns"
        )
        || basename.contains("soldermask_top")
        || basename.contains("soldermask-top")
        || basename.contains("soldermasktop")
        || basename.contains("f_mask")
        || basename.contains("f.mask")
        || basename.contains("solder_mask_top")
        || basename.contains("mask_top")
        || basename.contains("-smtop.")
        || basename.contains("_smtop.")
        || basename.ends_with("-tm.pho")
        || basename.ends_with("_tm.pho")
    {
        return (
            LayerRole::SolderMask {
                side: Side::Top,
                index: 1,
            },
            FilePolarity::Negative,
            DetectionSource::Filename,
        );
    }
    if matches!(ext, "gbs" | "sts" | "smb")
        || matches!(
            stem,
            "bm" | "smbot"
                | "smbottom"
                | "sm_bot"
                | "sm-bot"
                | "sm_bottom"
                | "sm-bottom"
                | "smb"
                | "ssm"
                | "bsm"
                | "sm2"
                | "sm02"
                | "sm002"
                | "botmask"
                | "bot_mask"
                | "bot-mask"
                | "bottommask"
                | "soldermask-02"
                | "soldermask_02"
                | "soldermask2"
                | "soldermask02"
                | "sm-fs"
                | "sm_fs"
        )
        || basename.contains("soldermask_bot")
        || basename.contains("soldermask-bot")
        || basename.contains("soldermaskbot")
        || basename.contains("b_mask")
        || basename.contains("b.mask")
        || basename.contains("solder_mask_bot")
        || basename.contains("mask_bot")
        || basename.contains("-smbot")
        || basename.contains("_smbot")
        || basename.ends_with("-bm.pho")
        || basename.ends_with("_bm.pho")
    {
        return (
            LayerRole::SolderMask {
                side: Side::Bottom,
                index: 1,
            },
            FilePolarity::Negative,
            DetectionSource::Filename,
        );
    }

    // Silkscreen / Legend
    if matches!(ext, "gto" | "plc" | "sst")
        || matches!(
            stem,
            "ts" | "sstop"
                | "ss_top"
                | "ss-top"
                | "sst"
                | "pss"
                | "tss"
                | "ss1"
                | "ss01"
                | "ss001"
                | "topsilk"
                | "top_silk"
                | "top-silk"
                | "silkscreen-01"
                | "silkscreen_01"
                | "silkscreen1"
                | "silkscreen01"
                | "slk-ns"
                | "slk_ns"
        )
        || basename.contains("silkscreen_top")
        || basename.contains("silkscreen-top")
        || basename.contains("silkscreentop")
        || basename.contains("silktop")
        || basename.contains("f_silks")
        || basename.contains("f.silks")
        || basename.contains("silk_top")
        || basename.contains("legend_top")
        || basename.contains("-sstop.")
        || basename.contains("_sstop.")
        || basename.ends_with("-ts.pho")
        || basename.ends_with("_ts.pho")
    {
        return (
            LayerRole::Silkscreen {
                side: Side::Top,
                index: 1,
            },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }
    if matches!(ext, "gbo" | "pls" | "ssb")
        || matches!(
            stem,
            "bs" | "ssbot"
                | "ssbottom"
                | "ss_bot"
                | "ss-bot"
                | "ss_bottom"
                | "ss-bottom"
                | "ssb"
                | "sss"
                | "bss"
                | "ss2"
                | "ss02"
                | "ss002"
                | "botsilk"
                | "bot_silk"
                | "bot-silk"
                | "bottomsilk"
                | "silkscreen-02"
                | "silkscreen_02"
                | "silkscreen2"
                | "silkscreen02"
                | "slk-fs"
                | "slk_fs"
        )
        || basename.contains("silkscreen_bot")
        || basename.contains("silkscreen-bot")
        || basename.contains("silkscreenbot")
        || basename.contains("silkbot")
        || basename.contains("b_silks")
        || basename.contains("b.silks")
        || basename.contains("silk_bot")
        || basename.contains("legend_bot")
        || basename.contains("-ssbot")
        || basename.contains("_ssbot")
        || basename.ends_with("-bs.pho")
        || basename.ends_with("_bs.pho")
    {
        return (
            LayerRole::Silkscreen {
                side: Side::Bottom,
                index: 1,
            },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    // Paste
    if matches!(ext, "gtp" | "crc" | "spt")
        || matches!(
            stem,
            "tp" | "pmtop"
                | "pm_top"
                | "pm-top"
                | "spt"
                | "pst"
                | "sp1"
                | "sp01"
                | "pm1"
                | "pm01"
                | "toppaste"
                | "top_paste"
                | "top-paste"
                | "pastemask-01"
                | "pastemask_01"
                | "pastemask1"
                | "pastemask01"
                | "stencil-01"
                | "stencil_01"
                | "stencil1"
        )
        || basename.contains("paste_top")
        || basename.contains("paste-top")
        || basename.contains("pastemasktop")
        || basename.contains("f_paste")
        || basename.contains("f.paste")
        || basename.contains("solderpaste_top")
        || basename.contains("-pmtop.")
        || basename.contains("_pmtop.")
        || basename.ends_with("-tp.pho")
        || basename.ends_with("_tp.pho")
    {
        return (
            LayerRole::Paste { side: Side::Top },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }
    if matches!(ext, "gbp" | "crs" | "spb")
        || matches!(
            stem,
            "bp" | "pmbot"
                | "pmbottom"
                | "pm_bot"
                | "pm-bot"
                | "pm_bottom"
                | "pm-bottom"
                | "spb"
                | "sp2"
                | "sp02"
                | "pm2"
                | "pm02"
                | "botpaste"
                | "bot_paste"
                | "bot-paste"
                | "bottompaste"
                | "pastemask-02"
                | "pastemask_02"
                | "pastemask2"
                | "pastemask02"
                | "stencil-02"
                | "stencil_02"
                | "stencil2"
        )
        || basename.contains("paste_bot")
        || basename.contains("paste-bot")
        || basename.contains("pastemaskbot")
        || basename.contains("b_paste")
        || basename.contains("b.paste")
        || basename.contains("solderpaste_bot")
        || basename.contains("-pmbot")
        || basename.contains("_pmbot")
        || basename.ends_with("-bp.pho")
        || basename.ends_with("_bp.pho")
    {
        return (
            LayerRole::Paste { side: Side::Bottom },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    // Outline / Profile
    if matches!(ext, "gko" | "gm1" | "dim" | "oln" | "gml" | "mil")
        || stem == "dimension"
        || basename.contains("outline")
        || basename.contains("edge_cuts")
        || basename.contains("edge.cuts")
        || basename.contains("profile")
        || basename.contains("board_outline")
    {
        return (
            LayerRole::Outline { edge_plated: false },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    // Drawings (Assembly, Fabrication)
    if matches!(ext, "ast" | "asb")
        || basename.contains("assembly")
        || basename.contains("assy")
        || basename.contains("assm")
        || basename.contains("f_fab")
        || basename.contains("b_fab")
    {
        return (
            LayerRole::Drawing(DrawingKind::Assembly),
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }
    if basename.contains("fab") {
        return (
            LayerRole::Drawing(DrawingKind::Fabrication),
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    (
        LayerRole::Unknown,
        FilePolarity::Positive,
        DetectionSource::Filename,
    )
}

fn parse_drill_span(stem: &str) -> Option<LayerSpan> {
    let is_blind = stem.contains("blind");
    let is_buried = stem.contains("buried");
    if !is_blind && !is_buried {
        return None;
    }
    // Look for `<from>-<to>` or `<from>_<to>` pair of small layer numbers
    let bytes = stem.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i].is_ascii_digit() {
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j < bytes.len() && (bytes[j] == b'-' || bytes[j] == b'_') {
                let k_start = j + 1;
                let mut k = k_start;
                while k < bytes.len() && bytes[k].is_ascii_digit() {
                    k += 1;
                }
                if k > k_start {
                    let from: u16 = stem[i..j].parse().ok()?;
                    let to: u16 = stem[k_start..k].parse().ok()?;
                    if from >= 1 && to > from && to <= 64 {
                        return Some(if is_blind {
                            LayerSpan::Blind { from, to }
                        } else {
                            LayerSpan::Buried { from, to }
                        });
                    }
                }
            }
        }
    }
    None
}

fn parse_inner_copper_index(
    stem: &str,
    basename: &str,
    ext: &str,
) -> Option<(u16, Option<pcb_ir::CopperKind>)> {
    if let Some(rest) = ext
        .strip_prefix("gp")
        .or_else(|| ext.strip_prefix("gl"))
        .or_else(|| ext.strip_prefix('g'))
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        let n: u16 = rest.parse().ok()?;
        let kind = if ext.starts_with("gp") {
            Some(pcb_ir::CopperKind::Plane)
        } else {
            None
        };
        // Protel .g1 is inner layer 2 (L2), .gl2 is L2
        return Some((if ext.starts_with("gl") { n } else { n + 1 }, kind));
    }
    if let Some(pos) = basename.find("in").or_else(|| basename.find("ln")) {
        let after = &basename[pos + 2..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && (basename.contains("_cu") || basename.contains(".cu")) {
            let n: u16 = digits.parse().ok()?;
            return Some((n + 1, None));
        }
    }
    // gEDA PCB inner copper layers (`*.group1.gbr`, `*.group2.gbr`)
    if let Some(pos) = stem.rfind(".group") {
        let rest = &stem[pos + 6..];
        if !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) {
            let n: u16 = rest.parse().ok()?;
            if (1..=32).contains(&n) {
                return Some((n + 1, None));
            }
        }
    }
    // PADS / generic numbered copper stems: `l2`, `l02`, `lay2`, `layer2`, `layer_2`, `metal-02`, `art02`, `art002`, `lyr2`
    let tail = stem.rsplit(['-', '_']).next().unwrap_or(stem);
    for candidate in [stem, tail] {
        for pfx in [
            "layer-", "layer_", "layer", "metal-", "metal_", "metal", "lay", "lyr", "art", "l",
        ] {
            if let Some(rest) = candidate.strip_prefix(pfx)
                && !rest.is_empty()
                && rest.bytes().all(|b| b.is_ascii_digit())
            {
                let n: u16 = rest.parse().ok()?;
                if (2..=64).contains(&n) {
                    return Some((n, None));
                }
            }
        }
    }
    // Linear Tech / PADS `<board>-2.pho` .. `<board>-16.pho` (e.g. `DC1900A3-2.PHO`)
    if ext == "pho"
        && let Some((prefix, num)) = stem.rsplit_once('-')
        && !prefix.is_empty()
        && !prefix.contains("mask")
        && !prefix.contains("silk")
        && !prefix.contains("paste")
        && !prefix.contains("stencil")
        && !prefix.contains("sm")
        && !prefix.contains("ss")
        && !prefix.contains("pm")
        && !prefix.chars().all(|c| c.is_ascii_digit() || c == '-')
        && !num.is_empty()
        && num.len() <= 2
        && num.bytes().all(|b| b.is_ascii_digit())
    {
        let n: u16 = num.parse().ok()?;
        if (2..=32).contains(&n) {
            return Some((n, None));
        }
    }
    None
}

pub fn default_polarity_for_role(role: LayerRole) -> FilePolarity {
    match role {
        LayerRole::SolderMask { .. } => FilePolarity::Negative,
        _ => FilePolarity::Positive,
    }
}

/// Canonical stackup sort key (top-to-bottom):
/// Drill/Rout -> Outline -> Top Component/Silk/Paste/Mask -> Copper L1..LN ->
/// Bottom Mask/Paste/Silk/Component -> VScore -> Drawings -> Unknown.
pub fn stackup_sort_key(role: LayerRole) -> (u8, u16, u8) {
    match role {
        LayerRole::Drill { plated, kind, .. } => {
            let k = match kind {
                DrillLayerKind::Drill => 0,
                DrillLayerKind::Mixed => 1,
                DrillLayerKind::Rout => 2,
            };
            (0, if plated { 0 } else { 1 }, k)
        }
        LayerRole::Outline { .. } => (1, 0, 0),
        LayerRole::Cutout => (1, 1, 0),
        LayerRole::KeepOut => (1, 2, 0),
        LayerRole::Component {
            side: Side::Top,
            layer_index,
        } => (2, layer_index, 0),
        LayerRole::Silkscreen {
            side: Side::Top,
            index,
        } => (3, 0, index),
        LayerRole::Paste { side: Side::Top } => (4, 0, 0),
        LayerRole::SolderMask {
            side: Side::Top,
            index,
        } => (5, 0, index),
        LayerRole::Copper { index, side, .. } => {
            let sub = match side {
                CopperSide::Top => 0,
                CopperSide::Inner => index,
                CopperSide::Bottom => 10_000 + index,
            };
            (6, sub, 0)
        }
        LayerRole::SolderMask {
            side: Side::Bottom,
            index,
        } => (7, 0, index),
        LayerRole::Paste { side: Side::Bottom } => (8, 0, 0),
        LayerRole::Silkscreen {
            side: Side::Bottom,
            index,
        } => (9, 0, index),
        LayerRole::Component {
            side: Side::Bottom,
            layer_index,
        } => (10, layer_index, 0),
        LayerRole::VScore { .. } => (11, 0, 0),
        LayerRole::Drawing(kind) => {
            let sub = match kind {
                DrawingKind::Assembly => 0,
                DrawingKind::DrillMap => 1,
                DrawingKind::Fabrication => 2,
                DrawingKind::Mechanical => 3,
                DrawingKind::Array => 4,
                DrawingKind::Other => 5,
            };
            (12, sub, 0)
        }
        LayerRole::Unknown => (13, 0, 0),
    }
}

/// Default visual color and opacity for each [`LayerRole`].
pub fn default_display_for_role(role: LayerRole) -> LayerDisplay {
    let (rgb, opacity) = match role {
        LayerRole::Copper {
            side: CopperSide::Top,
            ..
        } => ([224, 82, 72], 0.85), // Warm red
        LayerRole::Copper {
            side: CopperSide::Bottom,
            ..
        } => ([72, 138, 224], 0.85), // Cool blue
        LayerRole::Copper {
            side: CopperSide::Inner,
            index,
            ..
        } => {
            const INNER_PALETTE: [[u8; 3]; 6] = [
                [214, 162, 54],  // Gold
                [92, 184, 132],  // Emerald
                [178, 108, 214], // Violet
                [214, 122, 64],  // Amber
                [76, 184, 196],  // Cyan
                [196, 108, 148], // Rose
            ];
            (INNER_PALETTE[(index as usize) % INNER_PALETTE.len()], 0.80)
        }
        LayerRole::SolderMask {
            side: Side::Top, ..
        } => ([140, 88, 188], 0.55),
        LayerRole::SolderMask {
            side: Side::Bottom, ..
        } => ([88, 168, 138], 0.55),
        LayerRole::Silkscreen {
            side: Side::Top, ..
        } => ([238, 232, 178], 0.90),
        LayerRole::Silkscreen {
            side: Side::Bottom, ..
        } => ([180, 214, 232], 0.85),
        LayerRole::Paste { side: Side::Top } => ([196, 196, 204], 0.65),
        LayerRole::Paste { side: Side::Bottom } => ([152, 162, 176], 0.65),
        LayerRole::Outline { .. } => ([242, 212, 68], 1.0),
        LayerRole::Cutout => ([230, 150, 60], 0.95),
        LayerRole::KeepOut => ([200, 95, 160], 0.75),
        LayerRole::Drill { plated: true, .. } => ([240, 240, 244], 0.95),
        LayerRole::Drill { plated: false, .. } => ([240, 160, 68], 0.95),
        LayerRole::Component { .. } => ([116, 206, 228], 0.75),
        LayerRole::VScore { .. } => ([242, 132, 196], 0.85),
        LayerRole::Drawing(_) => ([142, 152, 166], 0.55),
        LayerRole::Unknown => ([170, 170, 170], 0.75),
    };
    LayerDisplay {
        color_rgb: rgb,
        opacity,
        visible: !matches!(role, LayerRole::Drawing(_)),
        render_mask_film: false,
        inverted: false,
    }
}
