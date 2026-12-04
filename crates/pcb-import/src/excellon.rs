//! Excellon / XNC / `.rou` drill & rout parser plus Cadence Allegro companion parameter files.

use pcb_ir::{Layer, LayerId, LayerRole, MetaTable, ParseWarning, SymbolInterner};

use crate::ExcellonFormat;

/// Parse an Excellon/XNC/`.rou` file from raw bytes with optional explicit or companion format.
#[allow(clippy::too_many_arguments)]
pub fn parse_excellon(
    bytes: &[u8],
    layer_id: LayerId,
    name: String,
    source_filename: String,
    role: LayerRole,
    _format_override: Option<ExcellonFormat>,
    _interner: &mut SymbolInterner,
    _meta: &mut MetaTable,
    _warnings: &mut Vec<ParseWarning>,
) -> Layer {
    let _ = bytes;
    Layer::new(layer_id, name, source_filename, role)
}
