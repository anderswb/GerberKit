//! Command & Jump Palette modal (`Ctrl+K` / `/` / `Ctrl+F`) for jumping to coordinates, layers, components, or nets.

use pcb_ir::{Board, NetKind, NetRef, PointNm};

use crate::config::{DisplayUnit, UnitsConfig};

/// Command & Jump Palette (`Ctrl+K` / `/` / `Ctrl+F`) action result.
#[derive(Debug)]
pub enum PaletteAction {
    JumpToPoint(PointNm),
    FocusLayer(usize),
    SelectFeature(usize, usize, PointNm),
    OpenImport,
    EditStackup,
    OpenDiff,
    ExportPng,
    ExportSvg,
    OpenSettings,
    OpenDrcRules,
    RunDrc,
    DefineOutline,
    ToggleBoardProfile,
    ToggleInputDevice,
    SelectNet(u32),
}

/// Draw the Command & Jump Palette modal for jumping to `(x, y)`, layers, components, or nets.
#[allow(clippy::too_many_arguments)]
pub fn show_command_palette(
    ctx: &egui::Context,
    open: &mut bool,
    query: &mut String,
    board: Option<&Board>,
    in_diff_mode: bool,
    has_active_plan: bool,
    units: &UnitsConfig,
) -> Option<PaletteAction> {
    if !*open {
        return None;
    }
    let mut action = None;
    let mut close_clicked = false;

    let modal_id = egui::Id::unique("command_palette_modal");
    let modal = crate::widgets::app_modal(ctx, modal_id)
        .area(
            egui::Modal::default_area(modal_id)
                .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 72.0)),
        )
        .show(ctx, |ui| {
            ui.set_width(480.0);

            // Compact search input header with frameless close button
            ui.horizontal(|ui| {
                let hint = if board.is_some() {
                    format!(
                        "Jump to x,y ({}), layer name, component refdes, or net...",
                        units.suffix()
                    )
                } else {
                    "Type a command (Import, Settings)...".into()
                };
                let input_w = (ui.available_width() - 28.0).max(160.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(query)
                        .hint_text(hint)
                        .desired_width(input_w),
                );
                resp.request_focus();
                if ui
                    .add(egui::Button::new(egui::RichText::new("×").size(16.0)).frame(false))
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Close (Esc)")
                    .clicked()
                {
                    close_clicked = true;
                }
            });

            let q = query.trim();
            let q_low = q.to_ascii_lowercase();
            ui.separator();

            let win_bg = ui.visuals().window_fill();
            let scroll_out = egui::ScrollArea::vertical()
                .id_salt(egui::IdSalt::new("command_palette_results"))
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .max_height(360.0)
                .show(ui, |ui| {
                    let mut last_section: Option<&'static str> = None;

                    // 0. Quick app actions
                    let mut push_action =
                        |ui: &mut egui::Ui, label: &str, shortcut: Option<&str>| -> bool {
                            palette_section_header(ui, &mut last_section, "ACTIONS");
                            palette_row(ui, label, shortcut)
                        };

                    if (q_low.is_empty()
                        || "import".contains(&q_low)
                        || "open".contains(&q_low)
                        || "gerber".contains(&q_low)
                        || "folder".contains(&q_low)
                        || "zip".contains(&q_low))
                        && push_action(ui, "Import...", Some("Ctrl+O"))
                    {
                        action = Some(PaletteAction::OpenImport);
                    }
                    if board.is_some()
                        && !in_diff_mode
                        && has_active_plan
                        && (q_low.is_empty()
                            || "stackup".contains(&q_low)
                            || "format".contains(&q_low)
                            || "edit".contains(&q_low)
                            || "order".contains(&q_low))
                        && push_action(ui, "Edit Stackup & Formats...", Some("Ctrl+Shift+I"))
                    {
                        action = Some(PaletteAction::EditStackup);
                    }
                    if board.is_some()
                        && (q_low.is_empty()
                            || "diff".contains(&q_low)
                            || "compare".contains(&q_low))
                        && push_action(ui, "Compare Revisions...", None)
                    {
                        action = Some(PaletteAction::OpenDiff);
                    }
                    if board.is_some()
                        && (q_low.is_empty()
                            || "export".contains(&q_low)
                            || "png".contains(&q_low)
                            || "image".contains(&q_low)
                            || "raster".contains(&q_low))
                        && push_action(ui, "Export Image (PNG)...", Some("Ctrl+Shift+E"))
                    {
                        action = Some(PaletteAction::ExportPng);
                    }
                    if board.is_some()
                        && (q_low.is_empty()
                            || "export".contains(&q_low)
                            || "svg".contains(&q_low)
                            || "vector".contains(&q_low))
                        && push_action(ui, "Export Vector (SVG)...", None)
                    {
                        action = Some(PaletteAction::ExportSvg);
                    }
                    if (q_low.is_empty()
                        || "settings".contains(&q_low)
                        || "preferences".contains(&q_low)
                        || "config".contains(&q_low))
                        && push_action(ui, "Open Settings...", Some("Ctrl+,"))
                    {
                        action = Some(PaletteAction::OpenSettings);
                    }
                    if (q_low.is_empty()
                        || "drc".contains(&q_low)
                        || "rules".contains(&q_low)
                        || "preset".contains(&q_low)
                        || "clearance".contains(&q_low))
                        && push_action(ui, "DRC Rules & Presets", None)
                    {
                        action = Some(PaletteAction::OpenDrcRules);
                    }
                    if board.is_some()
                        && !in_diff_mode
                        && (q_low.is_empty()
                            || "drc".contains(&q_low)
                            || "run".contains(&q_low)
                            || "check".contains(&q_low))
                        && push_action(ui, "Run DRC", Some("Ctrl+Shift+D"))
                    {
                        action = Some(PaletteAction::RunDrc);
                    }
                    if board.is_some()
                        && !in_diff_mode
                        && (q_low.is_empty()
                            || "outline".contains(&q_low)
                            || "profile".contains(&q_low)
                            || "board".contains(&q_low)
                            || "define".contains(&q_low))
                        && push_action(ui, "Define Board Outline…", None)
                    {
                        action = Some(PaletteAction::DefineOutline);
                    }
                    if (q_low.is_empty()
                        || "profile".contains(&q_low)
                        || "outline".contains(&q_low)
                        || "overlay".contains(&q_low)
                        || "toggle".contains(&q_low))
                        && push_action(ui, "Toggle Board Profile Overlay", None)
                    {
                        action = Some(PaletteAction::ToggleBoardProfile);
                    }
                    if (q_low.is_empty()
                        || "trackpad".contains(&q_low)
                        || "mouse".contains(&q_low)
                        || "input".contains(&q_low)
                        || "touchpad".contains(&q_low))
                        && push_action(ui, "Toggle Mouse / Trackpad Input Mode", None)
                    {
                        action = Some(PaletteAction::ToggleInputDevice);
                    }

                    // 1. Parse coordinate jump like "12.5, 8.0" or "12.5 8.0"
                    if board.is_some()
                        && let Some(pt) = parse_coord_query(q, units.primary)
                    {
                        palette_section_header(ui, &mut last_section, "COORDINATE");
                        let label = format!("Jump to {}", units.format_point(pt));
                        if palette_row(ui, &label, None)
                            || ui.input(|i| i.key_pressed(egui::Key::Enter))
                        {
                            action = Some(PaletteAction::JumpToPoint(pt));
                        }
                    }

                    // 2. Search layers, components, and nets
                    if let Some(board) = board {
                        let mut shown = 0usize;

                        // Matching layers
                        for (li, layer) in board.layers.iter().enumerate() {
                            if q_low.is_empty()
                                || layer.name.to_ascii_lowercase().contains(&q_low)
                                || layer.source_filename.to_ascii_lowercase().contains(&q_low)
                            {
                                palette_section_header(ui, &mut last_section, "LAYERS");
                                if palette_row(ui, &layer.name, None) {
                                    action = Some(PaletteAction::FocusLayer(li));
                                }
                                shown += 1;
                                if shown >= 30 {
                                    break;
                                }
                            }
                        }

                        // Matching IPC-356 logical nets & pins (when query is non-empty)
                        if !q_low.is_empty()
                            && shown < 40
                            && let Some(nl) = &board.netlist
                        {
                            for (ni, net) in nl.nets.iter().enumerate() {
                                if net.kind == NetKind::Unconnected {
                                    continue;
                                }
                                if let Some(name) = board.interner.resolve(net.name)
                                    && name.to_ascii_lowercase().contains(&q_low)
                                {
                                    palette_section_header(ui, &mut last_section, "NETS");
                                    let label =
                                        format!("{name} ({} nodes)", net.padstack_indices.len());
                                    if palette_row(ui, &label, None) {
                                        action = Some(PaletteAction::SelectNet(ni as u32));
                                    }
                                    shown += 1;
                                    if shown >= 40 {
                                        break;
                                    }
                                }
                            }
                            if shown < 40 {
                                for ps in &nl.padstacks {
                                    let Some(cs) = ps.component else {
                                        continue;
                                    };
                                    let Some(comp) = board.interner.resolve(cs) else {
                                        continue;
                                    };
                                    let pin = ps
                                        .pin
                                        .and_then(|s| board.interner.resolve(s))
                                        .unwrap_or("");
                                    let full_pin = if pin.is_empty() {
                                        comp.to_owned()
                                    } else {
                                        format!("{comp}.{pin}")
                                    };
                                    if full_pin.to_ascii_lowercase().contains(&q_low) {
                                        let net_s = nl
                                            .nets
                                            .get(ps.net_idx as usize)
                                            .and_then(|n| board.interner.resolve(n.name))
                                            .unwrap_or("?");
                                        palette_section_header(ui, &mut last_section, "PINS");
                                        let label = format!("{full_pin} ({net_s})");
                                        if palette_row(ui, &label, None) {
                                            action = Some(PaletteAction::JumpToPoint(
                                                nl.registered_position(ps),
                                            ));
                                        }
                                        shown += 1;
                                        if shown >= 40 {
                                            break;
                                        }
                                    }
                                }
                            }
                        }

                        // Matching components / nets (only when query is non-empty)
                        if !q_low.is_empty() && shown < 40 {
                            for (li, layer) in board.layers.iter().enumerate() {
                                for (pi, prim) in layer.primitives.iter().enumerate() {
                                    if prim.meta_id.is_none() {
                                        continue;
                                    }
                                    let meta = board.meta.get(prim.meta_id);
                                    let mut matched: Option<(&'static str, String)> = None;
                                    if let Some(cs) = meta.component_ref
                                        && let Some(c) = board.interner.resolve(cs)
                                        && c.to_ascii_lowercase().contains(&q_low)
                                    {
                                        matched =
                                            Some(("COMPONENTS", format!("{c} ({})", layer.name)));
                                    } else if let NetRef::Nets(syms) = &meta.nets {
                                        for &s in syms {
                                            if let Some(n) = board.interner.resolve(s)
                                                && n.to_ascii_lowercase().contains(&q_low)
                                            {
                                                matched =
                                                    Some(("NETS", format!("{n} ({})", layer.name)));
                                                break;
                                            }
                                        }
                                    }

                                    if let Some((sec, label)) = matched
                                        && let Some(bb) =
                                            pcb_geom::compute_primitive_bbox(prim, layer)
                                    {
                                        palette_section_header(ui, &mut last_section, sec);
                                        if palette_row(ui, &label, None) {
                                            action = Some(PaletteAction::SelectFeature(
                                                li,
                                                pi,
                                                bb.center(),
                                            ));
                                        }
                                        shown += 1;
                                        if shown >= 40 {
                                            break;
                                        }
                                    }
                                }
                                if shown >= 40 {
                                    break;
                                }
                            }
                        }
                    }

                    if last_section.is_none() {
                        ui.add_space(6.0);
                        ui.colored_label(
                            crate::widgets::secondary_text_color(ui.visuals().dark_mode),
                            "No matching commands, layers, or nets.",
                        );
                    }
                });
            crate::widgets::paint_scroll_bottom_fade(ui, &scroll_out, win_bg);
        });

    if action.is_some()
        || close_clicked
        || modal.should_close()
        || ctx.input(|i| i.key_pressed(egui::Key::Escape))
    {
        *open = false;
    }
    action
}

