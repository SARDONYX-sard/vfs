//! [`SnapshotBlob`]: the serialised snapshot, owned and 8-byte aligned.

// Some 32-bit ABIs only align u64 to four bytes.
#[repr(C, align(8))]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Word(u64);

/// An 8-byte aligned, owned snapshot.
#[derive(Clone)]
pub struct SnapshotBlob {
    words: Vec<Word>,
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
            words: vec![Word(0); len.div_ceil(8)],
            len,
        }
    }

    pub(super) fn write(&mut self, off: usize, bytes: &[u8]) {
        self.bytes_mut()[off..off + bytes.len()].copy_from_slice(bytes);
    }

    fn bytes_mut(&mut self) -> &mut [u8] {
        &mut bytemuck::cast_slice_mut::<Word, u8>(&mut self.words)[..self.len]
    }

    pub fn as_bytes(&self) -> &[u8] {
        &bytemuck::cast_slice::<Word, u8>(&self.words)[..self.len]
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}
