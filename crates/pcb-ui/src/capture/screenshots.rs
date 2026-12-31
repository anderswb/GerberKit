//! Headless 2x HiDPI UI screenshot gallery capture (`--capture-ui`) across Dark and Light themes.

use std::path::{Path, PathBuf};
use std::time::Duration;

use pcb_render::RenderMode;

use crate::app::{GerberKitApp, LeftTab};
use crate::config::{ThemeMode, UserConfig};
use crate::drc_dialog::DrcDialogCategory;
use crate::import_dialog::FormatPopoverKind;
use crate::panels::{CodeReportTab, ExportFormat, NetsPanelView};
use crate::settings_dialog::SettingsCategory;

use super::harness::{
    HeadlessUiContext, default_sample_paths, load_board_and_warm_up, wait_for_diff_worker,
};
use super::{CaptureEntry, CaptureOptions};

const LOGICAL_W: f32 = 1440.0;
const LOGICAL_H: f32 = 900.0;
const PIXELS_PER_POINT: f32 = 2.0;

/// Capture a headless UI screenshot gallery into `out_dir`,
/// along with generated `README.md` and offline `index.html` viewers.
pub fn run_ui_capture(out_dir: &Path, options: &CaptureOptions) -> Result<(), String> {
    let (def_board, def_diff) = default_sample_paths();
    let board_path: Option<PathBuf> = options.board_path.clone().or(def_board);
    let diff_new_path: Option<PathBuf> = options.diff_new_path.clone().or(def_diff);

    let mut ctx = HeadlessUiContext::new(LOGICAL_W, LOGICAL_H, PIXELS_PER_POINT)?;
    let mut manifest: Vec<CaptureEntry> = Vec::new();

    let themes: Vec<(ThemeMode, &'static str)> = match options.theme {
        Some(ThemeMode::Dark) => vec![(ThemeMode::Dark, "dark")],
        Some(ThemeMode::Light) => vec![(ThemeMode::Light, "light")],
        _ => vec![(ThemeMode::Dark, "dark"), (ThemeMode::Light, "light")],
    };

    for (theme_idx, (theme, theme_dir_name)) in themes.iter().copied().enumerate() {
        let dir = out_dir.join(theme_dir_name);
        std::fs::create_dir_all(&dir).map_err(|e| format!("create_dir_all failed: {e}"))?;

        let mut cfg = UserConfig::default();
        cfg.appearance.theme = theme;
        let mut app = GerberKitApp::new_headless(&ctx.egui_ctx, Some(ctx.gpu_info.clone()), cfg);
        app.set_capture_theme(&ctx.egui_ctx, theme);

        let record_manifest = theme_idx == 0;
        let mut save = |ctx: &mut HeadlessUiContext,
                        app: &mut GerberKitApp,
                        entry: CaptureEntry,
                        frames: usize|
         -> Result<(), String> {
            if !options.matches(&entry) {
                ctx.step_frame(app, Vec::new());
                return Ok(());
            }
            let img = ctx.render_and_capture(app, frames)?;
            let path = dir.join(entry.filename);
            img.save(&path)
                .map_err(|e| format!("failed saving {}: {e}", path.display()))?;
            println!("Saved {}", path.display());
            if record_manifest {
                manifest.push(entry);
            }
            Ok(())
        };

        // ── Workspace & Modals ────────────────────────────────────────────────────
        app.capture_close_all_modals();
        save(
            &mut ctx,
            &mut app,
            CaptureEntry {
                filename: "01_empty.png",
                section: "Workspace & Modals",
                title: "Empty Workspace",
                description: "Initial application shell with no board loaded: top menu bar, toolbar, empty canvas drop zone, Inspector placeholder, and status bar.",
            },
            4,
        )?;

        app.capture_set_welcome(true);
        save(
            &mut ctx,
            &mut app,
            CaptureEntry {
                filename: "02_welcome_modal.png",
                section: "Workspace & Modals",
                title: "Welcome & Disclaimer Modal",
                description: "First-run welcome dialog showing quick-start guidance, AGPL-3.0 open-source notice, and manufacturing disclaimer.",
            },
            3,
        )?;
        app.capture_set_welcome(false);

        app.capture_open_theme_prompt();
        save(
            &mut ctx,
            &mut app,
            CaptureEntry {
                filename: "02b_theme_prompt_modal.png",
                section: "Workspace & Modals",
                title: "First-Run Theme Selection Modal",
                description: "First-run theme selection dialog allowing new users to preview and choose Dark, Light, or System theme.",
            },
            3,
        )?;
        app.capture_close_all_modals();

        app.capture_set_about(true);
        save(
            &mut ctx,
            &mut app,
            CaptureEntry {
                filename: "03_about_modal.png",
                section: "Workspace & Modals",
                title: "About GerberKit Modal",
                description: "About dialog displaying application version, AGPL-3.0 license, and Lucide icon attribution.",
            },
            3,
        )?;
        app.capture_set_about(false);

        app.capture_set_shortcuts(true);
        save(
            &mut ctx,
            &mut app,
            CaptureEntry {
                filename: "04_shortcuts_modal.png",
                section: "Workspace & Modals",
                title: "Keyboard Shortcuts Reference",
                description: "Modal window listing all active keyboard and mouse/trackpad navigation shortcuts.",
            },
            3,
        )?;
        app.capture_close_all_modals();

        // ── Settings Dialog (All 7 Categories) ────────────────────────────────────
        let settings_pages: [(&'static str, SettingsCategory, &'static str, &'static str); 7] = [
            (
                "05_settings_general.png",
                SettingsCategory::General,
                "Settings — General",
                "General settings page: display units (mm/mil/in), startup options, and fit/import behavior.",
            ),
            (
                "06_settings_navigation.png",
                SettingsCategory::Navigation,
                "Settings — Navigation",
                "Navigation settings page: mouse/trackpad input device mode, pan mode (Camera Roam vs. Canvas Drag), and right-drag pan.",
            ),
            (
                "07_settings_appearance.png",
                SettingsCategory::Appearance,
                "Settings — Appearance",
                "Appearance settings page: theme mode, canvas background, default render mode, Realistic 2D material defaults, and Diff palette.",
            ),
            (
                "08_settings_layer_colors.png",
                SettingsCategory::LayerColors,
                "Settings — Layer Colors",
                "Layer Colors settings page: customizable default color palette per PCB layer role.",
            ),
            (
                "09_settings_netlist.png",
                SettingsCategory::Netlist,
                "Settings — Netlist",
                "Netlist settings page: automatic physical net extraction, touch tolerance, and multi-netlist verification policy.",
            ),
            (
                "10_settings_sessions.png",
                SettingsCategory::Sessions,
                "Settings — Sessions",
                "Sessions settings page: automatic session persistence, retention controls, and clear auto-saves action.",
            ),
            (
                "11_settings_keybindings.png",
                SettingsCategory::Keybindings,
                "Settings — Keybindings",
                "Keybindings settings page: interactive shortcut editor and reset-to-defaults controls.",
            ),
        ];
        for (filename, cat, title, description) in settings_pages {
            app.capture_open_settings(cat);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename,
                    section: "Settings",
                    title,
                    description,
                },
                3,
            )?;
        }
        app.capture_close_all_modals();

        // ── Import Dialog (Empty & Staged States) ─────────────────────────────────
        app.capture_open_import_empty();
        save(
            &mut ctx,
            &mut app,
            CaptureEntry {
                filename: "12_import_empty.png",
                section: "Import & Stackup Editor",
                title: "Import Dialog — Empty",
                description: "Unified File -> Import dialog before any files or archives are added, showing the drag-and-drop zone and Add Files / Add Folder actions.",
            },
            3,
        )?;
        app.capture_close_all_modals();

        // ── Board-Loaded Scenes ───────────────────────────────────────────────────
        if let Some(bp) = &board_path {
            app.capture_open_import_staged(std::slice::from_ref(bp));
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "13_import_staged.png",
                    section: "Import & Stackup Editor",
                    title: "Import Dialog — Staged Package",
                    description: "Staged manufacturing package showing detected EDA summary, stackup order, layer roles, polarity, coordinate format, Format Source, Role Source, and Live Mini-Preview.",
                },
                3,
            )?;

            app.capture_open_import_layer_info();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "14_import_layer_info.png",
                    section: "Import & Stackup Editor",
                    title: "Import Dialog — Layer Info Drawer",
                    description: "Layer Info side pane for the selected filename, showing exact role, polarity, format origin, and collapsible package metadata.",
                },
                3,
            )?;

            app.capture_open_import_advisor();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "15_import_advisor.png",
                    section: "Import & Stackup Editor",
                    title: "Import Dialog — Import Advisor Drawer",
                    description: "Import Advisor side pane listing detected quirks, heuristics, and workarounds applied to the package (e.g. Auto-fit drill format, mask polarity inversion, filename classification).",
                },
                3,
            )?;

            app.capture_open_import_format_popover(FormatPopoverKind::Gerber);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "16_import_gerber_format.png",
                    section: "Import & Stackup Editor",
                    title: "Import Dialog — Gerber Format Override",
                    description: "Gerber Coordinate Format override card showing scope selector, units, integer:decimal digits, zero suppression, and quick presets.",
                },
                3,
            )?;

            app.capture_open_import_format_popover(FormatPopoverKind::Drill);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "17_import_drill_format.png",
                    section: "Import & Stackup Editor",
                    title: "Import Dialog — Drill Format Override",
                    description: "Drill / Rout Coordinate Format override card for configuring Excellon / XNC units, digit precision, and zero suppression.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            load_board_and_warm_up(&mut ctx, &mut app, bp)?;

            // Edit Stackup & Formats (re-opened on loaded board)
            app.capture_open_edit_stackup();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "18_import_edit_stackup.png",
                    section: "Import & Stackup Editor",
                    title: "Edit Stackup & Formats (Loaded Board)",
                    description: "Import dialog re-opened in Edit Stackup & Formats mode for the currently loaded board, showing Apply Changes and parse-time resolved formats.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            // Main Workbench: CAM X-Ray + Layers + Inspector
            app.capture_set_render_mode(RenderMode::CamXRay);
            app.capture_set_flipped(false);
            app.capture_set_left_tab(LeftTab::Layers);
            app.capture_select_sample_feature();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "19_board_xray_inspector.png",
                    section: "Workbench & Render Modes",
                    title: "CAM X-Ray View + Layers & Inspector",
                    description: "Primary CAM X-Ray translucent multi-layer view with the Layers stackup panel on the left and a selected feature's geometry/netlist details in the right Inspector.",
                },
                5,
            )?;

            // Realistic 2D PCB Preview — Top & Bottom
            app.capture_set_render_mode(RenderMode::Realistic2D);
            app.capture_set_flipped(false);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "20_board_realistic_top.png",
                    section: "Workbench & Render Modes",
                    title: "Realistic 2D PCB Preview — Top Side",
                    description: "Realistic 2D shaded PCB render of the top side showing FR-4 substrate, solder mask resist, copper/surface finish, silkscreen, and punched drills.",
                },
                4,
            )?;

            app.capture_set_flipped(true);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "21_board_realistic_bottom.png",
                    section: "Workbench & Render Modes",
                    title: "Realistic 2D PCB Preview — Bottom Side (Flipped)",
                    description: "Realistic 2D shaded PCB render mirrored to inspect the bottom side copper, solder mask, and silkscreen.",
                },
                4,
            )?;
            app.capture_set_flipped(false);

            // Left Drawer Panels: Drills, Apertures, Nets (Logical & Physical)
            app.capture_set_render_mode(RenderMode::CamXRay);
            app.capture_set_left_tab(LeftTab::Drills);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "22_panel_drills.png",
                    section: "Side & Bottom Panels",
                    title: "Drills Panel",
                    description: "Left drawer Drills tab listing drill tool diameters, PTH/NPTH plating, span stackup bar, aspect ratios, hit counts, and interactive tool highlighting.",
                },
                3,
            )?;

            app.capture_set_left_tab(LeftTab::Apertures);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "23_panel_apertures.png",
                    section: "Side & Bottom Panels",
                    title: "Apertures Panel",
                    description: "Left drawer Apertures tab listing Gerber D-codes, aperture shapes/dimensions, and flash/stroke usage counts.",
                },
                3,
            )?;

            app.capture_set_left_tab(LeftTab::Nets);
            app.capture_set_nets_view(NetsPanelView::Logical);
            app.capture_select_first_named_net();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "24_panel_nets_logical.png",
                    section: "Side & Bottom Panels",
                    title: "Nets Panel — IPC-D-356 Logical Netlist",
                    description: "Left drawer Nets tab in Logical mode showing IPC-D-356 netlist search, net list, Inspector net details, and canvas highlighting.",
                },
                4,
            )?;

            app.capture_set_left_tab(LeftTab::Nets);
            app.capture_extract_and_select_physical_net();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "25_panel_nets_physical.png",
                    section: "Side & Bottom Panels",
                    title: "Nets Panel — Physical Nets",
                    description: "Left drawer Nets tab in Physical mode showing extracted copper connectivity nets, layer stackup connectivity, and highlighted physical net on canvas.",
                },
                4,
            )?;

            // Bottom Drawers: Pre-Flight Audit, Pre-Flight Checklist, Geometric DRC, Parse Log
            app.capture_set_left_tab(LeftTab::Layers);
            app.capture_show_sample_preflight();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "26_drawer_preflight.png",
                    section: "Side & Bottom Panels",
                    title: "Pre-Flight Audit Drawer & Banner",
                    description: "CAM Intake Pre-Flight Audit showing the top summary banner, status-bar pill, severity filters, and bottom findings drawer.",
                },
                3,
            )?;

            app.capture_set_preflight_checklist(true);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "27_drawer_preflight_checklist.png",
                    section: "Side & Bottom Panels",
                    title: "Pre-Flight Audit Checklist",
                    description: "Expanded Pre-Flight Audit pass/fail checklist displaying all 24 CAM intake checks.",
                },
                3,
            )?;
            app.capture_set_preflight_checklist(false);
            app.capture_restore_preflight();

            app.capture_run_and_show_drc();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "28_drawer_drc.png",
                    section: "Side & Bottom Panels",
                    title: "Geometric DRC Drawer & Violation Inspector",
                    description: "Bottom Diagnostics drawer switched to the DRC tab with preset indicator, severity/category filters, violation list, canvas markers, and DRC violation Inspector.",
                },
                4,
            )?;

            app.capture_set_diagnostics_open(true);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "29_drawer_diagnostics.png",
                    section: "Side & Bottom Panels",
                    title: "Diagnostics / Parse Log Drawer",
                    description: "Bottom Parse Log drawer showing importer syntax and classification messages.",
                },
                3,
            )?;
            app.capture_clear_drc_and_reset_selection();
            app.capture_set_diagnostics_open(false);

            // Inline Drill Format Fix Side Card
            app.capture_open_inline_drill_fix();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "30_inline_drill_fix.png",
                    section: "Side & Bottom Panels",
                    title: "Inline Drill Format Fix Card",
                    description: "Right-docked inline Drill Units & Format fix card triggered from Pre-Flight drill registration warnings with live sample coordinate preview.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            // ── Tool Windows & Dialogs ────────────────────────────────────────────
            let drc_pages: [(&'static str, DrcDialogCategory, &'static str, &'static str); 6] = [
                (
                    "31_drc_rules_copper.png",
                    DrcDialogCategory::Copper,
                    "DRC Rules & Presets — Copper",
                    "DRC Rules & Presets tool window on the Copper category: clearance, trace width, copper-to-outline, and keepout rules.",
                ),
                (
                    "32_drc_rules_drills.png",
                    DrcDialogCategory::Drills,
                    "DRC Rules & Presets — Drills",
                    "DRC Rules & Presets tool window on the Drills category: min hole size, annular ring, drill-to-drill, drill-to-copper, and aspect ratio rules.",
                ),
                (
                    "33_drc_rules_mask.png",
                    DrcDialogCategory::SolderMask,
                    "DRC Rules & Presets — Solder Mask",
                    "DRC Rules & Presets tool window on the Solder Mask category: mask bridge, expansion, and SMD/PTH opening rules.",
                ),
                (
                    "34_drc_rules_silk.png",
                    DrcDialogCategory::Silkscreen,
                    "DRC Rules & Presets — Silkscreen",
                    "DRC Rules & Presets tool window on the Silkscreen category: min line width and clearance to pads, mask openings, and board outline.",
                ),
                (
                    "35_drc_rules_board.png",
                    DrcDialogCategory::Board,
                    "DRC Rules & Presets — Board",
                    "DRC Rules & Presets tool window on the Board category: board outline, cutout, and dimensional constraints.",
                ),
                (
                    "36_drc_rules_options.png",
                    DrcDialogCategory::Options,
                    "DRC Rules & Presets — Options",
                    "DRC Rules & Presets tool window on the Options category: same-net filtering, waiver handling, and evaluation options.",
                ),
            ];
            for (filename, cat, title, description) in drc_pages {
                app.capture_open_drc_rules(cat);
                save(
                    &mut ctx,
                    &mut app,
                    CaptureEntry {
                        filename,
                        section: "Tool Windows & Dialogs",
                        title,
                        description,
                    },
                    3,
                )?;
            }
            app.capture_close_all_modals();

            app.capture_open_export(ExportFormat::Png);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "37_export_png.png",
                    section: "Tool Windows & Dialogs",
                    title: "Export Dialog — Image (PNG)",
                    description: "Export modal configured for high-DPI raster PNG export showing region, render mode, DPI/pixel sizing, and background options.",
                },
                3,
            )?;

            app.capture_open_export(ExportFormat::Svg);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "38_export_svg.png",
                    section: "Tool Windows & Dialogs",
                    title: "Export Dialog — Vector (SVG)",
                    description: "Export modal configured for vector SVG export showing region, background, polarity flattening, hairline width, and hidden-layer options.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            app.capture_open_code_report(CodeReportTab::Gerber);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "39_code_report_gerber.png",
                    section: "Tool Windows & Dialogs",
                    title: "Code Statistics Report — Gerber Layers",
                    description: "Gerber & Drill Code Statistics Report window on the Gerber Layers tab showing G/D/M code histograms, aperture usage, and comment logs.",
                },
                3,
            )?;

            app.capture_open_code_report(CodeReportTab::Drill);
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "40_code_report_drill.png",
                    section: "Tool Windows & Dialogs",
                    title: "Code Statistics Report — Drill & Rout Layers",
                    description: "Gerber & Drill Code Statistics Report window on the Drill & Rout Layers tab showing tool statistics, hit/slot counts, and machine notes.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            app.capture_open_layer_transform();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "41_layer_transform.png",
                    section: "Tool Windows & Dialogs",
                    title: "Per-Layer Transform Modal",
                    description: "Per-Layer Transform dialog for translating, rotating, mirroring, and scaling the active layer or all visible layers with live preview.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            // ── Confirmation & Verification Modals ────────────────────────────────
            app.capture_open_netlist_verify_modal();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "42_modal_netlist_verify.png",
                    section: "Confirmation & Verification Modals",
                    title: "Multi-Netlist Verification Modal",
                    description: "Modal prompt shown when multiple logical netlists (IPC-D-356 and Gerber X2) are detected, letting the user choose which source to verify against.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            app.capture_open_unsaved_changes_modal();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "43_modal_unsaved_changes.png",
                    section: "Confirmation & Verification Modals",
                    title: "Unsaved Changes Modal",
                    description: "Dirty-project guard confirmation modal prompting Save, Discard, or Cancel before closing or replacing a modified project.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            app.capture_open_unload_layer_modal();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "44_modal_unload_layer.png",
                    section: "Confirmation & Verification Modals",
                    title: "Unload Layer Confirmation Modal",
                    description: "Confirmation modal asking to remove a layer from the active board when unsaved project changes exist.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            // ── Overlays & Interactive Modes ──────────────────────────────────────
            app.capture_set_left_tab(LeftTab::Layers);
            app.capture_set_palette(true, "");
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "45_command_palette.png",
                    section: "Overlays & Modes",
                    title: "Command & Jump Palette",
                    description: "Quick-access Command / Jump Palette (Ctrl+K) open over a loaded board for jumping to nets, components, layers, or actions.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            app.capture_open_two_object_align();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "46_two_object_align.png",
                    section: "Overlays & Modes",
                    title: "Two-Object Per-Layer Alignment Bar",
                    description: "Floating top contextual alignment bar showing locked target/source delta (dX/dY) and Apply to Source / Apply to All Visible actions.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            app.capture_show_sample_ruler();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "47_ruler_measure.png",
                    section: "Overlays & Modes",
                    title: "Measurement Ruler Overlay",
                    description: "Point-to-point measurement ruler active on the canvas displaying distance, dX/dY components, and angle HUD.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            app.capture_show_overlap_hits_popup();
            save(
                &mut ctx,
                &mut app,
                CaptureEntry {
                    filename: "48_overlap_hits_popup.png",
                    section: "Overlays & Modes",
                    title: "Overlapping Hits Popup",
                    description: "Cursor-anchored Overlapping Hits selection popup listing stacked primitives across multiple layers under a double-click.",
                },
                3,
            )?;
            app.capture_close_all_modals();

            for (mode, filename, title, description) in [
                (
                    crate::outline_tool::OutlineSubMode::PickLoop,
                    "57_define_outline_pick_loop.png",
                    "Define Board Outline — Pick Loop",
                    "Board Profile overlay and interactive Pick Loop toolbar with hovered closed-loop highlight.",
                ),
                (
                    crate::outline_tool::OutlineSubMode::FromLines,
                    "58_define_outline_from_lines.png",
                    "Define Board Outline — From Lines",
                    "From Lines mode with Chain Connected, snap tolerance, and live closed/gap preview.",
                ),
                (
                    crate::outline_tool::OutlineSubMode::DrawRect,
                    "59_define_outline_draw_rect.png",
                    "Define Board Outline — Draw Rect",
                    "2-click Draw Rect mode showing live dashed rectangle preview and W×H readout.",
                ),
            ] {
                app.capture_open_define_outline(mode);
                save(
                    &mut ctx,
                    &mut app,
                    CaptureEntry {
                        filename,
                        section: "Overlays & Modes",
                        title,
                        description,
                    },
                    3,
                )?;
            }
            app.capture_close_all_modals();

            // Top Menu Bar — Every Dropdown Menu Open
            ctx.step_frame(&mut app, Vec::new());
            let menus: [(&'static str, &'static str, &'static str, &'static str); 6] = [
                (
                    "File",
                    "49_menu_file.png",
                    "Menu — File",
                    "Top File menu open: Import..., Open/Save Project, Export PNG/SVG, Open Recent, Reload Board, Close Board, and Exit.",
                ),
                (
                    "Edit",
                    "50_menu_edit.png",
                    "Menu — Edit",
                    "Top Edit menu open: Find / Jump to..., Command Palette..., Copy actions, Clear Selection, and Settings...",
                ),
                (
                    "View",
                    "51_menu_view.png",
                    "Menu — View",
                    "Top View menu open: Fit/Zoom/Flip, Units, Input Device, Theme, Render Mode, Board Appearance, Grid, and panel toggles.",
                ),
                (
                    "Layers",
                    "52_menu_layers.png",
                    "Menu — Layers",
                    "Top Layers menu open: Edit Stackup & Formats..., Transform/Align, quick visibility presets, Show/Hide All, and Expand/Collapse All.",
                ),
                (
                    "Tools",
                    "53_menu_tools.png",
                    "Menu — Tools",
                    "Top Tools menu open: Measure Ruler modes, Compare / Diff..., Run DRC / DRC Rules..., Extract Physical Nets, Pre-Flight Audit, Code Statistics, and Diagnostics.",
                ),
                (
                    "Help",
                    "54_menu_help.png",
                    "Menu — Help",
                    "Top Help menu open: Keyboard Shortcuts, Diagnostics, Open Config Folder, Welcome Screen, and About GerberKit.",
                ),
            ];
            for (menu_name, filename, title, description) in menus {
                if let Some(pos) = app.capture_menu_button_center(menu_name) {
                    ctx.click_at(&mut app, pos);
                    save(
                        &mut ctx,
                        &mut app,
                        CaptureEntry {
                            filename,
                            section: "Top Menus",
                            title,
                            description,
                        },
                        2,
                    )?;
                    ctx.press_escape(&mut app);
                }
            }
            // Nested submenus (hover to expand each submenu chain)
            let submenus: [(&str, &[&str], bool, &str, &str); 10] = [
                (
                    "File",
                    &["File/Export"],
                    false,
                    "60_menu_file_export.png",
                    "Submenu — File > Export",
                ),
                (
                    "File",
                    &["File/Open Recent"],
                    false,
                    "61_menu_file_open_recent.png",
                    "Submenu — File > Open Recent",
                ),
                (
                    "View",
                    &["View/Units"],
                    false,
                    "62_menu_view_units.png",
                    "Submenu — View > Units",
                ),
                (
                    "View",
                    &["View/Input Device"],
                    false,
                    "63_menu_view_input_device.png",
                    "Submenu — View > Input Device",
                ),
                (
                    "View",
                    &["View/Theme"],
                    false,
                    "64_menu_view_theme.png",
                    "Submenu — View > Theme",
                ),
                (
                    "View",
                    &["View/Render Mode"],
                    false,
                    "65_menu_view_render_mode.png",
                    "Submenu — View > Render Mode",
                ),
                (
                    "View",
                    &["View/Board Appearance"],
                    true,
                    "66_menu_view_board_appearance.png",
                    "Submenu — View > Board Appearance",
                ),
                (
                    "View",
                    &["View/Board Appearance", "View/Solder Mask"],
                    true,
                    "67_menu_view_solder_mask.png",
                    "Submenu — View > Board Appearance > Solder Mask",
                ),
                (
                    "View",
                    &["View/Board Appearance", "View/Surface Finish"],
                    true,
                    "68_menu_view_surface_finish.png",
                    "Submenu — View > Board Appearance > Surface Finish",
                ),
                (
                    "View",
                    &["View/Board Appearance", "View/Silkscreen Ink"],
                    true,
                    "69_menu_view_silkscreen_ink.png",
                    "Submenu — View > Board Appearance > Silkscreen Ink",
                ),
            ];
            for (root, chain, realistic, filename, title) in submenus {
                if realistic {
                    app.capture_set_render_mode(pcb_render::RenderMode::Realistic2D);
                }
                if let Some(pos) = app.capture_menu_button_center(root) {
                    ctx.click_at(&mut app, pos);
                    let mut ok = true;
                    for key in chain {
                        if let Some(sub_pos) = app.capture_menu_button_center(key) {
                            ctx.step_frame(&mut app, vec![egui::Event::PointerMoved(sub_pos)]);
                            ctx.step_frame(&mut app, vec![]);
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        save(
                            &mut ctx,
                            &mut app,
                            CaptureEntry {
                                filename,
                                section: "Top Menus",
                                title,
                                description: title,
                            },
                            2,
                        )?;
                    }
                    ctx.press_escape(&mut app);
                }
                if realistic {
                    app.capture_set_render_mode(pcb_render::RenderMode::CamXRay);
                }
            }
            ctx.step_frame(
                &mut app,
                vec![egui::Event::PointerMoved(egui::pos2(0.0, 0.0))],
            );

            // Revision Diff Mode (if New revision path exists)
            if let Some(np) = &diff_new_path {
                app.start_diff_sync(std::slice::from_ref(np), &ctx.egui_ctx)?;
                wait_for_diff_worker(&mut ctx, &mut app, Duration::from_secs(12))?;
                app.capture_set_left_tab(LeftTab::Layers);
                save(
                    &mut ctx,
                    &mut app,
                    CaptureEntry {
                        filename: "55_diff_mode_layers.png",
                        section: "Revision Diff Mode",
                        title: "Revision Diff Mode — Diff Layers & Changes",
                        description: "Visual revision comparison (Old vs. New board) showing the replacement Diff toolbar, added/removed copper overlay, linked layer pairs, and bottom Changes drawer.",
                    },
                    4,
                )?;

                app.capture_set_left_tab(LeftTab::Drills);
                save(
                    &mut ctx,
                    &mut app,
                    CaptureEntry {
                        filename: "56_diff_mode_drills.png",
                        section: "Revision Diff Mode",
                        title: "Revision Diff Mode — Drill & Rout Diff",
                        description: "Revision Diff Mode with the left drawer switched to the Drill & Rout Diff panel comparing drill tool diameters, hit counts, and added/removed holes.",
                    },
                    3,
                )?;
                if let Some(pos) = app.capture_menu_button_center("View") {
                    ctx.click_at(&mut app, pos);
                    if let Some(sub_pos) = app.capture_menu_button_center("View/Revision Diff") {
                        ctx.step_frame(&mut app, vec![egui::Event::PointerMoved(sub_pos)]);
                        ctx.step_frame(&mut app, vec![]);
                        save(
                            &mut ctx,
                            &mut app,
                            CaptureEntry {
                                filename: "70_menu_view_revision_diff.png",
                                section: "Top Menus",
                                title: "Submenu — View > Revision Diff",
                                description: "Submenu — View > Revision Diff",
                            },
                            2,
                        )?;
                    }
                    ctx.press_escape(&mut app);
                }
                app.capture_exit_diff();
            }
        }
    }

    let theme_dirs: Vec<&str> = themes.iter().map(|(_, name)| *name).collect();
    let meta = crate::capture_gallery::GalleryMeta {
        capture_w: ctx.capture_w,
        capture_h: ctx.capture_h,
        logical_w: LOGICAL_W,
        logical_h: LOGICAL_H,
        pixels_per_point: PIXELS_PER_POINT,
        gpu_name: &ctx.gpu_info.name,
        gpu_backend: format!("{:?}", ctx.gpu_info.backend),
        board_path: board_path.as_deref(),
        diff_new_path: diff_new_path.as_deref(),
        theme_dirs: &theme_dirs,
    };
    crate::capture_gallery::write_gallery_outputs(out_dir, &meta, &manifest)?;

    Ok(())
}
