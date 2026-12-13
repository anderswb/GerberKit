//! Gerber extended (`%...%`) command handlers, `%AB`/`%SR` blocks, and X2/X3 attribute builders.

use pcb_geom::compute_primitives_bbox;
use pcb_ir::{
    AperFunction, ApertureDef, ApertureId, ApertureShape, ApertureTransform, BlockDef, BlockId,
    FeatureKind, FeatureMeta, FormatOrigin, LayerRole, MetaId, MirrorMode, MountType, NetRef,
    PinRef, PointNm, Polarity, Primitive, PrimitiveKind, SymbolId, SymbolInterner, WarningCategory,
    WarningSeverity,
};
use smallvec::SmallVec;

use crate::gbrjob::{parse_file_function_str, parse_file_polarity_str};
use crate::gerber_macro::{MacroTemplate, evaluate_macro};
use crate::{Units, ZeroSuppression};

use super::lexer::{decode_lossy_bytes, extract_axis_float, extract_axis_u32, trim_ascii_bytes};
use super::{ApertureEntry, GerberParser, OpenBlockFrame, OpenSrFrame};

impl<'a> GerberParser<'a> {
    pub(super) fn handle_extended_block(&mut self, raw: &[u8]) {
        let trimmed = trim_ascii_bytes(raw);
        if trimmed.is_empty() {
            return;
        }
        // `%AM<name>*...%` is a single multi-statement macro definition
        if trimmed.starts_with(b"AM") {
            self.handle_am(trimmed);
            return;
        }

        // Split multi-command extended blocks on `*` (e.g. `%FSLAX35Y35*MOMM*%`)
        for sub in trimmed.split(|&b| b == b'*') {
            let cmd = trim_ascii_bytes(sub);
            if cmd.is_empty() {
                continue;
            }
            self.handle_single_extended_cmd(cmd);
        }
    }

