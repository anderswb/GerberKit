use super::*;
use crate::{ExcellonFormat, Units, ZeroSuppression};
use pcb_ir::{
    ContourSegment, DrillLayerKind, LayerId, LayerRole, LayerSpan, MM_NM, MetaTable, PointNm,
    PrimitiveKind, SymbolInterner, WarningCategory, WarningSeverity,
};

#[test]
fn parses_allegro_drl_trailing_dot_and_no_suppression() {
    let drl = b"M48\nMETRIC\nT01C.25\nT03C1.\n;T01 Holesize 1. = 0.250000 Tolerance = +0.050000/-0.050000 PLATED MM Quantity = 1\n%\nG90\nT01\nX00463720Y00075000\nT03\nX01000000Y02000000\nM30\n";
    let fmt = ExcellonFormat {
        units: Units::Millimeters,
        integer_digits: 3,
        decimal_digits: 5,
        zero_suppression: ZeroSuppression::None,
    };
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layer = parse_excellon(
        drl,
        LayerId(0),
        "Drill".into(),
        "test.drl".into(),
        LayerRole::Drill {
            plated: true,
            mixed_plating: false,
            span: LayerSpan::ThroughHole,
            kind: DrillLayerKind::Drill,
        },
        Some(fmt),
        &mut interner,
        &mut meta,
        &mut warnings,
    );
    assert_eq!(layer.primitives.len(), 2);
    match layer.primitives[0].kind {
        PrimitiveKind::DrillHit {
            center,
            finished_diameter_nm,
            plated,
            ..
        } => {
            assert_eq!(center, PointNm::new(4_637_200, 750_000));
            assert_eq!(finished_diameter_nm, 250_000);
            assert!(plated);
        }
        _ => panic!("expected DrillHit"),
    }
    match layer.primitives[1].kind {
        PrimitiveKind::DrillHit {
            center,
            finished_diameter_nm,
            ..
        } => {
            assert_eq!(center, PointNm::new(10 * MM_NM, 20 * MM_NM));
            assert_eq!(finished_diameter_nm, MM_NM);
        }
        _ => panic!("expected DrillHit"),
    }
}

#[test]
fn parses_xnc_arc_rout_with_a_radius() {
    let xnc = b"M48\n; #@! TF.FileFunction,NonPlated,1,2,NPTH,Rout\nMETRIC,TZ\nT1C2.0\n%\nG90\nT1\nG00X0.0Y0.0\nM15\nG01X10.0Y0.0\nG03X10.0Y10.0A5.0\nM16\nM30\n";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layer = parse_excellon(
        xnc,
        LayerId(0),
        "Rout".into(),
        "Rout.xnc".into(),
        LayerRole::Unknown,
        None,
        &mut interner,
        &mut meta,
        &mut warnings,
    );
    assert_eq!(layer.primitives.len(), 1);
    match &layer.primitives[0].kind {
        PrimitiveKind::DrillSlot {
            path,
            width_nm,
            plated,
            ..
        } => {
            assert_eq!(path.len(), 2);
            assert_eq!(*width_nm, 2 * MM_NM);
            assert!(!plated);
            match path[1] {
                ContourSegment::Arc {
                    center, clockwise, ..
                } => {
                    assert!(!clockwise);
                    assert_eq!(center, PointNm::new(10 * MM_NM, 5 * MM_NM));
                }
                _ => panic!("expected Arc segment"),
            }
        }
        _ => panic!("expected DrillSlot"),
    }
}

#[test]
fn parses_allegro_tool_select_no_with_m00_and_repeat() {
    // Allegro `TOOL-SELECT NO` emits `;   Holesize N. = <dia> ...` without `Tnn`,
    // starts on tool 1 implicitly, and uses `M00` for manual tool changes.
    let drl = b"M48\nMETRIC,TZ\n;   Holesize 1. = 0.254000 Tolerance = +0.000000/-0.000000 PLATED MM Quantity = 3\n;   Holesize 2. = 3.175000 Tolerance = +0.000000/-0.000000 NON_PLATED MM Quantity = 2\n%\nG90\nX0010000Y0020000\nR02X0010000\nM00\nX0050000Y0050000\nX0060000Y0050000\nM30\n";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layer = parse_excellon(
        drl,
        LayerId(0),
        "Drill".into(),
        "test-1-4.drl".into(),
        LayerRole::Drill {
            kind: DrillLayerKind::Drill,
            plated: true,
            span: LayerSpan::ThroughHole,
            mixed_plating: true,
        },
        None,
        &mut interner,
        &mut meta,
        &mut warnings,
    );
    assert_eq!(layer.primitives.len(), 5);
    assert!(
        warnings
            .iter()
            .any(|w| w.category == WarningCategory::ImplicitDrillTools
                && w.severity == WarningSeverity::Warning),
        "Expected ImplicitDrillTools warning, got: {warnings:?}"
    );
    for (i, prim) in layer.primitives.iter().enumerate() {
        match prim.kind {
            PrimitiveKind::DrillHit {
                finished_diameter_nm,
                plated,
                tool_number,
                ..
            } => {
                if i < 3 {
                    assert_eq!(tool_number, Some(1));
                    assert_eq!(finished_diameter_nm, 254_000);
                    assert!(plated);
                } else {
                    assert_eq!(tool_number, Some(2));
                    assert_eq!(finished_diameter_nm, 3_175_000);
                    assert!(!plated);
                }
            }
            _ => panic!("expected DrillHit"),
        }
    }
}

