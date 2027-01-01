//! ODB++ product model container, compression, metadata, and geometry parsers.
//!
//! Phase 1 provides:
//! - [`lzw::decompress_z`] — pure-Rust Unix `.Z` (LZW `0x1f 0x9d`) decoder
//! - [`OdbVfs`] — virtual filesystem over directories, `.zip`, `.tgz`/`.tar.gz`/`.tar`
//!   with root detection (`matrix/matrix`) and transparent `.Z`/`.gz` decompression
//! - [`structured::parse_structured`] — `KEY=VAL` + `SECTION { ... }` structured text parser
//! - [`MiscInfo`], [`Matrix`], [`StepHeader`] — `misc/info`, `matrix/matrix`, and `stephdr` parsers
//! - [`OdbJob`] — top-level container bundling VFS + parsed metadata
//!
//! Phase 2 provides:
//! - [`symbols`] — Appendix A standard symbol parser & lowering to [`pcb_ir::ApertureShape`]
//! - [`features`] — `features` file parser (`L`/`P`/`A`/`S`, `$n` overrides, `@n`/`&n`, `orient_def` 0–9)
//! - [`profile`] — `steps/<step>/profile` → [`pcb_ir::BoardProfile`]
//! - [`drill`] — `DRILL`/`ROUT` `tools` + `features` → `DrillHit`/`DrillSlot` & mixed PTH/NPTH split
//!
//! Phase 4 provides:
//! - [`user_symbols`] — recursive `symbols/<name>/features` parser (with cycle guard) → `BlockDef` + `BlockInstance`
//! - [`text`] — `fonts/standard` (and custom `fonts/<name>`) stroke font parser, `T` text, and `B` barcode lowering
//! - [`step_repeat`] — recursive `stephdr` `STEP-REPEAT` array instancing for panelized jobs
//!
//! Phase 5 provides:
//! - [`components`] — `comp_+_top` / `comp_+_bot` `components` parser → `LayerRole::Component` + [`pcb_ir::ComponentMeta`]
//! - [`eda`] — `steps/<step>/eda/data` parser (`NET`/`SNT`/`FID`/`PKG`/`PIN`/outlines) + per-feature net/pin index
//! - [`netlist`] — `netlists/cadnet/netlist` + unified [`pcb_ir::LogicalNetlist`] builder & optional `stackup.xml`/`zones`

pub mod components;
pub mod drill;
pub mod eda;
pub mod features;
pub mod lzw;
pub mod matrix;
pub mod netlist;
pub mod plan;
pub mod profile;
pub mod step_repeat;
pub mod structured;
pub mod symbols;
pub mod text;
pub mod user_symbols;
pub mod vfs;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use pcb_geom::compute_layer_bbox;
use pcb_ir::{
    BoardProfile, Layer, LayerId, LayerRole, MaterialStackupEntry, MetaTable, ParseWarning, Side,
    SymbolInterner,
};
use thiserror::Error;

pub use components::{
    OdbComponent, OdbComponentsFile, OdbToeprint, build_odb_component_layer,
    odb_component_local_to_world, odb_cw_deg_to_ccw_udeg, parse_components_file,
};
pub use drill::{
    OdbDrillOutput, OdbDrillTool, OdbDrillToolType, OdbToolsTable, parse_drill_layer,
    parse_drill_layer_with_nets, parse_drill_tools, split_mixed_drill_layer,
};
pub use eda::{
    OdbEdaData, OdbEdaNet, OdbEdaOutline, OdbEdaSubnet, OdbFeatureNetBinding, OdbFid, OdbFidType,
    OdbPackage, OdbPackagePin, OdbSubnetKind, parse_eda_data,
};
pub use features::{
    FeatureAttrTables, OdbFeaturesOutput, OdbSurfaceContour, SymbolTableEntry,
    orient_def_to_transform, parse_features_layer, parse_features_layer_with_nets,
    parse_features_layer_with_vfs, parse_orient_def, parse_surface_contours,
    parse_symbol_table_line,
};
pub use lzw::{LzwError, decompress_z};
pub use matrix::{
    Matrix, MatrixContext, MatrixLayer, MatrixLayerType, MatrixStep, MiscInfo, OdbUnits,
    StepHeader, StepRepeat, parse_matrix, parse_misc_info, parse_step_header,
};
pub use netlist::{
    OdbCadnetFile, OdbCadnetPoint, OdbCadnetSide, OdbZoneInfo, build_odb_logical_netlist,
    parse_cadnet_netlist, parse_odb_stackup_xml, parse_odb_zones,
};
pub use plan::{
    build_odb_staged_files, import_odb_plan, select_default_step, set_odb_plan_step, stage_odb_job,
};
pub use profile::parse_step_profile;
pub use step_repeat::{
    expand_drill_step_repeats, expand_graphic_step_repeats, resolve_flipped_matrix_layer,
    step_has_layer_features, step_repeat_instance_offset, step_repeat_transform,
};
pub use structured::{StructuredDoc, StructuredSection, parse_structured};
pub use symbols::{
    OdbHolePlating, OdbHoleSymbol, ResolvedStandardSymbol, parse_standard_symbol,
    resize_aperture_shape,
};
pub use text::{
    OdbFontCache, OdbStrokeFont, OdbStrokeLine, ParsedBarcodeRecord, ParsedTextRecord,
    TextExpandContext, builtin_standard_font, expand_dynamic_text, lower_barcode_record,
    lower_text_record, parse_barcode_record, parse_odb_font, parse_text_record,
};
pub use user_symbols::{MAX_USER_SYMBOL_DEPTH, UserSymbolResolver};
pub use vfs::OdbVfs;

