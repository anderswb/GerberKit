//! Physical-vs-logical netlist verification (`PF021`–`PF023`).
//!
//! Compares an extracted [`PhysicalNetlist`] against the board's logical netlist sources
//! (IPC-D-356 and/or Gerber X2 `%TO.N`) and reports opens, shorts, and unmatched pads.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use pcb_ir::{
    Board, LayerRole, LogicalNetlist, NetKind, NetRef, NetlistPadShape, NetlistSourceKind,
    PhysicalNetId, PhysicalNetlist, PointNm, Polarity, PolygonNm, ResolvedLayer, SymbolId,
};
use serde::{Deserialize, Serialize};

use crate::preflight::{PreflightFinding, PreflightRuleId, PreflightSeverity};

/// Logical netlist source that physical connectivity can be verified against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum LogicalNetlistSource {
    Ipc356,
    GerberX2,
}

impl LogicalNetlistSource {
    /// Display label used in finding text (e.g. `"IPC-D-356"`).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Ipc356 => "IPC-D-356",
            Self::GerberX2 => "Gerber X2",
        }
    }
}

/// Which logical source(s) [`verify_netlists`] checks against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum NetlistVerifyTarget {
    /// IPC-D-356 when present, otherwise Gerber X2.
    #[default]
    Auto,
    Ipc356Only,
    GerberX2Only,
    /// Every detected source; findings are tagged with their source.
    All,
}

/// A logical netlist source detected on a board.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct DetectedNetlistSource {
    pub source: LogicalNetlistSource,
    pub net_count: usize,
}

/// Detect the logical netlist sources available on `board` (IPC-D-356 first).
pub fn detect_logical_sources(board: &Board) -> Vec<DetectedNetlistSource> {
    let mut out = Vec::new();
    if let Some(nl) = &board.netlist
        && !nl.nets.is_empty()
    {
        out.push(DetectedNetlistSource {
            source: LogicalNetlistSource::Ipc356,
            net_count: nl.nets.len(),
        });
    }
    let mut x2_nets: BTreeSet<SymbolId> = BTreeSet::new();
    let mut has_x2 = false;
    for (_, layer) in copper_layers(board) {
        for prim in &layer.primitives {
            match &board.meta.get(prim.meta_id).nets {
                NetRef::Nets(syms) => {
                    has_x2 = true;
                    x2_nets.extend(syms.iter().copied());
                }
                NetRef::NoConnect => has_x2 = true,
                NetRef::Unassigned | NetRef::Unconnected => {}
            }
        }
    }
    if has_x2 {
        out.push(DetectedNetlistSource {
            source: LogicalNetlistSource::GerberX2,
            net_count: x2_nets.len(),
        });
    }
    out
}

/// Verify `physical` connectivity against the logical netlist source(s) selected by `target`.
///
/// When `misaligned_netlist` is `true` (`PF020` fired), per-pad `PF023` findings are replaced
/// by a single summary note.
pub fn verify_netlists(
    board: &Board,
    physical: &PhysicalNetlist,
    target: NetlistVerifyTarget,
    misaligned_netlist: bool,
) -> Vec<PreflightFinding> {
    let detected: Vec<LogicalNetlistSource> = detect_logical_sources(board)
        .into_iter()
        .map(|d| d.source)
        .collect();
    let has = |s| detected.contains(&s);
    let sources: Vec<LogicalNetlistSource> = match target {
        NetlistVerifyTarget::Auto => detected.first().copied().into_iter().collect(),
        NetlistVerifyTarget::Ipc356Only => has(LogicalNetlistSource::Ipc356)
            .then_some(LogicalNetlistSource::Ipc356)
            .into_iter()
            .collect(),
        NetlistVerifyTarget::GerberX2Only => has(LogicalNetlistSource::GerberX2)
            .then_some(LogicalNetlistSource::GerberX2)
            .into_iter()
            .collect(),
        NetlistVerifyTarget::All => detected.clone(),
    };
    let tag = target == NetlistVerifyTarget::All && sources.len() > 1;

    let mut findings = Vec::new();
    for source in sources {
        let mut fs = match source {
            LogicalNetlistSource::Ipc356 => match &board.netlist {
                Some(nl) => verify_ipc356(board, nl, physical, misaligned_netlist),
                None => Vec::new(),
            },
            LogicalNetlistSource::GerberX2 => verify_x2(board, physical),
        };
        if tag {
            let label = match source {
                LogicalNetlistSource::Ipc356 => board
                    .netlist
                    .as_ref()
                    .map_or(source.label(), netlist_source_label),
                LogicalNetlistSource::GerberX2 => source.label(),
            };
            for f in &mut fs {
                f.title = format!("[{label}] {}", f.title);
            }
        }
        findings.extend(fs);
    }
    findings
}

