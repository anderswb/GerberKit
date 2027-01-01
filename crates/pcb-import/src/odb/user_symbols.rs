//! Recursive ODB++ user-defined symbol parser (`symbols/<name>/features`).
//!
//! Parses custom user-defined symbols into [`pcb_ir::BlockDef`]s stored on the target
//! [`pcb_ir::Layer`] and instantiated via [`pcb_ir::PrimitiveKind::BlockInstance`],
//! with full support for nested user symbols, cycle detection, and depth guarding.

use std::collections::{BTreeSet, HashMap, HashSet};

use pcb_geom::compute_primitives_bbox;
use pcb_ir::{
    BlockDef, BlockId, Layer, MetaTable, ParseWarning, SymbolInterner, WarningCategory,
    WarningSeverity,
};

use super::features::parse_features_into_primitives;
use super::matrix::OdbUnits;
use super::text::{OdbFontCache, TextExpandContext};
use super::vfs::OdbVfs;

/// Maximum recursion depth when resolving nested ODB++ user-defined symbols.
pub const MAX_USER_SYMBOL_DEPTH: usize = 16;

/// On-demand recursive resolver for `symbols/<name>/features` within an [`OdbVfs`].
pub struct UserSymbolResolver<'a> {
    vfs: &'a OdbVfs,
    default_units: OdbUnits,
    cache: HashMap<String, Option<BlockId>>,
    visiting: HashSet<String>,
    depth: usize,
}

impl<'a> UserSymbolResolver<'a> {
    pub fn new(vfs: &'a OdbVfs, default_units: OdbUnits) -> Self {
        Self {
            vfs,
            default_units,
            cache: HashMap::new(),
            visiting: HashSet::new(),
            depth: 0,
        }
    }

    /// Resolve a user-defined symbol by name, recursively parsing `symbols/<name>/features`
    /// into a [`BlockDef`] appended to `target_layer.blocks`.
    ///
    /// Returns `None` if the symbol does not exist in `vfs` or if a cycle / depth limit is hit.
    #[allow(clippy::too_many_arguments)]
    pub fn resolve(
        &mut self,
        sym_name: &str,
        target_layer: &mut Layer,
        font_cache: &mut OdbFontCache<'_>,
        text_ctx: &TextExpandContext<'_>,
        interner: &mut SymbolInterner,
        meta_table: &mut MetaTable,
        warnings: &mut Vec<ParseWarning>,
        unresolved: &mut BTreeSet<String>,
    ) -> Option<BlockId> {
        let key = sym_name.trim().to_ascii_lowercase();
        if key.is_empty() {
            return None;
        }

        if let Some(&cached) = self.cache.get(&key) {
            return cached;
        }

        let rel_path = format!("symbols/{key}/features");

        if self.visiting.contains(&key) {
            warnings.push(ParseWarning {
                file: rel_path,
                line: None,
                severity: WarningSeverity::Warning,
                category: WarningCategory::Syntax,
                message: format!(
                    "Cyclic ODB++ user-defined symbol reference detected for '{sym_name}'; skipped recursive instance"
                ),
                location_nm: None,
            });
            return None;
        }

        if self.depth >= MAX_USER_SYMBOL_DEPTH {
            warnings.push(ParseWarning {
                file: rel_path,
                line: None,
                severity: WarningSeverity::Warning,
                category: WarningCategory::Syntax,
                message: format!(
                    "ODB++ user-defined symbol nesting depth exceeded ({MAX_USER_SYMBOL_DEPTH}) at '{sym_name}'"
                ),
                location_nm: None,
            });
            return None;
        }

        let text = match self.vfs.read_text(&rel_path) {
            Ok(Some(t)) => t,
            Ok(None) => {
                self.cache.insert(key, None);
                return None;
            }
            Err(err) => {
                warnings.push(ParseWarning {
                    file: rel_path,
                    line: None,
                    severity: WarningSeverity::Warning,
                    category: WarningCategory::Syntax,
                    message: format!("Failed to read ODB++ user symbol '{sym_name}': {err}"),
                    location_nm: None,
                });
                self.cache.insert(key, None);
                return None;
            }
        };

        self.visiting.insert(key.clone());
        self.depth += 1;

        let mut sym_primitives = Vec::new();
        let mut draw_order = 0u32;
        let mut skipped_text = 0usize;
        let mut skipped_barcode = 0usize;

        parse_features_into_primitives(
            &text,
            &rel_path,
            self.default_units,
            target_layer,
            &mut sym_primitives,
            &mut draw_order,
            Some(self),
            font_cache,
            text_ctx,
            interner,
            meta_table,
            warnings,
            unresolved,
            &mut skipped_text,
            &mut skipped_barcode,
        );

        self.depth -= 1;
        self.visiting.remove(&key);

        let bbox = compute_primitives_bbox(&sym_primitives, target_layer);
        let block_id = BlockId(target_layer.blocks.len() as u32);
        target_layer.blocks.push(BlockDef {
            id: block_id,
            d_code: None,
            primitives: sym_primitives,
            bbox,
        });

        self.cache.insert(key, Some(block_id));
        Some(block_id)
    }
}

