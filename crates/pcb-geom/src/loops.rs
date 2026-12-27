//! Junction-aware closed-loop extraction and connected-stroke chaining.
//!
//! Shared by automatic board profile reconstruction (`pcb-import`) and
//! interactive outline picking / building from selected strokes (`pcb-ui`).

use std::collections::{HashMap, HashSet, VecDeque};

use pcb_ir::{
    ApertureTransform, BBoxNm, Contour, ContourSegment, Layer, PointNm, Primitive, PrimitiveKind,
};
use rstar::{AABB, RTree, RTreeObject};

use crate::normalize::{DRC_ARC_TOL_NM, linearize_contour};
use crate::predicates::{
    arc_centerline_bbox, point_to_arc_closest, point_to_segment_dist_sq, ring_signed_area2_i128,
};

/// Result of extracting closed loops from stroke/arc geometry.
#[derive(Debug, Clone, Default)]
pub struct ExtractedLoops {
    /// Simple closed loops (watertight, consistently CCW-oriented for polygonal/arc cycles).
    pub closed: Vec<Contour>,
    /// Number of connected open-chain components pruned as dangling spurs.
    pub open_chains: usize,
    /// First degree-1 open endpoint encountered (for diagnostic location markers).
    pub first_open_endpoint: Option<PointNm>,
    /// All degree-1 open endpoints before spur pruning (for interactive gap markers).
    pub open_endpoints: Vec<PointNm>,
}

/// Collect closed contours (`Region`, `full_circle` arcs) and open stroke segments
/// (`TraceSegment`, non-full `TraceArc`) from an entire [`Layer`], expanding `BlockInstance`s.
pub fn collect_layer_loop_geometry(
    layer: &Layer,
    include_regions: bool,
) -> (Vec<Contour>, Vec<ContourSegment>) {
    let mut regions = Vec::new();
    let mut segments = Vec::new();
    collect_primitives_loop_geometry(
        &layer.primitives,
        layer,
        PointNm::ZERO,
        ApertureTransform::IDENTITY,
        include_regions,
        &mut regions,
        &mut segments,
    );
    (regions, segments)
}

/// Collect closed contours and open stroke segments from a specific subset of top-level
/// primitive indices in `layer`.
pub fn collect_selected_loop_geometry(
    layer: &Layer,
    prim_indices: &[usize],
) -> (Vec<Contour>, Vec<ContourSegment>) {
    let mut regions = Vec::new();
    let mut segments = Vec::new();
    for &idx in prim_indices {
        if let Some(prim) = layer.primitives.get(idx) {
            collect_primitive_loop_geometry(
                prim,
                layer,
                PointNm::ZERO,
                ApertureTransform::IDENTITY,
                true,
                &mut regions,
                &mut segments,
            );
        }
    }
    (regions, segments)
}

/// BFS over endpoint distance `<= snap_tol_nm` on top-level `TraceSegment` / non-full `TraceArc`
/// primitives in `layer`, returning all primitive indices transitively connected to `seed_prim_idx`.
pub fn chain_connected_primitives(
    layer: &Layer,
    seed_prim_idx: usize,
    snap_tol_nm: i64,
) -> Vec<usize> {
    let Some(seed_prim) = layer.primitives.get(seed_prim_idx) else {
        return Vec::new();
    };
    if stroke_endpoints(seed_prim).is_none() {
        return vec![seed_prim_idx];
    }

    let tol = snap_tol_nm.max(0);
    let tol_sq = i128::from(tol) * i128::from(tol);
    let tol_f = tol as f64;

    let mut stroke_ends: HashMap<usize, (PointNm, PointNm)> = HashMap::new();
    let mut entries: Vec<EndpointEntry> = Vec::new();
    for (idx, prim) in layer.primitives.iter().enumerate() {
        if let Some((s, e)) = stroke_endpoints(prim) {
            stroke_ends.insert(idx, (s, e));
            entries.push(EndpointEntry { pos: s, id: idx });
            if e != s {
                entries.push(EndpointEntry { pos: e, id: idx });
            }
        }
    }

    let tree = RTree::bulk_load(entries);
    let mut visited: HashSet<usize> = HashSet::new();
    let mut queue: VecDeque<usize> = VecDeque::new();
    visited.insert(seed_prim_idx);
    queue.push_back(seed_prim_idx);

    while let Some(curr) = queue.pop_front() {
        let Some(&(s, e)) = stroke_ends.get(&curr) else {
            continue;
        };
        for pt in [s, e] {
            let env = AABB::from_corners(
                [pt.x as f64 - tol_f, pt.y as f64 - tol_f],
                [pt.x as f64 + tol_f, pt.y as f64 + tol_f],
            );
            for cand in tree.locate_in_envelope_intersecting(&env) {
                if !visited.contains(&cand.id) && pt.dist_sq(cand.pos) <= tol_sq {
                    visited.insert(cand.id);
                    queue.push_back(cand.id);
                }
            }
        }
    }

    let mut result: Vec<usize> = visited.into_iter().collect();
    result.sort_unstable();
    result
}

