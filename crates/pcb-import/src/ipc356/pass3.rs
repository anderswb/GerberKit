use std::collections::{HashMap, HashSet};

use pcb_ir::{
    BBoxNm, Ipc356Conductor, Ipc356Extras, Ipc356Outline, Ipc356PointMeta, Ipc356RecordKind,
    Ipc356TestAccess, LogicalNet, LogicalNetlist, NetKind, NetlistExtras, NetlistPadPoint,
    NetlistPadstack, NetlistPassive, NetlistRegistration, NetlistSourceKind, ParseWarning, PointNm,
    ResolvedLayer, SolderMaskCode, SolderMaskConvention, SymbolInterner, WarningCategory,
    WarningSeverity,
};
use smallvec::SmallVec;

use super::DiagCollector;
use super::pass1::Pass1Result;
use super::pass2::Pass2Output;

#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_netlist(
    source_filename: &str,
    pass1: Pass1Result,
    pass2: Pass2Output,
    rev: NetlistSourceKind,
    is_kicad: bool,
    ref_bbox: Option<BBoxNm>,
    copper_layer_hint: Option<u16>,
    interner: &mut SymbolInterner,
    mut diag: DiagCollector<'_>,
    warnings: &mut Vec<ParseWarning>,
) -> Result<LogicalNetlist, String> {
    let Pass2Output {
        padstacks_draft,
        conductors_draft,
        outlines_draft,
        adjacencies_raw,
        passives_draft,
        non_test_features,
        panel_images,
        raw_records,
        max_layer_seen,
    } = pass2;

    // -----------------------------------------------------------------------
    // Pass 3: Resolve aliases, bottom layer, solder-mask convention, nets & bbox
    // -----------------------------------------------------------------------

    // Check whether the file uses full `NNAME<suffix>` keys directly in data records;
    // if so, avoid letting a bare suffix accidentally shadow an unrelated net with the same text.
    let mut used_full_alias_keys: HashSet<String> = HashSet::new();
    for ps in &padstacks_draft {
        if pass1.aliases_full.contains_key(&ps.raw_net) {
            used_full_alias_keys.insert(ps.raw_net.clone());
        }
    }

    let resolve_net_name = |raw: &str| -> (String, Option<String>) {
        if let Some(full) = pass1.aliases_full.get(raw) {
            return (full.clone(), Some(raw.to_owned()));
        }
        if let Some(full) = pass1.aliases_bare.get(raw) {
            let full_key = format!("NNAME{raw}");
            if !used_full_alias_keys.contains(&full_key) {
                return (full.clone(), Some(raw.to_owned()));
            }
        }
        if let Some(full) = pass1.comment_aliases.get(raw) {
            return (full.clone(), Some(raw.to_owned()));
        }
        (raw.to_owned(), None)
    };

    // Determine bottom copper layer number (§7 priority order)
    let bottom_layer = pass1
        .secondary_side_layer
        .or(copper_layer_hint)
        .or(pass1.allegro_copper_count)
        .or((max_layer_seen >= 2).then_some(max_layer_seen));

    // Check W-ACCESS ambiguity (only A00/A01/A02 seen on test records while 378 has layers > 2)
    let max_test_layer = padstacks_draft
        .iter()
        .flat_map(|ps| ps.points.iter())
        .filter_map(|pt| match pt.access {
            Ipc356TestAccess::Layer(n) => Some(n),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let max_cond_layer = conductors_draft.iter().map(|c| c.layer).max().unwrap_or(0);
    if max_test_layer == 2 && max_cond_layer > 2 && pass1.secondary_side_layer.is_none() {
        diag.emit(
        "W-ACCESS",
        WarningSeverity::Warning,
        WarningCategory::Classification,
        None,
        format!(
            "Ambiguous bottom-side access code: test records only use A00/A01/A02 while 378 conductors reach layer {max_cond_layer}"
        ),
    );
    }

    // Auto-detect solder mask convention (`MaskOpening` vs `MaskPresence`) from 327 top SMD pads
    let mask_convention = {
        let mut top_smd_s1 = 0usize;
        let mut top_smd_s0_or_s2 = 0usize;
        for ps in &padstacks_draft {
            for pt in &ps.points {
                if pt.kind == Ipc356RecordKind::SmdPad && pt.access == Ipc356TestAccess::Layer(1) {
                    match pt.solder_mask {
                        Some(SolderMaskCode::S1) => top_smd_s1 += 1,
                        Some(SolderMaskCode::S0 | SolderMaskCode::S2) => top_smd_s0_or_s2 += 1,
                        _ => {}
                    }
                }
            }
        }
        if top_smd_s1 == 0 && top_smd_s0_or_s2 == 0 {
            SolderMaskConvention::Unknown
        } else if top_smd_s1 > top_smd_s0_or_s2 * 2 {
            SolderMaskConvention::MaskOpening
        } else {
            SolderMaskConvention::MaskPresence
        }
    };

    // Check if netlist is anonymous CAM-extracted (all named nets match ^\$?[A-Za-z]*\d+$ & no refdes)
    let any_refdes = padstacks_draft
        .iter()
        .any(|ps| ps.component.is_some() && !ps.is_via);
    let mut all_named_look_anonymous = !any_refdes;
    let mut any_named_net = false;
    let mut any_14_char_net = false;

    for ps in &padstacks_draft {
        if !is_unconnected_net(&ps.raw_net) {
            any_named_net = true;
            if ps.raw_net.len() == 14 {
                any_14_char_net = true;
            }
            let (resolved, _) = resolve_net_name(&ps.raw_net);
            if !looks_anonymous_net(&resolved) {
                all_named_look_anonymous = false;
            }
        }
    }

    let has_any_alias = !pass1.aliases_full.is_empty() || !pass1.comment_aliases.is_empty();
    if !has_any_alias && any_14_char_net {
        diag.emit(
        "W-TRUNC",
        WarningSeverity::Warning,
        WarningCategory::Syntax,
        None,
        "No NNAME aliases present and at least one net name fills all 14 columns (possible silent truncation)".into(),
    );
    }

    // Build canonical LogicalNet, NetlistPadstack, and Ipc356PointMeta vectors
    let mut nets: Vec<LogicalNet> = Vec::new();
    let mut net_name_to_idx: HashMap<String, u32> = HashMap::new();
    let mut net_lower_to_idx: HashMap<String, u32> = HashMap::new();
    let mut padstacks: Vec<NetlistPadstack> = Vec::with_capacity(padstacks_draft.len());
    let mut point_meta: Vec<Ipc356PointMeta> = Vec::new();
    let mut bbox: Option<BBoxNm> = None;
    let mut unconnected_counter = 0u32;

    // Duplicate-point check: (pos, resolved_layer) -> net_idx
    let mut seen_points: HashMap<(PointNm, ResolvedLayer), u32> = HashMap::new();

    for ps in padstacks_draft {
        if ps.in_panel {
            // Panel section padstacks are kept out of primary single-board netlist
            continue;
        }

        let net_idx = if is_unconnected_net(&ps.raw_net) {
            unconnected_counter += 1;
            let synth = format!("$NC_{unconnected_counter}");
            let idx = nets.len() as u32;
            nets.push(LogicalNet {
                name: interner.intern(&synth),
                file_name: (!ps.raw_net.is_empty()).then(|| interner.intern(&ps.raw_net)),
                alias_key: None,
                net_class: None,
                kind: NetKind::Unconnected,
                padstack_indices: Vec::new(),
                possibly_truncated: false,
                tail_truncated: false,
            });
            idx
        } else {
            let (resolved, alias_used) = resolve_net_name(&ps.raw_net);
            if let Some(&existing) = net_name_to_idx.get(&resolved) {
                existing
            } else {
                let idx = nets.len() as u32;
                let kind = if any_named_net && all_named_look_anonymous {
                    NetKind::Anonymous
                } else {
                    NetKind::Named
                };
                let file_name_sym = (ps.raw_net != resolved).then(|| interner.intern(&ps.raw_net));
                let alias_sym = alias_used.as_deref().map(|a| interner.intern(a));
                nets.push(LogicalNet {
                    name: interner.intern(&resolved),
                    file_name: file_name_sym,
                    alias_key: alias_sym,
                    net_class: None,
                    kind,
                    padstack_indices: Vec::new(),
                    possibly_truncated: !has_any_alias && ps.raw_net.len() == 14,
                    tail_truncated: is_kicad && alias_used.is_some() && resolved.len() == 58,
                });
                net_name_to_idx.insert(resolved.clone(), idx);
                net_lower_to_idx
                    .entry(resolved.to_ascii_lowercase())
                    .or_insert(idx);
                idx
            }
        };

        let mut points: SmallVec<[NetlistPadPoint; 1]> = SmallVec::with_capacity(ps.points.len());
        for pt in ps.points {
            let resolved_layer = resolve_layer(pt.access, ps.span, bottom_layer);
            let solder_mask_open =
                resolve_solder_mask_open(pt.solder_mask, resolved_layer, mask_convention);

            if nets[net_idx as usize].kind != NetKind::Unconnected {
                if let Some(&prev_net) = seen_points.get(&(ps.position_nm, resolved_layer))
                    && prev_net != net_idx
                {
                    diag.emit(
                        "W-DUPPOINT",
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        Some(pt.source_line),
                        "Two test points at identical location and layer belong to different nets"
                            .into(),
                    );
                } else {
                    seen_points.insert((ps.position_nm, resolved_layer), net_idx);
                }
            }

            let meta_idx = point_meta.len() as u32;
            point_meta.push(Ipc356PointMeta {
                opcode: pt.opcode,
                kind: pt.kind,
                access: pt.access,
                solder_mask: pt.solder_mask,
                probe: pt.probe,
                parse_level: pt.parse_level,
                source_line: pt.source_line,
            });
            points.push(NetlistPadPoint {
                resolved_layer,
                pad_shape: pt.pad_shape,
                rotation_udeg: pt.rotation_udeg,
                rotation_sense_known: !is_kicad && pt.rotation_udeg.is_some(),
                solder_mask_open,
                format_meta_idx: Some(meta_idx),
            });
        }

        let ps_idx = padstacks.len() as u32;
        nets[net_idx as usize].padstack_indices.push(ps_idx);

        // Resolve optional CNAME/PNAME/C PIN aliases
        let comp_resolved = ps
            .component
            .map(|c| pass1.cname_aliases.get(&c).cloned().unwrap_or(c));
        let pin_resolved = ps.pin.map(|p| {
            if let Some(ref c) = comp_resolved
                && let Some(real_p) = pass1.pin_aliases.get(&(c.clone(), p.clone()))
            {
                return real_p.clone();
            }
            pass1.pname_aliases.get(&p).cloned().unwrap_or(p)
        });

        let pt_bb = BBoxNm::from_point(ps.position_nm);
        bbox = Some(match bbox {
            Some(acc) => acc.union(pt_bb),
            None => pt_bb,
        });

        padstacks.push(NetlistPadstack {
            net_idx,
            component: comp_resolved.as_deref().map(|s| interner.intern(s)),
            pin: pin_resolved.as_deref().map(|s| interner.intern(s)),
            is_via: ps.is_via,
            is_midpoint: ps.is_midpoint,
            position_nm: ps.position_nm,
            hole: ps.hole,
            span: ps.span,
            points,
            feature_refs: SmallVec::new(),
        });
    }

    // Resolve internal net lookup helper for 378 / 379 / 370 / 380
    let mut netcase_warned = false;
    let mut lookup_or_create_net =
        |raw: &str, line_no: u32, interner: &mut SymbolInterner| -> u32 {
            let (resolved, alias_used) = resolve_net_name(raw);
            if let Some(&idx) = net_name_to_idx.get(&resolved) {
                return idx;
            }
            if let Some(&idx) = net_lower_to_idx.get(&resolved.to_ascii_lowercase()) {
                if !netcase_warned {
                    netcase_warned = true;
                    diag.emit(
                        "I-NETCASE",
                        WarningSeverity::Info,
                        WarningCategory::Syntax,
                        Some(line_no),
                        format!("Internal 378/379 net '{resolved}' matched case-insensitively"),
                    );
                }
                return idx;
            }
            let idx = nets.len() as u32;
            nets.push(LogicalNet {
                name: interner.intern(&resolved),
                file_name: (raw != resolved).then(|| interner.intern(raw)),
                alias_key: alias_used.as_deref().map(|a| interner.intern(a)),
                net_class: None,
                kind: NetKind::Named,
                padstack_indices: Vec::new(),
                possibly_truncated: false,
                tail_truncated: false,
            });
            net_name_to_idx.insert(resolved.clone(), idx);
            net_lower_to_idx.insert(resolved.to_ascii_lowercase(), idx);
            idx
        };

    // Finalize 378 conductors
    let mut conductors = Vec::with_capacity(conductors_draft.len());
    for c in conductors_draft {
        let net_idx = lookup_or_create_net(&c.raw_net, c.source_line, interner);
        conductors.push(Ipc356Conductor {
            net_idx,
            layer: c.layer,
            aperture_x_nm: c.aperture_x_nm,
            aperture_y_nm: c.aperture_y_nm,
            chains: c.chains,
            source_line: c.source_line,
        });
    }

    // Finalize 379 symmetric adjacencies
    let mut adj_set: HashSet<(u32, u32)> = HashSet::new();
    let mut adjacencies: Vec<(u32, u32)> = Vec::new();
    for (a, b) in adjacencies_raw {
        let na = lookup_or_create_net(&a, 0, interner);
        let nb = lookup_or_create_net(&b, 0, interner);
        if na == nb {
            continue;
        }
        if adj_set.insert((na, nb)) {
            adjacencies.push((na, nb));
        }
        if adj_set.insert((nb, na)) {
            adjacencies.push((nb, na));
        }
    }

    // Finalize 389 outlines
    let outlines: Vec<Ipc356Outline> = outlines_draft
        .into_iter()
        .map(|o| Ipc356Outline {
            outline_type: interner.intern(&o.outline_type),
            data_tag: o.data_tag.as_deref().map(|t| interner.intern(t)),
            aperture_nm: o.aperture_nm,
            chains: o.chains,
            in_panel_section: o.in_panel_section,
            source_line: o.source_line,
        })
        .collect();

    // Finalize 370/380 passives
    let mut passives = Vec::with_capacity(passives_draft.len());
    for p in passives_draft {
        let n1 = lookup_or_create_net(&p.net1, p.source_line, interner);
        let n2 = p
            .net2
            .as_deref()
            .map(|n| lookup_or_create_net(n, p.source_line, interner))
            .unwrap_or(n1);
        passives.push(NetlistPassive {
            kind: p.kind,
            name: interner.intern(if p.name.is_empty() {
                "PASSIVE"
            } else {
                &p.name
            }),
            layer: p.layer,
            terminals: [(n1, p.pos1), (n2, p.pos2.unwrap_or(p.pos1))],
            raw_values: p.raw_values,
        });
    }

    // Validate scale against Gerber/profile reference bbox (§9)
    if let (Some(nbb), Some(rbb)) = (bbox, ref_bbox)
        && let Some(factor) = detect_scale_mismatch(nbb, rbb)
    {
        diag.emit(
        "W-SCALE",
        WarningSeverity::Warning,
        WarningCategory::InferredFormat,
        None,
        format!(
            "IPC-D-356 extents disagree with board geometry; scale factor ~{factor:.4}x would align them (check units override)"
        ),
    );
    }

    diag.flush_into(warnings);

    Ok(LogicalNetlist {
        source_filename: source_filename.to_owned(),
        source_kind: Some(rev),
        copper_layer_count: pass1
            .allegro_copper_count
            .or(pass1.secondary_side_layer)
            .or(bottom_layer),
        registration: NetlistRegistration::identity(),
        nets,
        padstacks,
        adjacencies,
        passives,
        bbox,
        extras: Some(NetlistExtras::Ipc356(Box::new(Ipc356Extras {
            declared_revision: pass1.declared_rev,
            inferred_revision: Some(pass1.inferred_rev),
            writer: pass1.writer,
            writer_evidence: pass1.writer_evidence,
            bottom_layer,
            mask_convention,
            point_meta,
            conductors,
            outlines,
            non_test_features,
            panel_images,
            raw_records,
        }))),
    })
}

fn is_unconnected_net(raw: &str) -> bool {
    raw.is_empty() || raw.eq_ignore_ascii_case("N/C")
}

fn looks_anonymous_net(name: &str) -> bool {
    let s = name.strip_prefix('$').unwrap_or(name);
    let mut seen_digit = false;
    let mut in_digits = false;
    for c in s.chars() {
        if c.is_ascii_digit() {
            seen_digit = true;
            in_digits = true;
        } else if c.is_ascii_alphabetic() && !in_digits {
            continue;
        } else {
            return false;
        }
    }
    seen_digit
}

fn resolve_layer(
    access: Ipc356TestAccess,
    span: Option<(u16, u16)>,
    bottom_layer: Option<u16>,
) -> ResolvedLayer {
    if let Some((from, to)) = span {
        return ResolvedLayer::Span { from, to };
    }
    match access {
        Ipc356TestAccess::BothSides => ResolvedLayer::Both,
        Ipc356TestAccess::Layer(1) => ResolvedLayer::Top,
        Ipc356TestAccess::Layer(n) if bottom_layer == Some(n) => ResolvedLayer::Bottom,
        Ipc356TestAccess::Layer(n) => ResolvedLayer::Inner(n),
        Ipc356TestAccess::Span { from, to } => ResolvedLayer::Span { from, to },
        Ipc356TestAccess::Unknown => ResolvedLayer::Unknown,
    }
}

fn resolve_solder_mask_open(
    code: Option<SolderMaskCode>,
    layer: ResolvedLayer,
    conv: SolderMaskConvention,
) -> Option<bool> {
    let code = code?;
    match conv {
        SolderMaskConvention::MaskOpening => Some(match (layer, code) {
            (_, SolderMaskCode::S0) => false,
            (_, SolderMaskCode::S3) => true,
            (ResolvedLayer::Top, SolderMaskCode::S1) => true,
            (ResolvedLayer::Top, SolderMaskCode::S2) => false,
            (ResolvedLayer::Bottom, SolderMaskCode::S2) => true,
            (ResolvedLayer::Bottom, SolderMaskCode::S1) => false,
            _ => code != SolderMaskCode::S0,
        }),
        SolderMaskConvention::MaskPresence | SolderMaskConvention::Unknown => {
            Some(match (layer, code) {
                (_, SolderMaskCode::S0) => true,
                (_, SolderMaskCode::S3) => false,
                (ResolvedLayer::Top, SolderMaskCode::S1) => false,
                (ResolvedLayer::Top, SolderMaskCode::S2) => true,
                (ResolvedLayer::Bottom, SolderMaskCode::S2) => false,
                (ResolvedLayer::Bottom, SolderMaskCode::S1) => true,
                _ => code != SolderMaskCode::S3,
            })
        }
    }
}

fn detect_scale_mismatch(net_bb: BBoxNm, ref_bb: BBoxNm) -> Option<f64> {
    let nw = net_bb.width() as f64;
    let nh = net_bb.height() as f64;
    let rw = ref_bb.width() as f64;
    let rh = ref_bb.height() as f64;
    if nw < 1.0 || nh < 1.0 || rw < 1.0 || rh < 1.0 {
        return None;
    }
    let ratio_w = rw / nw;
    let ratio_h = rh / nh;
    // Within 2% -> OK
    if (ratio_w - 1.0).abs() <= 0.02 && (ratio_h - 1.0).abs() <= 0.02 {
        return None;
    }
    // Check known scale factors (§9)
    let candidates = [25.4, 1.0 / 25.4, 10.0, 0.1, 254.0, 1.0 / 254.0];
    let mut matched = None;
    for f in candidates {
        if ((ratio_w / f) - 1.0).abs() <= 0.05 && ((ratio_h / f) - 1.0).abs() <= 0.05 {
            if matched.is_some() {
                return None;
            }
            matched = Some(f);
        }
    }
    matched
}