#[test]
fn parses_allegro_holesize_mils_not_inches() {
    // Allegro `ENHANCED_EXCELLON NO` with `OUTPUT-UNITS ENGLISH` emits diameters in MILS (0.001 in),
    // not inches. `8.000000 MILS` must parse as 203,200 nm (0.2032 mm), NOT 203.2 mm!
    let drl = b";T01 Holesize 1. = 8.000000 Tolerance = +1.000000/-1.000000 PLATED MILS Quantity = 1\n;T02 Holesize 2. = 105.000000 Tolerance = +0.000000/-0.000000 NON_PLATED MILS Quantity = 1\n%\nG90\nT01\nX010000Y020000\nT02\nX030000Y040000\nM30\n";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let fmt = ExcellonFormat {
        units: Units::Inches,
        integer_digits: 2,
        decimal_digits: 4,
        zero_suppression: ZeroSuppression::None,
    };
    let layer = parse_excellon(
        drl,
        LayerId(0),
        "Drill".into(),
        "ncdrill-1-12.drl".into(),
        LayerRole::Drill {
            kind: DrillLayerKind::Drill,
            plated: true,
            span: LayerSpan::ThroughHole,
            mixed_plating: true,
        },
        Some(fmt),
        &mut interner,
        &mut meta,
        &mut warnings,
    );
    assert_eq!(layer.primitives.len(), 2);
    match layer.primitives[0].kind {
        PrimitiveKind::DrillHit {
            finished_diameter_nm,
            plated,
            ..
        } => {
            assert_eq!(finished_diameter_nm, 203_200); // 8 mil = 0.2032 mm
            assert!(plated);
        }
        _ => panic!("expected DrillHit"),
    }
    match layer.primitives[1].kind {
        PrimitiveKind::DrillHit {
            finished_diameter_nm,
            plated,
            ..
        } => {
            assert_eq!(finished_diameter_nm, 2_667_000); // 105 mil = 2.667 mm
            assert!(!plated);
        }
        _ => panic!("expected DrillHit"),
    }
    let m0 = meta.get(layer.primitives[0].meta_id);
    assert_eq!(m0.drill_tolerance, Some((25_400, 25_400))); // +/- 1 mil
}

#[test]
fn parses_excellon_tz_as_leading_zero_suppression_and_4digit_tool_offset() {
    // Excellon `INCH,TZ` keeps trailing zeros (= leading zeros suppressed):
    // `X16910Y10810` in 2:4 INCHES = (1.6910 in, 1.0810 in), NOT (16.910 in, 10.810 in).
    // `T0301` selects tool 3 with cutter-comp offset 01.
    let drl = b"M48\n;FILE_FORMAT=2:4\nINCH,TZ\nT03C0.028\n%\nT0301\nX16910Y10810\nM30\n";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layer = parse_excellon(
        drl,
        LayerId(0),
        "Drill".into(),
        "eagle.drd".into(),
        LayerRole::Drill {
            kind: DrillLayerKind::Drill,
            plated: true,
            span: LayerSpan::ThroughHole,
            mixed_plating: false,
        },
        None,
        &mut interner,
        &mut meta,
        &mut warnings,
    );
    assert_eq!(layer.primitives.len(), 1);
    match layer.primitives[0].kind {
        PrimitiveKind::DrillHit {
            center,
            finished_diameter_nm,
            tool_number,
            ..
        } => {
            // 1.6910 in = 42,951,400 nm; 1.0810 in = 27,457,400 nm
            assert_eq!(center, PointNm::new(42_951_400, 27_457_400));
            assert_eq!(finished_diameter_nm, 711_200); // 0.028 in
            assert_eq!(tool_number, Some(3));
        }
        _ => panic!("expected DrillHit"),
    }
}

