//! Clean-room synthetic regression tests for Multi-EDA Pick-and-Place parsing (`docs/PNP_SPEC.md` §5).

use pcb_ir::{
    AperFunction, LayerId, LayerRole, MetaTable, MountType, PointNm, PrimitiveKind, Side,
    SymbolInterner, WarningCategory, WarningSeverity,
};

use super::*;
use crate::classify::detect_file_kind;
use crate::loader::stage_raw_files;
use crate::{DetectedFileKind, RawSourceFile, import_plan};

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
    // Each rectangular component emits 2 crosshair arms (`ComponentMain`) + 5 chamfered outline segments (`ComponentOutline`)
    assert_eq!(layer.primitives.len(), 14);
    let m0 = meta.get(layer.primitives[0].meta_id);
    assert_eq!(m0.aper_function, Some(AperFunction::ComponentMain));
    assert_eq!(
        m0.component_ref.and_then(|s| interner.resolve(s)),
        Some("J9")
    );
    let cm = m0.component_meta.as_ref().expect("component meta");
    assert_eq!(cm.mount, Some(MountType::ThroughHole));
    assert_eq!(cm.rotation_udeg, Some(270_000_000));
    assert_eq!(
        cm.value.and_then(|s| interner.resolve(s)),
        Some("HEADER 1X2")
    );
    assert_eq!(
        cm.footprint.and_then(|s| interner.resolve(s)),
        Some("MOLEX_22292021")
    );
    assert_eq!(cm.body_size_nm, Some((1_200_000, 800_000)));
}

#[test]
fn parses_quoted_altium_11_col_csv_with_mixed_units_and_escaped_quotes() {
    let csv = b"Altium Designer Pick and Place Locations
Units used: mm

\"Designator\",\"Footprint\",\"Mid X\",\"Mid Y\",\"Ref X\",\"Ref Y\",\"Pad X\",\"Pad Y\",\"Layer\",\"Rotation\",\"Comment\"
\"C1\",\"C0805\",\"10.000mm\",\"20.000mm\",\"10.500mm\",\"20.000mm\",\"9.000mm\",\"20.000mm\",\"T\",\"90.00\",\"100nF, \"\"X7R\"\" 16V\"
\"U2\",\"SOIC-8\",\"1000mil\",\"2000mil\",\"1000mil\",\"2000mil\",\"900mil\",\"1950mil\",\"B\",\"0.00\",\"OpAmp, Dual\"
";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layers = try_parse_pnp_layers(
        csv,
        "Pick Place.csv",
        "Pick Place.csv",
        &PnpParseOptions::default(),
        &mut interner,
        &mut meta,
        &mut warnings,
    )
    .expect("parse Altium 11-col CSV");

    assert!(warnings.is_empty());
    assert_eq!(layers.len(), 2);
    assert_eq!(layers[0].name, "Pick Place.csv (top)");
    assert_eq!(
        layers[0].role,
        LayerRole::Component {
            side: Side::Top,
            layer_index: 1,
        }
    );
    assert_eq!(layers[1].name, "Pick Place.csv (bottom)");
    assert_eq!(
        layers[1].role,
        LayerRole::Component {
            side: Side::Bottom,
            layer_index: 2,
        }
    );

    // Top layer: C1 with escaped `""X7R""` + embedded comma in Comment, distinct Ref X/Y, Pad X/Y rotated 90 deg
    let c1_meta = meta.get(layers[0].primitives[0].meta_id);
    assert_eq!(
        c1_meta.component_ref.and_then(|s| interner.resolve(s)),
        Some("C1")
    );
    let c1_cm = c1_meta.component_meta.as_ref().unwrap();
    assert_eq!(
        c1_cm.value.and_then(|s| interner.resolve(s)),
        Some("100nF, \"X7R\" 16V")
    );
    assert_eq!(c1_cm.ref_pos_nm, Some(PointNm::new(10_500_000, 20_000_000)));
    assert_eq!(c1_cm.pad_pos_nm, Some(PointNm::new(9_000_000, 20_000_000)));
    assert_eq!(c1_cm.rotation_udeg, Some(90_000_000));
    // Pad delta in world = (-1.0 mm, 0). Unrotated by -90 deg -> local (0, +1.0 mm), so local height = 2.0 mm,
    // and width uses C0805 minor dimension (0.05 in = 1_270_000 nm).
    assert_eq!(c1_cm.body_size_nm, Some((1_270_000, 2_000_000)));

    // Bottom layer: U2 in mils (`1000mil = 25.4 mm = 25_400_000 nm`), Ref == Mid -> `ref_pos_nm == None`,
    // Pad = (900mil, 1950mil) -> delta = (-100mil, -50mil) = (-2_540_000, -1_270_000) -> body = (5_080_000, 2_540_000)
    let u2_meta = meta.get(layers[1].primitives[0].meta_id);
    assert_eq!(
        u2_meta.component_ref.and_then(|s| interner.resolve(s)),
        Some("U2")
    );
    let u2_cm = u2_meta.component_meta.as_ref().unwrap();
    assert_eq!(u2_cm.ref_pos_nm, None);
    assert_eq!(u2_cm.pad_pos_nm, Some(PointNm::new(22_860_000, 49_530_000)));
    assert_eq!(u2_cm.body_size_nm, Some((5_080_000, 2_540_000)));
}

