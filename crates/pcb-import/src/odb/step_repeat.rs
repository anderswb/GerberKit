//! ODB++ `stephdr` `STEP-REPEAT` array instancing for panelized jobs.
//!
//! Expands nested `STEP-REPEAT` records (`X`, `Y`, `DX`, `DY`, `NX`, `NY`, `ANGLE`, `FLIP`,
//! `MIRROR`) recursively with cycle and depth guards:
//! - Graphic layers store each unique child `(step, layer)` once as a [`pcb_ir::BlockDef`]
//!   and emit lightweight [`pcb_ir::PrimitiveKind::BlockInstance`] placements.
//! - Drill/rout layers emit transformed [`pcb_ir::PrimitiveKind::DrillHit`] and
//!   [`pcb_ir::PrimitiveKind::DrillSlot`] primitives directly so downstream mixed PTH/NPTH
//!   splitting and drill DRC see every panelized hole.

use std::collections::{BTreeSet, HashMap, HashSet};

use pcb_geom::compute_primitives_bbox;
use pcb_ir::{
    ApertureTransform, BlockDef, BlockId, ContourSegment, Layer, LayerId, LayerRole, MetaId,
    MetaTable, ParseWarning, PointNm, Polarity, Primitive, PrimitiveKind, Side, SymbolInterner,
    WarningCategory, WarningSeverity,
};

use super::drill::{parse_drill_layer, parse_drill_tools};
use super::features::{orient_def_to_transform, parse_features_into_primitives};
use super::matrix::{Matrix, MatrixLayer, StepRepeat};
use super::text::{OdbFontCache, TextExpandContext};
use super::user_symbols::UserSymbolResolver;
use super::{OdbError, OdbJob};

/// Maximum recursion depth for nested `STEP-REPEAT` panel hierarchies.
pub const MAX_STEP_REPEAT_DEPTH: usize = 16;

/// Convert a [`StepRepeat`]'s `ANGLE`, `MIRROR`, and `FLIP` flags into an [`ApertureTransform`].
///
/// Per ODB++ spec, `ANGLE` is clockwise and `MIRROR`/`FLIP` mirror across X after rotation.
/// When both `FLIP` and `MIRROR` are set, the two X-reflections cancel.
pub fn step_repeat_transform(sr: &StepRepeat) -> ApertureTransform {
    let effective_mirror = sr.mirror ^ sr.flip;
    let code = if effective_mirror { 9 } else { 8 };
    orient_def_to_transform(code, Some(sr.angle_deg)).unwrap_or(ApertureTransform::IDENTITY)
}

/// Compute the world-space translation offset for instance `(ix, iy)` of `sr`, accounting for
/// the child step's `(X_DATUM, Y_DATUM)`.
pub fn step_repeat_instance_offset(
    sr: &StepRepeat,
    child_datum: PointNm,
    transform: ApertureTransform,
    ix: u32,
    iy: u32,
) -> PointNm {
    let tx = sr.x_nm.saturating_add((ix as i64).saturating_mul(sr.dx_nm));
    let ty = sr.y_nm.saturating_add((iy as i64).saturating_mul(sr.dy_nm));
    let shifted_datum = transform.apply_point(child_datum);
    PointNm::new(
        tx.saturating_sub(shifted_datum.x),
        ty.saturating_sub(shifted_datum.y),
    )
}

