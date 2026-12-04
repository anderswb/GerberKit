//! Board-level string interning (`SymbolId`) for zero-allocation primitive metadata.

use std::collections::HashMap;
use std::num::NonZeroU32;

use serde::{Deserialize, Serialize};

/// Compact 4-byte handle into a [`SymbolInterner`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SymbolId(NonZeroU32);

impl SymbolId {
    #[inline]
    pub const fn get(self) -> u32 {
        self.0.get()
    }
}

/// Deduplicated string table storing repeated X2/X3 metadata strings (nets, refdes, MPNs, etc.).
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct SymbolInterner {
    strings: Vec<String>,
    #[serde(skip)]
    lookup: HashMap<String, SymbolId>,
}

impl SymbolInterner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Intern `s`, returning an existing [`SymbolId`] if already present.
    pub fn intern(&mut self, s: &str) -> SymbolId {
        if let Some(&id) = self.lookup.get(s) {
            return id;
        }
        let next_idx = u32::try_from(self.strings.len() + 1)
            .expect("symbol interner exceeded u32::MAX entries");
        let id = SymbolId(NonZeroU32::new(next_idx).expect("non-zero index"));
        let owned = s.to_owned();
        self.strings.push(owned.clone());
        self.lookup.insert(owned, id);
        id
    }

    /// Resolve a [`SymbolId`] back to its string slice.
    #[inline]
    pub fn resolve(&self, id: SymbolId) -> Option<&str> {
        self.strings
            .get((id.0.get() - 1) as usize)
            .map(String::as_str)
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.strings.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }

    /// Rebuild the reverse lookup index (useful after deserialization).
    pub fn rebuild_index(&mut self) {
        self.lookup.clear();
        self.lookup.reserve(self.strings.len());
        for (i, s) in self.strings.iter().enumerate() {
            let id = SymbolId(NonZeroU32::new((i + 1) as u32).expect("non-zero index"));
            self.lookup.insert(s.clone(), id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interning_deduplicates_strings() {
        let mut interner = SymbolInterner::new();
        let a = interner.intern("GND");
        let b = interner.intern("VCC_3V3");
        let a2 = interner.intern("GND");
        assert_eq!(a, a2);
        assert_ne!(a, b);
        assert_eq!(interner.resolve(a), Some("GND"));
        assert_eq!(interner.resolve(b), Some("VCC_3V3"));
        assert_eq!(interner.len(), 2);
    }
}
