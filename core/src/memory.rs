//! State of the internal RAM, measured against the target in `docs/plan.md`.

use std::fmt;

/// Must stay free at all times in continuous operation.
pub const TARGET_FREE: usize = 40 * 1024;
/// Must stay available in one piece.
pub const TARGET_LARGEST_BLOCK: usize = 16 * 1024;

/// Internal RAM in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryReport {
    pub free: usize,
    /// Lowest value of `free` since startup
    pub lowest_free: usize,
    pub largest_block: usize,
}

impl MemoryReport {
    pub fn meets_target(&self) -> bool {
        self.lowest_free >= TARGET_FREE && self.largest_block >= TARGET_LARGEST_BLOCK
    }
}

impl fmt::Display for MemoryReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "internal RAM: {} KB free, {} KB at the lowest, largest block {} KB",
            self.free / 1024,
            self.lowest_free / 1024,
            self.largest_block / 1024
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_needs_both_free_ram_and_a_large_block() {
        let ok = MemoryReport {
            free: 50 * 1024,
            lowest_free: TARGET_FREE,
            largest_block: TARGET_LARGEST_BLOCK,
        };
        assert!(ok.meets_target());
        assert!(!MemoryReport {
            lowest_free: TARGET_FREE - 1,
            ..ok
        }
        .meets_target());
        assert!(!MemoryReport {
            largest_block: TARGET_LARGEST_BLOCK - 1,
            ..ok
        }
        .meets_target());
    }
}
