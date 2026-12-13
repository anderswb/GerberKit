//! Clean-room synthetic Gerber RS-274X / RS-274D parser parity tests (Phase 2).
//!
//! Every fixture string below is freshly authored as a minimal synthetic test case.

use std::collections::HashMap;

use pcb_geom::{compute_aperture_bbox, point_in_polygon};
use pcb_import::DetectedFileKind;
use pcb_import::classify::detect_file_kind;
use pcb_import::gerber::{parse_gerber, parse_gerber_with_options};
use pcb_ir::{
    ApertureShape, CopperSide, Layer, LayerId, LayerParseStats, LayerRole, MM_NM, MetaTable,
    ParseWarning, PointNm, Polarity, PrimitiveKind, SymbolInterner, WarningCategory,
    WarningSeverity,
};

fn parse_synth(gbr: &[u8]) -> (Layer, SymbolInterner, MetaTable, Vec<ParseWarning>) {
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layer = parse_gerber(
        gbr,
        LayerId(0),
        "Synth".into(),
        "synth.gbr".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
        &mut interner,
        &mut meta,
        &mut warnings,
    );
    (layer, interner, meta, warnings)
}

#[test]
fn d4_to_d9_legacy_apertures_are_accepted_with_warning() {
    let gbr = b"%FSLAX36Y36*%\n%MOMM*%\n%ADD4C,0.5*%\n%ADD9R,1.0X2.0*%\nD4*\nX1000000Y2000000D03*\nD9*\nX3000000Y4000000D03*\nM02*\n";
    let (layer, _, _, warnings) = parse_synth(gbr);
    assert_eq!(layer.apertures.len(), 2);
    assert_eq!(layer.primitives.len(), 2);
    assert!(
        warnings
            .iter()
            .any(|w| w.category == WarningCategory::Syntax && w.message.contains("D4"))
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.category == WarningCategory::Syntax && w.message.contains("D9"))
    );
}

#[test]
fn undefined_dcode_clears_previous_aperture_and_skips_ops() {
    let gbr = b"%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,1.0*%\nD10*\nX0Y0D03*\nD99*\nX5000000Y0D03*\nX10000000Y0D01*\nM02*\n";
    let (layer, _, _, warnings) = parse_synth(gbr);
    // Only the first flash with D10 should be emitted; D99 ops are skipped.
    assert_eq!(layer.primitives.len(), 1);
    assert!(
        warnings
            .iter()
            .any(|w| w.message.contains("undefined aperture D99"))
    );
}

#[test]
fn bare_coordinates_before_first_dcode_move_without_drawing() {
    let gbr = b"%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,0.2*%\nD10*\nX1000000Y2000000*\nX3000000Y2000000D01*\nM02*\n";
    let (layer, _, _, _) = parse_synth(gbr);
    assert_eq!(layer.primitives.len(), 1);
    match &layer.primitives[0].kind {
        PrimitiveKind::TraceSegment { start, end, .. } => {
            assert_eq!(*start, PointNm::new(MM_NM, 2 * MM_NM));
            assert_eq!(*end, PointNm::new(3 * MM_NM, 2 * MM_NM));
        }
        other => panic!("expected TraceSegment, got {other:?}"),
    }
}

#[test]
fn mid_block_g04_consumes_percent_and_unterminated_g04_warns() {
    let gbr = b"G04 header 50% duty cycle*\n\
%FSLAX36Y36*%\n\
%MOMM*%\n\
%ADD10C,1.0*%\n\
D10*\n\
X1000000Y1000000D03G04 inline % comment*\n\
G4 short comment with % sign*\n\
X2000000Y2000000D03*\n\
M02*\n\
G04 unterminated tail";
    let (layer, _, _, warnings) = parse_synth(gbr);
    assert_eq!(layer.primitives.len(), 2);
    assert!(
        warnings
            .iter()
            .any(|w| w.message.contains("Unterminated G04 comment"))
    );
}

#[test]
fn whitespace_after_command_letters_is_tolerated() {
    let gbr = b"%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,0.5*%\nD 10*\nG 01 X 1000000 Y 2000000 D 02*\nX 4000000 Y 2000000 D 01*\nM 02*\n";
    let (layer, _, _, _) = parse_synth(gbr);
    assert_eq!(layer.primitives.len(), 1);
    match &layer.primitives[0].kind {
        PrimitiveKind::TraceSegment { start, end, .. } => {
            assert_eq!(*start, PointNm::new(MM_NM, 2 * MM_NM));
            assert_eq!(*end, PointNm::new(4 * MM_NM, 2 * MM_NM));
        }
        other => panic!("expected TraceSegment, got {other:?}"),
    }
}