/// Resolve the symmetrical counterpart layer in `matrix` when a `STEP-REPEAT` has `FLIP=YES`.
///
/// Reverses copper stackup order (`i` <-> `copper_count + 1 - i`) and swaps `Top` <-> `Bottom`
/// for solder mask, silkscreen, solder paste, and component layers. Falls back to `layer` when
/// no symmetrical counterpart exists (e.g. through-hole drill or `MISC` drawing layers).
pub fn resolve_flipped_matrix_layer<'a>(
    matrix: &'a Matrix,
    layer: &'a MatrixLayer,
) -> &'a MatrixLayer {
    if !layer.context.is_board() {
        return layer;
    }
    let Some(role) = layer.role else {
        return layer;
    };
    let opposite_side = |s: Side| match s {
        Side::Top => Side::Bottom,
        Side::Bottom => Side::Top,
    };

    match role {
        LayerRole::Copper { index, .. } if matrix.copper_count > 1 => {
            let target = matrix.copper_count + 1 - index;
            matrix
                .layers
                .iter()
                .find(|l| {
                    l.context.is_board()
                        && matches!(l.role, Some(LayerRole::Copper { index: i, .. }) if i == target)
                })
                .unwrap_or(layer)
        }
        LayerRole::SolderMask { side, index } => {
            let opp = opposite_side(side);
            matrix
                .layers
                .iter()
                .find(|l| {
                    l.context.is_board()
                        && matches!(
                            l.role,
                            Some(LayerRole::SolderMask { side: s, index: i }) if s == opp && i == index
                        )
                })
                .or_else(|| {
                    matrix.layers.iter().find(|l| {
                        l.context.is_board()
                            && matches!(l.role, Some(LayerRole::SolderMask { side: s, .. }) if s == opp)
                    })
                })
                .unwrap_or(layer)
        }
        LayerRole::Silkscreen { side, index } => {
            let opp = opposite_side(side);
            matrix
                .layers
                .iter()
                .find(|l| {
                    l.context.is_board()
                        && matches!(
                            l.role,
                            Some(LayerRole::Silkscreen { side: s, index: i }) if s == opp && i == index
                        )
                })
                .or_else(|| {
                    matrix.layers.iter().find(|l| {
                        l.context.is_board()
                            && matches!(l.role, Some(LayerRole::Silkscreen { side: s, .. }) if s == opp)
                    })
                })
                .unwrap_or(layer)
        }
        LayerRole::Paste { side } => {
            let opp = opposite_side(side);
            matrix
                .layers
                .iter()
                .find(|l| {
                    l.context.is_board()
                        && matches!(l.role, Some(LayerRole::Paste { side: s }) if s == opp)
                })
                .unwrap_or(layer)
        }
        LayerRole::Component { side, .. } => {
            let opp = opposite_side(side);
            matrix
                .layers
                .iter()
                .find(|l| {
                    l.context.is_board()
                        && matches!(l.role, Some(LayerRole::Component { side: s, .. }) if s == opp)
                })
                .unwrap_or(layer)
        }
        _ => layer,
    }
}

/// Returns `true` if `step_name` or any transitively referenced `STEP-REPEAT` child step
/// has a `features` file for `matrix_layer` (accounting for `FLIP=YES` layer reversal).
pub fn step_has_layer_features(job: &OdbJob, step_name: &str, matrix_layer: &MatrixLayer) -> bool {
    let mut visiting = HashSet::new();
    step_has_layer_features_rec(job, step_name, matrix_layer, &mut visiting, 0)
}

fn step_has_layer_features_rec(
    job: &OdbJob,
    step_name: &str,
    matrix_layer: &MatrixLayer,
    visiting: &mut HashSet<String>,
    depth: usize,
) -> bool {
    if depth > MAX_STEP_REPEAT_DEPTH {
        return false;
    }
    let step_key = step_name.to_ascii_lowercase();
    if !visiting.insert(step_key.clone()) {
        return false;
    }

    let layer_key = matrix_layer.name.to_ascii_lowercase();
    let features_path = format!("steps/{step_key}/layers/{layer_key}/features");
    if job.vfs.exists(&features_path) {
        visiting.remove(&step_key);
        return true;
    }

    let mut found = false;
    if let Some(hdr) = job.step_header(step_name) {
        for sr in &hdr.step_repeats {
            let child_layer = if sr.flip {
                resolve_flipped_matrix_layer(&job.matrix, matrix_layer)
            } else {
                matrix_layer
            };
            if step_has_layer_features_rec(job, &sr.name, child_layer, visiting, depth + 1) {
                found = true;
                break;
            }
        }
    }

    visiting.remove(&step_key);
    found
}