#[test]
fn holesize_explicit_mils_overrides_unitless_nc_tools_auto() {
    use crate::allegro::{AllegroCompanionData, AllegroToolRecord};

    // Simulate a unitless companion table seeded with a mismatched diameter;
    // the explicit `MILS` unit in the `.drl` `;Holesize` comment must take precedence.
    let mut companion = AllegroCompanionData::default();
    companion.drill_tools.insert(
        1,
        AllegroToolRecord {
            tool_number: 1,
            diameter_nm: 254_000_000, // wrong 10-inch value
            plated: Some(true),
            tol_plus_nm: None,
            tol_minus_nm: None,
        },
    );
    let drl = b";T01 Holesize 1. = 10.000000 Tolerance = +1.000000/-1.000000 PLATED MILS Quantity = 1\n%\nG90\nT01\nX010000Y020000\nM30\n";
    let fmt = ExcellonFormat {
        units: Units::Inches,
        integer_digits: 2,
        decimal_digits: 4,
        zero_suppression: ZeroSuppression::None,
    };
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layer = parse_excellon_with_companion(
        drl,
        LayerId(0),
        "Drill".into(),
        "board.drl".into(),
        LayerRole::Drill {
            kind: DrillLayerKind::Drill,
            plated: true,
            span: LayerSpan::ThroughHole,
            mixed_plating: false,
        },
        Some(fmt),
        Some(&companion),
        &mut interner,
        &mut meta,
        &mut warnings,
    );
    assert_eq!(layer.primitives.len(), 1);
    match layer.primitives[0].kind {
        PrimitiveKind::DrillHit {
            finished_diameter_nm,
            plated,
            ..
        } => {
            assert_eq!(finished_diameter_nm, 254_000); // 10 mil = 0.254 mm
            assert!(plated);
        }
        _ => panic!("expected DrillHit"),
    }
}

#[test]
fn altium_mixed_type_plated_and_non_plated_preserves_per_tool_plating() {
    // Altium exports a single drill file with `;TYPE=PLATED` before plated tools
    // and `;TYPE=NON_PLATED` before unplated tools in the header.
    let drl = b"M48\nINCH,LZ\n;TYPE=PLATED\nT1F00S00C0.012\nT2F00S00C0.035\n;TYPE=NON_PLATED\nT3F00S00C0.125\n%\nT1\nX01000Y02000\nT2\nX03000Y04000\nT3\nX05000Y06000\nM30\n";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layer = parse_excellon(
        drl,
        LayerId(0),
        "Drill".into(),
        "board.TXT".into(),
        LayerRole::Drill {
            kind: DrillLayerKind::Drill,
            plated: true,
            span: LayerSpan::ThroughHole,
            mixed_plating: true,
        },
        None,
        &mut interner,
        &mut meta,
        &mut warnings,
    );
    assert_eq!(layer.primitives.len(), 3);
    let plated_flags: Vec<(Option<u32>, bool)> = layer
        .primitives
        .iter()
        .map(|p| match p.kind {
            PrimitiveKind::DrillHit {
                tool_number,
                plated,
                ..
            } => (tool_number, plated),
            _ => panic!("expected DrillHit"),
        })
        .collect();
    assert_eq!(
        plated_flags,
        vec![(Some(1), true), (Some(2), true), (Some(3), false)]
    );
}

#[test]
fn autobbox_honors_allegro_holesize_mils_unit_hint() {
    use pcb_ir::BBoxNm;

    // Allegro `.drl` without `INCH`/`METRIC` or `nc_param.txt`, carrying `;T01 Holesize ... MILS`
    // and `IN 2:5` coordinates spanning ~176.5 mm x 101.6 mm.
    let drl = b";T01 Holesize 1. = 10.000000 Tolerance = +0.000000/-0.000000 PLATED MILS Quantity = 2\n%\nG90\nT01\nX0050000Y0050000\nX0695000Y0400000\nM30\n";
    let ref_bb = BBoxNm::new(PointNm::new(0, 0), PointNm::new(180 * MM_NM, 110 * MM_NM));
    let (fmt, src, _) = detect_excellon_format_detailed(drl, None, Some(ref_bb), true, None);
    assert_eq!(src, crate::FormatSource::AutoBBox);
    assert_eq!(fmt.units, Units::Inches);
    assert_eq!(fmt.decimal_digits, 5);
    // 6.95000 in = 176.53 mm (NOT 695 mm in MM 3:3)
    assert_eq!(parse_excellon_coord("0695000", fmt), 176_530_000);
}