/// Emit a lightweight uppercase section header whenever the palette item kind changes.
fn palette_section_header(
    ui: &mut egui::Ui,
    last_section: &mut Option<&'static str>,
    section: &'static str,
) {
    if *last_section == Some(section) {
        return;
    }
    if last_section.is_some() {
        ui.add_space(6.0);
    }
    let col = crate::widgets::tertiary_text_color(ui.visuals().dark_mode);
    ui.horizontal(|ui| {
        ui.add_space(6.0);
        ui.label(crate::widgets::text_eyebrow(section, col));
    });
    ui.add_space(2.0);
    *last_section = Some(section);
}

/// Full-width clickable Command Palette row with a crisp primary label and optional right-aligned
/// shortcut hint.
fn palette_row(ui: &mut egui::Ui, label: &str, shortcut: Option<&str>) -> bool {
    let row_h = 24.0;
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_h),
        egui::Sense::click(),
    );
    if ui.is_rect_visible(rect) {
        if resp.hovered() {
            ui.painter().rect_filled(
                rect,
                egui::CornerRadius::same(4),
                ui.visuals().widgets.hovered.weak_bg_fill,
            );
        }
        let inner = rect.shrink2(egui::vec2(6.0, 2.0));
        let cy = inner.center().y;

        let mut right_bound = inner.right();
        if let Some(sc) = shortcut {
            let sc_col = crate::widgets::tertiary_text_color(ui.visuals().dark_mode);
            let sc_g = ui.painter().layout_no_wrap(
                sc.to_owned(),
                egui::FontId::proportional(crate::widgets::FONT_SIZE_BODY),
                sc_col,
            );
            let sc_x = right_bound - sc_g.size().x;
            ui.painter()
                .galley(egui::pos2(sc_x, cy - sc_g.size().y * 0.5), sc_g, sc_col);
            right_bound = sc_x - 10.0;
        }

        // Left-aligned primary label
        let fg = ui.visuals().strong_text_color();
        let max_label_w = (right_bound - inner.left()).max(40.0);
        let mut job = egui::text::LayoutJob::simple_singleline(
            label.to_owned(),
            egui::FontId::proportional(crate::widgets::FONT_SIZE_HEADER),
            fg,
        );
        job.wrap.max_width = max_label_w;
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let lg = ui.painter().layout_job(job);
        ui.painter()
            .galley(egui::pos2(inner.left(), cy - lg.size().y * 0.5), lg, fg);
    }
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        .clicked()
}

fn parse_coord_query(q: &str, default_unit: DisplayUnit) -> Option<PointNm> {
    let parts: Vec<&str> = q
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|s| !s.is_empty())
        .collect();
    if parts.len() != 2 {
        return None;
    }
    let parse_val = |s: &str| -> Option<i64> {
        let lower = s.to_ascii_lowercase();
        if let Some(v) = lower.strip_suffix("mil") {
            let n: f64 = v.parse().ok()?;
            Some((n * 25_400.0).round() as i64)
        } else if let Some(v) = lower.strip_suffix("mm") {
            let n: f64 = v.parse().ok()?;
            Some((n * 1_000_000.0).round() as i64)
        } else if let Some(v) = lower.strip_suffix("in") {
            let n: f64 = v.parse().ok()?;
            Some((n * 25_400_000.0).round() as i64)
        } else {
            let n: f64 = lower.parse().ok()?;
            Some(match default_unit {
                DisplayUnit::Mm => (n * 1_000_000.0).round() as i64,
                DisplayUnit::Mil => (n * 25_400.0).round() as i64,
                DisplayUnit::Inch => (n * 25_400_000.0).round() as i64,
            })
        }
    };
    Some(PointNm::new(parse_val(parts[0])?, parse_val(parts[1])?))
}