#[test]
fn modal_legacy_transforms_rotate_mirror_scale_and_swap_shapes() {
    // Test modal %IR90, %RO45, %MIA1B0, %SFA2.0B2.0 + %LS1.5, %ASBXAY, and invalid %IR45 error
    let gbr = b"%FSLAX36Y36*%\n%MOMM*%\n\
%ADD10R,2.0X1.0*%\n\
D10*\n\
X1000000Y0D03*\n\
%IR90*%\n\
X1000000Y0D03*\n\
%IR45*%\n\
%IR0*%\n\
%SFA2.0B2.0*%\n\
%LS1.5*%\n\
X1000000Y0D03*\n\
%SFA1.0B1.0*%\n\
%LS1.0*%\n\
%ASBXAY*%\n\
X2000000Y5000000D03*\n\
M02*\n";
    let (layer, _, _, warnings) = parse_synth(gbr);
    assert_eq!(layer.primitives.len(), 4);

    // 1st flash: unrotated at (1, 0), bbox width 2mm, height 1mm
    let PrimitiveKind::Flash {
        aperture_id: ap0,
        position: p0,
        transform: tf0,
    } = layer.primitives[0].kind
    else {
        panic!("expected Flash");
    };
    assert_eq!(p0, PointNm::new(MM_NM, 0));
    let bb0 = compute_aperture_bbox(&layer.apertures[ap0.0 as usize].shape, p0, tf0).unwrap();
    assert_eq!(bb0.width(), i128::from(2 * MM_NM));
    assert_eq!(bb0.height(), i128::from(MM_NM));

    // 2nd flash under %IR90: position (1, 0) -> (0, 1), rectangle rotated 90 deg -> width 1mm, height 2mm
    let PrimitiveKind::Flash {
        aperture_id: ap1,
        position: p1,
        transform: tf1,
    } = layer.primitives[1].kind
    else {
        panic!("expected Flash");
    };
    assert_eq!(p1, PointNm::new(0, MM_NM));
    let bb1 = compute_aperture_bbox(&layer.apertures[ap1.0 as usize].shape, p1, tf1).unwrap();
    assert_eq!(bb1.width(), i128::from(MM_NM));
    assert_eq!(bb1.height(), i128::from(2 * MM_NM));

    // Invalid %IR45 must emit Error severity warning
    assert!(
        warnings
            .iter()
            .any(|w| w.severity == WarningSeverity::Error && w.message.contains("%IR"))
    );

    // 3rd flash under %SFA2B2 + %LS1.5: position (2, 0), scale = 2.0 * 1.5 = 3.0x -> width 6mm, height 3mm
    let PrimitiveKind::Flash {
        aperture_id: ap2,
        position: p2,
        transform: tf2,
    } = layer.primitives[2].kind
    else {
        panic!("expected Flash");
    };
    assert_eq!(p2, PointNm::new(2 * MM_NM, 0));
    let bb2 = compute_aperture_bbox(&layer.apertures[ap2.0 as usize].shape, p2, tf2).unwrap();
    assert_eq!(bb2.width(), i128::from(6 * MM_NM));
    assert_eq!(bb2.height(), i128::from(3 * MM_NM));

    // 4th flash under %ASBXAY: axes swapped (2, 5) -> (5, 2), rectangle 2x1 -> 1x2
    let PrimitiveKind::Flash {
        aperture_id: ap3,
        position: p3,
        transform: tf3,
    } = layer.primitives[3].kind
    else {
        panic!("expected Flash");
    };
    assert_eq!(p3, PointNm::new(5 * MM_NM, 2 * MM_NM));
    let bb3 = compute_aperture_bbox(&layer.apertures[ap3.0 as usize].shape, p3, tf3).unwrap();
    assert_eq!(bb3.width(), i128::from(MM_NM));
    assert_eq!(bb3.height(), i128::from(2 * MM_NM));
}

#[test]
fn anisotropic_sf_scales_circle_to_ellipse_macro() {
    let gbr =
        b"%FSLAX36Y36*%\n%MOMM*%\n%SFA2.0B1.0*%\n%ADD10C,2.0*%\nD10*\nX1000000Y1000000D03*\nM02*\n";
    let (layer, _, _, _) = parse_synth(gbr);
    assert_eq!(layer.primitives.len(), 1);
    let PrimitiveKind::Flash {
        aperture_id,
        position,
        transform,
    } = layer.primitives[0].kind
    else {
        panic!("expected Flash");
    };
    assert_eq!(position, PointNm::new(2 * MM_NM, MM_NM));
    let ap = &layer.apertures[aperture_id.0 as usize];
    assert!(matches!(ap.shape, ApertureShape::Macro(_)));
    let bb = compute_aperture_bbox(&ap.shape, position, transform).unwrap();
    // Circle dia 2mm scaled 2x in A and 1x in B -> 4mm x 2mm
    assert!((bb.width() - i128::from(4 * MM_NM)).abs() < 2_000);
    assert!((bb.height() - i128::from(2 * MM_NM)).abs() < 2_000);
}