#[test]
fn parses_altium_whitespace_11_col_txt_and_semicolon_csv() {
    let txt = b"Altium Designer Pick and Place Locations
====================================================================================================
Designator Footprint     Mid X       Mid Y       Ref X       Ref Y       Pad X       Pad Y       TB   Rotation Comment
----------------------------------------------------------------------------------------------------
R1         R0603         12.500mm    8.250mm     12.500mm    8.250mm     11.750mm    8.250mm     T    0.00     10k 1%
";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layers = try_parse_pnp_layers(
        txt,
        "pnp.txt",
        "pnp.txt",
        &PnpParseOptions::default(),
        &mut interner,
        &mut meta,
        &mut warnings,
    )
    .expect("parse Altium whitespace txt");
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].name, "pnp.txt");
    let cm = meta
        .get(layers[0].primitives[0].meta_id)
        .component_meta
        .as_ref()
        .unwrap();
    assert_eq!(cm.value.and_then(|s| interner.resolve(s)), Some("10k 1%"));
    assert_eq!(cm.body_size_nm, Some((1_500_000, 762_000)));

    // European semicolon-delimited CSV with comma decimals
    let semi =
        b"Ref;Val;Package;PosX (mm);PosY (mm);Rot;Side\nC5;\"4,7uF\";0805;15,25;30,50;180;F.Cu\n";
    let mut interner2 = SymbolInterner::new();
    let mut meta2 = MetaTable::new();
    let layers2 = try_parse_pnp_layers(
        semi,
        "euro.csv",
        "euro.csv",
        &PnpParseOptions::default(),
        &mut interner2,
        &mut meta2,
        &mut warnings,
    )
    .expect("parse semicolon CSV");
    assert_eq!(layers2.len(), 1);
    match layers2[0].primitives[0].kind {
        PrimitiveKind::TraceSegment { start, end, .. } => {
            assert_eq!((start.x + end.x) / 2, 15_250_000);
            assert_eq!((start.y + end.y) / 2, 30_500_000);
        }
        ref other => panic!("expected crosshair TraceSegment, got {other:?}"),
    }
}

