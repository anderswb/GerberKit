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
    OpenDiff,
    OpenSettings,
    SelectNet(u32),
}

/// Draw the Command & Jump Palette modal for jumping to `(x, y)`, layers, components, or nets.
pub fn show_command_palette(
    ctx: &egui::Context,
    open: &mut bool,
    query: &mut String,
    board: Option<&Board>,
    units: &UnitsConfig,
) -> Option<PaletteAction> {
    if !*open {
        return None;
    }
    let mut action = None;
    let mut keep_open = *open;

    egui::Window::new("Command & Jump Palette (Ctrl+K)")
        .collapsible(false)
        .resizable(true)
        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 72.0))
        .default_width(480.0)
        .open(&mut keep_open)
        .show(ctx, |ui| {
            let hint = if board.is_some() {
                format!(
                    "Jump to x,y ({}), layer name, component refdes, or net...",
                    units.suffix()
                )
            } else {
                "Type a command (Import, Settings)...".into()
            };
            let resp = ui.add(
                egui::TextEdit::singleline(query)
                    .hint_text(hint)
                    .desired_width(f32::INFINITY),
            );
            resp.request_focus();

            let q = query.trim();
            let q_low = q.to_ascii_lowercase();
            ui.separator();

            // 0. Quick app actions
            if (q_low.is_empty()
                || "import".contains(&q_low)
                || "open".contains(&q_low)
                || "gerber".contains(&q_low)
                || "folder".contains(&q_low)
                || "zip".contains(&q_low))
                && ui
                    .selectable_label(false, "[Action] Import... (Ctrl+O)")
                    .clicked()
            {
                action = Some(PaletteAction::OpenImport);
            }
            if board.is_some()
                && (q_low.is_empty() || "diff".contains(&q_low) || "compare".contains(&q_low))
                && ui
                    .selectable_label(false, "[Action] Compare Revisions / Diff...")
                    .clicked()
            {
                action = Some(PaletteAction::OpenDiff);
            }
            if (q_low.is_empty()
                || "settings".contains(&q_low)
                || "preferences".contains(&q_low)
                || "config".contains(&q_low))
                && ui
                    .selectable_label(false, "[Action] Open Settings (Ctrl+,)")
                    .clicked()
            {
                action = Some(PaletteAction::OpenSettings);
            }

            // 1. Parse coordinate jump like "12.5, 8.0" or "12.5 8.0"
            if board.is_some()
                && let Some(pt) = parse_coord_query(q, units.primary)
            {
                let label = format!("Jump to {}", units.format_point(pt));
                if ui.button(label).clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    action = Some(PaletteAction::JumpToPoint(pt));
                }
            }

            // 2. Search layers, components, and nets
            if let Some(board) = board {
                egui::ScrollArea::vertical()
                    .max_height(280.0)
                    .show(ui, |ui| {
                        let mut shown = 0usize;

                        // Matching layers
                        for (li, layer) in board.layers.iter().enumerate() {
                            if q_low.is_empty()
                                || layer.name.to_ascii_lowercase().contains(&q_low)
                                || layer.source_filename.to_ascii_lowercase().contains(&q_low)
                            {
                                if ui
                                    .selectable_label(false, format!("[Layer] {}", layer.name))
                                    .clicked()
                                {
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
                                    let label = format!(
                                        "[IPC Net] {name} ({} nodes)",
                                        net.padstack_indices.len()
                                    );
                                    if ui.selectable_label(false, label).clicked() {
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
                                        let label = format!("[IPC Pin] {full_pin} ({net_s})");
                                        if ui.selectable_label(false, label).clicked() {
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
                                    let mut matched_label: Option<String> = None;
                                    if let Some(cs) = meta.component_ref
                                        && let Some(c) = board.interner.resolve(cs)
                                        && c.to_ascii_lowercase().contains(&q_low)
                                    {
                                        matched_label =
                                            Some(format!("[Comp] {c} ({})", layer.name));
                                    } else if let NetRef::Nets(syms) = &meta.nets {
                                        for &s in syms {
                                            if let Some(n) = board.interner.resolve(s)
                                                && n.to_ascii_lowercase().contains(&q_low)
                                            {
                                                matched_label =
                                                    Some(format!("[Net] {n} ({})", layer.name));
                                                break;
                                            }
                                        }
                                    }

                                    if let Some(label) = matched_label
                                        && let Some(bb) =
                                            pcb_geom::compute_primitive_bbox(prim, layer)
                                    {
                                        if ui.selectable_label(false, label).clicked() {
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
                    });
            }
        });

    if action.is_some() || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        *open = false;
    } else {
        *open = keep_open;
    }
    action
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
        } else {
            let n: f64 = lower.parse().ok()?;
            Some(match default_unit {
                DisplayUnit::Mm => (n * 1_000_000.0).round() as i64,
                DisplayUnit::Mil => (n * 25_400.0).round() as i64,
            })
        }
    };
    Some(PointNm::new(parse_val(parts[0])?, parse_val(parts[1])?))
}