/// Extract all simple closed loops from `layer` (combining `Region` / `full_circle` contours
/// with junction-aware cycle extraction over `TraceSegment` / `TraceArc` strokes).
pub fn extract_closed_loops_from_layer(
    layer: &Layer,
    snap_tol_nm: i64,
    include_regions: bool,
) -> ExtractedLoops {
    let (regions, segments) = collect_layer_loop_geometry(layer, include_regions);
    let mut extracted = extract_closed_loops_from_segments(&segments, snap_tol_nm);
    let mut closed = Vec::with_capacity(regions.len() + extracted.closed.len());
    for c in regions {
        if !c.segments.is_empty() {
            closed.push(c);
        }
    }
    closed.append(&mut extracted.closed);
    extracted.closed = closed;
    extracted
}

/// Junction-aware closed-loop extraction from arbitrary `ContourSegment` strokes:
/// 1. Snap endpoints within `snap_tol_nm` into canonical vertices via an R-tree.
/// 2. Split segments at T-junctions where another canonical vertex lies strictly inside
///    a `Line` or `Arc` within `snap_tol_nm`.
/// 3. Deduplicate identical undirected edges.
/// 4. Iteratively prune degree-1 dangling spurs (dimension ticks, text strokes, leader lines).
/// 5. Extract simple closed cycles via half-edge minimal-turn-angle face walking.
pub fn extract_closed_loops_from_segments(
    segments: &[ContourSegment],
    snap_tol_nm: i64,
) -> ExtractedLoops {
    let tol = snap_tol_nm.max(0);
    let tol_sq = i128::from(tol) * i128::from(tol);
    let tol_f = tol as f64;

    let mut full_circle_loops: Vec<Contour> = Vec::new();
    let mut open_segs: Vec<ContourSegment> = Vec::with_capacity(segments.len());

    for &seg in segments {
        match seg {
            ContourSegment::Line { start, end } => {
                if start != end {
                    open_segs.push(seg);
                }
            }
            ContourSegment::Arc {
                start,
                end,
                full_circle,
                ..
            } => {
                if full_circle {
                    full_circle_loops.push(Contour {
                        segments: vec![seg],
                    });
                } else if start != end {
                    open_segs.push(seg);
                }
            }
        }
    }

    if open_segs.is_empty() {
        return ExtractedLoops {
            closed: full_circle_loops,
            ..ExtractedLoops::default()
        };
    }

    // Step 1: Canonical vertex clustering via R-tree + Disjoint Set Union.
    let mut unique_pts: Vec<PointNm> = Vec::new();
    let mut pt_to_raw: HashMap<PointNm, usize> = HashMap::new();
    let mut intern_raw = |p: PointNm| -> usize {
        if let Some(&id) = pt_to_raw.get(&p) {
            id
        } else {
            let id = unique_pts.len();
            unique_pts.push(p);
            pt_to_raw.insert(p, id);
            id
        }
    };

    let raw_pairs: Vec<(usize, usize)> = open_segs
        .iter()
        .map(|&s| (intern_raw(seg_start(s)), intern_raw(seg_end(s))))
        .collect();

    let mut dsu = Dsu::new(unique_pts.len());
    if tol > 0 && unique_pts.len() > 1 {
        let entries: Vec<EndpointEntry> = unique_pts
            .iter()
            .enumerate()
            .map(|(id, &pos)| EndpointEntry { pos, id })
            .collect();
        let tree = RTree::bulk_load(entries);
        for (id, &pos) in unique_pts.iter().enumerate() {
            let env = AABB::from_corners(
                [pos.x as f64 - tol_f, pos.y as f64 - tol_f],
                [pos.x as f64 + tol_f, pos.y as f64 + tol_f],
            );
            for cand in tree.locate_in_envelope_intersecting(&env) {
                if cand.id > id && pos.dist_sq(cand.pos) <= tol_sq {
                    dsu.union(id, cand.id);
                }
            }
        }
    }

    let mut root_to_vid: HashMap<usize, usize> = HashMap::new();
    let mut vertices: Vec<PointNm> = Vec::new();
    let mut raw_to_vid: Vec<usize> = vec![0; unique_pts.len()];
    for (raw_id, slot) in raw_to_vid.iter_mut().enumerate() {
        let root = dsu.find(raw_id);
        let vid = *root_to_vid.entry(root).or_insert_with(|| {
            let id = vertices.len();
            vertices.push(unique_pts[root]);
            id
        });
        *slot = vid;
    }

    let mut initial_edges: Vec<(usize, usize, ContourSegment)> =
        Vec::with_capacity(open_segs.len());
    for (seg, (ru, rv)) in open_segs.into_iter().zip(raw_pairs) {
        let u = raw_to_vid[ru];
        let v = raw_to_vid[rv];
        if u == v {
            continue;
        }
        let snapped = snap_segment_endpoints(seg, vertices[u], vertices[v]);
        initial_edges.push((u, v, snapped));
    }

    // Step 2: T-junction splitting where a canonical vertex lies strictly inside a segment.
    let v_tree = RTree::bulk_load(
        vertices
            .iter()
            .enumerate()
            .map(|(id, &pos)| EndpointEntry { pos, id })
            .collect(),
    );

    let mut split_edges: Vec<(usize, usize, ContourSegment)> =
        Vec::with_capacity(initial_edges.len());
    for (u, v, seg) in initial_edges {
        let pu = vertices[u];
        let pv = vertices[v];
        let bb = segment_bbox(seg);
        let env = AABB::from_corners(
            [bb.min.x as f64 - tol_f, bb.min.y as f64 - tol_f],
            [bb.max.x as f64 + tol_f, bb.max.y as f64 + tol_f],
        );

        let mut splits: Vec<(f64, usize)> = Vec::new();
        for cand in v_tree.locate_in_envelope_intersecting(&env) {
            let w = cand.id;
            if w == u || w == v {
                continue;
            }
            let pw = cand.pos;
            if pw.dist_sq(pu) <= tol_sq || pw.dist_sq(pv) <= tol_sq {
                continue;
            }
            if let Some(t) = interior_split_param(seg, pu, pv, pw, tol_f, tol_sq) {
                splits.push((t, w));
            }
        }

        if splits.is_empty() {
            split_edges.push((u, v, seg));
        } else {
            splits.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut prev_v = u;
            for (_, w) in splits {
                if w != prev_v {
                    split_edges.push((prev_v, w, sub_segment(seg, vertices[prev_v], vertices[w])));
                    prev_v = w;
                }
            }
            if prev_v != v {
                split_edges.push((prev_v, v, sub_segment(seg, vertices[prev_v], vertices[v])));
            }
        }
    }

    // Step 3: Deduplicate identical undirected edges.
    let mut seen_edges: HashSet<EdgeKey> = HashSet::with_capacity(split_edges.len());
    let mut edges: Vec<GraphEdge> = Vec::with_capacity(split_edges.len());
    for (u, v, seg) in split_edges {
        if u == v {
            continue;
        }
        let key = edge_key(u, v, seg);
        if seen_edges.insert(key) {
            edges.push(GraphEdge { u, v, seg });
        }
    }

    if edges.is_empty() {
        return ExtractedLoops {
            closed: full_circle_loops,
            ..ExtractedLoops::default()
        };
    }

    // Step 4: Iteratively prune degree-1 dangling spurs.
    let num_v = vertices.len();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); num_v];
    for (e_idx, e) in edges.iter().enumerate() {
        adj[e.u].push(e_idx);
        adj[e.v].push(e_idx);
    }

    let mut deg: Vec<usize> = adj.iter().map(Vec::len).collect();
    let mut alive: Vec<bool> = vec![true; edges.len()];
    let mut open_endpoints: Vec<PointNm> = Vec::new();
    let mut prune_queue: VecDeque<usize> = VecDeque::new();

    for (v, &d) in deg.iter().enumerate() {
        if d == 1 {
            open_endpoints.push(vertices[v]);
            prune_queue.push_back(v);
        }
    }

    let mut any_pruned = false;
    while let Some(v) = prune_queue.pop_front() {
        if deg[v] != 1 {
            continue;
        }
        let Some(&e_idx) = adj[v].iter().find(|&&ei| alive[ei]) else {
            continue;
        };
        alive[e_idx] = false;
        any_pruned = true;
        let other = if edges[e_idx].u == v {
            edges[e_idx].v
        } else {
            edges[e_idx].u
        };
        deg[v] = deg[v].saturating_sub(1);
        deg[other] = deg[other].saturating_sub(1);
        if deg[other] == 1 {
            prune_queue.push_back(other);
        }
    }

    // Count connected components of pruned (dead) edges as open chains.
    let open_chains = if any_pruned {
        count_dead_edge_components(num_v, &edges, &alive)
    } else {
        0
    };
    let first_open_endpoint = open_endpoints.first().copied();

    // Step 5: Half-edge minimal-turn-angle face walking on alive edges.
    let mut closed = full_circle_loops;
    let alive_edges: Vec<GraphEdge> = edges
        .into_iter()
        .zip(alive)
        .filter_map(|(e, is_alive)| is_alive.then_some(e))
        .collect();

    if !alive_edges.is_empty() {
        let extracted_cycles = extract_planar_cycles(num_v, &alive_edges);
        closed.extend(extracted_cycles);
    }

    ExtractedLoops {
        closed,
        open_chains,
        first_open_endpoint,
        open_endpoints,
    }
}

