//! Unit tests for the IPC-D-356 / 356A / 356B parser.

use pcb_ir::{NetKind, NetlistPadShape, PointNm, ResolvedLayer, SolderMaskConvention};

use super::*;

fn parse_str(s: &str) -> (LogicalNetlist, SymbolInterner, Vec<ParseWarning>) {
    let mut interner = SymbolInterner::new();
    let mut warnings = Vec::new();
    let nl = parse_ipc356(
        s.as_bytes(),
        "test.ipc".into(),
        &Ipc356ParseOptions::default(),
        None,
        None,
        &mut interner,
        &mut warnings,
    )
    .expect("parse should succeed");
    (nl, interner, warnings)
}

#[test]
fn ref_fixed_and_short_lines_parse_identically() {
    let sample = "\
P  UNITS CUST 0
P  VER   IPC-D-356A
P  NNAME00001 DDR_CTRL_ADDRESS_STROBE_N
317GND              U12   -4    D0350PA00X+012500Y+008750X0600          S0
327VCC_3V3          C145  -1          A01X+036438Y+041688X0360Y0300R270 S0
317NNAME00001       VIA        MD0120PA00X+020000Y-001500X0240          S3
327N/C              J3    -12         A06X+005000Y+005000X0250Y0800R000 S0
367N/C                          D1250UA00X+002000Y+002000X1250          S0
307SIG23            VIA        MD0060PA01X+009750Y+062880               S0L01L02
027SIG23            VIA               A01X+009750Y+062880X0120          S0
317Clk65            U2    -5    D 400PA00X  23000Y  12000X 600Y 600
999
";
    let (nl, interner, warnings) = parse_str(sample);
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    assert_eq!(nl.source_kind, Some(NetlistSourceKind::IpcD356A));
    assert_eq!(nl.padstacks.len(), 7); // 307 + 027 merged into 1 padstack!

    // Check U12-4 on GND: (1.2500, 0.8750) in = (31_750_000, 22_225_000) nm
    let p0 = &nl.padstacks[0];
    assert_eq!(
        interner.resolve(nl.nets[p0.net_idx as usize].name),
        Some("GND")
    );
    assert_eq!(p0.position_nm, PointNm::new(31_750_000, 22_225_000));
    assert_eq!(p0.hole.unwrap().diameter_nm, 350 * 2_540);
    assert!(p0.hole.unwrap().plated);
    assert_eq!(
        p0.points[0].pad_shape,
        NetlistPadShape::Circle {
            diameter_nm: 600 * 2_540
        }
    );

    // Check aliased long net
    let p2 = &nl.padstacks[2];
    assert_eq!(
        interner.resolve(nl.nets[p2.net_idx as usize].name),
        Some("DDR_CTRL_ADDRESS_STROBE_N")
    );
    assert!(p2.is_via && p2.is_midpoint);

    // Check N/C split into distinct Unconnected nets
    assert_ne!(nl.padstacks[3].net_idx, nl.padstacks[4].net_idx);
    assert_eq!(
        nl.nets[nl.padstacks[3].net_idx as usize].kind,
        NetKind::Unconnected
    );
    assert_eq!(
        nl.nets[nl.padstacks[4].net_idx as usize].kind,
        NetKind::Unconnected
    );

    // Check blind via 307 + 027 merged
    let p5 = &nl.padstacks[5];
    assert_eq!(p5.span, Some((1, 2)));
    assert_eq!(p5.points.len(), 2);

    // Check CAM350 blank-for-zero & X=Y RoundOrSquare
    let p6 = &nl.padstacks[6];
    assert_eq!(p6.position_nm, PointNm::new(23_000 * 2_540, 12_000 * 2_540));
    assert_eq!(p6.hole.unwrap().diameter_nm, 400 * 2_540);
    assert_eq!(
        p6.points[0].pad_shape,
        NetlistPadShape::RoundOrSquare {
            size_nm: 600 * 2_540
        }
    );
}

#[test]
fn level2_recovers_shifted_eagle_net_and_missing_y_marker() {
    let sample = "\
P  UNITS CUST 1
327VERY_LONG_EAGLE_UNTRUNCATED_NET  U12-14 A01X+010000+020000X0500Y0300R090 S1
999
";
    let (nl, interner, warnings) = parse_str(sample);
    assert!(warnings.iter().any(|w| w.message.contains("W-SHIFT")));
    assert_eq!(nl.padstacks.len(), 1);
    let p = &nl.padstacks[0];
    assert_eq!(
        interner.resolve(nl.nets[p.net_idx as usize].name),
        Some("VERY_LONG_EAGLE_UNTRUNCATED_NET")
    );
    assert_eq!(interner.resolve(p.component.unwrap()), Some("U12"));
    assert_eq!(interner.resolve(p.pin.unwrap()), Some("14"));
    assert_eq!(p.position_nm, PointNm::new(10_000_000, 20_000_000));
}

