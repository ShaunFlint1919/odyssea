//! Allocation strategies for fixed-type game objects: bump arena, free-list
//! pool, generational slab, and the `Vec<Box<T>>` baseline.

use crate::common::Rng;

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Particle {
    pub pos: [f32; 4],
    pub vel: [f32; 4],
    pub life: f32,
    pub id: u32,
}

impl Particle {
    #[inline]
    pub fn new(id: u32) -> Self {
        let f = id as f32;
        Particle {
            pos: [f, f + 1.0, f + 2.0, 1.0],
            vel: [0.5, -0.5, 0.25, 0.0],
            life: (id % 97) as f32,
            id,
        }
    }
}

/// Typed bump arena: O(1) alloc, no individual free, O(1) reset.
pub struct Arena<T> {
    buf: Vec<T>,
}

impl<T> Arena<T> {
    pub fn with_capacity(n: usize) -> Self {
        Arena {
            buf: Vec::with_capacity(n),
        }
    }
    /// Returns None instead of growing (an arena never reallocates).
    #[inline]
    pub fn alloc(&mut self, v: T) -> Option<u32> {
        if self.buf.len() == self.buf.capacity() {
            return None;
        }
        self.buf.push(v);
        Some(self.buf.len() as u32 - 1)
    }
    #[inline]
    pub fn get(&self, i: u32) -> &T {
        &self.buf[i as usize]
    }
    pub fn reset(&mut self) {
        self.buf.clear();
    }
    pub fn len(&self) -> usize {
        self.buf.len()
    }
    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }
    pub fn as_slice(&self) -> &[T] {
        &self.buf
    }
}

const END: u32 = u32::MAX;

/// Fixed-capacity pool with an intrusive LIFO free list (indices, not pointers).
pub struct Pool<T> {
    slots: Vec<T>,
    next: Vec<u32>,
    live: Vec<bool>,
    head: u32,
    count: usize,
}

