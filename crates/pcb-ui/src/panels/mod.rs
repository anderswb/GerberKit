//! Hybrid Workbench UI panels: Layers, Drills & Apertures, Nets & Test Points, Inspector, and Command/Jump Palette.

mod drills_apertures;
mod inspector;
mod layers;
mod nets;
mod palette;
mod preflight;

pub use drills_apertures::{
    DrillsAndAperturesStats, ToolHighlight, collect_highlighted_features, show_apertures_panel,
    show_drills_panel,
};
pub use inspector::{
    InspectorAction, format_selected_feature_summary, primitive_kind_title, show_inspector_panel,
};
pub use layers::{
    LayerGroup, LayerPanelAction, LayerPreset, NcLayerSource, apply_layer_preset,
    layer_preset_available, show_layers_panel,
};
pub use nets::{NetsPanelAction, NetsPanelFilter, show_nets_panel};
pub use palette::{PaletteAction, show_command_palette};
pub(crate) use preflight::{
    DiagnosticsTab, PreflightUiAction, show_preflight_banner, show_preflight_drawer_tab,
    show_preflight_header_filters, show_preflight_status_pill,
};
