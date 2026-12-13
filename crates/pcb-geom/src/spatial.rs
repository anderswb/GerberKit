//! Per-layer `rstar` spatial index, bounding-box computation, and polarity-aware hit-testing.

use pcb_ir::{
    ApertureDef, ApertureId, ApertureShape, ApertureTransform, BBoxNm, CapStyle, ContourSegment,
    FilePolarity, Layer, LayerId, LayerRole, MirrorMode, PointNm, Polarity, Primitive,
    PrimitiveKind,
};
use rstar::{AABB, RTree, RTreeObject};

use crate::normalize::{DRC_ARC_TOL_NM, normalize_region_contours, polygon_bbox};
use crate::predicates::{
    arc_centerline_bbox, point_in_polygon, point_in_ring, point_to_arc_closest,
    point_to_segment_dist_sq,
};

/// Indexed entry referencing a top-level primitive or `BlockInstance` inside a [`Layer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexedPrimitive {
    pub primitive_index: usize,
    pub draw_order: u32,
    pub bbox: BBoxNm,
}

impl RTreeObject for IndexedPrimitive {
    type Envelope = AABB<[f64; 2]>;

    fn envelope(&self) -> Self::Envelope {
        AABB::from_corners(
            [self.bbox.min.x as f64, self.bbox.min.y as f64],
            [self.bbox.max.x as f64, self.bbox.max.y as f64],
        )
    }
}

/// Resolved feature hit returned to the UI Inspector / overlap disambiguation stack.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HitFeature {
    pub layer_id: LayerId,
    pub primitive_index: usize,
    pub draw_order: u32,
}

/// Spatial index for a single PCB layer built over `pcb-ir`.
#[derive(Debug, Default)]
pub struct LayerSpatialIndex {
    tree: RTree<IndexedPrimitive>,
}

impl LayerSpatialIndex {
    pub fn build(entries: Vec<IndexedPrimitive>) -> Self {
        Self {
            tree: RTree::bulk_load(entries),
        }
    }

    /// Build a spatial index directly from all top-level primitives of `layer`.
    pub fn from_layer(layer: &Layer) -> Self {
        let mut entries = Vec::with_capacity(layer.primitives.len());
        for (idx, prim) in layer.primitives.iter().enumerate() {
            if let Some(bbox) = compute_primitive_bbox(prim, layer) {
                entries.push(IndexedPrimitive {
                    primitive_index: idx,
                    draw_order: prim.draw_order,
                    bbox,
                });
            }
        }
        Self::build(entries)
    }

    pub fn is_empty(&self) -> bool {
        self.tree.size() == 0
    }

    /// Visit all indexed primitives whose bounding box intersects `bbox` without allocating or sorting.
    pub fn visit_in_bbox(&self, bbox: BBoxNm, mut cb: impl FnMut(&IndexedPrimitive)) {
        let aabb = AABB::from_corners(
            [bbox.min.x as f64, bbox.min.y as f64],
            [bbox.max.x as f64, bbox.max.y as f64],
        );
        for entry in self.tree.locate_in_envelope_intersecting(&aabb) {
            cb(entry);
        }
    }

    /// Return candidate primitive indices whose bounding box intersects `point ± tolerance_nm`,
    /// sorted in reverse draw order (topmost first).
    pub fn query_point_candidates(
        &self,
        point: PointNm,
        tolerance_nm: i64,
    ) -> Vec<IndexedPrimitive> {
        let min = [
            point.x.saturating_sub(tolerance_nm) as f64,
            point.y.saturating_sub(tolerance_nm) as f64,
        ];
        let max = [
            point.x.saturating_add(tolerance_nm) as f64,
            point.y.saturating_add(tolerance_nm) as f64,
        ];
        let mut hits: Vec<IndexedPrimitive> = self
            .tree
            .locate_in_envelope_intersecting(&AABB::from_corners(min, max))
            .copied()
            .collect();
        hits.sort_by_key(|a| std::cmp::Reverse(a.draw_order));
        hits
    }