#[test]
fn image_offset_justify_and_knockout_work() {
    let gbr = b"%FSLAX36Y36*%\n%MOMM*%\n\
%IOA5.0B3.0*%\n\
%IJALBL*%\n\
%KOCX0.0Y0.0I20.0J20.0*%\n\
%ADD10C,2.0*%\n\
D10*\n\
X10000000Y10000000D03*\n\
M02*\n";
    let (layer, _, _, _) = parse_synth(gbr);
    // 2 primitives: Clear knockout region + Dark flash
    assert_eq!(layer.primitives.len(), 2);
    assert_eq!(layer.primitives[0].polarity, Polarity::Clear);
    assert_eq!(layer.primitives[1].polarity, Polarity::Dark);
    // %IJALBL justifies dark bbox lower-left to (0, 0), and clear knockout is excluded from bbox (`#87`)!
    let bb = layer.bbox.expect("layer bbox");
    assert_eq!(bb.min, PointNm::new(0, 0));
    assert_eq!(bb.width(), i128::from(2 * MM_NM));
    assert_eq!(bb.height(), i128::from(2 * MM_NM));
}

#[test]
fn rectangular_aperture_holes_lower_to_macro() {
    let gbr = b"%FSLAX36Y36*%\n%MOMM*%\n\
%ADD10C,4.0X1.0X2.0*%\n\
%ADD11R,4.0X4.0X1.0X2.0*%\n\
%ADD12O,6.0X3.0X2.0X1.0*%\n\
%ADD13P,4.0X6X0X1.0X1.0*%\n\
%ADD14C,4.0X1.0*%\n\
M02*\n";
    let (layer, _, _, warnings) = parse_synth(gbr);
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    assert_eq!(layer.apertures.len(), 5);

    // D10..D13 have rectangular holes -> lowered to Macro with 1 hole each
    for (idx, ap) in layer.apertures.iter().enumerate().take(4) {
        match &ap.shape {
            ApertureShape::Macro(m) => {
                assert_eq!(m.polygons.len(), 1);
                assert_eq!(m.polygons[0].holes.len(), 1);
                // Center (0, 0) is inside the rectangular hole -> outside solid
                assert!(!point_in_polygon(PointNm::ZERO, &m.polygons[0]));
            }
            other => panic!("aperture idx {idx} expected Macro, got {other:?}"),
        }
    }
    // D14 has single-parameter round hole -> stays fast SDF Circle
    assert!(matches!(
        layer.apertures[4].shape,
        ApertureShape::Circle {
            hole_diameter_nm: Some(MM_NM),
            ..
        }
    ));
}

#[test]
fn rs274d_detected_and_synthesizes_hairline_apertures() {
    let gbr = b"G71*\nD10*\nX1000Y1000D02*\nX2000Y1000D01*\nX3000Y2000D03*\nM02*\n";
    let (layer, _, _, warnings) = parse_synth(gbr);
    assert_eq!(layer.primitives.len(), 2);
    assert_eq!(layer.apertures.len(), 1);
    assert!(matches!(
        layer.parse_stats,
        Some(LayerParseStats::Gerber(ref s)) if s.is_rs274d
    ));
    assert!(warnings.iter().any(|w| {
        w.category == WarningCategory::ZeroSizeAperture && w.message.contains("RS-274D")
    }));
}

#[test]
fn g02_without_ij_falls_back_to_linear_and_g10_resets_linear() {
    let gbr = b"%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,0.2*%\nD10*\n\
G02*\n\
X0Y0D02*\n\
X5000000Y0D01*\n\
G10*\n\
X10000000Y0D01*\n\
M02*\n";
    let (layer, _, _, warnings) = parse_synth(gbr);
    assert_eq!(layer.primitives.len(), 2);
    assert!(matches!(
        layer.primitives[0].kind,
        PrimitiveKind::TraceSegment { .. }
    ));
    assert!(matches!(
        layer.primitives[1].kind,
        PrimitiveKind::TraceSegment { .. }
    ));
    assert!(
        warnings
            .iter()
            .any(|w| w.message.contains("without I/J center offset"))
    );
    assert!(warnings.iter().any(|w| w.message.contains("G10")));
}

#[test]
fn m00_is_valid_eof_and_post_m02_data_continues() {
    let gbr_m00 = b"%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,0.5*%\nD10*\nX0Y0D03*\nM00*\n";
    let (_, _, _, warns_m00) = parse_synth(gbr_m00);
    assert!(
        !warns_m00
            .iter()
            .any(|w| w.category == WarningCategory::Truncation)
    );

    let gbr_concat =
        b"%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,0.5*%\nD10*\nX0Y0D03*\nM02*\nX2000000Y0D03*\nM02*\n";
    let (layer, _, _, warns_concat) = parse_synth(gbr_concat);
    assert_eq!(layer.primitives.len(), 2);
    assert!(
        warns_concat
            .iter()
            .any(|w| w.severity == WarningSeverity::Info && w.message.contains("after M02*"))
    );
}

