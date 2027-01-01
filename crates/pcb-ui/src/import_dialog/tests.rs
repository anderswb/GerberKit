use pcb_import::DetectedFileKind;

use super::*;

use pcb_import::StagedFile;
use pcb_ir::{CopperSide, Layer, LayerId};

fn dummy_board_with_files(filenames: &[&str]) -> Board {
    let mut board = Board::new("Existing");
    for (idx, name) in filenames.iter().enumerate() {
        board.layers.push(Layer::new(
            LayerId(idx as u32),
            (*name).into(),
            (*name).into(),
            LayerRole::Unknown,
        ));
    }
    board
}

fn dummy_staged(path: &str, kind: DetectedFileKind, role: LayerRole) -> StagedFile {
    StagedFile {
        relative_path: path.into(),
        bytes: Vec::new(),
        kind,
        role,
        polarity: FilePolarity::Positive,
        detected_format: None,
        detected_format_source: None,
        detected_format_detail: None,
        format_override: None,
        detection_source: DetectionSource::Filename,
        role_detail: None,
        include: true,
        compare_old_layer: None,
        ipc356_header: None,
        ipc356_units_override: None,
    }
}

fn dummy_plan(files: Vec<StagedFile>) -> ImportPlan {
    ImportPlan {
        board_name: "Test".into(),
        files,
        specs: None,
        companion: Default::default(),
        provenance: Default::default(),
        advisor_notes: Vec::new(),
        warnings: Vec::new(),
        odb_job: None,
        odb_step: None,
    }
}

#[test]
fn smart_mode_replace_when_no_existing_board() {
    let plan = dummy_plan(vec![dummy_staged(
        "board.ipc",
        DetectedFileKind::NetlistIpc356,
        LayerRole::Unknown,
    )]);
    assert_eq!(
        choose_smart_mode(&[PathBuf::from("board.ipc")], &plan, None),
        ImportMode::Replace
    );
}

#[test]
fn smart_mode_zip_archive_defaults_to_replace() {
    let board = dummy_board_with_files(&["top.gtl"]);
    let plan = dummy_plan(vec![dummy_staged(
        "top.gtl",
        DetectedFileKind::Gerber,
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
    )]);
    assert_eq!(
        choose_smart_mode(&[PathBuf::from("rev2.zip")], &plan, Some(&board)),
        ImportMode::Replace
    );
}

#[test]
fn smart_mode_single_netlist_defaults_to_append() {
    let board = dummy_board_with_files(&["top.gtl", "bot.gbl"]);
    let plan = dummy_plan(vec![dummy_staged(
        "board.ipc",
        DetectedFileKind::NetlistIpc356,
        LayerRole::Unknown,
    )]);
    assert_eq!(
        choose_smart_mode(&[PathBuf::from("board.ipc")], &plan, Some(&board)),
        ImportMode::Append
    );
}

#[test]
fn smart_mode_matching_single_layer_defaults_to_overwrite() {
    let board = dummy_board_with_files(&["top.gtl", "bot.gbl"]);
    let plan = dummy_plan(vec![dummy_staged(
        "top.gtl",
        DetectedFileKind::Gerber,
        LayerRole::Copper {
            index: 1,
            side: CopperSide::Top,
            kind: None,
        },
    )]);
    assert_eq!(
        choose_smart_mode(&[PathBuf::from("top.gtl")], &plan, Some(&board)),
        ImportMode::OverwriteMatching
    );
}

#[test]
fn compact_format_label_is_concise_and_clear() {
    use pcb_import::ZeroSuppression;
    let mm = CoordinateFormat {
        units: Units::Millimeters,
        integer_digits: 5,
        decimal_digits: 5,
        zero_suppression: ZeroSuppression::Leading,
    };
    let inch = CoordinateFormat {
        units: Units::Inches,
        integer_digits: 2,
        decimal_digits: 4,
        zero_suppression: ZeroSuppression::Trailing,
    };
    assert_eq!(helpers::compact_format_label(mm), "MM 5:5");
    assert_eq!(helpers::compact_format_label(inch), "IN 2:4");
}

#[test]
fn review_counts_unify_attention_and_autofit() {
    use pcb_import::{AdvisorLevel, FormatSource, ImportAdvisorNote};
    let mut file = dummy_staged("drill.drl", DetectedFileKind::NcDrill, LayerRole::Unknown);
    file.detected_format_source = Some(FormatSource::AutoBBox);
    let mut plan = dummy_plan(vec![file]);
    plan.advisor_notes = vec![
        ImportAdvisorNote {
            level: AdvisorLevel::Attention,
            title: "Auto-fit drill".into(),
            detail: "Check alignment".into(),
            file: Some("drill.drl".into()),
            affected_file_indices: vec![0],
        },
        ImportAdvisorNote {
            level: AdvisorLevel::Attention,
            title: "Second check".into(),
            detail: "Check polarity".into(),
            file: None,
            affected_file_indices: vec![],
        },
        ImportAdvisorNote {
            level: AdvisorLevel::Info,
            title: "Detected KiCad".into(),
            detail: "Metadata found".into(),
            file: None,
            affected_file_indices: vec![],
        },
    ];
    let confirmed = HashSet::new();
    let counts = helpers::compute_review_counts(&plan, &confirmed, false);
    assert_eq!(counts.attention_notes, 2);
    assert_eq!(counts.total_notes, 3);
    assert_eq!(counts.review_items, 2);

    let edit_counts = helpers::compute_review_counts(&plan, &confirmed, true);
    assert_eq!(edit_counts.review_items, 0);
    assert_eq!(edit_counts.attention_notes, 2);
}

#[test]
fn smart_mode_multi_copper_loose_files_defaults_to_replace() {
    let board = dummy_board_with_files(&["old_top.gtl"]);
    let plan = dummy_plan(vec![
        dummy_staged(
            "new_top.gtl",
            DetectedFileKind::Gerber,
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
        ),
        dummy_staged(
            "new_bot.gbl",
            DetectedFileKind::Gerber,
            LayerRole::Copper {
                index: 2,
                side: CopperSide::Bottom,
                kind: None,
            },
        ),
    ]);
    assert_eq!(
        choose_smart_mode(
            &[PathBuf::from("new_top.gtl"), PathBuf::from("new_bot.gbl")],
            &plan,
            Some(&board)
        ),
        ImportMode::Replace
    );
}