/// Errors returned while opening or reading an ODB++ container.
#[derive(Debug, Error)]
pub enum OdbError {
    #[error("I/O error reading '{path}': {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("ZIP archive error: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("LZW (.Z) decompression error in '{path}': {source}")]
    Lzw {
        path: String,
        #[source]
        source: LzwError,
    },
    #[error("no ODB++ product model found (missing matrix/matrix)")]
    MissingMatrix,
    #[error("unsupported ODB++ container format: '{0}'")]
    UnsupportedContainer(String),
}

/// Parsed `matrix/stackup.xml` material entries and optional total board thickness.
#[derive(Debug, Clone, Default)]
pub struct OdbStackupXml {
    pub entries: Vec<MaterialStackupEntry>,
    pub total_thickness_nm: Option<i64>,
}

/// Opened ODB++ job with its virtual filesystem and parsed product-model metadata.
#[derive(Debug, Clone)]
pub struct OdbJob {
    pub vfs: OdbVfs,
    pub info: MiscInfo,
    pub matrix: Matrix,
    /// Parsed `steps/<step>/stephdr` keyed by lowercased step name.
    pub step_headers: BTreeMap<String, StepHeader>,
}

impl OdbJob {
    /// Open an ODB++ job from a filesystem path (unpacked directory, `.zip`, `.tgz`, `.tar.gz`, or `.tar`).
    pub fn open_path(path: &Path) -> Result<Self, OdbError> {
        let vfs = OdbVfs::from_path(path)?;
        Self::open_vfs(vfs)
    }

    /// Open an ODB++ job from an already-constructed [`OdbVfs`].
    pub fn open_vfs(vfs: OdbVfs) -> Result<Self, OdbError> {
        let info = match vfs.read_text("misc/info")? {
            Some(text) => parse_misc_info(&text),
            None => MiscInfo::default(),
        };

        let matrix_text = vfs
            .read_text("matrix/matrix")?
            .ok_or(OdbError::MissingMatrix)?;
        let matrix = parse_matrix(&matrix_text);

        let default_units = info.default_units();
        let mut step_headers = BTreeMap::new();
        for step in &matrix.steps {
            let key = step.name.to_ascii_lowercase();
            let hdr_path = format!("steps/{key}/stephdr");
            if let Some(text) = vfs.read_text(&hdr_path)? {
                step_headers.insert(key, parse_step_header(&text, default_units));
            }
        }

        Ok(Self {
            vfs,
            info,
            matrix,
            step_headers,
        })
    }

    /// Lookup the parsed `stephdr` for a step name (case-insensitive).
    pub fn step_header(&self, step_name: &str) -> Option<&StepHeader> {
        self.step_headers.get(&step_name.to_ascii_lowercase())
    }

    /// Active default units for a step (`stephdr` units if present, else `misc/info` default).
    pub fn step_default_units(&self, step_name: &str) -> OdbUnits {
        self.step_header(step_name)
            .map(|h| h.units)
            .unwrap_or_else(|| self.info.default_units())
    }

    /// Parse `steps/<step>/profile` into a [`pcb_ir::BoardProfile`].
    pub fn parse_step_profile(
        &self,
        step_name: &str,
        warnings: &mut Vec<ParseWarning>,
    ) -> Result<Option<BoardProfile>, OdbError> {
        let step_key = step_name.to_ascii_lowercase();
        let rel_path = format!("steps/{step_key}/profile");
        let Some(text) = self.vfs.read_text(&rel_path)? else {
            return Ok(None);
        };
        let default_units = self.step_default_units(step_name);
        Ok(parse_step_profile(
            &text,
            default_units,
            &rel_path,
            warnings,
        ))
    }