/// Derive a fallback stroke width (in nm) if a user-defined symbol is referenced by an `L`/`A` record.
pub fn block_stroke_width_nm(layer: &Layer, block_id: BlockId) -> Option<i64> {
    let block = layer.blocks.get(block_id.0 as usize)?;
    let bb = block.bbox?;
    let w = bb.width().min(bb.height());
    (w > 0).then_some(w.min(i128::from(i64::MAX)) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::odb::features::parse_features_layer_with_vfs;
    use pcb_ir::{
        CopperSide, FilePolarity, LayerId, LayerRole, MM_NM, PointNm, Polarity, PrimitiveKind,
    };

    #[test]
    fn resolves_recursive_user_symbols_into_block_defs() {
        let vfs = OdbVfs::from_entries(vec![
            (
                "matrix/matrix".into(),
                b"STEP {\nCOL=1\nNAME=pcb\n}\n".to_vec(),
            ),
            (
                "symbols/inner_pad/features".into(),
                b"UNITS=MM\n$0 r500\nP 0 0 0 P 0 0\n".to_vec(),
            ),
            (
                "symbols/outer_fid/features".into(),
                b"UNITS=MM\n$0 inner_pad\n$1 r100\nP 1 0 0 P 0 0\nL -1 0 1 0 1 P 0\n".to_vec(),
            ),
        ])
        .unwrap();

        let layer_features = "\
UNITS=MM
$0 outer_fid
P 10 20 0 P 0 0
P 30 40 0 N 0 1
";
        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let out = parse_features_layer_with_vfs(
            layer_features,
            LayerId(0),
            "top".into(),
            "steps/pcb/layers/top/features".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
            FilePolarity::Positive,
            OdbUnits::Mm,
            Some(&vfs),
            &TextExpandContext::default(),
            &mut interner,
            &mut meta,
        );

        assert!(
            out.unresolved_symbols.is_empty(),
            "expected all user symbols resolved, got {:?}",
            out.unresolved_symbols
        );
        // 2 BlockDefs: inner_pad and outer_fid
        assert_eq!(out.layer.blocks.len(), 2);
        // 2 top-level BlockInstance primitives
        assert_eq!(out.layer.primitives.len(), 2);
        match &out.layer.primitives[0].kind {
            PrimitiveKind::BlockInstance {
                offset,
                invert_polarity,
                ..
            } => {
                assert_eq!(*offset, PointNm::new(10 * MM_NM, 20 * MM_NM));
                assert!(!*invert_polarity);
            }
            other => panic!("expected BlockInstance, got {other:?}"),
        }
        match &out.layer.primitives[1].kind {
            PrimitiveKind::BlockInstance {
                offset,
                invert_polarity,
                transform,
                ..
            } => {
                assert_eq!(*offset, PointNm::new(30 * MM_NM, 40 * MM_NM));
                assert!(*invert_polarity, "clear pad should invert block polarity");
                assert_eq!(transform.rotation_udeg, 270_000_000);
            }
            other => panic!("expected BlockInstance, got {other:?}"),
        }
        assert_eq!(out.layer.primitives[1].polarity, Polarity::Clear);
        assert!(out.layer.bbox.is_some());
    }

    #[test]
    fn guards_against_cyclic_user_symbol_references() {
        let vfs = OdbVfs::from_entries(vec![
            (
                "matrix/matrix".into(),
                b"STEP {\nCOL=1\nNAME=pcb\n}\n".to_vec(),
            ),
            (
                "symbols/sym_a/features".into(),
                b"UNITS=MM\n$0 sym_b\n$1 r200\nP 0 0 1 P 0 0\nP 1 0 0 P 0 0\n".to_vec(),
            ),
            (
                "symbols/sym_b/features".into(),
                b"UNITS=MM\n$0 sym_a\nP 2 0 0 P 0 0\n".to_vec(),
            ),
        ])
        .unwrap();

        let layer_features = "UNITS=MM\n$0 sym_a\nP 0 0 0 P 0 0\n";
        let mut interner = SymbolInterner::new();
        let mut meta = MetaTable::new();
        let out = parse_features_layer_with_vfs(
            layer_features,
            LayerId(0),
            "top".into(),
            "steps/pcb/layers/top/features".into(),
            LayerRole::Copper {
                index: 1,
                side: CopperSide::Top,
                kind: None,
            },
            FilePolarity::Positive,
            OdbUnits::Mm,
            Some(&vfs),
            &TextExpandContext::default(),
            &mut interner,
            &mut meta,
        );

        // Must terminate cleanly, emit a cycle warning, and still produce the non-cyclic pad inside sym_a
        assert!(
            out.warnings
                .iter()
                .any(|w| w.message.contains("Cyclic ODB++ user-defined symbol")),
            "expected cycle warning, got {:?}",
            out.warnings
        );
        assert_eq!(out.layer.primitives.len(), 1);
    }
}