    fn handle_am(&mut self, block: &[u8]) {
        let text = decode_lossy_bytes(&block[2..]);
        let mut parts = text.split('*');
        let Some(name_raw) = parts.next() else {
            return;
        };
        let name = name_raw.trim().to_owned();
        if name.is_empty() {
            return;
        }
        let statements: Vec<String> = parts
            .map(|s| s.replace(['\r', '\n'], "").trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        self.macros
            .insert(name.clone(), MacroTemplate { name, statements });
    }

    fn handle_single_extended_cmd(&mut self, cmd: &[u8]) {
        let s = decode_lossy_bytes(cmd);
        let s = s.trim();
        if s.len() < 2 || !s.is_char_boundary(2) {
            return;
        }
        match &s[..2] {
            "MO" => {
                if !self.format_locked {
                    match &s[2..] {
                        "MM" => {
                            self.units = Units::Millimeters;
                            self.format_origin = FormatOrigin::FileHeader;
                        }
                        "IN" => {
                            self.units = Units::Inches;
                            self.format_origin = FormatOrigin::FileHeader;
                        }
                        _ => {}
                    }
                }
            }
            "FS" => {
                if !self.format_locked {
                    self.parse_fs(&s[2..]);
                    self.format_origin = FormatOrigin::FileHeader;
                }
            }
            "IP" => match &s[2..] {
                "POS" => self.layer.image_polarity = Polarity::Dark,
                "NEG" => self.layer.image_polarity = Polarity::Clear,
                _ => {}
            },
            "LP" => match &s[2..] {
                "D" => self.polarity = Polarity::Dark,
                "C" => self.polarity = Polarity::Clear,
                _ => {}
            },
            "LM" => {
                self.transform.mirror = match &s[2..] {
                    "N" => MirrorMode::None,
                    "X" => MirrorMode::X,
                    "Y" => MirrorMode::Y,
                    "XY" => MirrorMode::XY,
                    _ => self.transform.mirror,
                };
            }
            "LR" => {
                if let Ok(deg) = s[2..].trim().parse::<f64>() {
                    self.transform.rotation_udeg =
                        ((deg * 1_000_000.0).round() as i64).rem_euclid(360_000_000) as i32;
                }
            }
            "LS" => {
                if let Ok(sc) = s[2..].trim().parse::<f64>()
                    && sc > 0.0
                {
                    self.transform.scale_ppm =
                        (sc * 1_000_000.0).round().clamp(1.0, u32::MAX as f64) as u32;
                }
            }
            "AD" => self.parse_ad(&s[2..]),
            "AB" => self.handle_ab(&s[2..]),
            "SR" => self.handle_sr(&s[2..]),
            "TF" => self.handle_tf(&s[2..]),
            "TA" => self.handle_ta(&s[2..]),
            "TO" => self.handle_to(&s[2..]),
            "TD" => self.handle_td(&s[2..]),
            // Legacy Chapter 8 image transforms
            "MI" => self.parse_mi(&s[2..]),
            "SF" => self.parse_sf(&s[2..]),
            "OF" => self.parse_of(&s[2..]),
            "IR" => {
                if let Ok(deg) = s[2..].trim().parse::<i32>() {
                    self.legacy_tf.rotation_deg = deg;
                }
            }
            "AS" => {
                let body = s[2..].trim();
                self.legacy_tf.swap_axes = body.eq_ignore_ascii_case("AYBX");
            }
            // No-op legacy commands
            "IN" | "LN" | "KO" | "IC" => {}
            _ => {}
        }
    }

    fn parse_fs(&mut self, rest: &str) {
        let bytes = rest.as_bytes();
        let mut idx = 0;
        while idx < bytes.len() {
            match bytes[idx] {
                b'L' => self.zero_suppression = ZeroSuppression::Leading,
                b'T' => self.zero_suppression = ZeroSuppression::Trailing,
                b'A' => self.incremental = false,
                b'I' => self.incremental = true,
                b'X' if idx + 2 < bytes.len() => {
                    if let (Some(i), Some(d)) = (
                        (bytes[idx + 1] as char).to_digit(10),
                        (bytes[idx + 2] as char).to_digit(10),
                    ) {
                        self.x_int = i as u8;
                        self.x_dec = d as u8;
                    }
                    idx += 2;
                }
                b'Y' if idx + 2 < bytes.len() => {
                    if let (Some(i), Some(d)) = (
                        (bytes[idx + 1] as char).to_digit(10),
                        (bytes[idx + 2] as char).to_digit(10),
                    ) {
                        self.y_int = i as u8;
                        self.y_dec = d as u8;
                    }
                    idx += 2;
                }
                _ => {}
            }
            idx += 1;
        }
    }

    fn parse_mi(&mut self, rest: &str) {
        let b = rest.as_bytes();
        let mut i = 0;
        while i + 1 < b.len() {
            match b[i] {
                b'A' => {
                    self.legacy_tf.mirror_a = b[i + 1] == b'1';
                    i += 2;
                }
                b'B' => {
                    self.legacy_tf.mirror_b = b[i + 1] == b'1';
                    i += 2;
                }
                _ => i += 1,
            }
        }
    }

    fn parse_sf(&mut self, rest: &str) {
        if let Some(a) = extract_axis_float(rest, 'A') {
            self.legacy_tf.scale_a = a;
        }
        if let Some(b) = extract_axis_float(rest, 'B') {
            self.legacy_tf.scale_b = b;
        }
    }

    fn parse_of(&mut self, rest: &str) {
        if let Some(a) = extract_axis_float(rest, 'A') {
            self.legacy_tf.offset_a_nm = self.dim_to_nm(a);
        }
        if let Some(b) = extract_axis_float(rest, 'B') {
            self.legacy_tf.offset_b_nm = self.dim_to_nm(b);
        }
    }

    fn parse_ad(&mut self, rest: &str) {
        let Some(after_d) = rest.strip_prefix('D') else {
            return;
        };
        let digits_len = after_d.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits_len == 0 {
            return;
        }
        let Ok(d_code) = after_d[..digits_len].parse::<i32>() else {
            return;
        };
        let body = &after_d[digits_len..];
        let (name, params_str) = match body.split_once(',') {
            Some((n, p)) => (n.trim(), p.trim()),
            None => (body.trim(), ""),
        };

        let params: Vec<f64> = if params_str.is_empty() {
            Vec::new()
        } else {
            params_str
                .split(['X', 'x'])
                .filter_map(|p| p.trim().parse::<f64>().ok())
                .collect()
        };

        let shape = match name {
            "C" if !params.is_empty() => ApertureShape::Circle {
                diameter_nm: self.dim_to_nm(params[0]),
                hole_diameter_nm: params
                    .get(1)
                    .copied()
                    .filter(|&v| v > 0.0)
                    .map(|v| self.dim_to_nm(v)),
            },
            "R" if params.len() >= 2 => ApertureShape::Rectangle {
                width_nm: self.dim_to_nm(params[0]),
                height_nm: self.dim_to_nm(params[1]),
                hole_diameter_nm: params
                    .get(2)
                    .copied()
                    .filter(|&v| v > 0.0)
                    .map(|v| self.dim_to_nm(v)),
            },
            "O" if params.len() >= 2 => ApertureShape::Obround {
                width_nm: self.dim_to_nm(params[0]),
                height_nm: self.dim_to_nm(params[1]),
                hole_diameter_nm: params
                    .get(2)
                    .copied()
                    .filter(|&v| v > 0.0)
                    .map(|v| self.dim_to_nm(v)),
            },
            "P" if params.len() >= 2 => ApertureShape::Polygon {
                outer_diameter_nm: self.dim_to_nm(params[0]),
                vertices: (params[1].round() as u16).clamp(3, 64),
                rotation_udeg: params
                    .get(2)
                    .copied()
                    .map(|deg| ((deg * 1_000_000.0).round() as i64).rem_euclid(360_000_000) as i32)
                    .unwrap_or(0),
                hole_diameter_nm: params
                    .get(3)
                    .copied()
                    .filter(|&v| v > 0.0)
                    .map(|v| self.dim_to_nm(v)),
            },
            _ => {
                if let Some(tmpl) = self.macros.get(name).cloned() {
                    let sym = self.interner.intern(&tmpl.name);
                    let geom = evaluate_macro(&tmpl, sym, &params, self.units);
                    ApertureShape::Macro(geom)
                } else {
                    self.warn(
                        WarningSeverity::Warning,
                        WarningCategory::Syntax,
                        format!("Undefined aperture macro `{name}` for D{d_code}"),
                    );
                    return;
                }
            }
        };

        let meta_id = self.build_aperture_meta();
        let id = ApertureId(self.layer.apertures.len() as u32);
        self.layer.apertures.push(ApertureDef {
            id,
            d_code,
            shape,
            meta_id,
        });
        self.d_code_map.insert(d_code, ApertureEntry::Standard(id));
    }

    fn handle_ab(&mut self, rest: &str) {
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            self.close_ab();
        } else if let Some(after_d) = trimmed.strip_prefix('D')
            && let Ok(d_code) = after_d.parse::<i32>()
        {
            self.block_stack.push(OpenBlockFrame {
                d_code,
                primitives: Vec::new(),
                next_draw_order: 0,
            });
        }
    }

