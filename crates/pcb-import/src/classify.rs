//! 5-tier layer auto-classification engine (`.gbrjob` -> X2/XNC -> Allegro G04/header -> filename -> Unknown),
//! plus canonical stackup ordering and default layer display colors.

use pcb_ir::{
    CopperSide, DrawingKind, DrillLayerKind, FilePolarity, LayerDisplay, LayerRole, LayerSpan, Side,
};

use crate::allegro::{classify_allegro_g04, parse_allegro_g04_header};
use crate::gbrjob::{
    GbrJobData, match_gbrjob_file, parse_file_function_str, parse_file_polarity_str,
};
use crate::{DetectedFileKind, DetectionSource};

/// Identify the high-level file format from filename and leading content bytes.
pub fn detect_file_kind(relative_path: &str, bytes: &[u8]) -> DetectedFileKind {
    let lower = relative_path.to_ascii_lowercase();
    let basename = lower.rsplit('/').next().unwrap_or(&lower);

    if matches!(
        basename,
        "art_param.txt" | "nc_param.txt" | "nc_tools_auto.txt" | "ncroutebits_auto.txt"
    ) {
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
    if basename.ends_with(".rou") {
        return DetectedFileKind::NcRout;
    }
    if basename.ends_with(".drl") || basename.ends_with(".xln") || basename.ends_with(".xnc") {
        // Distinguish XNC/Excellon rout files from drill files when header/name says rout
        if basename.contains("rout") {
            return DetectedFileKind::NcRout;
        }
        return DetectedFileKind::NcDrill;
    }
    if is_gerber_extension(basename) {
        return DetectedFileKind::Gerber;
    }

    // Content sniffing fallback for `.txt`, `.pho`, `.ger`, or extensionless files
    let head = &bytes[..bytes.len().min(4096)];
    let text = String::from_utf8_lossy(head);
    if text.contains("%FSLA")
        || text.contains("%FSTA")
        || text.contains("%MOIN")
        || text.contains("%MOMM")
        || text.contains("%ADD")
        || text.contains("%TF.")
    {
        return DetectedFileKind::Gerber;
    }
    if text.lines().take(20).any(|l| {
        let t = l.trim();
        t == "M48" || t.starts_with("M48;") || t.starts_with("; #@! TF.FileFunction")
    }) {
        if basename.contains("rout") || text.contains("M15") {
            return DetectedFileKind::NcRout;
        }
        return DetectedFileKind::NcDrill;
    }

    // Pick-and-Place centroid tables (e.g. Allegro `pnp/*.txt`)
    let lower_text = text.to_ascii_lowercase();
    if lower_text.contains("pick and place data")
        || (lower_text.contains("refdes") && lower_text.contains("footprint"))
    {
        return DetectedFileKind::PickAndPlace;
    }

    // IPC-D-356 / 356A / 356B content sniffing fallback (for `.net`, `.txt`, or extensionless files)
    if crate::ipc356::is_ipc356_content(bytes) {
        return DetectedFileKind::NetlistIpc356;
    }

    DetectedFileKind::Unknown
}

fn is_gerber_extension(basename: &str) -> bool {
    let Some((_, ext)) = basename.rsplit_once('.') else {
        return false;
    };
    if matches!(
        ext,
        "gbr"
            | "ger"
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
    ) {
        return true;
    }
    // Altium/Protel inner copper layers `.g1`..`.g99`, `.gp1`..`.gp99`, `.gl1`..`.gl99`
    if let Some(rest) = ext.strip_prefix("gp").or_else(|| ext.strip_prefix("gl")) {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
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
        );
    }

    // Tier 1: .gbrjob FilesAttributes
    if let Some(job) = gbrjob
        && let Some(attr) = match_gbrjob_file(job, relative_path)
        && let Some(role) = attr.role
    {
        let pol = attr.file_polarity.unwrap_or_else(|| default_polarity_for_role(role));
        return (role, pol, DetectionSource::GbrJob);
    }

    // Tier 2: Gerber %TF.FileFunction / XNC ; #@! TF.FileFunction
    match kind {
        DetectedFileKind::Gerber => {
            if let Some((role, pol)) = scan_gerber_x2_file_attrs(bytes) {
                return (role, pol, DetectionSource::GerberX2);
            }
        }
        DetectedFileKind::NcDrill | DetectedFileKind::NcRout => {
            if let Some((role, pol)) = scan_xnc_file_attrs(bytes) {
                return (role, pol, DetectionSource::XncAttribute);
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
                return (role, pol, DetectionSource::AllegroG04);
            }
        }
        DetectedFileKind::NcDrill | DetectedFileKind::NcRout => {
            if let Some(role) = scan_excellon_header_role(bytes, kind) {
                return (role, FilePolarity::Positive, DetectionSource::AllegroG04);
            }
        }
        _ => {}
    }

    // Tier 4 & 5: Filename heuristics -> Unknown
    classify_filename(relative_path, kind)
}