/// Expand all `STEP-REPEAT` records on `step_name` for a graphic layer into `BlockDef`s and
/// `BlockInstance`s on `target_layer`. Returns the number of `BlockInstance`s emitted.
#[allow(clippy::too_many_arguments)]
pub fn expand_graphic_step_repeats(
    job: &OdbJob,
    step_name: &str,
    matrix_layer: &MatrixLayer,
    target_layer: &mut Layer,
    draw_order: &mut u32,
    interner: &mut SymbolInterner,
    meta_table: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
    unresolved: &mut BTreeSet<String>,
) -> Result<usize, OdbError> {
    let Some(hdr) = job.step_header(step_name) else {
        return Ok(0);
    };
    if hdr.step_repeats.is_empty() {
        return Ok(0);
    }

    let mut block_cache: HashMap<(String, String), Option<BlockId>> = HashMap::new();
    let mut visiting: HashSet<String> = HashSet::new();
    visiting.insert(step_name.to_ascii_lowercase());

    let mut user_resolver = UserSymbolResolver::new(&job.vfs, job.step_default_units(step_name));
    let mut font_cache = OdbFontCache::new(Some(&job.vfs));
    let mut out_instances = Vec::new();

    expand_graphic_sr_list(
        job,
        step_name,
        &hdr.step_repeats,
        matrix_layer,
        target_layer,
        &mut out_instances,
        draw_order,
        &mut block_cache,
        &mut visiting,
        0,
        &mut user_resolver,
        &mut font_cache,
        interner,
        meta_table,
        warnings,
        unresolved,
    )?;

    let count = out_instances.len();
    target_layer.primitives.extend(out_instances);
    Ok(count)
}

