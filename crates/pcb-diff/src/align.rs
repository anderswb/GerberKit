//! Board alignment & registration offsets between Old (Rev A) and New (Rev B) packages.

use pcb_ir::{BBoxNm, Board, LayerRole, PointNm};
use serde::{Deserialize, Serialize};

/// Integer nanometer translation applied to New (Rev B) to align it onto Old (Rev A)'s frame:
/// `p_in_old_frame = p_in_new + offset`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AlignmentOffset {
    pub dx_nm: i64,
    pub dy_nm: i64,
}

impl AlignmentOffset {
    pub const ZERO: Self = Self { dx_nm: 0, dy_nm: 0 };

    #[inline]
    pub const fn is_zero(self) -> bool {
        self.dx_nm == 0 && self.dy_nm == 0
    }

    #[inline]
    pub const fn negated(self) -> Self {
        Self {
            dx_nm: self.dx_nm.saturating_neg(),
            dy_nm: self.dy_nm.saturating_neg(),
        }
    }

    #[inline]
    pub const fn apply(self, pt: PointNm) -> PointNm {
        PointNm::new(
            pt.x.saturating_add(self.dx_nm),
            pt.y.saturating_add(self.dy_nm),
        )
    }

    #[inline]
    pub const fn unapply(self, pt: PointNm) -> PointNm {
        PointNm::new(
            pt.x.saturating_sub(self.dx_nm),
            pt.y.saturating_sub(self.dy_nm),
        )
    }

    #[inline]
    pub const fn apply_bbox(self, bbox: BBoxNm) -> BBoxNm {
        BBoxNm::new(self.apply(bbox.min), self.apply(bbox.max))
    }
}

/// Reference anchor for automatic board-profile bounding box alignment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProfileAlignAnchor {
    BottomLeft,
    Center,
}

/// Compute exact bounding box of a closed [`pcb_ir::BoardProfile`].
pub fn profile_bbox(profile: &pcb_ir::BoardProfile) -> Option<BBoxNm> {
    if !profile.is_closed {
        return None;
    }
    let ring = pcb_geom::linearize_contour(&profile.outer, pcb_geom::RENDER_ARC_TOL_NM);
    let mut bbox: Option<BBoxNm> = None;
    for pt in ring {
        bbox = Some(match bbox {
            Some(acc) => acc.expand_point(pt),
            None => BBoxNm::from_point(pt),
        });
    }
    bbox
}

/// Preferred alignment bbox for a board: closed `BoardProfile` bbox, falling back to
/// union of copper layer bboxes, then `board.bbox`.
pub fn board_alignment_bbox(board: &Board) -> Option<BBoxNm> {
    if let Some(profile) = &board.profile
        && let Some(bb) = profile_bbox(profile)
    {
        return Some(bb);
    }
    let mut copper_bbox: Option<BBoxNm> = None;
    for layer in &board.layers {
        if matches!(layer.role, LayerRole::Copper { .. })
            && let Some(b) = layer.bbox
        {
            copper_bbox = Some(match copper_bbox {
                Some(acc) => acc.union(b),
                None => b,
            });
        }
    }
    copper_bbox.or(board.bbox)
}

/// Compute `AlignmentOffset` aligning `board_new` onto `board_old` by profile (or copper) bbox.
pub fn auto_align_profile(
    board_old: &Board,
    board_new: &Board,
    anchor: ProfileAlignAnchor,
) -> Option<AlignmentOffset> {
    let a = board_alignment_bbox(board_old)?;
    let b = board_alignment_bbox(board_new)?;
    let (dx_nm, dy_nm) = match anchor {
        ProfileAlignAnchor::BottomLeft => (a.min.x - b.min.x, a.min.y - b.min.y),
        ProfileAlignAnchor::Center => {
            let ca_x = (i128::from(a.min.x) + i128::from(a.max.x)) / 2;
            let ca_y = (i128::from(a.min.y) + i128::from(a.max.y)) / 2;
            let cb_x = (i128::from(b.min.x) + i128::from(b.max.x)) / 2;
            let cb_y = (i128::from(b.min.y) + i128::from(b.max.y)) / 2;
            ((ca_x - cb_x) as i64, (ca_y - cb_y) as i64)
        }
    };
    Some(AlignmentOffset { dx_nm, dy_nm })
}

/// Compute `AlignmentOffset` from two corresponding snapped points (`p_old` on Old, `p_new` on unshifted New).
#[inline]
pub const fn align_from_two_points(p_old: PointNm, p_new: PointNm) -> AlignmentOffset {
    AlignmentOffset {
        dx_nm: p_old.x.saturating_sub(p_new.x),
        dy_nm: p_old.y.saturating_sub(p_new.y),
    }
}