    /// Polarity-aware hit test against `layer` at `point`.
    ///
    /// Evaluates candidates in reverse draw order, recursively descending into `%AB%`/`%SR%`
    /// `BlockInstance`s without flattening. Respects `%LPC*%`, `%IPNEG*%`, and semantic
    /// `FilePolarity::Negative` copper planes so erased copper or anti-pad voids are never
    /// falsely selected as metal.
    pub fn hit_test_layer(
        &self,
        layer: &Layer,
        point: PointNm,
        tolerance_nm: i64,
    ) -> Option<HitFeature> {
        let invert_layer = is_layer_inverted_for_hit_test(layer);
        let candidates = self.query_point_candidates(point, tolerance_nm);

        for cand in candidates {
            let Some(prim) = layer.primitives.get(cand.primitive_index) else {
                continue;
            };
            if let Some(eff_polarity) =
                eval_primitive_hit(prim, layer, point, tolerance_nm, invert_layer)
            {
                return match eff_polarity {
                    Polarity::Dark => Some(HitFeature {
                        layer_id: layer.id,
                        primitive_index: cand.primitive_index,
                        draw_order: cand.draw_order,
                    }),
                    // A Clear (or anti-pad void on a negative copper plane) covers this point
                    // and erases everything beneath it on this layer.
                    Polarity::Clear => None,
                };
            }
        }
        None
    }

    /// Collect all non-erased overlapping hits on `layer` at `point` in reverse draw order.
    ///
    /// Stops as soon as a Clear-polarity (or negative-plane anti-pad) primitive covers `point`,
    /// since primitives drawn earlier underneath it were erased.
    pub fn hit_test_layer_all(
        &self,
        layer: &Layer,
        point: PointNm,
        tolerance_nm: i64,
    ) -> Vec<HitFeature> {
        let invert_layer = is_layer_inverted_for_hit_test(layer);
        let candidates = self.query_point_candidates(point, tolerance_nm);
        let mut out = Vec::new();

        for cand in candidates {
            let Some(prim) = layer.primitives.get(cand.primitive_index) else {
                continue;
            };
            if let Some(eff_polarity) =
                eval_primitive_hit(prim, layer, point, tolerance_nm, invert_layer)
            {
                match eff_polarity {
                    Polarity::Dark => out.push(HitFeature {
                        layer_id: layer.id,
                        primitive_index: cand.primitive_index,
                        draw_order: cand.draw_order,
                    }),
                    Polarity::Clear => break,
                }
            }
        }
        out
    }

    /// Query all Dark-polarity primitives on `layer` whose bounding boxes intersect `bbox`
    /// (or are fully enclosed inside `bbox` when `fully_enclosed` is `true`).
    /// Results are sorted in reverse draw order (topmost first).
    pub fn query_bbox_features(
        &self,
        layer: &Layer,
        bbox: BBoxNm,
        fully_enclosed: bool,
    ) -> Vec<HitFeature> {
        let mut out = Vec::new();
        self.visit_in_bbox(bbox, |entry| {
            let Some(prim) = layer.primitives.get(entry.primitive_index) else {
                return;
            };
            if prim.polarity == Polarity::Clear {
                return;
            }
            if fully_enclosed
                && (entry.bbox.min.x < bbox.min.x
                    || entry.bbox.max.x > bbox.max.x
                    || entry.bbox.min.y < bbox.min.y
                    || entry.bbox.max.y > bbox.max.y)
            {
                return;
            }
            out.push(HitFeature {
                layer_id: layer.id,
                primitive_index: entry.primitive_index,
                draw_order: entry.draw_order,
            });
        });
        out.sort_by_key(|f| std::cmp::Reverse(f.draw_order));
        out
    }
}

/// Extract the exact center point of a `Flash` or `DrillHit` primitive, if applicable.
pub fn flash_or_drill_center(layer: &Layer, prim_idx: usize) -> Option<PointNm> {
    let prim = layer.primitives.get(prim_idx)?;
    match prim.kind {
        PrimitiveKind::Flash { position, .. } => Some(position),
        PrimitiveKind::DrillHit { center, .. } => Some(center),
        _ => None,
    }
}

/// Extract a representative reference point for a primitive (exact center for Flash/DrillHit,
/// otherwise the bounding-box center).
pub fn primitive_reference_point(layer: &Layer, prim_idx: usize) -> Option<PointNm> {
    if let Some(pt) = flash_or_drill_center(layer, prim_idx) {
        return Some(pt);
    }
    let prim = layer.primitives.get(prim_idx)?;
    compute_primitive_bbox(prim, layer).map(BBoxNm::center)
}