#[test]
fn parses_kicad_csv_and_pos_whitespace_formats() {
    let kicad_pos = b"### Module positions - created on 2026-01-01 ###
### Printed by Pcbnew version 8.0
## Unit = mm, Angle = deg.
## Side : All
# Ref     Val       Package                        PosX       PosY       Rot     Side
R12       4.7k      Resistor_SMD:R_0603_1608Metric 102.5000   -55.2000   90.0    top
C103      100nF     Capacitor_SMD:C_0805_2012Metric 110.0000  -60.0000  180.0    bottom
## End
";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layers = try_parse_pnp_layers(
        kicad_pos,
        "board-all.pos",
        "board-all.pos",
        &PnpParseOptions::default(),
        &mut interner,
        &mut meta,
        &mut warnings,
    )
    .expect("parse KiCad .pos");
    assert_eq!(layers.len(), 2);
    assert_eq!(layers[0].name, "board-all.pos (top)");
    assert_eq!(layers[1].name, "board-all.pos (bottom)");

    let r12_cm = meta
        .get(layers[0].primitives[0].meta_id)
        .component_meta
        .as_ref()
        .unwrap();
    // Imperial 0603 takes precedence over 1608Metric suffix: 0.06 x 0.03 in = 1_524_000 x 762_000 nm
    assert_eq!(r12_cm.body_size_nm, Some((1_524_000, 762_000)));

    let kicad_csv =
        b"Ref,Val,Package,PosX,PosY,Rot,Side\n\"U1\",\"MCU\",\"QFN-32\",45.0,32.5,-90.0,\"B.Cu\"\n";
    let mut interner2 = SymbolInterner::new();
    let mut meta2 = MetaTable::new();
    let layers_csv = try_parse_pnp_layers(
        kicad_csv,
        "board-bot-pos.csv",
        "board-bot-pos.csv",
        &PnpParseOptions::default(),
        &mut interner2,
        &mut meta2,
        &mut warnings,
    )
    .expect("parse KiCad CSV");
    // Single-side bottom-only file emits ONLY the Bottom layer with no `(bottom)` suffix!
    assert_eq!(layers_csv.len(), 1);
    assert_eq!(layers_csv[0].name, "board-bot-pos.csv");
    assert_eq!(
        layers_csv[0].role,
        LayerRole::Component {
            side: Side::Bottom,
            layer_index: 2,
        }
    );
    let u1_cm = meta2
        .get(layers_csv[0].primitives[0].meta_id)
        .component_meta
        .as_ref()
        .unwrap();
    assert_eq!(u1_cm.rotation_udeg, Some(270_000_000));
}

#[test]
fn parses_geda_xy_7_column_format_with_mil_directive() {
    let geda_xy = b"# PcbXY Version 1.0
# Date: 2026
# RefDes, Description, Value, X, Y, Rotation, Side
# X,Y in mil.  rotation in degrees.
# --------------------------------------------
C1,\"Capacitor 0805\",\"100nF\",1000.00,500.00,0,top
R2,\"Resistor 0402\",\"10k\",2000.00,1500.00,90,front
";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layers = try_parse_pnp_layers(
        geda_xy,
        "board.xy",
        "board.xy",
        &PnpParseOptions::default(),
        &mut interner,
        &mut meta,
        &mut warnings,
    )
    .expect("parse gEDA .xy");
    assert_eq!(layers.len(), 1);
    assert_eq!(layers[0].name, "board.xy");

    match layers[0].primitives[0].kind {
        PrimitiveKind::TraceSegment { start, end, .. } => {
            // 1000 mil = 25.4 mm = 25_400_000 nm; 500 mil = 12.7 mm = 12_700_000 nm
            assert_eq!((start.x + end.x) / 2, 25_400_000);
            assert_eq!((start.y + end.y) / 2, 12_700_000);
        }
        ref other => panic!("expected crosshair TraceSegment, got {other:?}"),
    }
    let c1_cm = meta
        .get(layers[0].primitives[0].meta_id)
        .component_meta
        .as_ref()
        .unwrap();
    // 0805 -> 0.08 x 0.05 in = 2_032_000 x 1_270_000 nm
    assert_eq!(c1_cm.body_size_nm, Some((2_032_000, 1_270_000)));
}

#[test]
fn parses_eagle_mnt_mnb_and_iso8859_1_special_characters() {
    // Raw ISO-8859-1 bytes: 0xB5 = 'µ', 0xB1 = '±', 0xB0 = '°' (invalid UTF-8!)
    let mnb: Vec<u8> =
        b"C1  12.50  24.80   90  4.7\xB5F_\xB110%  C0603\nR1  18.00  24.80  180\xB0  100R  R0402\n"
            .to_vec();
    assert!(std::str::from_utf8(&mnb).is_err());

    let plan = stage_raw_files(
        "eagle_test".into(),
        vec![
            RawSourceFile {
                relative_path: "board.mnt".into(),
                bytes: "R9  5.00  6.00  0  10kΩ  R1206\n".as_bytes().to_vec(),
            },
            RawSourceFile {
                relative_path: "board.mnb".into(),
                bytes: mnb,
            },
        ],
    )
    .expect("stage Eagle .mnt/.mnb");

    let board = import_plan(&plan).expect("import Eagle .mnt/.mnb");
    assert_eq!(board.layers.len(), 2);

    let top_layer = board
        .layers
        .iter()
        .find(|l| l.source_filename == "board.mnt")
        .expect("top .mnt layer");
    assert_eq!(
        top_layer.role,
        LayerRole::Component {
            side: Side::Top,
            layer_index: 1,
        }
    );
    let r9_cm = board
        .meta
        .get(top_layer.primitives[0].meta_id)
        .component_meta
        .as_ref()
        .unwrap();
    assert_eq!(
        r9_cm.value.and_then(|s| board.interner.resolve(s)),
        Some("10kΩ")
    );
    assert_eq!(r9_cm.body_size_nm, Some((3_048_000, 1_524_000)));

    let bot_layer = board
        .layers
        .iter()
        .find(|l| l.source_filename == "board.mnb")
        .expect("bottom .mnb layer");
    assert_eq!(
        bot_layer.role,
        LayerRole::Component {
            side: Side::Bottom,
            layer_index: 2,
        }
    );
    let c1_cm = board
        .meta
        .get(bot_layer.primitives[0].meta_id)
        .component_meta
        .as_ref()
        .unwrap();
    assert_eq!(
        c1_cm.value.and_then(|s| board.interner.resolve(s)),
        Some("4.7\u{00B5}F_\u{00B1}10%")
    );
}