    pub(super) fn close_ab(&mut self) {
        let Some(frame) = self.block_stack.pop() else {
            return;
        };
        let block_id = BlockId(self.layer.blocks.len() as u32);
        let bbox = compute_primitives_bbox(&frame.primitives, &self.layer);
        self.layer.blocks.push(BlockDef {
            id: block_id,
            d_code: Some(frame.d_code),
            primitives: frame.primitives,
            bbox,
        });
        let meta_id = self.build_aperture_meta();
        self.d_code_map
            .insert(frame.d_code, ApertureEntry::Block { block_id, meta_id });
        // Rev 2024.05: current point becomes undefined after closing `%AB*%`
        self.current_pt = None;
    }

    fn handle_sr(&mut self, rest: &str) {
        // Any new `%SR%` implicitly closes an already-open `%SR%`
        if self.open_sr.is_some() {
            self.close_sr();
        }
        let trimmed = rest.trim();
        if trimmed.is_empty() {
            return;
        }
        let nx = extract_axis_u32(trimmed, 'X').unwrap_or(1).max(1);
        let ny = extract_axis_u32(trimmed, 'Y').unwrap_or(1).max(1);
        let step_x = extract_axis_float(trimmed, 'I').unwrap_or(0.0);
        let step_y = extract_axis_float(trimmed, 'J').unwrap_or(0.0);

        if nx == 1 && ny == 1 && step_x == 0.0 && step_y == 0.0 {
            return;
        }

        self.open_sr = Some(OpenSrFrame {
            nx,
            ny,
            step_x_nm: self.dim_to_nm(step_x),
            step_y_nm: self.dim_to_nm(step_y),
            primitives: Vec::new(),
            next_draw_order: 0,
        });
    }