fn copper_layers(board: &Board) -> impl Iterator<Item = (usize, &pcb_ir::Layer)> {
    board
        .layers
        .iter()
        .enumerate()
        .filter(|(_, l)| matches!(l.role, LayerRole::Copper { .. }))
}

fn finding(
    rule_id: PreflightRuleId,
    severity: PreflightSeverity,
    title: String,
    detail: String,
    location_nm: Option<PointNm>,
    physical_nets: Vec<PhysicalNetId>,
) -> PreflightFinding {
    PreflightFinding {
        rule_id,
        severity,
        title,
        detail,
        layer_idx: None,
        file: None,
        location_nm,
        affected_features: Vec::new(),
        physical_nets,
        quick_action: None,
    }
}

fn fmt_mm(p: PointNm) -> String {
    format!(
        "({:.3}, {:.3}) mm",
        pcb_ir::nm_to_mm(p.x),
        pcb_ir::nm_to_mm(p.y)
    )
}

fn join_names_capped(names: &BTreeSet<String>, max_show: usize) -> String {
    if names.len() <= max_show {
        return names.iter().cloned().collect::<Vec<_>>().join(", ");
    }
    let head = names
        .iter()
        .take(max_show)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    format!("{head}, … (+{} more)", names.len() - max_show)
}

// ---------------------------------------------------------------------------
// IPC-D-356
// ---------------------------------------------------------------------------

fn pad_radius_nm(shape: NetlistPadShape) -> i64 {
    match shape {
        NetlistPadShape::Circle { diameter_nm } => diameter_nm / 2,
        NetlistPadShape::Rectangle {
            width_nm,
            height_nm,
        } => width_nm.min(height_nm) / 2,
        NetlistPadShape::RoundOrSquare { size_nm } => size_nm / 2,
        NetlistPadShape::Unknown | NetlistPadShape::RawB(_) => 0,
    }
}

fn copper_indices_for(layer: ResolvedLayer, max_copper: u16) -> Vec<u16> {
    match layer {
        ResolvedLayer::Top => vec![1],
        ResolvedLayer::Bottom => vec![max_copper],
        ResolvedLayer::Inner(n) => vec![n],
        ResolvedLayer::Both => vec![1, max_copper],
        ResolvedLayer::Span { from, to } => (from.min(to)..=from.max(to)).collect(),
        ResolvedLayer::Unknown => (1..=max_copper).collect(),
    }
}

/// Squared distance from `p` to segment `a`–`b`.
fn seg_dist_sq(p: PointNm, a: PointNm, b: PointNm) -> f64 {
    let (px, py) = (p.x as f64, p.y as f64);
    let (ax, ay) = (a.x as f64, a.y as f64);
    let (dx, dy) = (b.x as f64 - ax, b.y as f64 - ay);
    let len_sq = dx * dx + dy * dy;
    let t = if len_sq > 0.0 {
        (((px - ax) * dx + (py - ay) * dy) / len_sq).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (cx, cy) = (ax + t * dx - px, ay + t * dy - py);
    cx * cx + cy * cy
}

/// Minimum squared distance from `p` to any edge of `poly`.
fn polygon_dist_sq(poly: &PolygonNm, p: PointNm) -> f64 {
    std::iter::once(&poly.outer)
        .chain(&poly.holes)
        .flat_map(|ring| {
            let n = ring.len();
            (0..n).map(move |i| seg_dist_sq(p, ring[i], ring[(i + 1) % n]))
        })
        .fold(f64::INFINITY, f64::min)
}

/// Physical net at `p` on copper layer `layer_idx` (1-based `copper_index`), falling back
/// to the nearest island within `tol`.
fn lookup_net(
    physical: &PhysicalNetlist,
    layer_idx: usize,
    copper_index: u16,
    p: PointNm,
    tol: i64,
) -> Option<PhysicalNetId> {
    if let Some(net) = physical.net_at_copper_layer(layer_idx, copper_index, p) {
        return Some(net);
    }
    if tol <= 0 {
        return None;
    }
    let tol_sq = (tol as f64) * (tol as f64);
    physical
        .islands
        .iter()
        .zip(&physical.island_to_net)
        .filter(|(isl, _)| isl.layer_idx == layer_idx && isl.bbox.expand_by(tol).contains_point(p))
        .map(|(isl, &net)| (polygon_dist_sq(&isl.polygon, p), net))
        .filter(|&(d, _)| d <= tol_sq)
        .min_by(|a, b| a.0.total_cmp(&b.0))
        .map(|(_, net)| net)
}

fn netlist_source_label(nl: &LogicalNetlist) -> &'static str {
    match nl.source_kind {
        Some(NetlistSourceKind::IpcD356) => "IPC-D-356",
        Some(NetlistSourceKind::IpcD356A) => "IPC-D-356A",
        Some(NetlistSourceKind::IpcD356B) => "IPC-D-356B",
        Some(NetlistSourceKind::OdbPP) => "ODB++",
        Some(NetlistSourceKind::Ipc2581) => "IPC-2581",
        Some(NetlistSourceKind::GerberX2) => "Gerber X2",
        None => LogicalNetlistSource::Ipc356.label(),
    }
}

