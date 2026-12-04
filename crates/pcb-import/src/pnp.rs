//! Pick-and-Place (PnP) centroid text file parser (`pnp/*.txt`).
//!
//! Parses tabular whitespace-separated Allegro/EDA PnP files with header comments:
//! ```text
//! * Pick and place data for SMD on Top Layer
//! * Data units = millimeters and Data are space separated
//! REFDES  X        Y        ROT      FOOTPRINT                        VALUE
//! ---------------------------------------------------------------------------
//! C33     100.700  41.900   0.000    R_1210                           4.7uF/50V
//! ```
//!
//! Each component emits a cosmetic `0`-width crosshair (`±0.4 mm` arms) centered on its
//! `(X, Y)` origin, carrying full [`ComponentMeta`] so the Inspector, `Ctrl+K` Jump Palette,
//! and magnetic snapping all work natively.

use pcb_geom::compute_layer_bbox;
use pcb_ir::coords::{inch_to_nm, mm_to_nm};
use pcb_ir::{
    AperFunction, CapStyle, ComponentMeta, FeatureKind, FeatureMeta, Layer, LayerId, LayerRole,
    MetaTable, MountType, PointNm, Polarity, Primitive, PrimitiveKind, Side, SymbolInterner,
};

/// Half-length of each crosshair arm on the component origin (`0.4 mm = 400_000 nm`).
const CROSSHAIR_HALF_ARM_NM: i64 = 400_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PnpUnits {
    Millimeters,
    Inches,
    Mils,
}

impl PnpUnits {
    fn to_nm(self, val: f64) -> i64 {
        match self {
            Self::Millimeters => mm_to_nm(val),
            Self::Inches => inch_to_nm(val),
            Self::Mils => (val * 25_400.0).round() as i64,
        }
    }
}

/// Detect the board side (`Top` vs `Bottom`) and mount type from a PnP file's header & filename.
pub fn detect_pnp_side(relative_path: &str, bytes: &[u8]) -> Side {
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(2048)]).to_ascii_lowercase();
    if head.contains("bottom layer") || head.contains("bot layer") {
        return Side::Bottom;
    }
    if head.contains("top layer") {
        return Side::Top;
    }
    let lower = relative_path.to_ascii_lowercase();
    if lower.contains("_bot") || lower.contains("-bot") || lower.contains("bottom") {
        Side::Bottom
    } else {
        Side::Top
    }
}