#[allow(clippy::too_many_arguments)]
fn expand_graphic_sr_list(
    job: &OdbJob,
    parent_step: &str,
    step_repeats: &[StepRepeat],
    matrix_layer: &MatrixLayer,
    target_layer: &mut Layer,
    out_primitives: &mut Vec<Primitive>,
    draw_order: &mut u32,
    block_cache: &mut HashMap<(String, String), Option<BlockId>>,
    visiting: &mut HashSet<String>,
    depth: usize,
    user_resolver: &mut UserSymbolResolver<'_>,
    font_cache: &mut OdbFontCache<'_>,
    interner: &mut SymbolInterner,
    meta_table: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
    unresolved: &mut BTreeSet<String>,
) -> Result<(), OdbError> {
    for sr in step_repeats {
        let child_step_key = sr.name.to_ascii_lowercase();
        if visiting.contains(&child_step_key) {
            warnings.push(ParseWarning {
                file: format!("steps/{}/stephdr", parent_step.to_ascii_lowercase()),
                line: None,
                severity: WarningSeverity::Warning,
                category: WarningCategory::Syntax,
                message: format!(
                    "Cyclic ODB++ STEP-REPEAT reference from '{}' to '{}'; skipped",
                    parent_step, sr.name
                ),
                location_nm: None,
            });
            continue;
        }
        if depth >= MAX_STEP_REPEAT_DEPTH {
            warnings.push(ParseWarning {
                file: format!("steps/{}/stephdr", parent_step.to_ascii_lowercase()),
                line: None,
                severity: WarningSeverity::Warning,
                category: WarningCategory::Syntax,
                message: format!(
                    "ODB++ STEP-REPEAT nesting depth exceeded ({MAX_STEP_REPEAT_DEPTH}) at '{}'",
                    sr.name
                ),
                location_nm: None,
            });
            continue;
        }

        let child_layer = if sr.flip {
            resolve_flipped_matrix_layer(&job.matrix, matrix_layer)
        } else {
            matrix_layer
        };
        let child_layer_key = child_layer.name.to_ascii_lowercase();
        let cache_key = (child_step_key.clone(), child_layer_key.clone());

        let block_id_opt = if let Some(&cached) = block_cache.get(&cache_key) {
            cached
        } else {
            visiting.insert(child_step_key.clone());

            let mut child_prims = Vec::new();
            let mut child_draw_order = 0u32;
            let features_path = format!("steps/{child_step_key}/layers/{child_layer_key}/features");
            if let Some(text) = job.vfs.read_text(&features_path)? {
                let child_units = job.step_default_units(&sr.name);
                let text_ctx = TextExpandContext {
                    job_name: job.info.product_model_name.as_deref(),
                    step_name: Some(&sr.name),
                    layer_name: Some(&child_layer.name),
                };
                let mut skipped_t = 0usize;
                let mut skipped_b = 0usize;
                parse_features_into_primitives(
                    &text,
                    &features_path,
                    child_units,
                    target_layer,
                    &mut child_prims,
                    &mut child_draw_order,
                    Some(user_resolver),
                    font_cache,
                    &text_ctx,
                    interner,
                    meta_table,
                    warnings,
                    unresolved,
                    &mut skipped_t,
                    &mut skipped_b,
                );
            }

            // Recurse into any nested STEP-REPEATs inside the child step
            if let Some(child_hdr) = job.step_header(&sr.name)
                && !child_hdr.step_repeats.is_empty()
            {
                expand_graphic_sr_list(
                    job,
                    &sr.name,
                    &child_hdr.step_repeats,
                    child_layer,
                    target_layer,
                    &mut child_prims,
                    &mut child_draw_order,
                    block_cache,
                    visiting,
                    depth + 1,
                    user_resolver,
                    font_cache,
                    interner,
                    meta_table,
                    warnings,
                    unresolved,
                )?;
            }

            visiting.remove(&child_step_key);

            let res = if child_prims.is_empty() {
                None
            } else {
                let bbox = compute_primitives_bbox(&child_prims, target_layer);
                let bid = BlockId(target_layer.blocks.len() as u32);
                target_layer.blocks.push(BlockDef {
                    id: bid,
                    d_code: None,
                    primitives: child_prims,
                    bbox,
                });
                Some(bid)
            };
            block_cache.insert(cache_key, res);
            res
        };

        let Some(block_id) = block_id_opt else {
            continue;
        };

        let child_datum = job
            .step_header(&sr.name)
            .map(|h| PointNm::new(h.x_datum_nm, h.y_datum_nm))
            .unwrap_or(PointNm::ZERO);
        let transform = step_repeat_transform(sr);

        // Spec order: shift DX NX times per row, then shift DY NY times.
        for iy in 0..sr.ny {
            for ix in 0..sr.nx {
                let offset = step_repeat_instance_offset(sr, child_datum, transform, ix, iy);
                out_primitives.push(Primitive {
                    polarity: Polarity::Dark,
                    draw_order: *draw_order,
                    meta_id: MetaId::NONE,
                    kind: PrimitiveKind::BlockInstance {
                        block_id,
                        offset,
                        transform,
                        invert_polarity: false,
                    },
                });
                *draw_order += 1;
            }
        }
    }

    Ok(())
}

/// Expand all `STEP-REPEAT` records on `step_name` for a `DRILL`/`ROUT` layer, appending
/// transformed `DrillHit` / `DrillSlot` primitives directly into `target_layer`.
#[allow(clippy::too_many_arguments)]
pub fn expand_drill_step_repeats(
    job: &OdbJob,
    step_name: &str,
    matrix_layer: &MatrixLayer,
    target_layer: &mut Layer,
    draw_order: &mut u32,
    interner: &mut SymbolInterner,
    meta_table: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
    hit_count: &mut usize,
    slot_count: &mut usize,
) -> Result<usize, OdbError> {
    let Some(hdr) = job.step_header(step_name) else {
        return Ok(0);
    };
    if hdr.step_repeats.is_empty() {
        return Ok(0);
    }

    let mut visiting = HashSet::new();
    visiting.insert(step_name.to_ascii_lowercase());
    let mut added = 0usize;

    expand_drill_sr_rec(
        job,
        step_name,
        &hdr.step_repeats,
        matrix_layer,
        PointNm::ZERO,
        ApertureTransform::IDENTITY,
        target_layer,
        draw_order,
        &mut visiting,
        0,
        interner,
        meta_table,
        warnings,
        hit_count,
        slot_count,
        &mut added,
    )?;

    // Recompute mixed_plating on target_layer.role if child steps introduced mixed PTH/NPTH.
    if let LayerRole::Drill {
        ref mut plated,
        ref mut mixed_plating,
        ..
    } = target_layer.role
    {
        let mut has_pth = false;
        let mut has_npth = false;
        for p in &target_layer.primitives {
            match p.kind {
                PrimitiveKind::DrillHit { plated: pl, .. }
                | PrimitiveKind::DrillSlot { plated: pl, .. } => {
                    if pl {
                        has_pth = true;
                    } else {
                        has_npth = true;
                    }
                }
                _ => {}
            }
        }
        if has_pth && has_npth {
            *mixed_plating = true;
            *plated = true;
        } else if has_npth && !has_pth {
            *mixed_plating = false;
            *plated = false;
        } else if has_pth && !has_npth {
            *mixed_plating = false;
            *plated = true;
        }
    }

    Ok(added)
}