fn ipc_net_name(board: &Board, nl: &LogicalNetlist, net_idx: u32) -> String {
    match nl.nets.get(net_idx as usize) {
        Some(net) if net.kind == NetKind::Unconnected => "N/C".to_owned(),
        Some(net) => board
            .interner
            .resolve(net.name)
            .map_or_else(|| format!("Net {net_idx}"), str::to_owned),
        None => format!("Net {net_idx}"),
    }
}

fn verify_ipc356(
    board: &Board,
    nl: &LogicalNetlist,
    physical: &PhysicalNetlist,
    misaligned_netlist: bool,
) -> Vec<PreflightFinding> {
    let cu_layers: HashMap<u16, usize> = copper_layers(board)
        .filter_map(|(li, l)| match l.role {
            LayerRole::Copper { index, .. } => Some((index, li)),
            _ => None,
        })
        .collect();
    let max_copper = cu_layers.keys().copied().max().unwrap_or(0);
    if max_copper == 0 {
        return Vec::new();
    }

    // logical net -> physical net -> first pad location
    let mut net_to_phys: BTreeMap<u32, BTreeMap<PhysicalNetId, PointNm>> = BTreeMap::new();
    // physical net -> logical net -> first pad location
    let mut phys_to_nets: BTreeMap<PhysicalNetId, BTreeMap<u32, PointNm>> = BTreeMap::new();
    let mut unmatched: Vec<(u32, PointNm)> = Vec::new();

    for ps in &nl.padstacks {
        let pos = nl.registered_position(ps);
        let mut layers: Vec<(u16, i64)> = Vec::new();
        let hole_radius = ps
            .hole
            .map(|h| h.diameter_nm / 2)
            .filter(|&r| r > 0)
            .unwrap_or(0);
        if ps.points.is_empty() {
            let span = ps
                .span
                .map_or(ResolvedLayer::Unknown, |(from, to)| ResolvedLayer::Span {
                    from,
                    to,
                });
            layers.extend(
                copper_indices_for(span, max_copper)
                    .into_iter()
                    .map(|c| (c, hole_radius)),
            );
        }
        for pt in &ps.points {
            let r = match pad_radius_nm(pt.pad_shape) {
                0 => hole_radius,
                r => r,
            };
            layers.extend(
                copper_indices_for(pt.resolved_layer, max_copper)
                    .into_iter()
                    .map(|c| (c, r)),
            );
        }
        let mut hits: BTreeSet<PhysicalNetId> = BTreeSet::new();
        for (cu, radius) in layers {
            let Some(&li) = cu_layers.get(&cu) else {
                continue;
            };
            let tol = physical.touch_tolerance_nm.max(0) + radius;
            if let Some(net) = lookup_net(physical, li, cu, pos, tol) {
                hits.insert(net);
            }
        }
        if hits.is_empty() {
            unmatched.push((ps.net_idx, pos));
            continue;
        }
        for net in hits {
            net_to_phys
                .entry(ps.net_idx)
                .or_default()
                .entry(net)
                .or_insert(pos);
            phys_to_nets
                .entry(net)
                .or_default()
                .entry(ps.net_idx)
                .or_insert(pos);
        }
    }

    let mut findings = Vec::new();
    let src = netlist_source_label(nl);

    for (&net_idx, phys) in &net_to_phys {
        let kind = nl.nets.get(net_idx as usize).map(|n| n.kind);
        if phys.len() < 2 || kind == Some(NetKind::Unconnected) {
            continue;
        }
        let name = ipc_net_name(board, nl, net_idx);
        let loc = phys.values().nth(1).copied();
        findings.push(finding(
            PreflightRuleId::PF021NetlistOpen,
            PreflightSeverity::Error,
            format!("Net '{name}' is open ({} islands)", phys.len()),
            format!(
                "{src} net '{name}' is split across {} disconnected copper islands. Pads that should be connected are not.",
                phys.len()
            ),
            loc,
            phys.keys().copied().collect(),
        ));
    }

    for (&net, nets) in &phys_to_nets {
        // Exclude `NetKind::Unconnected` (`N/C`) pads (e.g. mechanical/shield/mounting pads)
        // from short-circuit detection — only distinct connected logical nets can short.
        let connected: Vec<(u32, PointNm)> = nets
            .iter()
            .filter(|&(&n, _)| {
                !nl.nets
                    .get(n as usize)
                    .is_some_and(|ln| ln.kind == NetKind::Unconnected)
            })
            .map(|(&n, &pos)| (n, pos))
            .collect();
        if connected.len() < 2 {
            continue;
        }
        let names: BTreeSet<String> = connected
            .iter()
            .map(|&(n, _)| ipc_net_name(board, nl, n))
            .collect();
        let title_names = join_names_capped(&names, 4);
        let detail_names = join_names_capped(&names, 20);
        findings.push(finding(
            PreflightRuleId::PF022NetlistShort,
            PreflightSeverity::Error,
            format!("Short between {title_names}"),
            format!(
                "One copper island connects {} {src} nets that should be separate: {detail_names}.",
                connected.len()
            ),
            connected.get(1).map(|&(_, pos)| pos),
            vec![net],
        ));
    }

    if misaligned_netlist {
        if !unmatched.is_empty() {
            findings.push(finding(
                PreflightRuleId::PF023UnmatchedNetlistPad,
                PreflightSeverity::Info,
                format!("{} netlist pads not on copper", unmatched.len()),
                format!(
                    "{} {src} pads do not land on copper. The netlist appears misaligned (PF020); fix its registration before reviewing individual pads.",
                    unmatched.len()
                ),
                unmatched.first().map(|&(_, p)| p),
                Vec::new(),
            ));
        }
    } else {
        for (net_idx, pos) in unmatched {
            let name = ipc_net_name(board, nl, net_idx);
            findings.push(finding(
                PreflightRuleId::PF023UnmatchedNetlistPad,
                PreflightSeverity::Warning,
                format!("Netlist pad on '{name}' has no copper"),
                format!(
                    "{src} pad for net '{name}' at {} does not land on any copper feature.",
                    fmt_mm(pos)
                ),
                Some(pos),
                Vec::new(),
            ));
        }
    }

    findings
}