impl<T: Copy + Default> Pool<T> {
    pub fn new(cap: usize) -> Self {
        Pool {
            slots: vec![T::default(); cap],
            next: (1..=cap as u32)
                .map(|i| if i as usize == cap { END } else { i })
                .collect(),
            live: vec![false; cap],
            head: if cap == 0 { END } else { 0 },
            count: 0,
        }
    }
    #[inline]
    pub fn alloc(&mut self, v: T) -> Option<u32> {
        let i = self.head;
        if i == END {
            return None;
        }
        self.head = self.next[i as usize];
        self.slots[i as usize] = v;
        self.live[i as usize] = true;
        self.count += 1;
        Some(i)
    }
    #[inline]
    pub fn free(&mut self, i: u32) -> bool {
        if !self.live[i as usize] {
            return false; // double free detected
        }
        self.live[i as usize] = false;
        self.next[i as usize] = self.head;
        self.head = i;
        self.count -= 1;
        true
    }
    #[inline]
    pub fn get(&self, i: u32) -> Option<&T> {
        self.live[i as usize].then(|| &self.slots[i as usize])
    }
    pub fn len(&self) -> usize {
        self.count
    }
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.slots
            .iter()
            .zip(&self.live)
            .filter_map(|(s, &l)| l.then_some(s))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Handle {
    pub idx: u32,
    pub gen: u32,
}

/// Slab with generational handles: stale handles are detected, never aliased.
/// Generation is odd while the slot is occupied, even while free.
pub struct Slab<T> {
    data: Vec<T>,
    gen: Vec<u32>,
    free: Vec<u32>,
}

impl<T: Copy + Default> Slab<T> {
    pub fn new(cap: usize) -> Self {
        Slab {
            data: vec![T::default(); cap],
            gen: vec![0; cap],
            free: (0..cap as u32).rev().collect(),
        }
    }
    #[inline]
    pub fn insert(&mut self, v: T) -> Option<Handle> {
        let idx = self.free.pop()?;
        let g = &mut self.gen[idx as usize];
        *g = g.wrapping_add(1);
        self.data[idx as usize] = v;
        Some(Handle { idx, gen: *g })
    }
    #[inline]
    pub fn get(&self, h: Handle) -> Option<&T> {
        (self.gen.get(h.idx as usize) == Some(&h.gen) && h.gen & 1 == 1)
            .then(|| &self.data[h.idx as usize])
    }
    #[inline]
    pub fn remove(&mut self, h: Handle) -> Option<T> {
        self.get(h)?;
        self.gen[h.idx as usize] = h.gen.wrapping_add(1);
        self.free.push(h.idx);
        Some(self.data[h.idx as usize])
    }
    pub fn len(&self) -> usize {
        self.data.len() - self.free.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        self.data
            .iter()
            .zip(&self.gen)
            .filter_map(|(d, &g)| (g & 1 == 1).then_some(d))
    }
}

/// Precomputed churn script: `ops` victim positions into a live-handle table of size `n`.
pub fn churn_script(n: usize, ops: usize, seed: u64) -> Vec<u32> {
    let mut r = Rng::new(seed);
    (0..ops).map(|_| r.below(n as u32)).collect()
}

/// Mean absolute byte distance between consecutively-held objects divided by
/// the object size: 1.0 = perfectly packed, larger = scattered (fragmented).
pub fn scatter_factor(addrs: &[usize], size: usize) -> f64 {
    if addrs.len() < 2 {
        return 1.0;
    }
    let sum: f64 = addrs.windows(2).map(|w| w[1].abs_diff(w[0]) as f64).sum();
    sum / (addrs.len() - 1) as f64 / size as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slab_detects_stale_handles() {
        let mut s: Slab<Particle> = Slab::new(2);
        let a = s.insert(Particle::new(1)).unwrap();
        assert_eq!(s.get(a).unwrap().id, 1);
        assert!(s.remove(a).is_some());
        assert!(s.get(a).is_none(), "freed handle must be invalid");
        let b = s.insert(Particle::new(2)).unwrap();
        assert_eq!(b.idx, a.idx, "slot reused");
        assert_ne!(b.gen, a.gen);
        assert!(s.get(a).is_none(), "stale handle must not alias new object");
        assert!(s.remove(a).is_none(), "double free rejected");
        assert_eq!(s.get(b).unwrap().id, 2);
    }

    #[test]
    fn pool_reuses_lifo_and_rejects_double_free() {
        let mut p: Pool<Particle> = Pool::new(3);
        let a = p.alloc(Particle::new(1)).unwrap();
        let b = p.alloc(Particle::new(2)).unwrap();
        let _c = p.alloc(Particle::new(3)).unwrap();
        assert!(p.alloc(Particle::new(4)).is_none(), "full");
        assert!(p.free(b));
        assert!(!p.free(b), "double free detected");
        assert_eq!(p.alloc(Particle::new(5)), Some(b));
        assert!(p.free(a));
        assert_eq!(p.len(), 2);
        assert_eq!(p.iter().map(|x| x.id).sum::<u32>(), 8);
    }

    #[test]
    fn arena_never_grows_and_resets() {
        let mut a: Arena<Particle> = Arena::with_capacity(4);
        let cap = a.as_slice().as_ptr() as usize;
        for i in 0..4 {
            assert_eq!(a.alloc(Particle::new(i)), Some(i));
        }
        assert!(a.alloc(Particle::new(9)).is_none());
        a.reset();
        assert!(a.is_empty());
        a.alloc(Particle::new(0));
        assert_eq!(a.as_slice().as_ptr() as usize, cap, "no reallocation");
    }

    #[test]
    fn scatter_of_packed_is_one() {
        let addrs: Vec<usize> = (0..10).map(|i| 1000 + i * 40).collect();
        assert!((scatter_factor(&addrs, 40) - 1.0).abs() < 1e-12);
    }
}
