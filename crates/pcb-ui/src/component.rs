//! Component & PNP origin cross grouping and metadata resolution for Gerber X3 / assembly layers.

use pcb_ir::{
    AperFunction, Board, Layer, LayerRole, MountType, PointNm, Primitive, PrimitiveKind, Side,
    SymbolId,
};

/// Semantic role of a selected component-layer feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComponentPartKind {
    /// Two or more intersecting tracks forming a Pick-and-Place (PNP) origin crosshair.
    PnpOriginCross,
    /// Single flash marking a component centroid / PNP origin (`ComponentMain`).
    PnpOriginFlash,
    /// Component courtyard / body outline (`ComponentOutline`).
    ComponentOutline,
    /// Component pin marker (`ComponentPin`).
    ComponentPin,
    /// Other primitive on a component / assembly layer.
    ComponentFeature,
}

impl ComponentPartKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::PnpOriginCross => "PNP Origin Cross",
            Self::PnpOriginFlash => "PNP Origin",
            Self::ComponentOutline => "Component Outline",
            Self::ComponentPin => "Component Pin",
            Self::ComponentFeature => "Component Feature",
        }
    }
}

/// Resolved component identity, placement, metadata, and grouped primitives for selection/inspection.
#[derive(Debug, Clone)]
pub struct ResolvedComponent {
    pub part_kind: ComponentPartKind,
    pub refdes: Option<String>,
    pub pin_label: Option<String>,
    pub origin_nm: Option<PointNm>,
    pub side_label: Option<&'static str>,
    pub value: Option<String>,
    pub mpn: Option<String>,
    pub footprint: Option<String>,
    pub mount: Option<MountType>,
    pub rotation_deg: Option<f64>,
    pub height_nm: Option<i64>,
    /// All `(layer_idx, prim_idx)` primitives that belong to this unified visual selection.
    pub group_primitives: Vec<(usize, usize)>,
}

