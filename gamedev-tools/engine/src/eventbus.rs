//! Event queues: frame double-buffer, lock-free SPSC ring (safe Rust, atomic
//! slots), and std mpsc channels — with ordering and loss accounting.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::*};
use std::sync::mpsc;

pub const KINDS: usize = 8;
const SEQ_MASK: u64 = (1 << 48) - 1;

/// Event = 16-bit kind | 48-bit sequence number, packed in one u64.
#[inline]
pub fn pack(kind: u16, seq: u64) -> u64 {
    ((kind as u64) << 48) | (seq & SEQ_MASK)
}
#[inline]
pub fn kind_of(e: u64) -> usize {
    (e >> 48) as usize
}
#[inline]
pub fn seq_of(e: u64) -> u64 {
    e & SEQ_MASK
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct RunStats {
    pub received: u64,
    pub dropped: u64,
    pub order_errors: u64,
    pub per_kind: [u64; KINDS],
}

impl RunStats {
    #[inline]
    fn on_event(&mut self, e: u64, expect: &mut u64, gaps_ok: bool) {
        let s = seq_of(e);
        let in_order = if gaps_ok { s >= *expect } else { s == *expect };
        self.order_errors += (!in_order) as u64;
        *expect = s + 1;
        self.received += 1;
        self.per_kind[kind_of(e) % KINDS] += 1;
    }
}

/// Frame-style double buffer: systems emit into `back` during frame N,
/// handlers drain `front` in frame N+1. No locking, no per-event allocation.
#[derive(Default)]
pub struct DoubleBuffer {
    front: Vec<u64>,
    back: Vec<u64>,
}

impl DoubleBuffer {
    pub fn with_capacity(n: usize) -> Self {
        DoubleBuffer {
            front: Vec::with_capacity(n),
            back: Vec::with_capacity(n),
        }
    }
    #[inline]
    pub fn emit(&mut self, e: u64) {
        self.back.push(e);
    }
    pub fn swap(&mut self) {
        std::mem::swap(&mut self.front, &mut self.back);
        self.back.clear();
    }
    pub fn front(&self) -> &[u64] {
        &self.front
    }
}

/// Emits `n` events across `frames` frames and dispatches them one frame late.
pub fn run_double_buffer(db: &mut DoubleBuffer, n: u64, frames: u64) -> RunStats {
    let mut st = RunStats::default();
    let mut expect = 0;
    let per = n.div_ceil(frames.max(1));
    let mut seq = 0;
    while seq < n || !db.back.is_empty() {
        let end = (seq + per).min(n);
        while seq < end {
            db.emit(pack((seq % KINDS as u64) as u16, seq));
            seq += 1;
        }
        db.swap();
        for &e in db.front() {
            st.on_event(e, &mut expect, false);
        }
    }
    st
}

#[repr(align(64))]
struct Padded(AtomicUsize);

/// Bounded single-producer/single-consumer ring of atomic u64 slots.
pub struct SpscRing {
    slots: Box<[AtomicU64]>,
    mask: usize,
    head: Padded,
    tail: Padded,
}

impl SpscRing {
    pub fn new(cap_pow2: usize) -> Self {
        let cap = cap_pow2.next_power_of_two().max(2);
        SpscRing {
            slots: (0..cap).map(|_| AtomicU64::new(0)).collect(),
            mask: cap - 1,
            head: Padded(AtomicUsize::new(0)),
            tail: Padded(AtomicUsize::new(0)),
        }
    }
    pub fn capacity(&self) -> usize {
        self.mask + 1
    }
    /// Exclusive borrow guarantees exactly one producer and one consumer.
    pub fn split(&mut self) -> (Producer<'_>, Consumer<'_>) {
        let h = self.head.0.load(Relaxed);
        self.tail.0.store(h, Relaxed);
        let r = &*self;
        (
            Producer {
                r,
                tail: h,
                head_cache: h,
            },
            Consumer {
                r,
                head: h,
                tail_cache: h,
            },
        )
    }
}

pub struct Producer<'a> {
    r: &'a SpscRing,
    tail: usize,
    head_cache: usize,
}

/// The producer publishes its tail every `PUBLISH_EVERY` pushes (and whenever
/// the ring looks full), cutting cache-line ping-pong with the consumer.
const PUBLISH_EVERY: usize = 32; // power of two

impl Producer<'_> {
    #[inline]
    pub fn try_push(&mut self, v: u64) -> bool {
        let cap = self.r.mask + 1;
        if self.tail.wrapping_sub(self.head_cache) == cap {
            self.flush();
            self.head_cache = self.r.head.0.load(Acquire);
            if self.tail.wrapping_sub(self.head_cache) == cap {
                return false;
            }
        }
        self.r.slots[self.tail & self.r.mask].store(v, Relaxed);
        self.tail = self.tail.wrapping_add(1);
        if self.tail & (PUBLISH_EVERY - 1) == 0 {
            self.flush();
        }
        true
    }
    /// Makes every pushed event visible to the consumer.
    #[inline]
    pub fn flush(&self) {
        self.r.tail.0.store(self.tail, Release);
    }
}

impl Drop for Producer<'_> {
    fn drop(&mut self) {
        self.flush();
    }
}