    /// Parse `steps/<step>/eda/data` if present in the VFS.
    pub fn parse_step_eda(&self, step_name: &str) -> Result<Option<OdbEdaData>, OdbError> {
        let step_key = step_name.to_ascii_lowercase();
        let rel_path = format!("steps/{step_key}/eda/data");
        let Some(text) = self.vfs.read_text(&rel_path)? else {
            return Ok(None);
        };
        Ok(Some(parse_eda_data(
            &text,
            self.step_default_units(step_name),
        )))
    }

    /// Parse `steps/<step>/layers/comp_+_{top,bot}/components` (or a named component layer).
    pub fn parse_step_components_layer(
        &self,
        step_name: &str,
        layer_name: &str,
        side: Side,
    ) -> Result<Option<OdbComponentsFile>, OdbError> {
        let step_key = step_name.to_ascii_lowercase();
        let layer_key = layer_name.to_ascii_lowercase();
        let rel_path = format!("steps/{step_key}/layers/{layer_key}/components");
        let Some(text) = self.vfs.read_text(&rel_path)? else {
            return Ok(None);
        };
        Ok(Some(parse_components_file(
            &text,
            side,
            self.step_default_units(step_name),
        )))
    }

    /// Parse `steps/<step>/netlists/cadnet/netlist` if present in the VFS.
    pub fn parse_step_cadnet(&self, step_name: &str) -> Result<Option<OdbCadnetFile>, OdbError> {
        let step_key = step_name.to_ascii_lowercase();
        let rel_path = format!("steps/{step_key}/netlists/cadnet/netlist");
        let Some(text) = self.vfs.read_text(&rel_path)? else {
            return Ok(None);
        };
        Ok(Some(parse_cadnet_netlist(
            &text,
            self.step_default_units(step_name),
        )))
    }

    /// Parse optional `steps/<step>/zones` metadata if present.
    pub fn parse_step_zones(&self, step_name: &str) -> Result<Vec<OdbZoneInfo>, OdbError> {
        let step_key = step_name.to_ascii_lowercase();
        let rel_path = format!("steps/{step_key}/zones");
        let Some(text) = self.vfs.read_text(&rel_path)? else {
            return Ok(Vec::new());
        };
        Ok(parse_odb_zones(&text))
    }

    /// Parse optional `matrix/stackup.xml` material stackup metadata if present.
    pub fn parse_stackup_xml(&self) -> Result<Option<OdbStackupXml>, OdbError> {
        let Some(text) = self.vfs.read_text("matrix/stackup.xml")? else {
            return Ok(None);
        };
        let (entries, total_thickness_nm) = parse_odb_stackup_xml(&text);
        if entries.is_empty() {
            Ok(None)
        } else {
            Ok(Some(OdbStackupXml {
                entries,
                total_thickness_nm,
            }))
        }
    }

    /// Parse a graphic layer's `steps/<step>/layers/<layer>/features` file (and any `STEP-REPEAT`
    /// child step instances, user-defined symbols, stroke text, and barcodes).
    pub fn parse_graphic_layer(
        &self,
        step_name: &str,
        matrix_layer: &MatrixLayer,
        layer_id: LayerId,
        interner: &mut SymbolInterner,
        meta_table: &mut MetaTable,
    ) -> Result<Option<OdbFeaturesOutput>, OdbError> {
        self.parse_graphic_layer_with_nets(
            step_name,
            matrix_layer,
            layer_id,
            None,
            interner,
            meta_table,
        )
    }

    /// Parse a graphic layer with optional per-feature (`f_num`) net/pin bindings from `eda/data`.
    pub fn parse_graphic_layer_with_nets(
        &self,
        step_name: &str,
        matrix_layer: &MatrixLayer,
        layer_id: LayerId,
        feature_nets: Option<&HashMap<u32, OdbFeatureNetBinding>>,
        interner: &mut SymbolInterner,
        meta_table: &mut MetaTable,
    ) -> Result<Option<OdbFeaturesOutput>, OdbError> {
        let step_key = step_name.to_ascii_lowercase();
        let layer_key = matrix_layer.name.to_ascii_lowercase();
        let rel_path = format!("steps/{step_key}/layers/{layer_key}/features");
        let role = matrix_layer.role.unwrap_or(LayerRole::Unknown);
        let default_units = self.step_default_units(step_name);
        let has_step_repeats = self
            .step_header(step_name)
            .is_some_and(|h| !h.step_repeats.is_empty());

        let text_opt = self.vfs.read_text(&rel_path)?;
        if text_opt.is_none() && !has_step_repeats {
            return Ok(None);
        }

        let text_ctx = TextExpandContext {
            job_name: self.info.product_model_name.as_deref(),
            step_name: Some(step_name),
            layer_name: Some(&matrix_layer.name),
        };

        let mut out = if let Some(text) = text_opt {
            parse_features_layer_with_nets(
                &text,
                layer_id,
                matrix_layer.name.clone(),
                rel_path,
                role,
                matrix_layer.polarity,
                default_units,
                Some(&self.vfs),
                &text_ctx,
                feature_nets,
                interner,
                meta_table,
            )
        } else {
            let mut layer = Layer::new(layer_id, matrix_layer.name.clone(), rel_path, role);
            layer.file_polarity = matrix_layer.polarity;
            OdbFeaturesOutput {
                layer,
                warnings: Vec::new(),
                units: default_units,
                skipped_text_count: 0,
                skipped_barcode_count: 0,
                unresolved_symbols: Vec::new(),
            }
        };

        if has_step_repeats {
            let mut draw_order = out.layer.primitives.len() as u32;
            let mut sr_unresolved: BTreeSet<String> =
                out.unresolved_symbols.iter().cloned().collect();
            let added = expand_graphic_step_repeats(
                self,
                step_name,
                matrix_layer,
                &mut out.layer,
                &mut draw_order,
                interner,
                meta_table,
                &mut out.warnings,
                &mut sr_unresolved,
            )?;
            out.unresolved_symbols = sr_unresolved.into_iter().collect();
            if added > 0 {
                out.layer.bbox = compute_layer_bbox(&out.layer);
            }
            if out.layer.primitives.is_empty() && added == 0 {
                return Ok(None);
            }
        }

        Ok(Some(out))
    }