    pub(super) fn close_sr(&mut self) {
        let Some(sr) = self.open_sr.take() else {
            return;
        };
        if sr.primitives.is_empty() {
            return;
        }
        let block_id = BlockId(self.layer.blocks.len() as u32);
        let bbox = compute_primitives_bbox(&sr.primitives, &self.layer);
        self.layer.blocks.push(BlockDef {
            id: block_id,
            d_code: None,
            primitives: sr.primitives,
            bbox,
        });

        // Ucamco §4.11: step strictly first in +Y, then in +X!
        const MAX_SR_INSTANCES: usize = 250_000;
        let total = (sr.nx as usize).saturating_mul(sr.ny as usize);
        if total > MAX_SR_INSTANCES {
            self.warn(
                WarningSeverity::Warning,
                WarningCategory::Syntax,
                format!(
                    "Step-and-repeat block ({}x{} = {total} instances) exceeds safety limit ({MAX_SR_INSTANCES}); truncating",
                    sr.nx, sr.ny
                ),
            );
        }
        let mut emitted = 0usize;
        'sr_loop: for ix in 0..sr.nx {
            for iy in 0..sr.ny {
                if emitted >= MAX_SR_INSTANCES {
                    break 'sr_loop;
                }
                emitted += 1;
                let offset = PointNm::new(
                    i64::from(ix).saturating_mul(sr.step_x_nm),
                    i64::from(iy).saturating_mul(sr.step_y_nm),
                );
                self.push_primitive(Primitive {
                    polarity: Polarity::Dark,
                    draw_order: 0,
                    meta_id: MetaId::NONE,
                    kind: PrimitiveKind::BlockInstance {
                        block_id,
                        offset,
                        transform: ApertureTransform::IDENTITY,
                        invert_polarity: false,
                    },
                });
            }
        }
    }

    fn handle_tf(&mut self, rest: &str) {
        let (key, val) = match rest.split_once(',') {
            Some((k, v)) => (k.trim(), v.trim()),
            None => (rest.trim(), ""),
        };
        match key {
            ".FileFunction" => {
                if self.layer.role == LayerRole::Unknown
                    && let Some(r) = parse_file_function_str(val)
                {
                    self.layer.role = r;
                }
            }
            ".FilePolarity" => {
                if let Some(pol) = parse_file_polarity_str(val) {
                    self.layer.file_polarity = pol;
                }
            }
            ".SameCoordinates" if !val.is_empty() => {
                self.layer.same_coordinates_id = Some(self.interner.intern(val));
            }
            _ => {}
        }
    }

    fn handle_ta(&mut self, rest: &str) {
        let (key, val) = match rest.split_once(',') {
            Some((k, v)) => (k.trim().to_owned(), v.trim().to_owned()),
            None => (rest.trim().to_owned(), String::new()),
        };
        if !key.is_empty() {
            self.attrs.aper.insert(key, val);
        }
    }

    fn handle_to(&mut self, rest: &str) {
        let (key, val) = match rest.split_once(',') {
            Some((k, v)) => (k.trim().to_owned(), v.trim().to_owned()),
            None => (rest.trim().to_owned(), String::new()),
        };
        if !key.is_empty() {
            self.attrs.obj.insert(key, val);
        }
    }

    fn handle_td(&mut self, rest: &str) {
        // `%TD` NEVER deletes `%TF` file attributes!
        let name = rest.trim();
        if name.is_empty() {
            self.attrs.aper.clear();
            self.attrs.obj.clear();
        } else {
            self.attrs.aper.remove(name);
            self.attrs.obj.remove(name);
        }
    }

    fn build_aperture_meta(&mut self) -> MetaId {
        if self.attrs.aper.is_empty() {
            return MetaId::NONE;
        }
        let mut fm = FeatureMeta::default();
        self.apply_ta_attrs(&mut fm);
        self.meta.insert(fm)
    }

    pub(super) fn build_object_meta(
        &mut self,
        base_ap_meta: Option<MetaId>,
        default_kind: Option<FeatureKind>,
        include_ta: bool,
    ) -> MetaId {
        let base_empty = base_ap_meta.is_none_or(MetaId::is_none);
        if base_empty && self.attrs.obj.is_empty() && (!include_ta || self.attrs.aper.is_empty()) {
            return MetaId::NONE;
        }
        let mut fm = match base_ap_meta {
            Some(id) if !id.is_none() => self.meta.get(id).clone(),
            _ => FeatureMeta::default(),
        };
        if include_ta {
            self.apply_ta_attrs(&mut fm);
        }
        self.apply_to_attrs(&mut fm);
        if fm.kind.is_none() {
            fm.kind = default_kind;
        }
        self.meta.insert(fm)
    }

    fn apply_ta_attrs(&mut self, fm: &mut FeatureMeta) {
        if let Some(val) = self.attrs.aper.get(".AperFunction") {
            fm.aper_function = Some(parse_aper_function(val, self.interner));
        }
        if let Some(val) = self.attrs.aper.get(".DrillTolerance")
            && let Some((p, m)) = val.split_once(',')
            && let (Ok(pv), Ok(mv)) = (p.trim().parse::<f64>(), m.trim().parse::<f64>())
        {
            fm.drill_tolerance = Some((self.dim_to_nm(pv), self.dim_to_nm(mv)));
        }
        if let Some(val) = self.attrs.aper.get(".FlashText")
            && !val.is_empty()
        {
            fm.flash_text = Some(self.interner.intern(val));
            fm.kind = Some(FeatureKind::Text);
        }
    }

    fn apply_to_attrs(&mut self, fm: &mut FeatureMeta) {
        if let Some(val) = self.attrs.obj.get(".N") {
            let trimmed = val.trim();
            if trimmed.is_empty() {
                fm.nets = NetRef::Unconnected;
            } else if trimmed.eq_ignore_ascii_case("N/C") {
                fm.nets = NetRef::NoConnect;
            } else {
                let mut nets: SmallVec<[SymbolId; 1]> = SmallVec::new();
                for n in trimmed.split(',') {
                    let nt = n.trim();
                    if !nt.is_empty() {
                        nets.push(self.interner.intern(nt));
                    }
                }
                if nets.is_empty() {
                    fm.nets = NetRef::Unconnected;
                } else {
                    fm.nets = NetRef::Nets(nets);
                }
            }
        }
        if let Some(val) = self.attrs.obj.get(".C")
            && !val.trim().is_empty()
        {
            fm.component_ref = Some(self.interner.intern(val.trim()));
        }
        if let Some(val) = self.attrs.obj.get(".P") {
            let parts: Vec<&str> = val.split(',').map(str::trim).collect();
            if let Some(&comp) = parts.first()
                && !comp.is_empty()
            {
                let component = self.interner.intern(comp);
                let pin = parts
                    .get(1)
                    .copied()
                    .filter(|s| !s.is_empty())
                    .map(|s| self.interner.intern(s));
                let function = parts
                    .get(2)
                    .copied()
                    .filter(|s| !s.is_empty())
                    .map(|s| self.interner.intern(s));
                fm.pin_ref = Some(PinRef {
                    component,
                    pin,
                    function,
                });
            }
        }

        // Gerber X3 component attributes
        let has_x3 = self.attrs.obj.contains_key(".CRot")
            || self.attrs.obj.contains_key(".CMnt")
            || self.attrs.obj.contains_key(".CMPN")
            || self.attrs.obj.contains_key(".CVal")
            || self.attrs.obj.contains_key(".CFtp")
            || self.attrs.obj.contains_key(".CHgt");
        if has_x3 {
            let mut cm = fm.component_meta.take().unwrap_or_default();
            if let Some(v) = self.attrs.obj.get(".CRot")
                && let Ok(deg) = v.trim().parse::<f64>()
            {
                cm.rotation_udeg =
                    Some(((deg * 1_000_000.0).round() as i64).rem_euclid(360_000_000) as i32);
            }
            if let Some(v) = self.attrs.obj.get(".CMnt") {
                cm.mount = Some(match v.trim().to_ascii_uppercase().as_str() {
                    "SMD" => MountType::Smd,
                    "TH" => MountType::ThroughHole,
                    "PRESSFIT" => MountType::Pressfit,
                    _ => MountType::Other,
                });
            }
            if let Some(v) = self.attrs.obj.get(".CMPN")
                && !v.trim().is_empty()
            {
                cm.mpn = Some(self.interner.intern(v.trim()));
            }
            if let Some(v) = self.attrs.obj.get(".CVal")
                && !v.trim().is_empty()
            {
                cm.value = Some(self.interner.intern(v.trim()));
            }
            if let Some(v) = self.attrs.obj.get(".CFtp")
                && !v.trim().is_empty()
            {
                cm.footprint = Some(self.interner.intern(v.trim()));
            }
            if let Some(v) = self.attrs.obj.get(".CHgt")
                && let Ok(h) = v.trim().parse::<f64>()
            {
                cm.height_nm = Some(self.dim_to_nm(h));
            }
            fm.component_meta = Some(cm);
            if fm.kind.is_none() {
                fm.kind = Some(FeatureKind::Component);
            }
        }
    }
}