#[allow(clippy::too_many_arguments)]
fn expand_drill_sr_rec(
    job: &OdbJob,
    parent_step: &str,
    step_repeats: &[StepRepeat],
    matrix_layer: &MatrixLayer,
    parent_offset: PointNm,
    parent_xf: ApertureTransform,
    target_layer: &mut Layer,
    draw_order: &mut u32,
    visiting: &mut HashSet<String>,
    depth: usize,
    interner: &mut SymbolInterner,
    meta_table: &mut MetaTable,
    warnings: &mut Vec<ParseWarning>,
    hit_count: &mut usize,
    slot_count: &mut usize,
    added: &mut usize,
) -> Result<(), OdbError> {
    for sr in step_repeats {
        let child_step_key = sr.name.to_ascii_lowercase();
        if visiting.contains(&child_step_key) {
            warnings.push(ParseWarning {
                file: format!("steps/{}/stephdr", parent_step.to_ascii_lowercase()),
                line: None,
                severity: WarningSeverity::Warning,
                category: WarningCategory::Syntax,
                message: format!(
                    "Cyclic ODB++ STEP-REPEAT reference from '{}' to '{}'; skipped",
                    parent_step, sr.name
                ),
                location_nm: None,
            });
            continue;
        }
        if depth >= MAX_STEP_REPEAT_DEPTH {
            continue;
        }

        let child_layer = if sr.flip {
            resolve_flipped_matrix_layer(&job.matrix, matrix_layer)
        } else {
            matrix_layer
        };
        let child_layer_key = child_layer.name.to_ascii_lowercase();
        let features_path = format!("steps/{child_step_key}/layers/{child_layer_key}/features");

        let child_prims = if let Some(features_text) = job.vfs.read_text(&features_path)? {
            let default_units = job.step_default_units(&sr.name);
            let tools_path = format!("steps/{child_step_key}/layers/{child_layer_key}/tools");
            let tools = job
                .vfs
                .read_text(&tools_path)?
                .map(|t| parse_drill_tools(&t, default_units));
            let role = child_layer.role.unwrap_or(LayerRole::Unknown);
            let out = parse_drill_layer(
                &features_text,
                tools.as_ref(),
                LayerId(0),
                child_layer.name.clone(),
                features_path,
                role,
                default_units,
                interner,
                meta_table,
            );
            warnings.extend(out.warnings);
            out.layer.primitives
        } else {
            Vec::new()
        };

        let child_datum = job
            .step_header(&sr.name)
            .map(|h| PointNm::new(h.x_datum_nm, h.y_datum_nm))
            .unwrap_or(PointNm::ZERO);
        let local_xf = step_repeat_transform(sr);
        let child_sub_repeats = job
            .step_header(&sr.name)
            .map(|h| h.step_repeats.as_slice())
            .unwrap_or(&[]);

        visiting.insert(child_step_key.clone());

        for iy in 0..sr.ny {
            for ix in 0..sr.nx {
                let local_off = step_repeat_instance_offset(sr, child_datum, local_xf, ix, iy);
                let composed_xf = parent_xf.compose(local_xf);
                let shifted_off = parent_xf.apply_point(local_off);
                let composed_off = PointNm::new(
                    parent_offset.x.saturating_add(shifted_off.x),
                    parent_offset.y.saturating_add(shifted_off.y),
                );
                let flip_arc = composed_xf.is_odd_mirror();

                for prim in &child_prims {
                    let mut p = prim.clone();
                    p.draw_order = *draw_order;
                    *draw_order += 1;
                    match &mut p.kind {
                        PrimitiveKind::DrillHit { center, .. } => {
                            *center = composed_xf.apply_point_with_offset(*center, composed_off);
                            *hit_count += 1;
                        }
                        PrimitiveKind::DrillSlot { path, .. } => {
                            for seg in path.iter_mut() {
                                match seg {
                                    ContourSegment::Line { start, end } => {
                                        *start = composed_xf
                                            .apply_point_with_offset(*start, composed_off);
                                        *end =
                                            composed_xf.apply_point_with_offset(*end, composed_off);
                                    }
                                    ContourSegment::Arc {
                                        start,
                                        end,
                                        center,
                                        clockwise,
                                        ..
                                    } => {
                                        *start = composed_xf
                                            .apply_point_with_offset(*start, composed_off);
                                        *end =
                                            composed_xf.apply_point_with_offset(*end, composed_off);
                                        *center = composed_xf
                                            .apply_point_with_offset(*center, composed_off);
                                        if flip_arc {
                                            *clockwise = !*clockwise;
                                        }
                                    }
                                }
                            }
                            *slot_count += 1;
                        }
                        _ => {}
                    }
                    target_layer.primitives.push(p);
                    *added += 1;
                }

                if !child_sub_repeats.is_empty() {
                    expand_drill_sr_rec(
                        job,
                        &sr.name,
                        child_sub_repeats,
                        child_layer,
                        composed_off,
                        composed_xf,
                        target_layer,
                        draw_order,
                        visiting,
                        depth + 1,
                        interner,
                        meta_table,
                        warnings,
                        hit_count,
                        slot_count,
                        added,
                    )?;
                }
            }
        }

        visiting.remove(&child_step_key);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::odb::vfs::OdbVfs;
    use pcb_ir::MM_NM;

    fn panel_vfs(include_cycle: bool) -> OdbVfs {
        let matrix = "\
STEP {
    COL=1
    NAME=panel
}
STEP {
    COL=2
    NAME=pcb
}
LAYER {
    ROW=1
    CONTEXT=BOARD
    TYPE=SIGNAL
    NAME=top
    POLARITY=POSITIVE
}
LAYER {
    ROW=2
    CONTEXT=BOARD
    TYPE=SIGNAL
    NAME=bottom
    POLARITY=POSITIVE
}
LAYER {
    ROW=3
    CONTEXT=BOARD
    TYPE=DRILL
    NAME=drill
    POLARITY=POSITIVE
}
";
        let panel_stephdr = if include_cycle {
            "\
UNITS=MM
STEP-REPEAT {
    NAME=pcb
    X=10
    Y=20
    DX=50
    DY=40
    NX=2
    NY=1
    ANGLE=0
    FLIP=NO
    MIRROR=NO
}
"
        } else {
            "\
UNITS=MM
STEP-REPEAT {
    NAME=pcb
    X=10
    Y=20
    DX=50
    DY=40
    NX=2
    NY=2
    ANGLE=0
    FLIP=NO
    MIRROR=NO
}
STEP-REPEAT {
    NAME=pcb
    X=120
    Y=20
    DX=0
    DY=0
    NX=1
    NY=1
    ANGLE=90
    FLIP=YES
    MIRROR=NO
}
"
        };
        let pcb_stephdr = if include_cycle {
            "\
UNITS=MM
X_DATUM=1
Y_DATUM=2
STEP-REPEAT {
    NAME=panel
    X=0
    Y=0
    DX=0
    DY=0
    NX=1
    NY=1
    ANGLE=0
    FLIP=NO
    MIRROR=NO
}
"
        } else {
            "UNITS=MM\nX_DATUM=1\nY_DATUM=2\n"
        };

        OdbVfs::from_entries(vec![
            ("matrix/matrix".into(), matrix.as_bytes().to_vec()),
            ("misc/info".into(), b"UNITS=MM\n".to_vec()),
            (
                "steps/panel/stephdr".into(),
                panel_stephdr.as_bytes().to_vec(),
            ),
            ("steps/pcb/stephdr".into(), pcb_stephdr.as_bytes().to_vec()),
            (
                "steps/pcb/layers/top/features".into(),
                b"UNITS=MM\n$0 r500\nP 5 5 0 P 0 0\n".to_vec(),
            ),
            (
                "steps/pcb/layers/bottom/features".into(),
                b"UNITS=MM\n$0 r800\nP 3 4 0 P 0 0\n".to_vec(),
            ),
            (
                "steps/pcb/layers/drill/features".into(),
                b"UNITS=MM\n$0 r300\nP 2 2 0 P 0 0\n".to_vec(),
            ),
        ])
        .unwrap()
    }

    #[test]
    fn expands_panel_step_repeat_with_datum_flip_and_drill_hits() {
        let job = OdbJob::open_vfs(panel_vfs(false)).unwrap();
        let top = job.matrix.layer_by_name("top").unwrap();
        let drill = job.matrix.layer_by_name("drill").unwrap();

        assert!(step_has_layer_features(&job, "panel", top));
        assert!(step_has_layer_features(&job, "panel", drill));

        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let top_out = job
            .parse_graphic_layer("panel", top, LayerId(0), &mut interner, &mut meta)
            .unwrap()
            .expect("panel top layer should materialize from STEP-REPEAT");

        // 2 distinct BlockDefs: (pcb, top) for normal 2x2 array + (pcb, bottom) for FLIP=YES instance
        assert_eq!(top_out.layer.blocks.len(), 2);
        // 2*2 + 1 = 5 BlockInstances
        assert_eq!(top_out.layer.primitives.len(), 5);

        // Verify first instance (ix=0, iy=0) offset accounts for pcb datum (1, 2): (10-1, 20-2) = (9, 18) mm
        match &top_out.layer.primitives[0].kind {
            PrimitiveKind::BlockInstance { offset, .. } => {
                assert_eq!(*offset, PointNm::new(9 * MM_NM, 18 * MM_NM));
            }
            other => panic!("expected BlockInstance, got {other:?}"),
        }
        // Verify second instance (ix=1, iy=0): DX=50 -> (60-1, 20-2) = (59, 18) mm
        match &top_out.layer.primitives[1].kind {
            PrimitiveKind::BlockInstance { offset, .. } => {
                assert_eq!(*offset, PointNm::new(59 * MM_NM, 18 * MM_NM));
            }
            other => panic!("expected BlockInstance, got {other:?}"),
        }
        assert!(top_out.layer.bbox.is_some());

        // Verify panel drill layer expands all 5 DrillHits directly
        let drill_out = job
            .parse_drill_layer("panel", drill, LayerId(1), &mut interner, &mut meta)
            .unwrap()
            .expect("panel drill layer should materialize from STEP-REPEAT");
        assert_eq!(drill_out.hit_count, 5);
        assert_eq!(drill_out.layer.primitives.len(), 5);
    }

    #[test]
    fn guards_against_cyclic_step_repeat() {
        let job = OdbJob::open_vfs(panel_vfs(true)).unwrap();
        let top = job.matrix.layer_by_name("top").unwrap();
        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let out = job
            .parse_graphic_layer("panel", top, LayerId(0), &mut interner, &mut meta)
            .unwrap()
            .expect("panel top should still parse non-cyclic instances");

        assert_eq!(out.layer.primitives.len(), 2);
        assert!(
            out.warnings
                .iter()
                .any(|w| w.message.contains("Cyclic ODB++ STEP-REPEAT")),
            "expected cycle warning, got {:?}",
            out.warnings
        );
    }
}
