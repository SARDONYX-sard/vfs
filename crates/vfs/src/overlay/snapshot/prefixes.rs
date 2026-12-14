//! Tiny inline vector of `(prefix_end, hash)` used by [`super::Snapshot::deepest`].

#[derive(Default)]
pub struct Prefixes {
    inline: [(usize, u64); 32],
    len: usize,
    spill: Vec<(usize, u64)>,
}

impl Prefixes {
    pub fn push(&mut self, end: usize, hash: u64) {
        if self.len < self.inline.len() {
            self.inline[self.len] = (end, hash);
            self.len += 1;
        } else {
            if self.spill.is_empty() {
                self.spill.extend_from_slice(&self.inline);
            }
            self.spill.push((end, hash));
        }
    }

    pub fn iter(&self) -> std::slice::Iter<'_, (usize, u64)> {
        if self.spill.is_empty() {
            self.inline[..self.len].iter()
        } else {
            self.spill.iter()
        }
    }
}
