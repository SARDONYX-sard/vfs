//! `KIND_HANDLE` records: a tracked handle duplicated into another process.

/// A process, told apart from later ones that reuse its id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProcessId {
    pub pid: u32,
    /// Creation time (FILETIME).
    pub created: u64,
}

/// The source field of a `KIND_HANDLE` record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HandleGrant<'a> {
    pub process: ProcessId,
    /// Handle value in `process`.
    pub handle: u64,
    /// Physical DOS path (`FLAG_REDIRECTED` only).
    pub real_path: &'a [u16],
}

/// `pid` (2 units), `created` (4), `handle` (4).
const GRANT_PREFIX: usize = 10;

impl HandleGrant<'_> {
    pub fn encode(&self, out: &mut Vec<u16>) {
        out.clear();
        let mut put = |v: u64, units: usize| {
            out.extend((0..units).map(|i| (v >> (16 * i)) as u16));
        };
        put(self.process.pid.into(), 2);
        put(self.process.created, 4);
        put(self.handle, 4);
        out.extend_from_slice(self.real_path);
    }

    pub fn decode(source: &[u16]) -> Option<HandleGrant<'_>> {
        let (prefix, real_path) = source.split_at_checked(GRANT_PREFIX)?;
        let get = |r: std::ops::Range<usize>| {
            prefix[r.clone()]
                .iter()
                .enumerate()
                .fold(0u64, |v, (i, &u)| v | u64::from(u) << (16 * i))
        };
        Some(HandleGrant {
            process: ProcessId {
                pid: get(0..2) as u32,
                created: get(2..6),
            },
            handle: get(6..10),
            real_path,
        })
    }
}