#[test]
fn parses_allegro_bang_delimited_extracta_report() {
    let bang = b"A!REFDES!SYM_CENTER_X!SYM_CENTER_Y!SYM_ROTATE!SYM_MIRROR!SYM_NAME!COMP_VALUE!
J!controller.brd!2026!
S!U1!25.000!30.000!0.000!NO!QFP64!STM32!
S!C2!26.500!31.000!90.000!YES!C0402!100nF!
";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layers = try_parse_pnp_layers(
        bang,
        "placed.txt",
        "placed.txt",
        &PnpParseOptions::default(),
        &mut interner,
        &mut meta,
        &mut warnings,
    )
    .expect("parse Allegro !-delimited report");
    assert_eq!(layers.len(), 2);
    assert_eq!(layers[0].name, "placed.txt (top)");
    assert_eq!(layers[1].name, "placed.txt (bottom)");
}

#[test]
fn converts_all_per_value_unit_suffixes_to_exact_i64_nm() {
    let cases = [
        ("500nm", 500_i64),
        ("12.5um", 12_500),
        ("12.5\u{00B5}m", 12_500),
        ("2.54mm", 2_540_000),
        ("1.5cm", 15_000_000),
        ("0.2dm", 20_000_000),
        ("0.01m", 10_000_000),
        ("0.00001km", 10_000_000),
        ("100mil", 2_540_000),
        ("100 mils", 2_540_000),
        ("100th", 2_540_000),
        ("100cmil", 25_400),
        ("100dmil", 254_000),
        ("0.1in", 2_540_000),
        ("0.1 inch", 2_540_000),
        ("0.1\"", 2_540_000),
    ];
    for (raw, expected_nm) in cases {
        assert_eq!(
            units::parse_coord_nm(raw, units::PnpUnit::Mm, false),
            Some(expected_nm),
            "unit conversion mismatch for {raw}"
        );
    }
}

#[test]
fn enforces_30_percent_low_yield_threshold_and_skips_bad_rotation_rows() {
    // 1. Bad rotation row skipped with WarningCategory::Syntax + 1-based line number (3/4 = 75% >= 30%)
    let tolerant_csv = b"Ref,Val,Package,PosX,PosY,Rot,Side
R1,10k,0603,10.0,20.0,0,top
R2,10k,0603,12.0,20.0,BAD_ANGLE,top
R3,10k,0603,14.0,20.0,90,top
R4,10k,0603,16.0,20.0,180,top
";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layers = try_parse_pnp_layers(
        tolerant_csv,
        "partial.csv",
        "partial.csv",
        &PnpParseOptions::default(),
        &mut interner,
        &mut meta,
        &mut warnings,
    )
    .expect("should tolerate single bad-rotation row");
    assert_eq!(layers.len(), 1);
    // 3 valid components * 7 primitives = 21 primitives
    assert_eq!(layers[0].primitives.len(), 21);
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].category, WarningCategory::Syntax);
    assert_eq!(warnings[0].severity, WarningSeverity::Warning);
    assert_eq!(warnings[0].line, Some(3));

    // 2. < 30% valid rows (1 valid out of 5 candidate rows = 20% < 30%) -> Err(PnpParseError::LowYield)
    let low_yield_csv = b"Ref,Val,Package,PosX,PosY,Rot,Side
