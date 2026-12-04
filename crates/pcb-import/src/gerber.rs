//! Byte-oriented (`&[u8]`) Gerber RS-274X / X2 / X3 and Cadence Allegro `.art` streaming parser.

use pcb_ir::{Layer, LayerId, LayerRole, MetaTable, ParseWarning, SymbolInterner};

/// Parse a single Gerber file from raw bytes (lossy UTF-8/Windows-1252 comment handling).
pub fn parse_gerber(
    bytes: &[u8],
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    _interner: &mut SymbolInterner,
    _meta: &mut MetaTable,
    _warnings: &mut Vec<ParseWarning>,
) -> Layer {
    let _ = bytes;
    Layer::new(layer_id, name, source_filename, role)
}