/// Resolve component/PNP grouping and metadata if `(layer_idx, prim_idx)` is a component feature.
///
/// Returns `None` for normal non-component layers (copper, mask, silk, paste, drills, etc.)
/// unless the primitive carries explicit Gerber X3 `ComponentMain` / `ComponentOutline` /
/// `ComponentPin` or `component_meta` attributes.
pub fn resolve_component_selection(
    board: &Board,
    layer_idx: usize,
    prim_idx: usize,
) -> Option<ResolvedComponent> {
    let layer = board.layers.get(layer_idx)?;
    let prim = layer.primitives.get(prim_idx)?;

    let is_component_layer = matches!(layer.role, LayerRole::Component { .. });
    let meta = (!prim.meta_id.is_none()).then(|| board.meta.get(prim.meta_id));
    let aper_fn = meta.and_then(|m| m.aper_function);
    let is_comp_fn = matches!(
        aper_fn,
        Some(
            AperFunction::ComponentMain
                | AperFunction::ComponentOutline
                | AperFunction::ComponentPin
        )
    );
    let has_comp_meta = meta.is_some_and(|m| m.component_meta.is_some());

    if !is_component_layer && !is_comp_fn && !has_comp_meta {
        return None;
    }

    let refdes_sym: Option<SymbolId> =
        meta.and_then(|m| m.component_ref.or_else(|| m.pin_ref.map(|p| p.component)));

    // 1. Detect PNP Origin Cross & determine visual selection group
    let (part_kind, mut origin_nm, group_indices) =
        detect_part_kind_and_group(board, layer, prim_idx, prim, aper_fn, refdes_sym);

    let group_primitives: Vec<(usize, usize)> = group_indices
        .into_iter()
        .map(|pi| (layer_idx, pi))
        .collect();

    // 2. Collect component metadata (starting from clicked primitive, filling gaps from sibling
    //    primitives sharing the same component_ref on this layer)
    let mut value_sym = None;
    let mut mpn_sym = None;
    let mut footprint_sym = None;
    let mut mount = None;
    let mut rotation_udeg = None;
    let mut height_nm = None;

    let mut merge_meta = |m: &pcb_ir::FeatureMeta| {
        if let Some(cm) = &m.component_meta {
            if value_sym.is_none() {
                value_sym = cm.value;
            }
            if mpn_sym.is_none() {
                mpn_sym = cm.mpn;
            }
            if footprint_sym.is_none() {
                footprint_sym = cm.footprint;
            }
            if mount.is_none() {
                mount = cm.mount;
            }
            if rotation_udeg.is_none() {
                rotation_udeg = cm.rotation_udeg;
            }
            if height_nm.is_none() {
                height_nm = cm.height_nm;
            }
        }
    };

    if let Some(m) = meta {
        merge_meta(m);
    }

    if let Some(target_ref) = refdes_sym {
        for other in &layer.primitives {
            if other.meta_id.is_none() {
                continue;
            }
            let om = board.meta.get(other.meta_id);
            let same_comp = om.component_ref == Some(target_ref)
                || om.pin_ref.is_some_and(|p| p.component == target_ref);
            if !same_comp {
                continue;
            }
            merge_meta(om);
            if origin_nm.is_none() && om.aper_function == Some(AperFunction::ComponentMain) {
                origin_nm = primitive_origin_hint(other);
            }
        }
    }

    let refdes = refdes_sym
        .and_then(|s| board.interner.resolve(s))
        .map(str::to_owned);

    let pin_label = meta.and_then(|m| m.pin_ref).map(|pin| {
        let comp = board.interner.resolve(pin.component).unwrap_or("?");
        let pin_s = pin
            .pin
            .and_then(|s| board.interner.resolve(s))
            .unwrap_or("—");
        let func = pin
            .function
            .and_then(|s| board.interner.resolve(s))
            .map(|f| format!(" ({f})"))
            .unwrap_or_default();
        format!("{comp}.{pin_s}{func}")
    });

    let side_label = match layer.role {
        LayerRole::Component {
            side: Side::Top, ..
        } => Some("Top"),
        LayerRole::Component {
            side: Side::Bottom, ..
        } => Some("Bottom"),
        _ => None,
    };

    Some(ResolvedComponent {
        part_kind,
        refdes,
        pin_label,
        origin_nm,
        side_label,
        value: value_sym
            .and_then(|s| board.interner.resolve(s))
            .map(str::to_owned),
        mpn: mpn_sym
            .and_then(|s| board.interner.resolve(s))
            .map(str::to_owned),
        footprint: footprint_sym
            .and_then(|s| board.interner.resolve(s))
            .map(str::to_owned),
        mount,
        rotation_deg: rotation_udeg.map(|u| u as f64 / 1_000_000.0),
        height_nm,
        group_primitives,
    })
}

/// Expand a single `(layer_idx, prim_idx)` selection into all primitives that should be
/// highlighted together (e.g., all arms of a PNP origin cross or a component outline).
pub fn expand_selection_group(board: &Board, hit: (usize, usize)) -> Vec<(usize, usize)> {
    resolve_component_selection(board, hit.0, hit.1)
        .map(|c| c.group_primitives)
        .unwrap_or_else(|| vec![hit])
}