/// Returns `true` when drawn Dark coverage on `layer` represents a void/anti-pad rather than metal.
fn is_layer_inverted_for_hit_test(layer: &Layer) -> bool {
    let ip_neg = layer.image_polarity == Polarity::Clear;
    let neg_copper = matches!(layer.role, LayerRole::Copper { .. })
        && layer.file_polarity == FilePolarity::Negative;
    ip_neg ^ neg_copper
}

/// Evaluate whether `prim` covers `point`, returning its effective polarity if it hits.
fn eval_primitive_hit(
    prim: &Primitive,
    layer: &Layer,
    point: PointNm,
    tolerance_nm: i64,
    invert_polarity: bool,
) -> Option<Polarity> {
    if let PrimitiveKind::BlockInstance {
        block_id,
        offset,
        transform,
        invert_polarity: block_inv,
    } = prim.kind
    {
        let block = layer.blocks.get(block_id.0 as usize)?;
        let local_pt = inverse_transform_point(point, offset, transform);
        let scale = transform.scale_f64();
        let local_tol = if scale > 1e-6 {
            ((tolerance_nm as f64) / scale).round() as i64
        } else {
            tolerance_nm
        };
        let child_inv = invert_polarity ^ block_inv;
        // Walk block primitives in reverse draw order (topmost first).
        for child in block.primitives.iter().rev() {
            if let Some(pol) = eval_primitive_hit(child, layer, local_pt, local_tol, child_inv) {
                return Some(pol);
            }
        }
        return None;
    }

    if point_in_primitive(point, tolerance_nm, prim, layer) {
        let pol = if invert_polarity {
            prim.polarity.toggled()
        } else {
            prim.polarity
        };
        Some(pol)
    } else {
        None
    }
}

/// Inverse of `transform.apply_point_with_offset(local, offset)`.
///
/// Undoes translation, then inverse rotation (`-θ`), then inverse mirror, then inverse scale (`1/s`).
pub fn inverse_transform_point(
    world_pt: PointNm,
    offset: PointNm,
    transform: ApertureTransform,
) -> PointNm {
    let mut x = (world_pt.x - offset.x) as f64;
    let mut y = (world_pt.y - offset.y) as f64;

    if transform.is_identity() {
        return PointNm::new(world_pt.x - offset.x, world_pt.y - offset.y);
    }

    if transform.rotation_udeg != 0 {
        let (sin, cos) = (-transform.rotation_radians()).sin_cos();
        let rx = x * cos - y * sin;
        let ry = x * sin + y * cos;
        x = rx;
        y = ry;
    }

    match transform.mirror {
        MirrorMode::None => {}
        MirrorMode::X => x = -x,
        MirrorMode::Y => y = -y,
        MirrorMode::XY => {
            x = -x;
            y = -y;
        }
    }

    let s = transform.scale_f64();
    if s > 0.0 && (s - 1.0).abs() > 1e-12 {
        x /= s;
        y /= s;
    }

    PointNm::new(x.round() as i64, y.round() as i64)
}

/// Look up an aperture by its internal sequential [`ApertureId`].
#[inline]
pub fn get_aperture(layer: &Layer, id: ApertureId) -> Option<&ApertureDef> {
    layer.apertures.get(id.0 as usize)
}

