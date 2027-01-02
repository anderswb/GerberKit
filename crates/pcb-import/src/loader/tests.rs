use super::*;
use crate::{FormatSource, ZeroSuppression};

#[test]
fn ignores_pdf_files_during_staging() {
    let raw = vec![
        RawSourceFile {
            relative_path: "docs/fabrication_drawing.PDF".into(),
            bytes: b"%PDF-1.7\n".to_vec(),
        },
        RawSourceFile {
            relative_path: "assembly.pdf".into(),
            bytes: b"%PDF-1.4\n".to_vec(),
        },
        RawSourceFile {
            relative_path: "top.gtl".into(),
            bytes: b"%FSLAX26Y26*%\n%MOMM*%\n%ADD10C,1.0*%\nD10*\nX0Y0D03*\nM02*\n".to_vec(),
        },
    ];
    let plan = stage_raw_files("test_board".into(), raw).expect("stage without pdfs");
    assert_eq!(plan.files.len(), 1);
    assert_eq!(plan.files[0].relative_path, "top.gtl");
}

#[test]
fn captures_allegro_package_and_file_format_provenance() {
    let raw = vec![
        RawSourceFile {
            relative_path: "art_param.txt".into(),
            bytes: b"OUTPUT-UNITS MM\nFORMAT 3.5\nSUPPRESS-LEAD-ZEROES YES\nSUPPRESS-TRAIL-ZEROES NO\n".to_vec(),
        },
        RawSourceFile {
            relative_path: "nc_param.txt".into(),
            bytes: b"INTEGER-PLACES 3\nDECIMAL-PLACES 5\nOUTPUT-UNITS METRIC\nSUPPRESS-LEAD-ZEROES NO\nSUPPRESS-TRAIL-ZEROES NO\n".to_vec(),
        },
        RawSourceFile {
            relative_path: "nc_tools_auto.txt".into(),
            bytes: b"0.300 P T01 0.05 0.05\n3.200 N T02 0.10 0.10\n".to_vec(),
        },
        RawSourceFile {
            relative_path: "TOP.art".into(),
            bytes: b"G04 ================== begin FILE IDENTIFICATION RECORD =================*\nG04 Layout Name: mainboard.brd*\nG04 Film Name: TOP*\nG04 Mode: Positive*\nG04 Layer: ETCH/TOP*\nG04 ================== end FILE IDENTIFICATION RECORD ===================*\n%ADD10C,0.2*%\nD10*\nX0Y0D03*\nM02*\n".to_vec(),
        },
        RawSourceFile {
            relative_path: "mainboard-1-4.drl".into(),
            bytes: b"M48\nT01C0.3\n%\nT01\nX00100000Y00200000\nM30\n".to_vec(),
        },
    ];

    let plan = stage_raw_files("allegro_pkg".into(), raw).expect("stage allegro package");
    assert_eq!(
        plan.provenance.detected_eda.as_deref(),
        Some("Cadence Allegro")
    );
    assert!(
        plan.provenance
            .eda_evidence
            .as_deref()
            .is_some_and(|e| e.contains("mainboard.brd") && e.contains("nc_param.txt"))
    );
    assert_eq!(plan.provenance.companion_files.len(), 3);

    let top = plan
        .files
        .iter()
        .find(|f| f.relative_path == "TOP.art")
        .unwrap();
    assert_eq!(
        top.effective_format_source(),
        Some(FormatSource::AllegroArtParam)
    );
    assert!(
        top.effective_format_detail()
            .as_deref()
            .is_some_and(|d| d.contains("art_param.txt"))
    );
    assert!(
        top.role_detail
            .as_deref()
            .is_some_and(|d| d.contains("ETCH/TOP"))
    );

    let drl = plan
        .files
        .iter()
        .find(|f| f.relative_path == "mainboard-1-4.drl")
        .unwrap();
    assert_eq!(
        drl.effective_format_source(),
        Some(FormatSource::AllegroNcParam)
    );
    assert!(
        drl.effective_format_detail()
            .as_deref()
            .is_some_and(|d| d.contains("nc_param.txt"))
    );

    let report = plan.format_debug_report();
    assert!(report.contains("Cadence Allegro"));
    assert!(report.contains("nc_param.txt"));
    assert!(report.contains("TOP.art"));
}