fn detect_part_kind_and_group(
    board: &Board,
    layer: &Layer,
    prim_idx: usize,
    prim: &Primitive,
    aper_fn: Option<AperFunction>,
    refdes_sym: Option<SymbolId>,
) -> (ComponentPartKind, Option<PointNm>, Vec<usize>) {
    // Case A: TraceSegment forming a PNP origin cross
    if let PrimitiveKind::TraceSegment {
        start,
        end,
        width_nm,
        ..
    } = prim.kind
    {
        let mid = segment_midpoint(start, end);
        let cross_members = find_pnp_cross_members(
            board,
            layer,
            prim_idx,
            start,
            end,
            width_nm,
            aper_fn,
            refdes_sym,
        );
        if cross_members.len() >= 2 {
            return (ComponentPartKind::PnpOriginCross, Some(mid), cross_members);
        }
        if aper_fn == Some(AperFunction::ComponentMain) {
            return (
                ComponentPartKind::PnpOriginCross,
                Some(mid),
                vec![prim_idx],
            );
        }
    }

    // Case B: Flash marking ComponentMain centroid
    if aper_fn == Some(AperFunction::ComponentMain) {
        return (
            ComponentPartKind::PnpOriginFlash,
            primitive_origin_hint(prim),
            vec![prim_idx],
        );
    }

    // Case C: ComponentPin
    if aper_fn == Some(AperFunction::ComponentPin)
        || (!prim.meta_id.is_none() && board.meta.get(prim.meta_id).pin_ref.is_some())
    {
        return (
            ComponentPartKind::ComponentPin,
            primitive_origin_hint(prim),
            vec![prim_idx],
        );
    }

    // Case D: ComponentOutline — group all outline primitives sharing the same refdes
    if aper_fn == Some(AperFunction::ComponentOutline) {
        if let Some(target_ref) = refdes_sym {
            let outline_group: Vec<usize> = layer
                .primitives
                .iter()
                .enumerate()
                .filter(|(_, p)| {
                    !p.meta_id.is_none() && {
                        let m = board.meta.get(p.meta_id);
                        m.aper_function == Some(AperFunction::ComponentOutline)
                            && m.component_ref == Some(target_ref)
                    }
                })
                .map(|(i, _)| i)
                .collect();
            if !outline_group.is_empty() {
                return (ComponentPartKind::ComponentOutline, None, outline_group);
            }
        }
        return (ComponentPartKind::ComponentOutline, None, vec![prim_idx]);
    }

    (
        ComponentPartKind::ComponentFeature,
        primitive_origin_hint(prim),
        vec![prim_idx],
    )
}

#[allow(clippy::too_many_arguments)]
fn find_pnp_cross_members(
    board: &Board,
    layer: &Layer,
    prim_idx: usize,
    start: PointNm,
    end: PointNm,
    width_nm: i64,
    aper_fn: Option<AperFunction>,
    refdes_sym: Option<SymbolId>,
) -> Vec<usize> {
    // 1. If explicitly tagged as ComponentMain with a component refdes, group all ComponentMain
    //    primitives for that component on this layer.
    if aper_fn == Some(AperFunction::ComponentMain)
        && let Some(target_ref) = refdes_sym
    {
        let tagged: Vec<usize> = layer
            .primitives
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                !p.meta_id.is_none() && {
                    let m = board.meta.get(p.meta_id);
                    m.aper_function == Some(AperFunction::ComponentMain)
                        && m.component_ref == Some(target_ref)
                }
            })
            .map(|(i, _)| i)
            .collect();
        if tagged.len() >= 2 {
            return tagged;
        }
    }

    // 2. Geometric cross detection: non-parallel TraceSegments sharing the same midpoint
    //    (within tolerance) and comparable length, with matching component_ref.
    let mid = segment_midpoint(start, end);
    let dx = (end.x - start.x) as f64;
    let dy = (end.y - start.y) as f64;
    let len = dx.hypot(dy);
    if len < 1.0 {
        return vec![prim_idx];
    }
    let ux = dx / len;
    let uy = dy / len;
    let tol_nm = width_nm.max(10_000);

    let mut members = vec![prim_idx];
    for (idx, other) in layer.primitives.iter().enumerate() {
        if idx == prim_idx {
            continue;
        }
        let PrimitiveKind::TraceSegment {
            start: os,
            end: oe,
            ..
        } = other.kind
        else {
            continue;
        };

        // If either primitive has a component_ref, they must match
        let other_ref = (!other.meta_id.is_none())
            .then(|| board.meta.get(other.meta_id).component_ref)
            .flatten();
        if refdes_sym.is_some() && other_ref != refdes_sym {
            continue;
        }

        let omid = segment_midpoint(os, oe);
        if (omid.x - mid.x).abs() > tol_nm || (omid.y - mid.y).abs() > tol_nm {
            continue;
        }

        let odx = (oe.x - os.x) as f64;
        let ody = (oe.y - os.y) as f64;
        let olen = odx.hypot(ody);
        if olen < 1.0 {
            continue;
        }
        let ratio = olen / len;
        if !(0.4..=2.5).contains(&ratio) {
            continue;
        }
        let cross = (ux * (ody / olen) - uy * (odx / olen)).abs();
        if cross > 0.3 {
            members.push(idx);
        }
    }

    members.sort_unstable();
    members
}