#[test]
fn macro_omitted_params_scientific_notation_and_xor_exposure() {
    // Primitive 1 with omitted cx/cy/rot, primitive 21 with scientific notation 2e0,
    // and exposure 2 (toggle/XOR) cutting a 1x1 center out of a 2x2 square.
    let gbr = b"%FSLAX36Y36*%\n%MOMM*%\n\
%AMXORTEST*\n\
21,1,2.0e0,2e+0,0,0*\n\
21,2,1.0e0,1.0e0*\n\
%\n\
%ADD10XORTEST*%\n\
D10*\n\
X0Y0D03*\n\
M02*\n";
    let (layer, _, _, warnings) = parse_synth(gbr);
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    let ApertureShape::Macro(ref m) = layer.apertures[0].shape else {
        panic!("expected Macro");
    };
    assert_eq!(m.polygons.len(), 1);
    assert_eq!(m.polygons[0].holes.len(), 1);
    assert!(!point_in_polygon(PointNm::ZERO, &m.polygons[0]));
    assert!(point_in_polygon(PointNm::new(750_000, 0), &m.polygons[0]));
}

#[test]
fn include_file_resolves_and_guards_traversal_and_recursion() {
    let mut files: HashMap<String, Vec<u8>> = HashMap::new();
    files.insert("sub/child.gbr".into(), b"X1000000Y0D03*\n".to_vec());
    files.insert("sub/loop.gbr".into(), b"%IFloop.gbr*%\n".to_vec());

    let main_gbr = b"%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,1.0*%\nD10*\n\
%IFchild.gbr*%\n\
%IF../../escape.gbr*%\n\
%IFloop.gbr*%\n\
M02*\n";
    let resolver = |path: &str| -> Option<Vec<u8>> { files.get(path).cloned() };

    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layer = parse_gerber_with_options(
        main_gbr,
        LayerId(0),
        "Main".into(),
        "sub/main.gbr".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
        None,
        None,
        Some(&resolver),
        &mut interner,
        &mut meta,
        &mut warnings,
    );
    assert_eq!(layer.primitives.len(), 1);
    assert!(
        warnings
            .iter()
            .any(|w| w.message.contains("Blocked unsafe"))
    );
    assert!(
        warnings
            .iter()
            .any(|w| w.message.contains("depth limit (10) exceeded"))
    );
}

#[test]
fn legacy_metadata_and_diagnostics_and_sniffing() {
    let gbr = b"%INBoardTop*%\n%PFFilm1*%\n%IPPOS*%\n%FSAX36*%\n%MOMM*%\n%LNLevelA*%\n%ADD10C,1.0*%\nD10*\nX0Y0D03*\nG37*\nD00*\nM02*\n";
    let (layer, interner, meta, warnings) = parse_synth(gbr);
    let lm = layer.legacy_meta.as_ref().expect("legacy_meta");
    assert_eq!(lm.image_name.as_deref(), Some("BoardTop"));
    assert_eq!(lm.plotter_film.as_deref(), Some("Film1"));
    assert_eq!(lm.level_names, vec!["LevelA"]);
    let fm = meta.get(layer.primitives[0].meta_id);
    assert_eq!(
        fm.level_name.and_then(|s| interner.resolve(s)),
        Some("LevelA")
    );
    // Eagle %FSAX36* missing L/T + partial Y + G37 without G36 + invalid D00
    assert!(warnings.iter().any(|w| w.message.contains("Missing L/T")));
    assert!(warnings.iter().any(|w| w.message.contains("omitted Y")));
    assert!(warnings.iter().any(|w| w.message.contains("G37*")));
    assert!(warnings.iter().any(|w| w.message.contains("D00")));

    // Whole-file Gerber sniffing (`#29`)
    assert_eq!(
        detect_file_kind("legacy.txt", b"G71*\nD10*\nX100Y200D01*\nM02*\n"),
        DetectedFileKind::Gerber
    );
    assert_eq!(
        detect_file_kind("eagle.txt", b"%FSAX24Y24*%\nM02*\n"),
        DetectedFileKind::Gerber
    );
    assert_eq!(
        detect_file_kind("board.gbx", b"G04 empty*\n"),
        DetectedFileKind::Gerber
    );
    assert_eq!(
        detect_file_kind("board.gdo", b"G04 empty*\n"),
        DetectedFileKind::Gerber
    );
}
