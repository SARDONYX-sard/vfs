//! [`SnapshotBlob`]: the serialised snapshot, owned and 8-byte aligned.

/// An 8-byte aligned, owned snapshot.
#[derive(Clone)]
pub struct SnapshotBlob {
    words: Vec<u64>,
    len: usize,
}

impl std::fmt::Debug for SnapshotBlob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnapshotBlob")
            .field("len", &self.len)
            .finish()
    }
}

impl SnapshotBlob {
    pub(super) fn zeroed(len: usize) -> Self {
        SnapshotBlob {
            words: vec![0u64; len.div_ceil(8)],
            len,
        }
    }

    pub(super) fn write(&mut self, off: usize, bytes: &[u8]) {
        self.bytes_mut()[off..off + bytes.len()].copy_from_slice(bytes);
    }

    fn bytes_mut(&mut self) -> &mut [u8] {
        &mut bytemuck::cast_slice_mut::<u64, u8>(&mut self.words)[..self.len]
    }

    pub fn as_bytes(&self) -> &[u8] {
        &bytemuck::cast_slice::<u64, u8>(&self.words)[..self.len]
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}