/// Exact point-in-primitive containment check (ignoring polarity; does not recurse into `BlockInstance`).
pub fn point_in_primitive(
    point: PointNm,
    tolerance_nm: i64,
    prim: &Primitive,
    layer: &Layer,
) -> bool {
    let tol = tolerance_nm.max(0);
    match &prim.kind {
        PrimitiveKind::Flash {
            aperture_id,
            position,
            transform,
        } => {
            let Some(ap) = get_aperture(layer, *aperture_id) else {
                return false;
            };
            let local_pt = inverse_transform_point(point, *position, *transform);
            let scale = transform.scale_f64();
            let local_tol = if scale > 1e-6 {
                ((tol as f64) / scale).round() as i64
            } else {
                tol
            };
            point_in_aperture_local(local_pt, &ap.shape, local_tol)
        }
        PrimitiveKind::TraceSegment {
            start,
            end,
            width_nm,
            cap_style,
        } => {
            let half_w = (*width_nm as f64) * 0.5 + (tol as f64);
            match cap_style {
                CapStyle::Round => {
                    let d2 = point_to_segment_dist_sq(point, *start, *end);
                    d2 <= half_w * half_w
                }
                CapStyle::Square => point_in_square_cap_segment(point, *start, *end, half_w),
            }
        }
        PrimitiveKind::TraceArc {
            start,
            end,
            center,
            clockwise,
            full_circle,
            width_nm,
        } => {
            let half_w = (*width_nm as f64) * 0.5 + (tol as f64);
            let (_, d) =
                point_to_arc_closest(point, *start, *end, *center, *clockwise, *full_circle);
            d <= half_w
        }
        PrimitiveKind::Region { contours } => {
            if let Ok(polys) = normalize_region_contours(contours, DRC_ARC_TOL_NM) {
                for poly in &polys {
                    if point_in_polygon(point, poly) {
                        return true;
                    }
                    if tol > 0 && point_near_polygon_boundary(point, poly, tol as f64) {
                        return true;
                    }
                }
            }
            false
        }
        PrimitiveKind::DrillHit {
            center,
            finished_diameter_nm,
            ..
        } => {
            let r = (*finished_diameter_nm as f64) * 0.5 + (tol as f64);
            (point.dist_sq(*center) as f64) <= r * r
        }
        PrimitiveKind::DrillSlot { path, width_nm, .. } => {
            let half_w = (*width_nm as f64) * 0.5 + (tol as f64);
            let half_w_sq = half_w * half_w;
            for seg in path {
                match *seg {
                    ContourSegment::Line { start, end } => {
                        if point_to_segment_dist_sq(point, start, end) <= half_w_sq {
                            return true;
                        }
                    }
                    ContourSegment::Arc {
                        start,
                        end,
                        center,
                        clockwise,
                        full_circle,
                    } => {
                        let (_, d) =
                            point_to_arc_closest(point, start, end, center, clockwise, full_circle);
                        if d <= half_w {
                            return true;
                        }
                    }
                }
            }
            false
        }
        PrimitiveKind::BlockInstance { .. } => false,
    }
}

/// Exact point-in-aperture test in aperture local coordinates (centered on `(0, 0)`).
pub fn point_in_aperture_local(p: PointNm, shape: &ApertureShape, tol_nm: i64) -> bool {
    let tol = tol_nm.max(0) as f64;
    let hole_check = |hole_d: Option<i64>| -> bool {
        if let Some(hd) = hole_d
            && hd > 0
        {
            let hr = (hd as f64) * 0.5 - tol;
            if hr > 0.0 && (p.dist_sq(PointNm::ZERO) as f64) < hr * hr {
                return false;
            }
        }
        true
    };

    match shape {
        ApertureShape::Circle {
            diameter_nm,
            hole_diameter_nm,
        } => {
            let r = (*diameter_nm as f64) * 0.5 + tol;
            (p.dist_sq(PointNm::ZERO) as f64) <= r * r && hole_check(*hole_diameter_nm)
        }
        ApertureShape::Rectangle {
            width_nm,
            height_nm,
            hole_diameter_nm,
        } => {
            let hx = (*width_nm as f64) * 0.5 + tol;
            let hy = (*height_nm as f64) * 0.5 + tol;
            (p.x as f64).abs() <= hx && (p.y as f64).abs() <= hy && hole_check(*hole_diameter_nm)
        }
        ApertureShape::Obround {
            width_nm,
            height_nm,
            hole_diameter_nm,
        } => {
            let w = *width_nm as f64;
            let h = *height_nm as f64;
            let r = w.min(h) * 0.5 + tol;
            let inside_outer = if w >= h {
                let half_seg = ((w - h) * 0.5).round() as i64;
                point_to_segment_dist_sq(p, PointNm::new(-half_seg, 0), PointNm::new(half_seg, 0))
                    <= r * r
            } else {
                let half_seg = ((h - w) * 0.5).round() as i64;
                point_to_segment_dist_sq(p, PointNm::new(0, -half_seg), PointNm::new(0, half_seg))
                    <= r * r
            };
            inside_outer && hole_check(*hole_diameter_nm)
        }
        ApertureShape::Polygon {
            outer_diameter_nm,
            vertices,
            rotation_udeg,
            hole_diameter_nm,
        } => {
            let ring = regular_polygon_ring(*outer_diameter_nm, *vertices, *rotation_udeg);
            let inside_outer =
                point_in_ring(p, &ring) || (tol > 0.0 && point_near_ring_boundary(p, &ring, tol));
            inside_outer && hole_check(*hole_diameter_nm)
        }
        ApertureShape::Macro(macro_geom) => {
            for poly in &macro_geom.polygons {
                if point_in_polygon(p, poly)
                    || (tol > 0.0 && point_near_polygon_boundary(p, poly, tol))
                {
                    return true;
                }
            }
            false
        }
    }
}

