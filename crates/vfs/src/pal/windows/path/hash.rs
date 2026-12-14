//! Hashing of folded paths: seedless and deterministic, so every process
//! computes the same values for the shared snapshot.

const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// Deterministic hash of an already folded key. Stable across processes and
/// builds (it is persisted inside shared snapshots).
#[inline]
pub fn hash_folded(folded: &[u16]) -> u64 {
    let mut h = PathHasher::new();
    h.update(folded);
    h.finish()
}

/// Incremental form of [`hash_folded`]: `update(a); update(b)` hashes the
/// concatenation `a ++ b`. Lets the snapshot builder hash every node from its
/// parent's state, and lets the hooks hash all ancestors in one pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PathHasher(u64);

impl PathHasher {
    #[inline]
    pub const fn new() -> Self {
        PathHasher(FNV_OFFSET)
    }

    #[inline]
    pub fn update(&mut self, folded: &[u16]) {
        for &u in folded {
            self.push(u);
        }
    }

    #[inline]
    pub fn push(&mut self, u: u16) {
        self.0 ^= u as u64;
        self.0 = self.0.wrapping_mul(FNV_PRIME);
    }

    #[inline]
    pub fn finish(&self) -> u64 {
        fmix64(self.0)
    }
}

impl Default for PathHasher {
    fn default() -> Self {
        Self::new()
    }
}

#[inline]
fn fmix64(mut k: u64) -> u64 {
    k ^= k >> 33;
    k = k.wrapping_mul(0xff51_afd7_ed55_8ccd);
    k ^= k >> 33;
    k = k.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    k ^= k >> 33;
    k
}