#[derive(Debug, Clone, Copy)]
struct EndpointEntry {
    pos: PointNm,
    id: usize,
}

impl RTreeObject for EndpointEntry {
    type Envelope = AABB<[f64; 2]>;

    fn envelope(&self) -> Self::Envelope {
        AABB::from_point([self.pos.x as f64, self.pos.y as f64])
    }
}

struct Dsu {
    parent: Vec<usize>,
}

impl Dsu {
    fn new(n: usize) -> Self {
        Self {
            parent: (0..n).collect(),
        }
    }

    fn find(&mut self, mut x: usize) -> usize {
        while self.parent[x] != x {
            self.parent[x] = self.parent[self.parent[x]];
            x = self.parent[x];
        }
        x
    }

    fn union(&mut self, a: usize, b: usize) {
        let ra = self.find(a);
        let rb = self.find(b);
        if ra != rb {
            let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
            self.parent[hi] = lo;
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct GraphEdge {
    u: usize,
    v: usize,
    seg: ContourSegment,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum EdgeKey {
    Line(usize, usize),
    Arc {
        u: usize,
        v: usize,
        center: PointNm,
        clockwise: bool,
    },
}

fn edge_key(u: usize, v: usize, seg: ContourSegment) -> EdgeKey {
    match seg {
        ContourSegment::Line { .. } => EdgeKey::Line(u.min(v), u.max(v)),
        ContourSegment::Arc {
            center, clockwise, ..
        } => {
            if u < v {
                EdgeKey::Arc {
                    u,
                    v,
                    center,
                    clockwise,
                }
            } else {
                EdgeKey::Arc {
                    u: v,
                    v: u,
                    center,
                    clockwise: !clockwise,
                }
            }
        }
    }
}

fn count_dead_edge_components(num_v: usize, edges: &[GraphEdge], alive: &[bool]) -> usize {
    let mut dead_adj: Vec<Vec<usize>> = vec![Vec::new(); num_v];
    let mut dead_verts: Vec<usize> = Vec::new();
    for (e, &is_alive) in edges.iter().zip(alive) {
        if !is_alive {
            dead_adj[e.u].push(e.v);
            dead_adj[e.v].push(e.u);
            dead_verts.push(e.u);
            dead_verts.push(e.v);
        }
    }
    let mut seen = vec![false; num_v];
    let mut components = 0usize;
    let mut queue = VecDeque::new();
    for v in dead_verts {
        if seen[v] {
            continue;
        }
        components += 1;
        seen[v] = true;
        queue.push_back(v);
        while let Some(curr) = queue.pop_front() {
            for &nxt in &dead_adj[curr] {
                if !seen[nxt] {
                    seen[nxt] = true;
                    queue.push_back(nxt);
                }
            }
        }
    }
    components
}

/// Extract simple closed cycles from a pruned graph (all vertices degree >= 2) using
/// half-edge minimal-turn-angle face walking. Includes both bounded faces and simple
/// component outer boundaries (reversed to CCW), deduplicated by undirected edge set.
fn extract_planar_cycles(num_v: usize, edges: &[GraphEdge]) -> Vec<Contour> {
    let num_he = edges.len() * 2;
    let mut out_hes: Vec<Vec<(f64, f64, usize)>> = vec![Vec::new(); num_v];

    for (e_idx, e) in edges.iter().enumerate() {
        let he_fwd = e_idx * 2;
        let he_rev = he_fwd + 1;
        let seg_fwd = e.seg;
        let seg_rev = reverse_segment(e.seg);
        let (ang_f, curv_f) = outgoing_tangent_and_curvature(seg_fwd);
        let (ang_r, curv_r) = outgoing_tangent_and_curvature(seg_rev);
        out_hes[e.u].push((ang_f, curv_f, he_fwd));
        out_hes[e.v].push((ang_r, curv_r, he_rev));
    }

    // Sort outgoing half-edges at each vertex in CCW order.
    let mut he_pos_in_vertex: Vec<usize> = vec![0; num_he];
    for list in &mut out_hes {
        list.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));
        for (pos, &(_, _, he)) in list.iter().enumerate() {
            he_pos_in_vertex[he] = pos;
        }
    }

    let he_to_vertex = |he: usize| -> usize {
        let e = &edges[he >> 1];
        if he & 1 == 0 { e.v } else { e.u }
    };
    let he_from_vertex = |he: usize| -> usize {
        let e = &edges[he >> 1];
        if he & 1 == 0 { e.u } else { e.v }
    };
    let he_segment = |he: usize| -> ContourSegment {
        let e = &edges[he >> 1];
        if he & 1 == 0 {
            e.seg
        } else {
            reverse_segment(e.seg)
        }
    };

    let mut visited_he = vec![false; num_he];
    let mut seen_cycles: HashSet<Vec<usize>> = HashSet::new();
    let mut cycles: Vec<Contour> = Vec::new();

    for start_he in 0..num_he {
        if visited_he[start_he] {
            continue;
        }
        let mut face_hes: Vec<usize> = Vec::new();
        let mut curr = start_he;
        let mut steps = 0usize;
        while !visited_he[curr] && steps <= num_he {
            visited_he[curr] = true;
            face_hes.push(curr);
            steps += 1;

            let v = he_to_vertex(curr);
            let twin = curr ^ 1;
            let list = &out_hes[v];
            let k = list.len();
            if k == 0 {
                break;
            }
            let pos = he_pos_in_vertex[twin];
            let next_pos = if pos == 0 { k - 1 } else { pos - 1 };
            curr = list[next_pos].2;
        }

        if curr != start_he || face_hes.len() < 2 {
            continue;
        }

        // Decompose the face walk into simple cycles (strips any internal bridge backtracks).
        let simple_cycles = decompose_face_into_simple_cycles(&face_hes, &he_from_vertex);
        for mut cyc in simple_cycles {
            if cyc.len() < 2 {
                continue;
            }
            // Reject cycles that traverse any undirected edge twice (bridge).
            let mut edge_ids: Vec<usize> = cyc.iter().map(|he| he >> 1).collect();
            edge_ids.sort_unstable();
            let orig_len = edge_ids.len();
            edge_ids.dedup();
            if edge_ids.len() != orig_len {
                continue;
            }
            if !seen_cycles.insert(edge_ids) {
                continue;
            }

            let segs: Vec<ContourSegment> = cyc.iter().map(|&he| he_segment(he)).collect();
            let contour = Contour { segments: segs };
            let ring = linearize_contour(&contour, DRC_ARC_TOL_NM);
            let area2 = ring_signed_area2_i128(&ring);
            if area2 == 0 {
                continue;
            }
            if area2 < 0 {
                // Reverse CW outer boundary to consistent CCW orientation.
                cyc.reverse();
                let rev_segs: Vec<ContourSegment> =
                    cyc.iter().map(|&he| he_segment(he ^ 1)).collect();
                cycles.push(Contour { segments: rev_segs });
            } else {
                cycles.push(contour);
            }
        }
    }

    cycles
}

/// Decompose a closed face walk of half-edges into vertex-simple sub-cycles.
fn decompose_face_into_simple_cycles(
    face_hes: &[usize],
    he_from_vertex: &impl Fn(usize) -> usize,
) -> Vec<Vec<usize>> {
    let mut out = Vec::new();
    let mut stack: Vec<(usize, usize)> = Vec::with_capacity(face_hes.len());
    let mut pos_in_stack: HashMap<usize, usize> = HashMap::with_capacity(face_hes.len());

    for &he in face_hes {
        let v = he_from_vertex(he);
        if let Some(&idx) = pos_in_stack.get(&v) {
            let sub: Vec<usize> = stack[idx..].iter().map(|&(_, h)| h).collect();
            for &(sv, _) in &stack[idx..] {
                pos_in_stack.remove(&sv);
            }
            stack.truncate(idx);
            if sub.len() >= 2 && !(sub.len() == 2 && (sub[0] ^ 1) == sub[1]) {
                out.push(sub);
            }
        }
        pos_in_stack.insert(v, stack.len());
        stack.push((v, he));
    }

    if stack.len() >= 2 {
        let sub: Vec<usize> = stack.into_iter().map(|(_, h)| h).collect();
        if !(sub.len() == 2 && (sub[0] ^ 1) == sub[1]) {
            out.push(sub);
        }
    }
    out
}

/// Outgoing tangent angle in `[0, 2π)` and signed curvature (`+1/R` CCW, `-1/R` CW, `0` line)
/// at `seg.start`.
fn outgoing_tangent_and_curvature(seg: ContourSegment) -> (f64, f64) {
    let tau = std::f64::consts::TAU;
    match seg {
        ContourSegment::Line { start, end } => {
            let dx = (end.x - start.x) as f64;
            let dy = (end.y - start.y) as f64;
            (dy.atan2(dx).rem_euclid(tau), 0.0)
        }
        ContourSegment::Arc {
            start,
            center,
            clockwise,
            ..
        } => {
            let rx = (start.x - center.x) as f64;
            let ry = (start.y - center.y) as f64;
            let r = rx.hypot(ry);
            let r_ang = ry.atan2(rx);
            let tangent = if clockwise {
                r_ang - std::f64::consts::FRAC_PI_2
            } else {
                r_ang + std::f64::consts::FRAC_PI_2
            };
            let curv = if r > 0.0 {
                if clockwise { -1.0 / r } else { 1.0 / r }
            } else {
                0.0
            };
            (tangent.rem_euclid(tau), curv)
        }
    }
}

fn interior_split_param(
    seg: ContourSegment,
    pu: PointNm,
    pv: PointNm,
    pw: PointNm,
    tol_f: f64,
    tol_sq: i128,
) -> Option<f64> {
    match seg {
        ContourSegment::Line { .. } => {
            if point_to_segment_dist_sq(pw, pu, pv) > tol_sq as f64 {
                return None;
            }
            let vx = (pv.x - pu.x) as f64;
            let vy = (pv.y - pu.y) as f64;
            let len_sq = vx * vx + vy * vy;
            if len_sq == 0.0 {
                return None;
            }
            let t = (((pw.x - pu.x) as f64) * vx + ((pw.y - pu.y) as f64) * vy) / len_sq;
            (t > 1e-6 && t < 1.0 - 1e-6).then_some(t)
        }
        ContourSegment::Arc {
            center,
            clockwise,
            full_circle: false,
            ..
        } => {
            let (_, dist) = point_to_arc_closest(pw, pu, pv, center, clockwise, false);
            if dist > tol_f {
                return None;
            }
            let tau = std::f64::consts::TAU;
            let start_ang = ((pu.y - center.y) as f64).atan2((pu.x - center.x) as f64);
            let end_ang = ((pv.y - center.y) as f64).atan2((pv.x - center.x) as f64);
            let w_ang = ((pw.y - center.y) as f64).atan2((pw.x - center.x) as f64);
            let (total_sweep, w_sweep) = if clockwise {
                (
                    (start_ang - end_ang).rem_euclid(tau),
                    (start_ang - w_ang).rem_euclid(tau),
                )
            } else {
                (
                    (end_ang - start_ang).rem_euclid(tau),
                    (w_ang - start_ang).rem_euclid(tau),
                )
            };
            if total_sweep > 1e-6 && w_sweep > 1e-6 && w_sweep < total_sweep - 1e-6 {
                Some(w_sweep / total_sweep)
            } else {
                None
            }
        }
        ContourSegment::Arc {
            full_circle: true, ..
        } => None,
    }
}

fn snap_segment_endpoints(seg: ContourSegment, start: PointNm, end: PointNm) -> ContourSegment {
    sub_segment(seg, start, end)
}

fn sub_segment(seg: ContourSegment, start: PointNm, end: PointNm) -> ContourSegment {
    match seg {
        ContourSegment::Line { .. } => ContourSegment::Line { start, end },
        ContourSegment::Arc {
            center,
            clockwise,
            full_circle,
            ..
        } => ContourSegment::Arc {
            start,
            end,
            center,
            clockwise,
            full_circle,
        },
    }
}

fn segment_bbox(seg: ContourSegment) -> BBoxNm {
    match seg {
        ContourSegment::Line { start, end } => BBoxNm::from_point(start).expand_point(end),
        ContourSegment::Arc {
            start,
            end,
            center,
            clockwise,
            full_circle,
        } => arc_centerline_bbox(start, end, center, clockwise, full_circle),
    }
}

fn seg_start(s: ContourSegment) -> PointNm {
    match s {
        ContourSegment::Line { start, .. } | ContourSegment::Arc { start, .. } => start,
    }
}

fn seg_end(s: ContourSegment) -> PointNm {
    match s {
        ContourSegment::Line { end, .. } | ContourSegment::Arc { end, .. } => end,
    }
}

fn reverse_segment(s: ContourSegment) -> ContourSegment {
    match s {
        ContourSegment::Line { start, end } => ContourSegment::Line {
            start: end,
            end: start,
        },
        ContourSegment::Arc {
            start,
            end,
            center,
            clockwise,
            full_circle,
        } => ContourSegment::Arc {
            start: end,
            end: start,
            center,
            clockwise: !clockwise,
            full_circle,
        },
    }
}

fn stroke_endpoints(prim: &Primitive) -> Option<(PointNm, PointNm)> {
    match &prim.kind {
        PrimitiveKind::TraceSegment { start, end, .. } if start != end => Some((*start, *end)),
        PrimitiveKind::TraceArc {
            start,
            end,
            full_circle: false,
            ..
        } if start != end => Some((*start, *end)),
        _ => None,
    }
}

fn collect_primitives_loop_geometry(
    primitives: &[Primitive],
    layer: &Layer,
    offset: PointNm,
    transform: ApertureTransform,
    include_regions: bool,
    regions: &mut Vec<Contour>,
    segments: &mut Vec<ContourSegment>,
) {
    for prim in primitives {
        collect_primitive_loop_geometry(
            prim,
            layer,
            offset,
            transform,
            include_regions,
            regions,
            segments,
        );
    }
}

fn collect_primitive_loop_geometry(
    prim: &Primitive,
    layer: &Layer,
    offset: PointNm,
    transform: ApertureTransform,
    include_regions: bool,
    regions: &mut Vec<Contour>,
    segments: &mut Vec<ContourSegment>,
) {
    let xform = |p: PointNm| transform.apply_point_with_offset(p, offset);
    let flip = transform.is_odd_mirror();

    match &prim.kind {
        PrimitiveKind::TraceSegment { start, end, .. } => {
            let s = xform(*start);
            let e = xform(*end);
            if s != e {
                segments.push(ContourSegment::Line { start: s, end: e });
            }
        }
        PrimitiveKind::TraceArc {
            start,
            end,
            center,
            clockwise,
            full_circle,
            ..
        } => {
            let seg = ContourSegment::Arc {
                start: xform(*start),
                end: xform(*end),
                center: xform(*center),
                clockwise: if flip { !*clockwise } else { *clockwise },
                full_circle: *full_circle,
            };
            if *full_circle {
                regions.push(Contour {
                    segments: vec![seg],
                });
            } else {
                segments.push(seg);
            }
        }
        PrimitiveKind::Region { contours } if include_regions => {
            for c in contours {
                let xformed = Contour {
                    segments: c
                        .segments
                        .iter()
                        .map(|seg| match *seg {
                            ContourSegment::Line { start, end } => ContourSegment::Line {
                                start: xform(start),
                                end: xform(end),
                            },
                            ContourSegment::Arc {
                                start,
                                end,
                                center,
                                clockwise,
                                full_circle,
                            } => ContourSegment::Arc {
                                start: xform(start),
                                end: xform(end),
                                center: xform(center),
                                clockwise: if flip { !clockwise } else { clockwise },
                                full_circle,
                            },
                        })
                        .collect(),
                };
                regions.push(xformed);
            }
        }
        PrimitiveKind::BlockInstance {
            block_id,
            offset: b_off,
            transform: b_xf,
            ..
        } => {
            if let Some(block) = layer.blocks.get(block_id.0 as usize) {
                collect_primitives_loop_geometry(
                    &block.primitives,
                    layer,
                    xform(*b_off),
                    transform.compose(*b_xf),
                    include_regions,
                    regions,
                    segments,
                );
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{CapStyle, LayerId, LayerRole, MM_NM, MetaId, Polarity};

    fn line(x0: i64, y0: i64, x1: i64, y1: i64) -> ContourSegment {
        ContourSegment::Line {
            start: PointNm::new(x0 * MM_NM, y0 * MM_NM),
            end: PointNm::new(x1 * MM_NM, y1 * MM_NM),
        }
    }

    #[test]
    fn t_junction_dimension_lines_do_not_break_closed_rectangle() {
        // 60x40 mm board outline with T-junction dimension witness lines touching the middle
        // of the top edge and right edge, plus a dangling spur at corner (0, 0).
        let segs = vec![
            line(0, 0, 60, 0),
            line(60, 0, 60, 40),
            line(60, 40, 0, 40),
            line(0, 40, 0, 0),
            // T-junction touching middle of top edge (30, 40) going up to (30, 55)
            line(30, 40, 30, 55),
            // T-junction touching middle of right edge (60, 20) going right to (75, 20)
            line(60, 20, 75, 20),
            // Corner leader line
            line(0, 0, -10, -10),
        ];

        let res = extract_closed_loops_from_segments(&segs, 5_000);
        assert_eq!(res.closed.len(), 1, "should extract exactly 1 closed loop");
        assert_eq!(res.open_chains, 3, "three dangling dimension/leader spurs");
        let ring = linearize_contour(&res.closed[0], DRC_ARC_TOL_NM);
        let area2 = ring_signed_area2_i128(&ring);
        let expected_area2 = 2 * i128::from(60 * MM_NM) * i128::from(40 * MM_NM);
        assert_eq!(area2, expected_area2);
    }

    #[test]
    fn rectangle_with_internal_chord_yields_halves_and_outer_boundary() {
        // 100x40 mm rectangle split by a vertical chord at x=50.
        let segs = vec![
            line(0, 0, 100, 0),
            line(100, 0, 100, 40),
            line(100, 40, 0, 40),
            line(0, 40, 0, 0),
            line(50, 0, 50, 40),
        ];
        let res = extract_closed_loops_from_segments(&segs, 5_000);
        assert_eq!(res.open_chains, 0);
        assert_eq!(res.closed.len(), 3, "two 50x40 halves + one 100x40 outer");
        let mut areas: Vec<i128> = res
            .closed
            .iter()
            .map(|c| ring_signed_area2_i128(&linearize_contour(c, DRC_ARC_TOL_NM)))
            .collect();
        areas.sort();
        let half = 2 * i128::from(50 * MM_NM) * i128::from(40 * MM_NM);
        let full = 2 * i128::from(100 * MM_NM) * i128::from(40 * MM_NM);
        assert_eq!(areas, vec![half, half, full]);
    }

    #[test]
    fn chain_connected_primitives_bfs_finds_connected_component() {
        let mut layer = Layer::new(
            LayerId(0),
            "Mech".into(),
            "mech.gm1".into(),
            LayerRole::Outline { edge_plated: false },
        );
        let segs = [
            (PointNm::new(0, 0), PointNm::new(10 * MM_NM, 0)),
            (
                PointNm::new(10 * MM_NM + 2_000, 0),
                PointNm::new(10 * MM_NM, 10 * MM_NM),
            ),
            // Disconnected segment far away
            (
                PointNm::new(50 * MM_NM, 50 * MM_NM),
                PointNm::new(60 * MM_NM, 50 * MM_NM),
            ),
            (PointNm::new(10 * MM_NM, 10 * MM_NM), PointNm::new(0, 0)),
        ];
        for (i, (s, e)) in segs.into_iter().enumerate() {
            layer.primitives.push(Primitive {
                polarity: Polarity::Dark,
                draw_order: i as u32,
                meta_id: MetaId::NONE,
                kind: PrimitiveKind::TraceSegment {
                    start: s,
                    end: e,
                    width_nm: 0,
                    cap_style: CapStyle::Round,
                },
            });
        }
        let chained = chain_connected_primitives(&layer, 0, 5_000);
        assert_eq!(chained, vec![0, 1, 3]);
    }
}