R1,10k,0603,10.0,20.0,0,top
R2,10k,0603,not_x,20.0,0,top
R3,10k,0603,14.0,not_y,0,top
R4,10k,0603,16.0,20.0,bad_rot,top
,10k,0603,18.0,20.0,0,top
";
    let mut warnings2 = Vec::new();
    let err = try_parse_pnp_layers(
        low_yield_csv,
        "broken.csv",
        "broken.csv",
        &PnpParseOptions::default(),
        &mut interner,
        &mut meta,
        &mut warnings2,
    )
    .expect_err("expected LowYield error for 20% valid rows");
    assert_eq!(
        err,
        PnpParseError::LowYield {
            valid_rows: 1,
            candidate_rows: 5,
        }
    );
}

#[test]
fn content_based_detection_covers_pnp_extensions_and_rejects_non_pnp_files() {
    let kicad_csv = b"Ref,Val,Package,PosX,PosY,Rot,Side\nR1,10k,0603,10,20,0,top\n";
    let eagle_mnt = b"R1 10.5 20.0 90 10k R0603\nC1 15.0 20.0 0 100nF C0805\n";
    let jlc_cpl = b"Designator,Mid X,Mid Y,Layer,Rotation\nU1,12.3mm,45.6mm,Top,180\n";
    let geda_xy = b"# PcbXY Version 1.0\nC1,0805,100nF,1000,500,0,top\n";

    assert_eq!(
        detect_file_kind("board.xy", geda_xy),
        DetectedFileKind::PickAndPlace
    );
    assert_eq!(
        detect_file_kind("board.pos", kicad_csv),
        DetectedFileKind::PickAndPlace
    );
    assert_eq!(
        detect_file_kind("board-top-pos.csv", kicad_csv),
        DetectedFileKind::PickAndPlace
    );
    assert_eq!(
        detect_file_kind("board.mnt", eagle_mnt),
        DetectedFileKind::PickAndPlace
    );
    assert_eq!(
        detect_file_kind("board.mnb", eagle_mnt),
        DetectedFileKind::PickAndPlace
    );
    assert_eq!(
        detect_file_kind("jlc_cpl.cpl", jlc_cpl),
        DetectedFileKind::PickAndPlace
    );
    assert_eq!(
        detect_file_kind("generic_centroids.csv", jlc_cpl),
        DetectedFileKind::PickAndPlace
    );
    assert_eq!(
        detect_file_kind("generic_centroids.txt", eagle_mnt),
        DetectedFileKind::PickAndPlace
    );

    // Negative guards: binary, BOM without X/Y, Gerber in .txt, Excellon in .txt, README
    let binary_pos = b"Ref,PosX,PosY\0\x01\x02R1,10,20\n";
    assert_eq!(
        detect_file_kind("binary.pos", binary_pos),
        DetectedFileKind::Unknown
    );
    let bom_csv = b"Designator,Footprint,Comment,Quantity,MPN\nR1,0603,10k,4,RC0603\nC1,0805,100nF,2,CC0805\n";
    assert_eq!(
        detect_file_kind("bom.csv", bom_csv),
        DetectedFileKind::Unknown
    );
    let gerber_txt = b"%FSLAX26Y26*%\n%MOMM*%\n%ADD10C,0.2*%\nD10*\nX1000Y2000D03*\nM02*\n";
    assert_eq!(
        detect_file_kind("plot.txt", gerber_txt),
        DetectedFileKind::Gerber
    );
    let drill_txt = b"M48\nMETRIC,TZ\nT01C0.8\n%\nT01\nX1000Y2000\nM30\n";
    assert_eq!(
        detect_file_kind("holes.txt", drill_txt),
        DetectedFileKind::NcDrill
    );
    let readme_txt = b"Fabrication notes:\n1. FR4 1.6mm\n2. ENIG finish\n";
    assert_eq!(
        detect_file_kind("readme.txt", readme_txt),
        DetectedFileKind::Unknown
    );
}