pub struct Consumer<'a> {
    r: &'a SpscRing,
    head: usize,
    tail_cache: usize,
}

impl Consumer<'_> {
    /// Drains everything currently visible, publishing the head once per batch.
    #[inline]
    pub fn pop_batch<F: FnMut(u64)>(&mut self, mut f: F) -> usize {
        if self.head == self.tail_cache {
            self.tail_cache = self.r.tail.0.load(Acquire);
            if self.head == self.tail_cache {
                return 0;
            }
        }
        let n = self.tail_cache.wrapping_sub(self.head);
        for k in 0..n {
            f(self.r.slots[self.head.wrapping_add(k) & self.r.mask].load(Relaxed));
        }
        self.head = self.tail_cache;
        self.r.head.0.store(self.head, Release);
        n
    }
}

#[inline]
fn backoff(spins: &mut u32) {
    *spins += 1;
    if *spins > 64 {
        std::thread::yield_now();
    } else {
        std::hint::spin_loop();
    }
}

/// Producer thread sends `n` events; the calling thread consumes. With
/// `drop_on_full`, a full ring drops events (counted) instead of waiting.
pub fn run_ring(ring: &mut SpscRing, n: u64, drop_on_full: bool) -> RunStats {
    let (mut p, mut c) = ring.split();
    let done = AtomicBool::new(false);
    std::thread::scope(|s| {
        let done = &done;
        let prod = s.spawn(move || {
            let mut dropped = 0u64;
            for seq in 0..n {
                let e = pack((seq % KINDS as u64) as u16, seq);
                let mut spins = 0;
                while !p.try_push(e) {
                    if drop_on_full {
                        dropped += 1;
                        break;
                    }
                    backoff(&mut spins);
                }
            }
            p.flush();
            done.store(true, Release);
            dropped
        });
        let mut st = RunStats::default();
        let mut expect = 0;
        let mut spins = 0;
        loop {
            let finished = done.load(Acquire);
            let got = c.pop_batch(|e| st.on_event(e, &mut expect, drop_on_full));
            if got == 0 {
                if finished {
                    break;
                }
                backoff(&mut spins);
            } else {
                spins = 0;
            }
        }
        st.dropped = prod.join().expect("producer");
        st
    })
}

/// Same protocol over std channels: bounded `sync_channel(cap)` or unbounded `channel()`.
pub fn run_mpsc(n: u64, bound: Option<usize>) -> RunStats {
    std::thread::scope(|s| {
        let rx = match bound {
            Some(cap) => {
                let (tx, rx) = mpsc::sync_channel::<u64>(cap);
                s.spawn(move || {
                    for seq in 0..n {
                        tx.send(pack((seq % KINDS as u64) as u16, seq))
                            .expect("send");
                    }
                });
                rx
            }
            None => {
                let (tx, rx) = mpsc::channel::<u64>();
                s.spawn(move || {
                    for seq in 0..n {
                        tx.send(pack((seq % KINDS as u64) as u16, seq))
                            .expect("send");
                    }
                });
                rx
            }
        };
        let mut st = RunStats::default();
        let mut expect = 0;
        for e in rx.iter() {
            st.on_event(e, &mut expect, false);
        }
        st
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lossless(st: &RunStats, n: u64) {
        assert_eq!(st.received, n);
        assert_eq!(st.dropped, 0);
        assert_eq!(st.order_errors, 0);
        assert_eq!(st.per_kind.iter().sum::<u64>(), n);
    }

    #[test]
    fn all_queues_deliver_in_order_without_loss() {
        let n = 200_000;
        lossless(&run_ring(&mut SpscRing::new(1024), n, false), n);
        lossless(&run_ring(&mut SpscRing::new(2), n, false), n);
        lossless(&run_mpsc(n, Some(256)), n);
        lossless(&run_mpsc(n, None), n);
        lossless(
            &run_double_buffer(&mut DoubleBuffer::with_capacity(1000), n, 333),
            n,
        );
    }

    #[test]
    fn drop_mode_accounts_for_every_event() {
        let n = 300_000;
        let st = run_ring(&mut SpscRing::new(4), n, true);
        assert_eq!(st.received + st.dropped, n, "nothing silently lost");
        assert_eq!(st.order_errors, 0, "survivors stay ordered");
    }

    #[test]
    fn ring_single_thread_semantics() {
        let mut r = SpscRing::new(4);
        let (mut p, mut c) = r.split();
        for i in 0..4 {
            assert!(p.try_push(i));
        }
        assert!(!p.try_push(99), "full");
        p.flush();
        let mut got = Vec::new();
        assert_eq!(c.pop_batch(|e| got.push(e)), 4);
        assert_eq!(got, vec![0, 1, 2, 3]);
        assert!(p.try_push(7));
        assert_eq!(c.pop_batch(|e| got.push(e)), 0, "unpublished until flush");
        p.flush();
        assert_eq!(c.pop_batch(|e| got.push(e)), 1);
        assert_eq!(got[4], 7);
        assert_eq!(pack(3, 42), (3u64 << 48) | 42);
        assert_eq!((kind_of(pack(3, 42)), seq_of(pack(3, 42))), (3, 42));
    }
}
