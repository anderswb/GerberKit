//! Deterministic Old (Rev A) <-> New (Rev B) layer pairing and Import Dialog link suggestions.

use std::collections::{HashMap, HashSet};

use pcb_ir::{Board, CopperSide, DrawingKind, Layer, LayerRole, Side};
use serde::{Deserialize, Serialize};

/// Pairing relationship between Old (Rev A) and New (Rev B) layers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LayerPairKind {
    Matched { rev_a: usize, rev_b: usize },
    OnlyInA { rev_a: usize },
    OnlyInB { rev_b: usize },
}

/// How a [`LayerPair`] was determined.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MatchConfidence {
    ExactRole,
    FilenameHeuristic,
    ManualOverride,
    Unmatched,
}

/// Paired (or unmatched) stackup entry comparing Old (`rev_a`) and New (`rev_b`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayerPair {
    pub id: usize,
    pub kind: LayerPairKind,
    pub confidence: MatchConfidence,
    /// Human-readable display label (e.g., "Top Copper", "Drill (PTH)").
    pub label: String,
    /// True if Rev A and Rev B disagree on `file_polarity` or `image_polarity`.
    pub polarity_changed: bool,
}

/// Minimal descriptor for a staged incoming file used to pre-populate Import Dialog links.
#[derive(Debug, Clone)]
pub struct StagedLinkCandidate<'a> {
    pub filename: &'a str,
    pub role: LayerRole,
}

/// Canonical role key used for exact-role matching (ignoring `CopperKind` differences
/// and `Unknown` / `Drawing(Other)` which fall through to filename heuristics).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum CanonicalRoleKey {
    Copper {
        index: u16,
        side: CopperSide,
    },
    SolderMask {
        side: Side,
        index: u8,
    },
    Silkscreen {
        side: Side,
        index: u8,
    },
    Paste {
        side: Side,
    },
    Component {
        side: Side,
        layer_index: u16,
    },
    Outline,
    Cutout,
    KeepOut,
    VScore {
        side: Option<Side>,
    },
    Drill {
        plated: bool,
        mixed_plating: bool,
        span: pcb_ir::LayerSpan,
        kind: pcb_ir::DrillLayerKind,
    },
    Drawing(DrawingKind),
}

fn canonical_role_key(role: LayerRole) -> Option<CanonicalRoleKey> {
    match role {
        LayerRole::Copper { index, side, .. } => Some(CanonicalRoleKey::Copper { index, side }),
        LayerRole::SolderMask { side, index } => Some(CanonicalRoleKey::SolderMask { side, index }),
        LayerRole::Silkscreen { side, index } => Some(CanonicalRoleKey::Silkscreen { side, index }),
        LayerRole::Paste { side } => Some(CanonicalRoleKey::Paste { side }),
        LayerRole::Component { side, layer_index } => {
            Some(CanonicalRoleKey::Component { side, layer_index })
        }
        LayerRole::Outline { .. } => Some(CanonicalRoleKey::Outline),
        LayerRole::Cutout => Some(CanonicalRoleKey::Cutout),
        LayerRole::KeepOut => Some(CanonicalRoleKey::KeepOut),
        LayerRole::VScore { side } => Some(CanonicalRoleKey::VScore { side }),
        LayerRole::Drill {
            plated,
            mixed_plating,
            span,
            kind,
        } => Some(CanonicalRoleKey::Drill {
            plated,
            mixed_plating,
            span,
            kind,
        }),
        LayerRole::Drawing(DrawingKind::Other) | LayerRole::Unknown => None,
        LayerRole::Drawing(k) => Some(CanonicalRoleKey::Drawing(k)),
    }
}

/// Strip directory, extension, and common revision/date tokens, returning lowercase tokens.
fn normalized_stem_tokens(filename: &str) -> Vec<String> {
    let base = filename.rsplit(['/', '\\']).next().unwrap_or(filename);
    // Strip extension if present
    let stem = match base.rfind('.') {
        Some(dot) if dot > 0 => &base[..dot],
        _ => base,
    };
    let lower = stem.to_ascii_lowercase();
    let raw_tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();

    let mut out = Vec::with_capacity(raw_tokens.len());
    for tok in raw_tokens {
        if is_revision_or_date_token(tok) {
            continue;
        }
        out.push(tok.to_string());
    }
    if out.is_empty() && !lower.is_empty() {
        out.push(lower);
    }
    out
}