/// Generate the local vertices of a regular Gerber `P` aperture polygon.
pub fn regular_polygon_ring(
    outer_diameter_nm: i64,
    vertices: u16,
    rotation_udeg: i32,
) -> Vec<PointNm> {
    let n = vertices.max(3) as usize;
    let r = (outer_diameter_nm as f64) * 0.5;
    let start_rad = ((rotation_udeg as f64) / 1_000_000.0).to_radians();
    let mut ring = Vec::with_capacity(n);
    for i in 0..n {
        let ang = start_rad + std::f64::consts::TAU * (i as f64) / (n as f64);
        let (sin, cos) = ang.sin_cos();
        ring.push(PointNm::new(
            (r * cos).round() as i64,
            (r * sin).round() as i64,
        ));
    }
    ring
}

fn point_in_square_cap_segment(p: PointNm, start: PointNm, end: PointNm, half_w: f64) -> bool {
    let dx = (end.x - start.x) as f64;
    let dy = (end.y - start.y) as f64;
    let len = dx.hypot(dy);
    if len == 0.0 {
        return ((p.x - start.x) as f64).abs() <= half_w
            && ((p.y - start.y) as f64).abs() <= half_w;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px = (p.x - start.x) as f64;
    let py = (p.y - start.y) as f64;
    let along = px * ux + py * uy;
    let perp = (-px * uy + py * ux).abs();
    along >= -half_w && along <= len + half_w && perp <= half_w
}

fn point_near_ring_boundary(p: PointNm, ring: &[PointNm], tol: f64) -> bool {
    let tol_sq = tol * tol;
    let n = ring.len();
    if n < 2 {
        return false;
    }
    let mut j = n - 1;
    for i in 0..n {
        if point_to_segment_dist_sq(p, ring[j], ring[i]) <= tol_sq {
            return true;
        }
        j = i;
    }
    false
}

fn point_near_polygon_boundary(p: PointNm, poly: &pcb_ir::PolygonNm, tol: f64) -> bool {
    if point_near_ring_boundary(p, &poly.outer, tol) {
        return true;
    }
    poly.holes
        .iter()
        .any(|h| point_near_ring_boundary(p, h, tol))
}

/// Transform a local bounding box by `transform` + `offset`, returning the enclosing world AABB.
pub fn transform_bbox(local: BBoxNm, offset: PointNm, transform: ApertureTransform) -> BBoxNm {
    let corners = [
        PointNm::new(local.min.x, local.min.y),
        PointNm::new(local.max.x, local.min.y),
        PointNm::new(local.max.x, local.max.y),
        PointNm::new(local.min.x, local.max.y),
    ];
    let c0 = transform.apply_point_with_offset(corners[0], offset);
    let mut out = BBoxNm::from_point(c0);
    for &c in &corners[1..] {
        out = out.expand_point(transform.apply_point_with_offset(c, offset));
    }
    out
}

/// Compute the world-space bounding box of an aperture flash.
pub fn compute_aperture_bbox(
    shape: &ApertureShape,
    position: PointNm,
    transform: ApertureTransform,
) -> Option<BBoxNm> {
    let local = match shape {
        ApertureShape::Circle { diameter_nm, .. } => {
            let r = (*diameter_nm).max(0) / 2 + (*diameter_nm & 1);
            BBoxNm::new(PointNm::new(-r, -r), PointNm::new(r, r))
        }
        ApertureShape::Rectangle {
            width_nm,
            height_nm,
            ..
        }
        | ApertureShape::Obround {
            width_nm,
            height_nm,
            ..
        } => {
            let hx = (*width_nm).max(0) / 2 + (*width_nm & 1);
            let hy = (*height_nm).max(0) / 2 + (*height_nm & 1);
            BBoxNm::new(PointNm::new(-hx, -hy), PointNm::new(hx, hy))
        }
        ApertureShape::Polygon {
            outer_diameter_nm,
            vertices,
            rotation_udeg,
            ..
        } => {
            let ring = regular_polygon_ring(*outer_diameter_nm, *vertices, *rotation_udeg);
            let first = *ring.first()?;
            let mut bb = BBoxNm::from_point(first);
            for &p in &ring[1..] {
                bb = bb.expand_point(p);
            }
            bb
        }
        ApertureShape::Macro(m) => {
            let mut acc: Option<BBoxNm> = None;
            for poly in &m.polygons {
                if let Some(pb) = polygon_bbox(poly) {
                    acc = Some(match acc {
                        Some(a) => a.union(pb),
                        None => pb,
                    });
                }
            }
            acc?
        }
    };
    Some(transform_bbox(local, position, transform))
}

/// Compute the world-space bounding box of a single [`Primitive`] on `layer`.
pub fn compute_primitive_bbox(prim: &Primitive, layer: &Layer) -> Option<BBoxNm> {
    match &prim.kind {
        PrimitiveKind::Flash {
            aperture_id,
            position,
            transform,
        } => {
            let ap = get_aperture(layer, *aperture_id)?;
            compute_aperture_bbox(&ap.shape, *position, *transform)
        }
        PrimitiveKind::TraceSegment {
            start,
            end,
            width_nm,
            ..
        } => {
            let half = (*width_nm).max(0) / 2 + 1;
            Some(
                BBoxNm::from_point(*start)
                    .expand_point(*end)
                    .expand_by(half),
            )
        }
        PrimitiveKind::TraceArc {
            start,
            end,
            center,
            clockwise,
            full_circle,
            width_nm,
        } => {
            let half = (*width_nm).max(0) / 2 + 1;
            Some(
                arc_centerline_bbox(*start, *end, *center, *clockwise, *full_circle)
                    .expand_by(half),
            )
        }
        PrimitiveKind::Region { contours } => {
            let mut acc: Option<BBoxNm> = None;
            for contour in contours {
                for seg in &contour.segments {
                    let sb = match *seg {
                        ContourSegment::Line { start, end } => {
                            BBoxNm::from_point(start).expand_point(end)
                        }
                        ContourSegment::Arc {
                            start,
                            end,
                            center,
                            clockwise,
                            full_circle,
                        } => arc_centerline_bbox(start, end, center, clockwise, full_circle),
                    };
                    acc = Some(match acc {
                        Some(a) => a.union(sb),
                        None => sb,
                    });
                }
            }
            acc
        }
        PrimitiveKind::DrillHit {
            center,
            finished_diameter_nm,
            ..
        } => {
            let r = (*finished_diameter_nm).max(0) / 2 + 1;
            Some(BBoxNm::from_point(*center).expand_by(r))
        }
        PrimitiveKind::DrillSlot { path, width_nm, .. } => {
            let half = (*width_nm).max(0) / 2 + 1;
            let mut acc: Option<BBoxNm> = None;
            for seg in path {
                let sb = match *seg {
                    ContourSegment::Line { start, end } => {
                        BBoxNm::from_point(start).expand_point(end)
                    }
                    ContourSegment::Arc {
                        start,
                        end,
                        center,
                        clockwise,
                        full_circle,
                    } => arc_centerline_bbox(start, end, center, clockwise, full_circle),
                };
                acc = Some(match acc {
                    Some(a) => a.union(sb),
                    None => sb,
                });
            }
            acc.map(|b| b.expand_by(half))
        }
        PrimitiveKind::BlockInstance {
            block_id,
            offset,
            transform,
            ..
        } => {
            let block = layer.blocks.get(block_id.0 as usize)?;
            let local = block.bbox?;
            Some(transform_bbox(local, *offset, *transform))
        }
    }
}

/// Compute the combined bounding box of a slice of primitives (e.g., for a `BlockDef`).
pub fn compute_primitives_bbox(primitives: &[Primitive], layer: &Layer) -> Option<BBoxNm> {
    let mut acc: Option<BBoxNm> = None;
    for prim in primitives {
        if let Some(pb) = compute_primitive_bbox(prim, layer) {
            acc = Some(match acc {
                Some(a) => a.union(pb),
                None => pb,
            });
        }
    }
    acc
}

/// Compute the full layer bounding box from its top-level dark primitives.
///
/// Excludes top-level `Polarity::Clear` primitives (e.g. large clear knockout/erase frames)
/// so they do not inflate board extents or break Fit View (`#87`).
pub fn compute_layer_bbox(layer: &Layer) -> Option<BBoxNm> {
    let mut acc: Option<BBoxNm> = None;
    for prim in &layer.primitives {
        if prim.polarity == Polarity::Clear {
            continue;
        }
        if let Some(pb) = compute_primitive_bbox(prim, layer) {
            acc = Some(match acc {
                Some(a) => a.union(pb),
                None => pb,
            });
        }
    }
    acc
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_ir::{BlockDef, BlockId, CopperSide, MM_NM, MetaId};

    #[test]
    fn clear_polarity_erases_underlying_hit() {
        let mut layer = Layer::new(
            LayerId(0),
            "Top".into(),
            "top.gbr".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        );
        layer.apertures.push(ApertureDef {
            id: ApertureId(0),
            d_code: 10,
            shape: ApertureShape::Circle {
                diameter_nm: 4 * MM_NM,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
        layer.apertures.push(ApertureDef {
            id: ApertureId(1),
            d_code: 11,
            shape: ApertureShape::Circle {
                diameter_nm: 2 * MM_NM,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::ZERO,
                transform: ApertureTransform::IDENTITY,
            },
        });
        layer.primitives.push(Primitive {
            polarity: Polarity::Clear,
            draw_order: 1,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(1),
                position: PointNm::ZERO,
                transform: ApertureTransform::IDENTITY,
            },
        });

        let index = LayerSpatialIndex::from_layer(&layer);
        // Center was cleared -> no hit
        assert!(index.hit_test_layer(&layer, PointNm::ZERO, 0).is_none());
        // Outer ring (1.5 mm) is still Dark -> hits primitive 0
        let hit = index
            .hit_test_layer(&layer, PointNm::new(1_500_000, 0), 0)
            .expect("should hit outer dark ring");
        assert_eq!(hit.primitive_index, 0);
    }

    #[test]
    fn transformed_block_instance_hit_test_and_polarity_toggle() {
        let mut layer = Layer::new(
            LayerId(0),
            "Top".into(),
            "top.gbr".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        );
        layer.apertures.push(ApertureDef {
            id: ApertureId(0),
            d_code: 10,
            shape: ApertureShape::Circle {
                diameter_nm: 2 * MM_NM,
                hole_diameter_nm: None,
            },
            meta_id: MetaId::NONE,
        });

        let block_prim = Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::Flash {
                aperture_id: ApertureId(0),
                position: PointNm::new(5 * MM_NM, 0),
                transform: ApertureTransform::IDENTITY,
            },
        };
        let block_bbox = compute_primitive_bbox(&block_prim, &layer);
        layer.blocks.push(BlockDef {
            id: BlockId(0),
            d_code: Some(100),
            primitives: vec![block_prim],
            bbox: block_bbox,
        });

        // Mirror X + Rotate +90 CCW: (5, 0) -> (-5, 0) -> (0, -5), plus offset (10, 10) -> (10, 5)
        let transform = ApertureTransform {
            scale_ppm: 1_000_000,
            mirror: MirrorMode::X,
            rotation_udeg: 90_000_000,
        };
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: 0,
            meta_id: MetaId::NONE,
            kind: PrimitiveKind::BlockInstance {
                block_id: BlockId(0),
                offset: PointNm::new(10 * MM_NM, 10 * MM_NM),
                transform,
                invert_polarity: false,
            },
        });

        let index = LayerSpatialIndex::from_layer(&layer);
        let hit = index
            .hit_test_layer(&layer, PointNm::new(10 * MM_NM, 5 * MM_NM), 0)
            .expect("should hit transformed block pad");
        assert_eq!(hit.primitive_index, 0);
        assert!(
            index
                .hit_test_layer(&layer, PointNm::new(15 * MM_NM, 10 * MM_NM), 0)
                .is_none()
        );
    }
}
