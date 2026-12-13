use super::*;
use pcb_ir::{
    CopperSide, LayerId, LayerRole, MM_NM, MetaTable, PointNm, PrimitiveKind, SymbolInterner,
};

#[test]
fn parses_multi_command_allegro_header_and_full_circle_arc() {
    let gbr = b"G04 Allegro test\x96en-dash*\n\
%FSLAX35Y35*MOMM*%\n\
%IR0*IPPOS*OFA0.00000B0.00000*MIA0B0*SFA1.00000B1.00000*%\n\
%ADD10C,.1*%\n\
G75*\n\
G54D10*\n\
G01X690000Y700000D02*\n\
G03I-150000J0D01*\n\
M02*\n";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layer = parse_gerber(
        gbr,
        LayerId(0),
        "Top".into(),
        "top.art".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
        &mut interner,
        &mut meta,
        &mut warnings,
    );
    assert!(warnings.is_empty());
    assert_eq!(layer.primitives.len(), 1);
    match &layer.primitives[0].kind {
        PrimitiveKind::TraceArc {
            start,
            end,
            center,
            clockwise,
            full_circle,
            width_nm,
        } => {
            assert_eq!(*start, PointNm::new(6_900_000, 7_000_000));
            assert_eq!(*end, *start);
            assert_eq!(*center, PointNm::new(5_400_000, 7_000_000));
            assert!(!clockwise);
            assert!(*full_circle);
            assert_eq!(*width_nm, 100_000);
        }
        other => panic!("expected TraceArc, got {other:?}"),
    }
}

#[test]
fn sr_steps_plus_y_then_plus_x_and_td_preserves_tf() {
    let gbr = b"%TF.FileFunction,Copper,L1,Top*%\n\
%TF.FilePolarity,Positive*%\n\
%FSLAX36Y36*%\n\
%MOMM*%\n\
%TO.N,GND,VCC*%\n\
%TD*%\n\
%ADD10C,1.0*%\n\
%SRX2Y2I10.0J5.0*%\n\
D10*\n\
X0Y0D03*\n\
%SR*%\n\
M02*\n";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layer = parse_gerber(
        gbr,
        LayerId(0),
        "Test".into(),
        "test.gbr".into(),
        LayerRole::Unknown,
        &mut interner,
        &mut meta,
        &mut warnings,
    );
    // %TD*% did NOT erase %TF.FileFunction
    assert!(matches!(layer.role, LayerRole::Copper { index: 1, .. }));
    assert_eq!(layer.primitives.len(), 4);
    let offsets: Vec<PointNm> = layer
        .primitives
        .iter()
        .map(|p| match p.kind {
            PrimitiveKind::BlockInstance { offset, .. } => offset,
            _ => panic!("expected BlockInstance"),
        })
        .collect();
    // Order: (0,0), (0,5), (10,0), (10,5)
    assert_eq!(
        offsets,
        vec![
            PointNm::new(0, 0),
            PointNm::new(0, 5 * MM_NM),
            PointNm::new(10 * MM_NM, 0),
            PointNm::new(10 * MM_NM, 5 * MM_NM),
        ]
    );
}

#[test]
fn zero_size_aperture_warns_only_when_flashed_on_physical_layer() {
    let gbr = b"%FSLAX36Y36*%\n%MOMM*%\n%ADD10C,0*%\nD10*\nG36*\nX0Y0D02*\nX1000000Y0D01*\nX1000000Y1000000D01*\nX0Y0D01*\nG37*\nM02*\n";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let _layer = parse_gerber(
        gbr,
        LayerId(0),
        "Top".into(),
        "top.gbr".into(),
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
        &mut interner,
        &mut meta,
        &mut warnings,
    );
    // Dummy C,0 selected before G36* must NOT emit a warning!
    assert!(warnings.is_empty());
}

#[test]
fn modal_d01_draws_coordinate_blocks_without_explicit_d_code() {
    // Legacy PADS RS-274X omits repeated `D01` on consecutive draw blocks.
    let gbr = b"%FSLAX35Y35*%\n%MOIN*%\n%ADD10C,0.010*%\nD10*\nG01X100000Y100000D02*\nX200000Y100000D01*\nX200000Y200000*\nX100000Y200000*\nM02*\n";
    let mut interner = SymbolInterner::new();
    let mut meta = MetaTable::new();
    let mut warnings = Vec::new();
    let layer = parse_gerber(
        gbr,
        LayerId(0),
        "Silk".into(),
        "sstop.pho".into(),
        LayerRole::Silkscreen {
            side: pcb_ir::Side::Top,
            index: 0,
        },
        &mut interner,
        &mut meta,
        &mut warnings,
    );
    assert_eq!(
        layer.primitives.len(),
        3,
        "Expected 3 strokes (1 explicit D01 + 2 modal D01)"
    );
}