fn is_revision_or_date_token(tok: &str) -> bool {
    // revA, rev1, rev02
    if let Some(rest) = tok.strip_prefix("rev")
        && !rest.is_empty()
        && rest.len() <= 4
        && rest.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return true;
    }
    // v1, v02, v1a
    if let Some(rest) = tok.strip_prefix('v')
        && !rest.is_empty()
        && rest.len() <= 4
        && rest.chars().next().is_some_and(|c| c.is_ascii_digit())
    {
        return true;
    }
    // r1, r02 (short revision suffix)
    if let Some(rest) = tok.strip_prefix('r')
        && !rest.is_empty()
        && rest.len() <= 3
        && rest.chars().all(|c| c.is_ascii_digit())
    {
        return true;
    }
    // 8-digit ISO date like 20250412 or 6-digit YYMMDD
    (tok.len() == 8 || tok.len() == 6) && tok.chars().all(|c| c.is_ascii_digit())
}

/// Token Jaccard similarity in `[0.0, 1.0]` between two filenames.
pub fn filename_similarity(a: &str, b: &str) -> f32 {
    let base_a = a.rsplit(['/', '\\']).next().unwrap_or(a);
    let base_b = b.rsplit(['/', '\\']).next().unwrap_or(b);
    if base_a.eq_ignore_ascii_case(base_b) {
        return 1.0;
    }
    let ta: HashSet<String> = normalized_stem_tokens(a).into_iter().collect();
    let tb: HashSet<String> = normalized_stem_tokens(b).into_iter().collect();
    if ta.is_empty() || tb.is_empty() {
        return 0.0;
    }
    let inter = ta.intersection(&tb).count() as f32;
    let union = ta.union(&tb).count() as f32;
    inter / union.max(1.0)
}