#[inline]
fn segment_midpoint(a: PointNm, b: PointNm) -> PointNm {
    PointNm::new(
        ((i128::from(a.x) + i128::from(b.x)) / 2) as i64,
        ((i128::from(a.y) + i128::from(b.y)) / 2) as i64,
    )
}

fn primitive_origin_hint(prim: &Primitive) -> Option<PointNm> {
    match prim.kind {
        PrimitiveKind::Flash { position, .. } => Some(position),
        PrimitiveKind::TraceSegment { start, end, .. } => Some(segment_midpoint(start, end)),
        PrimitiveKind::TraceArc { center, .. } => Some(center),
        PrimitiveKind::DrillHit { center, .. } => Some(center),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{CapStyle, ComponentMeta, FeatureMeta, LayerId, Polarity};

    #[test]
    fn selects_entire_pnp_origin_cross_from_either_arm() {
        let mut board = Board::new("test");
        let ref_u1 = board.interner.intern("U1");
        let val_10k = board.interner.intern("10k");
        let ftp = board.interner.intern("R_0603");

        let meta_id = board.meta.insert(FeatureMeta {
            aper_function: Some(AperFunction::ComponentMain),
            component_ref: Some(ref_u1),
            component_meta: Some(Box::new(ComponentMeta {
                rotation_udeg: Some(90_000_000),
                mount: Some(MountType::Smd),
                value: Some(val_10k),
                footprint: Some(ftp),
                ..Default::default()
            })),
            ..Default::default()
        });

        let mut layer = Layer::new(
            LayerId(0),
            "Top Component".into(),
            "comp_top.gbr".into(),
            LayerRole::Component {
                side: Side::Top,
                layer_index: 1,
            },
        );
        // Horizontal and vertical arms crossing at (10_000_000, 20_000_000)
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(9_500_000, 20_000_000),
                end: PointNm::new(10_500_000, 20_000_000),
                width_nm: 50_000,
                cap_style: CapStyle::Round,
            },
        });
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 1,
            meta_id,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(10_000_000, 19_500_000),
                end: PointNm::new(10_000_000, 20_500_000),
                width_nm: 50_000,
                cap_style: CapStyle::Round,
            },
        });
        board.layers.push(layer);

        let resolved = resolve_component_selection(&board, 0, 0).expect("resolved component");
        assert_eq!(resolved.part_kind, ComponentPartKind::PnpOriginCross);
        assert_eq!(resolved.refdes.as_deref(), Some("U1"));
        assert_eq!(resolved.value.as_deref(), Some("10k"));
        assert_eq!(resolved.footprint.as_deref(), Some("R_0603"));
        assert_eq!(resolved.origin_nm, Some(PointNm::new(10_000_000, 20_000_000)));
        assert_eq!(resolved.group_primitives, vec![(0, 0), (0, 1)]);

        // Selecting the second arm produces the exact same group
        let group_from_arm2 = expand_selection_group(&board, (0, 1));
        assert_eq!(group_from_arm2, vec![(0, 0), (0, 1)]);
    }
}