#[test]
fn allegro_bare_alias_complex_017_and_mask_opening_convention() {
    let sample = "\
P  UNITS CUST 1
P  VER IPC-D-356A
C  IPC-D-356 Output File from Allegro
C  Number of etch Layers:  8
P  NNAMEm0000 FLASH_IO1_MISOX
327m0000            U29   -11         A01X+047100Y+070900X1500Y0450R090 S1
317GND              MECH1 -1   M      A01X+087600Y+052900X4800Y         S3
017GND              MECH1 -1   M      A08X+087600Y+052900X7000Y         S3
017GND                    -    MD4200PA00X+087600Y+052900
999
";
    let (nl, interner, warnings) = parse_str(sample);
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    assert_eq!(nl.padstacks.len(), 2);
    assert_eq!(
        interner.resolve(nl.nets[nl.padstacks[0].net_idx as usize].name),
        Some("FLASH_IO1_MISOX")
    );
    let ext = nl.ipc356_extras().unwrap();
    assert_eq!(ext.mask_convention, SolderMaskConvention::MaskOpening);
    assert_eq!(nl.padstacks[0].points[0].solder_mask_open, Some(true));

    // MECH1 complex 317 + 017 + 017 merged into 1 padstack with 2 surface pads + 1 hole
    let mech = &nl.padstacks[1];
    assert_eq!(mech.points.len(), 2);
    assert_eq!(mech.points[0].resolved_layer, ResolvedLayer::Top);
    assert_eq!(mech.points[1].resolved_layer, ResolvedLayer::Bottom);
    assert_eq!(mech.hole.unwrap().diameter_nm, 4_200_000);
}

#[test]
fn parses_conductors_adjacency_outlines_and_stepped_images() {
    let sample = "\
P  UNITS CUST 1
P  VER IPC-D-356A
317GROUND           U1    -1    D0300PA00X+040000Y+250000X0500          S0
317VCC              U1    -2    D0300PA00X+050000Y+250000X0500          S0
378GROUND         L01 X150 X40000Y250000 Y275000 X50000*X275000Y300000 X300000
078                                                    Y310000
379GROUND VCC
389BOARD_EDGE         X100 X0Y0 X100000 Y80000 X0 Y0
P  IMAGE 2
309 MY R090 X+110000Y+000000
999
";
    let (nl, _, warnings) = parse_str(sample);
    assert!(warnings.is_empty(), "warnings: {warnings:?}");
    let ext = nl.ipc356_extras().unwrap();
    assert_eq!(ext.conductors.len(), 1);
    assert_eq!(ext.conductors[0].chains.len(), 2);
    assert_eq!(ext.conductors[0].chains[0].len(), 3);
    assert_eq!(ext.conductors[0].chains[1].len(), 3); // includes 078 Y310000
    assert_eq!(nl.adjacencies.len(), 2); // symmetric (0,1) and (1,0)
    assert_eq!(ext.outlines.len(), 1);
    assert_eq!(ext.outlines[0].chains[0].len(), 5);
    assert_eq!(ext.panel_images.len(), 1);
    assert!(ext.panel_images[0].mirror_x);
    assert_eq!(ext.panel_images[0].rotation_cw_deg, 90);
}

#[test]
fn rejects_gerber_and_excellon_files_in_sniffer() {
    assert!(!is_ipc356_content(b"%FSLAX35Y35*MOMM*%\nG04 test*\nM02*\n"));
    assert!(!is_ipc356_content(b"M48\nMETRIC,TZ\nT01C0.3\n%\nM30\n"));
}

#[test]
fn handles_non_ascii_comments_and_parameters_without_panicking() {
    // Multi-byte UTF-8 characters straddling byte indices 2..6 in P/C lines
    let sample = "P  UNITS CUST\nP  1234é\nC  123é\n317GND           U1    -1       D0040PA00X+001000Y+001000X0060Y0060R000 S0\n999\n";
    let (nl, _, _) = parse_str(sample);
    assert_eq!(nl.padstacks.len(), 1);
}