/// Suggest an Old layer index (`0..board_old.layers.len()`) for each staged incoming file.
///
/// Uses the exact same 2-pass matching logic (Exact Role → Filename Heuristic ≥ 0.6)
/// as [`match_layers`] so the Import Dialog's pre-linked dropdowns stay 100% consistent.
pub fn suggest_staged_links(
    staged: &[StagedLinkCandidate<'_>],
    board_old: &Board,
) -> Vec<Option<usize>> {
    let mut result = vec![None; staged.len()];
    let mut used_old: HashSet<usize> = HashSet::new();

    // Pass 1: Exact canonical role (break ties by filename similarity)
    for (new_idx, cand) in staged.iter().enumerate() {
        let Some(key) = canonical_role_key(cand.role) else {
            continue;
        };
        let mut best: Option<(usize, f32)> = None;
        for (old_idx, old_layer) in board_old.layers.iter().enumerate() {
            if used_old.contains(&old_idx) {
                continue;
            }
            if canonical_role_key(old_layer.role) == Some(key) {
                let sim = filename_similarity(&old_layer.source_filename, cand.filename);
                if best.is_none_or(|(_, bsim)| sim > bsim) {
                    best = Some((old_idx, sim));
                }
            }
        }
        if let Some((old_idx, _)) = best {
            result[new_idx] = Some(old_idx);
            used_old.insert(old_idx);
        }
    }

    // Pass 2: Filename heuristic (similarity >= 0.6)
    let mut candidates: Vec<(f32, usize, usize)> = Vec::new();
    for (new_idx, cand) in staged.iter().enumerate() {
        if result[new_idx].is_some() {
            continue;
        }
        for (old_idx, old_layer) in board_old.layers.iter().enumerate() {
            if used_old.contains(&old_idx) {
                continue;
            }
            let sim = filename_similarity(&old_layer.source_filename, cand.filename);
            if sim >= 0.6 {
                candidates.push((sim, new_idx, old_idx));
            }
        }
    }
    candidates.sort_by(|a, b| {
        b.0.total_cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    for (_, new_idx, old_idx) in candidates {
        if result[new_idx].is_none() && !used_old.contains(&old_idx) {
            result[new_idx] = Some(old_idx);
            used_old.insert(old_idx);
        }
    }

    result
}

/// Deterministic layer pairing between `board_a` (Old) and `board_b` (New).
///
/// `manual_overrides` maps `rev_b_layer_idx -> Option<rev_a_layer_idx>` (`Some(a)` forces
/// pairing with Old layer `a`; `None` forces `rev_b` to stay unmatched / `OnlyInB`).
pub fn match_layers(
    board_a: &Board,
    board_b: &Board,
    manual_overrides: &HashMap<usize, Option<usize>>,
) -> Vec<LayerPair> {
    let mut paired_b: HashMap<usize, (usize, MatchConfidence)> = HashMap::new();
    let mut used_a: HashSet<usize> = HashSet::new();
    let mut force_unmatched_b: HashSet<usize> = HashSet::new();

    // Pass 0: Apply manual overrides (sorted by rev_b for determinism)
    let mut override_entries: Vec<(usize, Option<usize>)> =
        manual_overrides.iter().map(|(&b, &a)| (b, a)).collect();
    override_entries.sort_by_key(|(b, _)| *b);
    for (b_idx, target_a) in override_entries {
        if b_idx >= board_b.layers.len() {
            continue;
        }
        match target_a {
            Some(a_idx) if a_idx < board_a.layers.len() && !used_a.contains(&a_idx) => {
                paired_b.insert(b_idx, (a_idx, MatchConfidence::ManualOverride));
                used_a.insert(a_idx);
            }
            None => {
                force_unmatched_b.insert(b_idx);
            }
            _ => {}
        }
    }

    // Pass 1: Exact canonical role (break ties by filename similarity)
    for (b_idx, layer_b) in board_b.layers.iter().enumerate() {
        if paired_b.contains_key(&b_idx) || force_unmatched_b.contains(&b_idx) {
            continue;
        }
        let Some(key_b) = canonical_role_key(layer_b.role) else {
            continue;
        };
        let mut best: Option<(usize, f32)> = None;
        for (a_idx, layer_a) in board_a.layers.iter().enumerate() {
            if used_a.contains(&a_idx) {
                continue;
            }
            if canonical_role_key(layer_a.role) == Some(key_b) {
                let sim = filename_similarity(&layer_a.source_filename, &layer_b.source_filename);
                if best.is_none_or(|(_, bsim)| sim > bsim) {
                    best = Some((a_idx, sim));
                }
            }
        }
        if let Some((a_idx, _)) = best {
            paired_b.insert(b_idx, (a_idx, MatchConfidence::ExactRole));
            used_a.insert(a_idx);
        }
    }

    // Pass 2: Filename heuristic (>= 0.6 token similarity)
    let mut candidates: Vec<(f32, usize, usize)> = Vec::new();
    for (b_idx, layer_b) in board_b.layers.iter().enumerate() {
        if paired_b.contains_key(&b_idx) || force_unmatched_b.contains(&b_idx) {
            continue;
        }
        for (a_idx, layer_a) in board_a.layers.iter().enumerate() {
            if used_a.contains(&a_idx) {
                continue;
            }
            let sim = filename_similarity(&layer_a.source_filename, &layer_b.source_filename);
            if sim >= 0.6 {
                candidates.push((sim, b_idx, a_idx));
            }
        }
    }
    candidates.sort_by(|x, y| {
        y.0.total_cmp(&x.0)
            .then_with(|| x.1.cmp(&y.1))
            .then_with(|| x.2.cmp(&y.2))
    });
    for (_, b_idx, a_idx) in candidates {
        if !paired_b.contains_key(&b_idx) && !used_a.contains(&a_idx) {
            paired_b.insert(b_idx, (a_idx, MatchConfidence::FilenameHeuristic));
            used_a.insert(a_idx);
        }
    }

    // Assemble pairs (Matched, OnlyInA, OnlyInB)
    let mut pairs: Vec<LayerPair> = Vec::new();
    for (b_idx, (a_idx, conf)) in &paired_b {
        let la = &board_a.layers[*a_idx];
        let lb = &board_b.layers[*b_idx];
        let polarity_changed =
            la.file_polarity != lb.file_polarity || la.image_polarity != lb.image_polarity;
        pairs.push(LayerPair {
            id: 0,
            kind: LayerPairKind::Matched {
                rev_a: *a_idx,
                rev_b: *b_idx,
            },
            confidence: *conf,
            label: pair_display_label(Some(la), Some(lb)),
            polarity_changed,
        });
    }
    for (a_idx, la) in board_a.layers.iter().enumerate() {
        if !used_a.contains(&a_idx) {
            pairs.push(LayerPair {
                id: 0,
                kind: LayerPairKind::OnlyInA { rev_a: a_idx },
                confidence: MatchConfidence::Unmatched,
                label: pair_display_label(Some(la), None),
                polarity_changed: false,
            });
        }
    }
    for (b_idx, lb) in board_b.layers.iter().enumerate() {
        if !paired_b.contains_key(&b_idx) {
            pairs.push(LayerPair {
                id: 0,
                kind: LayerPairKind::OnlyInB { rev_b: b_idx },
                confidence: MatchConfidence::Unmatched,
                label: pair_display_label(None, Some(lb)),
                polarity_changed: false,
            });
        }
    }

    // Sort in canonical PCB stackup order
    pairs.sort_by_key(|p| {
        let role = match p.kind {
            LayerPairKind::Matched { rev_a, .. } | LayerPairKind::OnlyInA { rev_a } => {
                board_a.layers[rev_a].role
            }
            LayerPairKind::OnlyInB { rev_b } => board_b.layers[rev_b].role,
        };
        let tie_name = match p.kind {
            LayerPairKind::Matched { rev_b, .. } | LayerPairKind::OnlyInB { rev_b } => {
                board_b.layers[rev_b].source_filename.as_str()
            }
            LayerPairKind::OnlyInA { rev_a } => board_a.layers[rev_a].source_filename.as_str(),
        };
        (stackup_sort_key(role), tie_name.to_ascii_lowercase())
    });

    for (idx, p) in pairs.iter_mut().enumerate() {
        p.id = idx;
    }
    pairs
}

/// Human-readable label for a layer pair.
pub fn pair_display_label(old: Option<&Layer>, new: Option<&Layer>) -> String {
    let primary = new.or(old);
    let Some(layer) = primary else {
        return "Unknown".into();
    };
    match layer.role {
        LayerRole::Copper {
            index,
            side: CopperSide::Top,
            ..
        } => format!("Top Copper (L{index})"),
        LayerRole::Copper {
            index,
            side: CopperSide::Bottom,
            ..
        } => format!("Bottom Copper (L{index})"),
        LayerRole::Copper {
            index,
            side: CopperSide::Inner,
            ..
        } => format!("Inner Copper (L{index})"),
        LayerRole::SolderMask {
            side: Side::Top, ..
        } => "Top Solder Mask".into(),
        LayerRole::SolderMask {
            side: Side::Bottom, ..
        } => "Bottom Solder Mask".into(),
        LayerRole::Silkscreen {
            side: Side::Top, ..
        } => "Top Silkscreen".into(),
        LayerRole::Silkscreen {
            side: Side::Bottom, ..
        } => "Bottom Silkscreen".into(),
        LayerRole::Paste { side: Side::Top } => "Top Paste".into(),
        LayerRole::Paste { side: Side::Bottom } => "Bottom Paste".into(),
        LayerRole::Outline { .. } => "Board Outline".into(),
        LayerRole::Cutout => "Board Cutout".into(),
        LayerRole::KeepOut => "Keep-Out".into(),
        LayerRole::VScore { .. } => "V-Score".into(),
        LayerRole::Drill {
            plated,
            mixed_plating,
            kind,
            ..
        } => {
            if mixed_plating {
                "Drill (Mixed)".into()
            } else if matches!(kind, pcb_ir::DrillLayerKind::Rout) {
                if plated {
                    "Rout (PTH)".into()
                } else {
                    "Rout (NPTH)".into()
                }
            } else if plated {
                "Drill (PTH)".into()
            } else {
                "Drill (NPTH)".into()
            }
        }
        LayerRole::Component {
            side: Side::Top, ..
        } => "Top Components".into(),
        LayerRole::Component {
            side: Side::Bottom, ..
        } => "Bottom Components".into(),
        LayerRole::Drawing(k) => format!("Drawing ({k:?})"),
        LayerRole::Unknown => layer
            .source_filename
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(&layer.name)
            .to_string(),
    }
}

/// Canonical PCB stackup ordering (top silk/paste/mask → copper → bottom mask/paste/silk → drills → mechanical).
pub fn stackup_sort_key(role: LayerRole) -> (u8, u16) {
    match role {
        LayerRole::Silkscreen {
            side: Side::Top,
            index,
        } => (0, u16::from(index)),
        LayerRole::Paste { side: Side::Top } => (1, 0),
        LayerRole::SolderMask {
            side: Side::Top,
            index,
        } => (2, u16::from(index)),
        LayerRole::Copper {
            side: CopperSide::Top,
            index,
            ..
        } => (3, index),
        LayerRole::Copper {
            side: CopperSide::Inner,
            index,
            ..
        } => (4, index),
        LayerRole::Copper {
            side: CopperSide::Bottom,
            index,
            ..
        } => (5, index),
        LayerRole::SolderMask {
            side: Side::Bottom,
            index,
        } => (6, u16::from(index)),
        LayerRole::Paste { side: Side::Bottom } => (7, 0),
        LayerRole::Silkscreen {
            side: Side::Bottom,
            index,
        } => (8, u16::from(index)),
        LayerRole::Drill { plated, .. } => (9, if plated { 0 } else { 1 }),
        LayerRole::Outline { .. } => (10, 0),
        LayerRole::Cutout => (10, 1),
        LayerRole::KeepOut => (10, 2),
        LayerRole::VScore { .. } => (11, 0),
        LayerRole::Component {
            side: Side::Top,
            layer_index,
        } => (12, layer_index),
        LayerRole::Component {
            side: Side::Bottom,
            layer_index,
        } => (13, layer_index),
        LayerRole::Drawing(_) => (14, 0),
        LayerRole::Unknown => (15, 0),
    }
}