#[test]
fn verifies_chip_code_inference_pad_sizing_and_rotated_outline_bounds() {
    // 0805 rotated 90 deg at (10 mm, 20 mm):
    // Local body = (2_032_000, 1_270_000) nm -> half = (1_016_000, 635_000).
    // After 90 deg CCW rotation, world X span is 20_000_000? No: center=(10_000_000, 20_000_000),
    // world X = 10_000_000 ± 635_000, world Y = 20_000_000 ± 1_016_000!
    let csv = b"Ref,Val,Package,PosX,PosY,Rot,Side\nC1,1uF,0805,10.0,20.0,90.0,top\n";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layers = try_parse_pnp_layers(
        csv,
        "rot.csv",
        "rot.csv",
        &PnpParseOptions::default(),
        &mut interner,
        &mut meta,
        &mut warnings,
    )
    .unwrap();

    // Exact vertex bounds of the rotated 0805 outline segments (primitives[2..7]):
    // center=(10_000_000, 20_000_000), rotated 90 deg CCW -> X = 10_000_000 ± 635_000, Y = 20_000_000 ± 1_016_000.
    let mut vmin = PointNm::new(i64::MAX, i64::MAX);
    let mut vmax = PointNm::new(i64::MIN, i64::MIN);
    for prim in &layers[0].primitives[2..] {
        if let PrimitiveKind::TraceSegment { start, end, .. } = prim.kind {
            for pt in [start, end] {
                vmin.x = vmin.x.min(pt.x);
                vmin.y = vmin.y.min(pt.y);
                vmax.x = vmax.x.max(pt.x);
                vmax.y = vmax.y.max(pt.y);
            }
        }
    }
    let expected_min = PointNm::new(10_000_000 - 635_000, 20_000_000 - 1_016_000);
    let expected_max = PointNm::new(10_000_000 + 635_000, 20_000_000 + 1_016_000);
    assert_eq!(vmin, expected_min);
    assert_eq!(vmax, expected_max);

    // `compute_layer_bbox` expands 0-width cosmetic hairlines by 1 nm for R-tree hit-testing
    let bb = layers[0].bbox.expect("rotated component layer bbox");
    assert_eq!(bb.min, PointNm::new(expected_min.x - 1, expected_min.y - 1));
    assert_eq!(bb.max, PointNm::new(expected_max.x + 1, expected_max.y + 1));

    // Round electrolytic footprint emits full-circle TraceArc + pin-1 ray
    let round_csv =
        b"Ref,Val,Package,PosX,PosY,Rot,Side\nC9,47uF,CP_Elec_6.3x5.4,30.0,40.0,45.0,top\n";
    let round_layers = try_parse_pnp_layers(
        round_csv,
        "round.csv",
        "round.csv",
        &PnpParseOptions::default(),
        &mut interner,
        &mut meta,
        &mut warnings,
    )
    .unwrap();
    assert!(round_layers[0].primitives.iter().any(|p| matches!(
        p.kind,
        PrimitiveKind::TraceArc {
            full_circle: true,
            ..
        }
    )));

    // Verify full chip table spot-checks
    assert_eq!(
        geometry::infer_chip_code_size_nm("0201"),
        Some((508_000, 254_000))
    );
    assert_eq!(
        geometry::infer_chip_code_size_nm("R0402"),
        Some((1_016_000, 508_000))
    );
    assert_eq!(
        geometry::infer_chip_code_size_nm("R0603"),
        Some((1_524_000, 762_000))
    );
    assert_eq!(
        geometry::infer_chip_code_size_nm("C0805"),
        Some((2_032_000, 1_270_000))
    );
    assert_eq!(
        geometry::infer_chip_code_size_nm("1206"),
        Some((3_048_000, 1_524_000))
    );
    assert_eq!(
        geometry::infer_chip_code_size_nm("R_1210"),
        Some((3_048_000, 2_540_000))
    );
    assert_eq!(
        geometry::infer_chip_code_size_nm("1812"),
        Some((4_572_000, 3_048_000))
    );
    assert_eq!(
        geometry::infer_chip_code_size_nm("2010"),
        Some((5_080_000, 2_540_000))
    );
    assert_eq!(
        geometry::infer_chip_code_size_nm("2512"),
        Some((6_350_000, 3_048_000))
    );
    assert_eq!(
        geometry::infer_chip_code_size_nm("RESC1608X55N"),
        Some((1_600_000, 800_000))
    );
    assert_eq!(geometry::infer_chip_code_size_nm("MOLEX_22292021"), None);
}
