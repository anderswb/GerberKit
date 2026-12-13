//! Ultra-minimal built-in synthetic 2-layer sample board for Welcome & Empty Workspace (`JR-01`, `JR-02`).

use pcb_import::{ImportPlan, RawSourceFile, loader::stage_raw_files};

const OUTLINE_GBR: &str = "\
%FSLAX33Y33*%
%MOMM*%
%ADD10C,0.150*%
D10*
X0Y0D02*X30000Y0D01*X30000Y20000D01*X0Y20000D01*X0Y0D01*
M02*";

const TOP_CU_GBR: &str = "\
%FSLAX33Y33*%
%MOMM*%
%ADD10C,1.600*%
%ADD11C,0.400*%
D10*X6000Y6000D03*X24000Y6000D03*X24000Y14000D03*X6000Y14000D03*
D11*X6000Y6000D02*X12000Y6000D01*X15000Y10000D01*X24000Y14000D01*
X6000Y14000D02*X15000Y14000D01*X18000Y10000D01*X24000Y6000D01*
M02*";

const BOT_CU_GBR: &str = "\
%FSLAX33Y33*%
%MOMM*%
%ADD10C,1.600*%
%ADD11C,0.400*%
D10*X6000Y6000D03*X24000Y6000D03*X24000Y14000D03*X6000Y14000D03*
D11*X6000Y6000D02*X24000Y6000D01*
M02*";

const TOP_MASK_GBR: &str = "\
%FSLAX33Y33*%
%MOMM*%
%ADD10C,1.800*%
D10*X6000Y6000D03*X24000Y6000D03*X24000Y14000D03*X6000Y14000D03*
M02*";

const TOP_SILK_GBR: &str = "\
%FSLAX33Y33*%
%MOMM*%
%ADD10C,0.200*%
D10*X3000Y3000D02*X27000Y3000D01*X27000Y17000D01*X3000Y17000D01*X3000Y3000D01*
M02*";

const DRILL_XNC: &str = "\
M48
METRIC,TZ
T1C0.800
%
T1
X006000Y006000
X024000Y006000
X024000Y014000
X006000Y014000
M30";

/// Build an [`ImportPlan`] for the built-in minimal synthetic 2-layer demo board.
pub fn build_sample_board_plan() -> Result<ImportPlan, String> {
    let raw = vec![
        RawSourceFile {
            relative_path: "sample-Edge_Cuts.gm1".into(),
            bytes: OUTLINE_GBR.as_bytes().to_vec(),
        },
        RawSourceFile {
            relative_path: "sample-F_Cu.gtl".into(),
            bytes: TOP_CU_GBR.as_bytes().to_vec(),
        },
        RawSourceFile {
            relative_path: "sample-B_Cu.gbl".into(),
            bytes: BOT_CU_GBR.as_bytes().to_vec(),
        },
        RawSourceFile {
            relative_path: "sample-F_Mask.gts".into(),
            bytes: TOP_MASK_GBR.as_bytes().to_vec(),
        },
        RawSourceFile {
            relative_path: "sample-F_SilkS.gto".into(),
            bytes: TOP_SILK_GBR.as_bytes().to_vec(),
        },
        RawSourceFile {
            relative_path: "sample-PTH.drl".into(),
            bytes: DRILL_XNC.as_bytes().to_vec(),
        },
    ];
    stage_raw_files("Sample Board (2-Layer)".into(), raw).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pcb_import::import_plan;
    use pcb_ir::PrimitiveKind;

    #[test]
    fn built_in_sample_board_parses_cleanly() {
        let plan = build_sample_board_plan().expect("stage sample board");
        let board = import_plan(&plan).expect("import sample board");
        assert_eq!(board.layers.len(), 6);
        let drill_hits: usize = board
            .layers
            .iter()
            .flat_map(|l| l.primitives.iter())
            .filter(|p| matches!(p.kind, PrimitiveKind::DrillHit { .. }))
            .count();
        assert_eq!(drill_hits, 4);
        assert!(board.profile.is_some());
    }
}