    /// Parse a `DRILL` or `ROUT` layer (`tools` + `features`, plus any `STEP-REPEAT` children).
    pub fn parse_drill_layer(
        &self,
        step_name: &str,
        matrix_layer: &MatrixLayer,
        layer_id: LayerId,
        interner: &mut SymbolInterner,
        meta_table: &mut MetaTable,
    ) -> Result<Option<OdbDrillOutput>, OdbError> {
        self.parse_drill_layer_with_nets(
            step_name,
            matrix_layer,
            layer_id,
            None,
            interner,
            meta_table,
        )
    }

    /// Parse a `DRILL` or `ROUT` layer with optional per-feature (`f_num`) net/pin bindings.
    pub fn parse_drill_layer_with_nets(
        &self,
        step_name: &str,
        matrix_layer: &MatrixLayer,
        layer_id: LayerId,
        feature_nets: Option<&HashMap<u32, OdbFeatureNetBinding>>,
        interner: &mut SymbolInterner,
        meta_table: &mut MetaTable,
    ) -> Result<Option<OdbDrillOutput>, OdbError> {
        let step_key = step_name.to_ascii_lowercase();
        let layer_key = matrix_layer.name.to_ascii_lowercase();
        let features_path = format!("steps/{step_key}/layers/{layer_key}/features");
        let default_units = self.step_default_units(step_name);
        let role = matrix_layer.role.unwrap_or(LayerRole::Unknown);
        let has_step_repeats = self
            .step_header(step_name)
            .is_some_and(|h| !h.step_repeats.is_empty());

        let features_text_opt = self.vfs.read_text(&features_path)?;
        if features_text_opt.is_none() && !has_step_repeats {
            return Ok(None);
        }

        let mut out = if let Some(features_text) = features_text_opt {
            let tools_path = format!("steps/{step_key}/layers/{layer_key}/tools");
            let tools = self
                .vfs
                .read_text(&tools_path)?
                .map(|t| parse_drill_tools(&t, default_units));
            parse_drill_layer_with_nets(
                &features_text,
                tools.as_ref(),
                layer_id,
                matrix_layer.name.clone(),
                features_path,
                role,
                default_units,
                feature_nets,
                interner,
                meta_table,
            )
        } else {
            let layer = Layer::new(layer_id, matrix_layer.name.clone(), features_path, role);
            OdbDrillOutput {
                layer,
                warnings: Vec::new(),
                units: default_units,
                hit_count: 0,
                slot_count: 0,
                has_plated: false,
                has_non_plated: false,
                unresolved_symbols: Vec::new(),
            }
        };

        if has_step_repeats {
            let mut draw_order = out.layer.primitives.len() as u32;
            let added = expand_drill_step_repeats(
                self,
                step_name,
                matrix_layer,
                &mut out.layer,
                &mut draw_order,
                interner,
                meta_table,
                &mut out.warnings,
                &mut out.hit_count,
                &mut out.slot_count,
            )?;
            if added > 0 {
                out.layer.bbox = compute_layer_bbox(&out.layer);
                for p in &out.layer.primitives {
                    match p.kind {
                        pcb_ir::PrimitiveKind::DrillHit { plated, .. }
                        | pcb_ir::PrimitiveKind::DrillSlot { plated, .. } => {
                            if plated {
                                out.has_plated = true;
                            } else {
                                out.has_non_plated = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            if out.layer.primitives.is_empty() && added == 0 {
                return Ok(None);
            }
        }

        Ok(Some(out))
    }
}