/// Parse `%TA.AperFunction` string into [`AperFunction`].
pub fn parse_aper_function(val: &str, interner: &mut SymbolInterner) -> AperFunction {
    let head = val.split(',').next().unwrap_or("").trim();
    let second = val.split(',').nth(1).map(str::trim).unwrap_or("");
    match head {
        "SMDPad" => {
            if second.eq_ignore_ascii_case("SMDef") {
                AperFunction::SmdPadSmDef
            } else {
                AperFunction::SmdPadCuDef
            }
        }
        "ViaPad" => AperFunction::ViaPad,
        "ComponentPad" => AperFunction::ComponentPad,
        "ThermalReliefPad" => AperFunction::ThermalReliefPad,
        "HeatsinkPad" => AperFunction::HeatsinkPad,
        "CastellatedPad" => AperFunction::CastellatedPad,
        "FiducialPad" => AperFunction::FiducialPad,
        "Conductor" => AperFunction::Conductor,
        "NonConductor" => AperFunction::NonConductor,
        "EtchedComponent" => AperFunction::EtchedComponent,
        "AntiPad" => AperFunction::AntiPad,
        "Profile" => AperFunction::Profile,
        "ComponentDrill" => AperFunction::ComponentDrill,
        "ViaDrill" => AperFunction::ViaDrill,
        "MechanicalDrill" => AperFunction::MechanicalDrill,
        "Backdrill" => AperFunction::Backdrill,
        "ComponentMain" => AperFunction::ComponentMain,
        "ComponentOutline" => AperFunction::ComponentOutline,
        "ComponentPin" => AperFunction::ComponentPin,
        _ => AperFunction::Other(interner.intern(val)),
    }
}