/// Quick scan of the leading bytes of a Gerber file for `%TF.FileFunction` and `%TF.FilePolarity`.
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

    let plated = !(saw_non_plated && !saw_plated);
    let drill_kind = if kind == DetectedFileKind::NcRout {
        DrillLayerKind::Rout
    } else {
        DrillLayerKind::Drill
    };
    Some(LayerRole::Drill {
        plated,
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
    let ext = basename.rsplit_once('.').map(|(_, e)| e).unwrap_or("");

    if matches!(kind, DetectedFileKind::NcDrill | DetectedFileKind::NcRout) {
        let plated = !(basename.contains("npth")
            || basename.contains("-np.")
            || basename.contains("_np.")
            || basename.contains("non_plated")
            || basename.contains("non-plated"));
        let drill_kind = if kind == DetectedFileKind::NcRout || basename.contains("rout") {
            DrillLayerKind::Rout
        } else {
            DrillLayerKind::Drill
        };
        return (
            LayerRole::Drill {
                plated,
                span: LayerSpan::ThroughHole,
                kind: drill_kind,
            },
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

    // Copper Top
    if matches!(ext, "gtl" | "cmp")
        || basename.contains("f_cu")
        || basename.contains("f.cu")
        || basename.contains("copper_top")
        || basename.contains("copper-top")
        || basename.contains("_01_top")
        || basename.ends_with("_top.art")
        || basename.ends_with("_top.gbr")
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
    if matches!(ext, "gbl" | "sol")
        || basename.contains("b_cu")
        || basename.contains("b.cu")
        || basename.contains("copper_bot")
        || basename.contains("copper-bot")
        || basename.contains("_bottom.art")
        || basename.contains("_bottom.gbr")
        || basename.contains("_bot.art")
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

    // Inner Copper (.g1..gN, .gp1..gpN, .gl1..glN, in1_cu, etc.)
    if let Some(idx) = parse_inner_copper_index(basename, ext) {
        return (
            LayerRole::Copper {
                index: idx,
                side: CopperSide::Inner,
                kind: None,
            },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    // Solder Mask
    if matches!(ext, "gts" | "stc")
        || basename.contains("soldermask_top")
        || basename.contains("soldermask-top")
        || basename.contains("f_mask")
        || basename.contains("f.mask")
        || basename.contains("solder_mask_top")
        || basename.contains("mask_top")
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
    if matches!(ext, "gbs" | "sts")
        || basename.contains("soldermask_bot")
        || basename.contains("soldermask-bot")
        || basename.contains("b_mask")
        || basename.contains("b.mask")
        || basename.contains("solder_mask_bot")
        || basename.contains("mask_bot")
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
    if matches!(ext, "gto" | "plc")
        || basename.contains("silkscreen_top")
        || basename.contains("silkscreen-top")
        || basename.contains("f_silks")
        || basename.contains("f.silks")
        || basename.contains("silk_top")
        || basename.contains("legend_top")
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
    if matches!(ext, "gbo" | "pls")
        || basename.contains("silkscreen_bot")
        || basename.contains("silkscreen-bot")
        || basename.contains("b_silks")
        || basename.contains("b.silks")
        || basename.contains("silk_bot")
        || basename.contains("legend_bot")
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
    if matches!(ext, "gtp" | "crc")
        || basename.contains("paste_top")
        || basename.contains("paste-top")
        || basename.contains("f_paste")
        || basename.contains("f.paste")
        || basename.contains("solderpaste_top")
    {
        return (
            LayerRole::Paste { side: Side::Top },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }
    if matches!(ext, "gbp" | "crs")
        || basename.contains("paste_bot")
        || basename.contains("paste-bot")
        || basename.contains("b_paste")
        || basename.contains("b.paste")
        || basename.contains("solderpaste_bot")
    {
        return (
            LayerRole::Paste { side: Side::Bottom },
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }

    // Outline / Profile
    if matches!(ext, "gko" | "gm1" | "dim" | "oln")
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

    // Drawings (Assembly, DrillMap, Fabrication)
    if basename.contains("assembly") || basename.contains("f_fab") || basename.contains("b_fab") {
        return (
            LayerRole::Drawing(DrawingKind::Assembly),
            FilePolarity::Positive,
            DetectionSource::Filename,
        );
    }
    if basename.contains("nclegend") || basename.contains("drillmap") || basename.contains("drill_map")
    {
        return (
            LayerRole::Drawing(DrawingKind::DrillMap),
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

fn parse_inner_copper_index(basename: &str, ext: &str) -> Option<u16> {
    if let Some(rest) = ext
        .strip_prefix("gp")
        .or_else(|| ext.strip_prefix("gl"))
        .or_else(|| ext.strip_prefix('g'))
        && !rest.is_empty()
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        let n: u16 = rest.parse().ok()?;
        // Protel .g1 is inner layer 2 (L2), .gl2 is L2
        return Some(if ext.starts_with("gl") { n } else { n + 1 });
    }
    if let Some(pos) = basename.find("in") {
        let after = &basename[pos + 2..];
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() && (basename.contains("_cu") || basename.contains(".cu")) {
            let n: u16 = digits.parse().ok()?;
            return Some(n + 1);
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
        LayerRole::SolderMask { side: Side::Top, .. } => ([140, 88, 188], 0.55),
        LayerRole::SolderMask {
            side: Side::Bottom, ..
        } => ([88, 168, 138], 0.55),
        LayerRole::Silkscreen { side: Side::Top, .. } => ([238, 232, 178], 0.90),
        LayerRole::Silkscreen {
            side: Side::Bottom, ..
        } => ([180, 214, 232], 0.85),
        LayerRole::Paste { side: Side::Top } => ([196, 196, 204], 0.65),
        LayerRole::Paste { side: Side::Bottom } => ([152, 162, 176], 0.65),
        LayerRole::Outline { .. } => ([242, 212, 68], 1.0),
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
    }
}