// ---------------------------------------------------------------------------
// Gerber X2 (%TO.N)
// ---------------------------------------------------------------------------

fn uf_find(parent: &mut HashMap<SymbolId, SymbolId>, s: SymbolId) -> SymbolId {
    let mut root = s;
    while let Some(&p) = parent.get(&root) {
        if p == root {
            break;
        }
        root = p;
    }
    let mut cur = s;
    while cur != root {
        let next = parent[&cur];
        parent.insert(cur, root);
        cur = next;
    }
    root
}

#[derive(Default)]
struct X2Phys {
    named: BTreeSet<SymbolId>,
    no_connect: bool,
    features: Vec<(usize, usize)>,
}

fn verify_x2(board: &Board, physical: &PhysicalNetlist) -> Vec<PreflightFinding> {
    let mut parent: HashMap<SymbolId, SymbolId> = HashMap::new();
    let mut net_to_phys: BTreeMap<SymbolId, BTreeMap<PhysicalNetId, (usize, usize)>> =
        BTreeMap::new();
    let mut phys: BTreeMap<PhysicalNetId, X2Phys> = BTreeMap::new();

    // (layer_idx, prim_idx) -> every physical net containing a piece of that primitive
    // (a trace split by an NPTH cutout contributes to several islands).
    let mut prim_nets: HashMap<(usize, u32), Vec<PhysicalNetId>> = HashMap::new();
    for (isl, &net) in physical.islands.iter().zip(&physical.island_to_net) {
        for &p in &isl.source_primitives {
            let v = prim_nets.entry((isl.layer_idx, p)).or_default();
            if !v.contains(&net) {
                v.push(net);
            }
        }
    }
    for (b, net) in physical.bridges.iter().zip(&physical.bridge_to_net) {
        if let Some(net) = *net {
            let v = prim_nets.entry((b.layer_idx, b.prim_idx)).or_default();
            if !v.contains(&net) {
                v.push(net);
            }
        }
    }

    for (li, layer) in copper_layers(board) {
        for (pi, prim) in layer.primitives.iter().enumerate() {
            if prim.polarity != Polarity::Dark {
                continue;
            }
            let nets = &board.meta.get(prim.meta_id).nets;
            if !matches!(nets, NetRef::Nets(_) | NetRef::NoConnect) {
                continue;
            }
            let Some(pids) = u32::try_from(pi).ok().and_then(|p| prim_nets.get(&(li, p))) else {
                continue;
            };
            for &pid in pids {
                let entry = phys.entry(pid).or_default();
                entry.features.push((li, pi));
                match nets {
                    NetRef::Nets(syms) => {
                        for &s in syms {
                            parent.entry(s).or_insert(s);
                            entry.named.insert(s);
                            net_to_phys
                                .entry(s)
                                .or_default()
                                .entry(pid)
                                .or_insert((li, pi));
                        }
                    }
                    _ => entry.no_connect = true,
                }
            }
            // Multi-name primitive = intentional net-tie.
            if let NetRef::Nets(syms) = nets
                && let Some((&first, rest)) = syms.split_first()
            {
                for &s in rest {
                    let (a, b) = (uf_find(&mut parent, first), uf_find(&mut parent, s));
                    if a != b {
                        parent.insert(b, a);
                    }
                }
            }
        }
    }

    let name = |s: SymbolId| {
        board
            .interner
            .resolve(s)
            .map_or_else(|| format!("{s:?}"), str::to_owned)
    };
    let location = |pid: PhysicalNetId, (li, pi): (usize, usize)| -> Option<PointNm> {
        let pi = u32::try_from(pi).ok()?;
        physical
            .islands
            .iter()
            .zip(&physical.island_to_net)
            .find(|(isl, n)| {
                **n == pid && isl.layer_idx == li && isl.source_primitives.contains(&pi)
            })
            .map(|(isl, _)| isl.bbox.center())
            .or_else(|| physical.nets.get(pid.0 as usize)?.bbox.map(|b| b.center()))
    };

    let mut findings = Vec::new();
    let src = LogicalNetlistSource::GerberX2.label();

    for (&sym, pmap) in &net_to_phys {
        if pmap.len() < 2 {
            continue;
        }
        let n = name(sym);
        let (&pid, &feat) = pmap.iter().nth(1).expect("len >= 2");
        let mut f = finding(
            PreflightRuleId::PF021NetlistOpen,
            PreflightSeverity::Error,
            format!("Net '{n}' is open ({} islands)", pmap.len()),
            format!(
                "{src} net '{n}' is split across {} disconnected copper islands. Features that should be connected are not.",
                pmap.len()
            ),
            location(pid, feat),
            pmap.keys().copied().collect(),
        );
        f.layer_idx = Some(feat.0);
        f.affected_features = pmap.values().copied().collect();
        findings.push(f);
    }

    for (&pid, info) in &phys {
        let roots: BTreeSet<SymbolId> = info
            .named
            .iter()
            .map(|&s| uf_find(&mut parent, s))
            .collect();
        let groups = roots.len() + usize::from(info.no_connect);
        if groups < 2 {
            continue;
        }
        let mut names: BTreeSet<String> = info.named.iter().map(|&s| name(s)).collect();
        if info.no_connect {
            names.insert("N/C".to_owned());
        }
        let title_names = join_names_capped(&names, 4);
        let detail_names = join_names_capped(&names, 20);
        let feat = info.features[0];
        let mut f = finding(
            PreflightRuleId::PF022NetlistShort,
            PreflightSeverity::Error,
            format!("Short between {title_names}"),
            format!(
                "One copper island connects {groups} {src} nets that should be separate: {detail_names}."
            ),
            location(pid, feat),
            vec![pid],
        );
        f.layer_idx = Some(feat.0);
        f.affected_features = info.features.clone();
        findings.push(f);
    }

    findings
}