/// Parse a Pick-and-Place centroid file into a [`Layer`] (`LayerRole::Component`).
#[allow(clippy::too_many_arguments)]
pub fn parse_pnp(
    bytes: &[u8],
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    interner: &mut SymbolInterner,
    meta: &mut MetaTable,
) -> Layer {
    let mut layer = Layer::new(layer_id, name, source_filename, role);
    let text = String::from_utf8_lossy(bytes);

    let mut units = PnpUnits::Millimeters;
    let mut mount_type: Option<MountType> = None;
    let mut in_table = false;
    let mut next_draw_order = 0u32;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        if line.starts_with('*') || line.starts_with('#') {
            let lower = line.to_ascii_lowercase();
            if lower.contains("data units") {
                if lower.contains("inch") {
                    units = PnpUnits::Inches;
                } else if lower.contains("mil") && !lower.contains("millimeter") {
                    units = PnpUnits::Mils;
                } else if lower.contains("millimeter") || lower.contains("mm") {
                    units = PnpUnits::Millimeters;
                }
            }
            if lower.contains("for smd") {
                mount_type = Some(MountType::Smd);
            } else if lower.contains("for thr") || lower.contains("for th") {
                mount_type = Some(MountType::ThroughHole);
            }
            continue;
        }

        if line.starts_with("---") {
            in_table = true;
            continue;
        }

        if !in_table {
            let upper = line.to_ascii_uppercase();
            if upper.starts_with("REFDES") && upper.contains("FOOTPRINT") {
                in_table = true;
            }
            continue;
        }

        // Parse row: REFDES  X  Y  ROT  FOOTPRINT  [VALUE (may contain spaces)]
        let mut iter = line.split_whitespace();
        let Some(refdes) = iter.next() else {
            continue;
        };
        let Some(x_str) = iter.next() else {
            continue;
        };
        let Some(y_str) = iter.next() else {
            continue;
        };
        let Some(rot_str) = iter.next() else {
            continue;
        };
        let Some(footprint) = iter.next() else {
            continue;
        };

        let (Ok(x_val), Ok(y_val), Ok(rot_deg)) = (
            x_str.parse::<f64>(),
            y_str.parse::<f64>(),
            rot_str.parse::<f64>(),
        ) else {
            continue;
        };

        // Reconstruct remaining tokens as VALUE (preserving single spaces)
        let value_rest: Vec<&str> = iter.collect();
        let value_sym = if value_rest.is_empty() {
            None
        } else {
            Some(interner.intern(&value_rest.join(" ")))
        };

        let refdes_sym = interner.intern(refdes);
        let footprint_sym = interner.intern(footprint);
        let rot_udeg = (rot_deg * 1_000_000.0).round() as i32;

        let meta_id = meta.insert(FeatureMeta {
            kind: Some(FeatureKind::Component),
            aper_function: Some(AperFunction::ComponentMain),
            component_ref: Some(refdes_sym),
            component_meta: Some(Box::new(ComponentMeta {
                rotation_udeg: Some(rot_udeg),
                mount: mount_type,
                mpn: None,
                value: value_sym,
                footprint: Some(footprint_sym),
                height_nm: None,
            })),
            ..FeatureMeta::default()
        });

        let center = PointNm::new(units.to_nm(x_val), units.to_nm(y_val));

        // Horizontal crosshair arm (cosmetic 0-width hairline on Component layer)
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: next_draw_order,
            meta_id,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(center.x - CROSSHAIR_HALF_ARM_NM, center.y),
                end: PointNm::new(center.x + CROSSHAIR_HALF_ARM_NM, center.y),
                width_nm: 0,
                cap_style: CapStyle::Round,
            },
        });
        next_draw_order += 1;

        // Vertical crosshair arm
        layer.primitives.push(Primitive {
            polarity: Polarity::Dark,
            draw_order: next_draw_order,
            meta_id,
            kind: PrimitiveKind::TraceSegment {
                start: PointNm::new(center.x, center.y - CROSSHAIR_HALF_ARM_NM),
                end: PointNm::new(center.x, center.y + CROSSHAIR_HALF_ARM_NM),
                width_nm: 0,
                cap_style: CapStyle::Round,
            },
        });
        next_draw_order += 1;
    }

    layer.bbox = compute_layer_bbox(&layer);
    layer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_allegro_pnp_table_with_spaced_values() {
        let sample = b"***************************************************************************
*
* Pick and place data for THR on Top Layer
*
* Data units = millimeters and Data are space separated
*
***************************************************************************
REFDES  X        Y        ROT      FOOTPRINT                        VALUE
---------------------------------------------------------------------------
J9      114.300  78.232   270.000  MOLEX_22292021                   HEADER 1X2
J10     100.000  4.750    0.000    CUI_PJ-057A                      DC Jack
";
        let mut interner = SymbolInterner::default();
        let mut meta = MetaTable::default();
        let layer = parse_pnp(
            sample,
            LayerId(0),
            "th_top".into(),
            "pnp/th_top.txt".into(),
            LayerRole::Component {
                side: Side::Top,
                layer_index: 1,
            },
            &mut interner,
            &mut meta,
        );
        // 2 components * 2 crosshair segments = 4 primitives
        assert_eq!(layer.primitives.len(), 4);
        let m0 = meta.get(layer.primitives[0].meta_id);
        assert_eq!(
            m0.component_ref.and_then(|s| interner.resolve(s)),
            Some("J9")
        );
        let cm = m0.component_meta.as_ref().expect("component meta");
        assert_eq!(cm.mount, Some(MountType::ThroughHole));
        assert_eq!(
            cm.value.and_then(|s| interner.resolve(s)),
            Some("HEADER 1X2")
        );
        assert_eq!(
            cm.footprint.and_then(|s| interner.resolve(s)),
            Some("MOLEX_22292021")
        );
    }
}
