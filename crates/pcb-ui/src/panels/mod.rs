//! Hybrid Workbench UI panels: Layers, Drills & Apertures, Nets & Test Points, Inspector, and Command/Jump Palette.

mod code_report;
mod drc;
mod drills_apertures;
mod export_dialog;
mod inline_drill_fix;
mod inspector;
mod layer_transform;
mod layers;
mod net_stackup;
mod netlist_modal;
mod nets;
mod palette;
mod preflight;

pub use code_report::{CodeReportState, CodeReportTab, show_code_report_window};
pub(crate) use drc::{DrcFilterState, DrcUiAction, show_drc_panel};
pub use drills_apertures::{
    ApertureSortColumn, DrillsAndAperturesStats, ToolHighlight, collect_highlighted_features,
    show_apertures_panel, show_drills_panel,
};
pub use export_dialog::{
    ExportDialogAction, ExportDialogContext, ExportDialogState, ExportFormat, show_export_dialog,
};
pub(crate) use inline_drill_fix::{
    InlineDrillFixOutcome, InlineDrillFixState, format_live_sample_coord,
    show_inline_drill_format_card,
};
pub use inspector::{
    ActiveSelection, InspectorAction, format_selected_feature_summary, primitive_kind_title,
    show_inspector_panel,
};
pub use layer_transform::{
    LayerTransformAction, LayerTransformDialogState, TransformScope, TwoObjectAlignAction,
    TwoObjectAlignState, format_transform_tooltip, show_layer_transform_dialog,
    show_two_object_align_bar,
};
pub use layers::{
    LayerGroup, LayerPanelAction, LayerPreset, apply_layer_preset, format_drill_span_label,
    layer_preset_available, show_layers_panel,
};
pub(crate) use netlist_modal::{NetlistModalAction, NetlistModalState, show_netlist_modal};
pub use nets::{
    NetsPanelAction, NetsPanelFilter, NetsPanelView, PhysicalNetsFilter, PhysicalNetsInput,
    PhysicalNetsPanelState, is_auto_unnamed_net, show_nets_panel,
};
pub use palette::{PaletteAction, show_command_palette};
pub(crate) use preflight::{
    PreflightFilterState, PreflightUiAction, show_preflight_banner, show_preflight_panel,
    show_preflight_status_pill,
};
