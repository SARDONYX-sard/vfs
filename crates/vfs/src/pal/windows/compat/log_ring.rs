// SPDX-License-Identifier: GPL-3.0-or-later
//
// Written with reference to usvfs (https://github.com/ModOrganizer2/usvfs):
// - src/shared/shmlogger.h
// - src/shared/shmlogger.cpp

//! Log ring `Local\\vfs_log`: lock-free bounded MPMC queue (Vyukov) that
//! carries log lines from every hooked process to `usvfsGetLogMessages`.
//! Only built with the `log` feature.

use std::cell::UnsafeCell;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use crate::pal::windows::sys::shm::Mapping;

const LOG_SLOTS: usize = 1024;
const LOG_TEXT: usize = 500;
pub const LOG_NAME: &str = "Local\\vfs_log";

#[repr(C)]
struct LogSlot {
    seq: AtomicU64,
    len: AtomicU32,
    /// Owned by whoever won the slot per the sequence protocol.
    text: UnsafeCell<[u8; LOG_TEXT]>,
}

#[repr(C)]
struct LogHeader {
    magic: AtomicU64,
    enqueue: AtomicU64,
    _pad0: [u64; 6],
    dequeue: AtomicU64,
    _pad1: [u64; 7],
}

const LOG_SIZE: usize = size_of::<LogHeader>() + LOG_SLOTS * size_of::<LogSlot>();
const LOG_MAGIC: u64 = u64::from_le_bytes(*b"VFSLOG01");

pub struct LogRing {
    map: Mapping,
}

impl LogRing {
    pub fn open_or_create() -> Option<LogRing> {
        let map = Mapping::create(LOG_NAME, LOG_SIZE).ok()?;
        let r = LogRing { map };
        let h = r.header();
        if h.magic
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            for (i, s) in r.slots().iter().enumerate() {
                s.seq.store(i as u64, Ordering::Relaxed);
            }
            h.magic.store(LOG_MAGIC, Ordering::Release);
        } else {
            while h.magic.load(Ordering::Acquire) != LOG_MAGIC {
                std::hint::spin_loop();
            }
        }
        Some(r)
    }

    fn header(&self) -> &LogHeader {
        // SAFETY: mapping is LOG_SIZE bytes; all fields atomic.
        unsafe { &*(self.map.as_ptr() as *const LogHeader) }
    }

    fn slots(&self) -> &[LogSlot] {
        // SAFETY: slots follow the header within LOG_SIZE; text bytes are
        // only accessed by the slot owner per the sequence protocol.
        unsafe {
            std::slice::from_raw_parts(
                self.map.as_ptr().add(size_of::<LogHeader>()) as *const LogSlot,
                LOG_SLOTS,
            )
        }
    }

    /// Non-blocking push; drops the message when the ring is full.
    pub fn push(&self, msg: &[u8]) {
        let h = self.header();
        let slots = self.slots();
        let mut pos = h.enqueue.load(Ordering::Relaxed);
        loop {
            let slot = &slots[pos as usize % LOG_SLOTS];
            let seq = slot.seq.load(Ordering::Acquire);
            let diff = seq as i64 - pos as i64;
            if diff == 0 {
                match h.enqueue.compare_exchange_weak(
                    pos,
                    pos + 1,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        let n = msg.len().min(LOG_TEXT);
                        // SAFETY: winning the CAS gives this thread exclusive
                        // ownership of the slot until `seq` is published.
                        unsafe {
                            std::ptr::copy_nonoverlapping(
                                msg.as_ptr(),
                                slot.text.get().cast::<u8>(),
                                n,
                            );
                        }
                        slot.len.store(n as u32, Ordering::Relaxed);
                        slot.seq.store(pos + 1, Ordering::Release);
                        return;
                    }
                    Err(p) => pos = p,
                }
            } else if diff < 0 {
                return; // full
            } else {
                pos = h.enqueue.load(Ordering::Relaxed);
            }
        }
    }

    /// Pop one message into `buf`.
    pub fn pop(&self, buf: &mut Vec<u8>) -> bool {
        let h = self.header();
        let slots = self.slots();
        let mut pos = h.dequeue.load(Ordering::Relaxed);
        loop {
            let slot = &slots[pos as usize % LOG_SLOTS];
            let seq = slot.seq.load(Ordering::Acquire);
            let diff = seq as i64 - (pos + 1) as i64;
            if diff == 0 {
                match h.dequeue.compare_exchange_weak(
                    pos,
                    pos + 1,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => {
                        let n = slot.len.load(Ordering::Relaxed) as usize;
                        buf.clear();
                        // SAFETY: as in push, the CAS made us the slot owner.
                        let text = unsafe { &*slot.text.get() };
                        buf.extend_from_slice(&text[..n.min(LOG_TEXT)]);
                        slot.seq.store(pos + LOG_SLOTS as u64, Ordering::Release);
                        return true;
                    }
                    Err(p) => pos = p,
                }
            } else if diff < 0 {
                return false; // empty
            } else {
                pos = h.dequeue.load(Ordering::Relaxed);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_ring_roundtrip() {
        let ring = LogRing::open_or_create().unwrap();
        let mut buf = Vec::new();
        while ring.pop(&mut buf) {}
        ring.push(b"hello");
        ring.push(b"world");
        assert!(ring.pop(&mut buf));
        assert_eq!(buf, b"hello");
        assert!(ring.pop(&mut buf));
        assert_eq!(buf, b"world");
        assert!(!ring.pop(&mut buf));
    }
}