#[test]
fn detects_pads_layout_eda_and_drill_sizes_report_with_tz_drill() {
    let raw = vec![
        RawSourceFile {
            relative_path: "top.pho".into(),
            // Centered on a 40x32 in plot sheet (X=18.275..21.725, Y=14.50..17.66 in) like ADI 964A
            bytes: b"*\nG04 PADS Layout (Build Number 2004.264.1) generated Gerber (RS-274-X) file*\n%MOIN*%\n%FSLAX35Y35*%\n%ADD10C,0.010*%\nD10*\nX1827500Y1450000D03*\nX2172500Y1766437D03*\nM02*\n".to_vec(),
        },
        RawSourceFile {
            relative_path: "drl01.rep".into(),
            bytes: b"Drill Sizes Report\n==================\nTool   Size   Pltd   Feed   Speed   Qty\n====   ====   ====   ====   =====   ===\n   1     10    x       95    300     2\n   2     70    -       81    550     1\n".to_vec(),
        },
        RawSourceFile {
            relative_path: "drl01.drl".into(),
            // Board-origin 3:5 IN TZ drills (X=0.197..3.25 in, Y=1.319..2.80 in) with no format header
            bytes: b"%\nT1F095S3\nX00019685Y00131889\nX001435Y001395\nT2F081S5\nX00325Y0028\nM30\n".to_vec(),
        },
    ];

    let plan = stage_raw_files("pads_pkg".into(), raw).expect("stage pads package");
    assert_eq!(plan.provenance.detected_eda.as_deref(), Some("PADS Layout"));
    assert!(
        plan.provenance
            .companion_files
            .iter()
            .any(|c| c.relative_path == "drl01.rep" && c.kind_label == "PADS Drill Sizes Report")
    );
    assert_eq!(plan.companion.drill_tools.len(), 2);
    assert!(
        plan.advisor_notes
            .iter()
            .any(|n| n.title.contains("PADS .rep report"))
    );
    assert!(
        plan.advisor_notes
            .iter()
            .any(|n| n.title.contains("Auto-fit"))
    );

    let staged_drl = plan
        .files
        .iter()
        .find(|f| f.relative_path == "drl01.drl")
        .unwrap();
    assert_eq!(
        staged_drl.detected_format,
        Some(crate::CoordinateFormat {
            units: Units::Inches,
            integer_digits: 3,
            decimal_digits: 5,
            zero_suppression: ZeroSuppression::Trailing,
        })
    );

    let board = crate::import_plan(&plan).expect("import pads package");
    let drill_layers: Vec<_> = board
        .layers
        .iter()
        .filter(|l| matches!(l.role, LayerRole::Drill { .. }))
        .collect();
    let drill_hits: usize = drill_layers.iter().map(|l| l.primitives.len()).sum();
    assert_eq!(drill_hits, 3);
    for dl in drill_layers {
        assert_eq!(
            dl.source_format.map(|(f, _)| f),
            Some(crate::CoordinateFormat {
                units: Units::Inches,
                integer_digits: 3,
                decimal_digits: 5,
                zero_suppression: ZeroSuppression::Trailing,
            })
        );
    }
}

#[test]
fn altium_mixed_type_drill_splits_into_pth_and_npth_layers() {
    let raw = vec![RawSourceFile {
        relative_path: "LP-Board.TXT".into(),
        bytes: b"M48\nINCH,LZ\n;TYPE=PLATED\nT1F00S00C0.012\nT2F00S00C0.035\n;TYPE=NON_PLATED\nT3F00S00C0.125\n%\nT1\nX01000Y02000\nT2\nX03000Y04000\nT3\nX05000Y06000\nM30\n".to_vec(),
    }];
    let plan = stage_raw_files("altium_mixed".into(), raw).expect("stage altium drill");
    assert!(matches!(
        plan.files[0].role,
        LayerRole::Drill {
            plated: true,
            mixed_plating: true,
            ..
        }
    ));

    let board = crate::import_plan(&plan).expect("import altium drill");
    assert_eq!(board.layers.len(), 2);
    let pth = board
        .layers
        .iter()
        .find(|l| l.name == "LP-Board.TXT (PTH)")
        .expect("PTH split layer");
    let npth = board
        .layers
        .iter()
        .find(|l| l.name == "LP-Board.TXT (NPTH)")
        .expect("NPTH split layer");
    assert_eq!(pth.primitives.len(), 2);
    assert_eq!(npth.primitives.len(), 1);
    assert!(matches!(pth.role, LayerRole::Drill { plated: true, .. }));
    assert!(matches!(npth.role, LayerRole::Drill { plated: false, .. }));
}

#[test]
fn autobbox_excludes_fab_drawing_extents_and_uses_copper_outline() {
    let raw = vec![
        RawSourceFile {
            relative_path: "TOP.art".into(),
            // Copper board: 0..180 mm x 0..110 mm
            bytes: b"G04 ================== begin FILE IDENTIFICATION RECORD =================*\nG04 Film Name: TOP*\nG04 Mode: Positive*\nG04 Layer: ETCH/TOP*\nG04 ================== end FILE IDENTIFICATION RECORD ===================*\n%MOMM*%\n%FSLAX35Y35*%\n%ADD10C,1.0*%\nD10*\nX0Y0D03*\nX18000000Y11000000D03*\nM02*\n".to_vec(),
        },
        RawSourceFile {
            relative_path: "FAB.art".into(),
            // Oversized fab drawing title block: 0..863 mm x 0..558 mm
            bytes: b"G04 ================== begin FILE IDENTIFICATION RECORD =================*\nG04 Film Name: FAB*\nG04 Mode: Positive*\nG04 Layer: MANUFACTURING/FABRICATION*\nG04 ================== end FILE IDENTIFICATION RECORD ===================*\n%MOMM*%\n%FSLAX35Y35*%\n%ADD10C,1.0*%\nD10*\nX0Y0D03*\nX86300000Y55800000D03*\nM02*\n".to_vec(),
        },
        RawSourceFile {
            relative_path: "PROC101D_BRD-1-10.drl".into(),
            // Allegro MILS comment + IN 2:5 coords spanning ~12.7..176.53 mm
            bytes: b";T01 Holesize 1. = 10.000000 Tolerance = +0.000000/-0.000000 PLATED MILS Quantity = 2\n%\nG90\nT01\nX0050000Y0050000\nX0695000Y0400000\nM30\n".to_vec(),
        },
    ];
    let plan = stage_raw_files("fab_extents_pkg".into(), raw).expect("stage package");
    let board = crate::import_plan(&plan).expect("import package");
    let drill = board
        .layers
        .iter()
        .find(|l| matches!(l.role, LayerRole::Drill { .. }))
        .expect("drill layer");
    let (fmt, _) = drill.source_format.expect("source format");
    assert_eq!(fmt.units, Units::Inches);
    assert_eq!(fmt.decimal_digits, 5);
    let bb = drill.bbox.expect("drill bbox");
    // 6.95 in = 176.53 mm, well inside the 180 mm copper board (not 695 mm in MM 3:3)
    assert!(bb.max.x < 180_000_000);
    assert!(bb.max.x > 170_000_000);
}
