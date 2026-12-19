//! Leaderboard storage engines: sorted Vec, indexable skip list and an
//! order-statistic treap, all answering rank / top-N / around-me queries.
//! Ordering: score descending, then player id ascending.
//!
//! Entries are packed into one `u128` sort key (inverted biased score in the
//! high 64 bits, id in the low 32) so every comparison is a single integer
//! compare; node storage is arena-allocated with `u32` links.

use crate::common::{mix64, FastMap};
use crate::rng::{Rng, Zipf};
use serde::Serialize;

/// Packed sort key: ascending key order = descending score, ascending id.
pub type Key = u128;

const BIAS: u64 = 1 << 63;

#[inline]
pub fn key(id: u32, score: i64) -> Key {
    (u128::from(!((score as u64) ^ BIAS)) << 32) | u128::from(id)
}

#[inline]
pub fn unpack(k: Key) -> (u32, i64) {
    (k as u32, ((!((k >> 32) as u64)) ^ BIAS) as i64)
}

/// Common interface; ranks are 0-based.
pub trait Board {
    fn name(&self) -> &'static str;
    fn upsert(&mut self, id: u32, score: i64);
    fn remove(&mut self, id: u32) -> bool;
    fn rank(&self, id: u32) -> Option<usize>;
    fn top(&self, n: usize, out: &mut Vec<(u32, i64)>);
    /// Up to `k` entries above and below `id` (inclusive of `id`).
    fn around(&self, id: u32, k: usize, out: &mut Vec<(u32, i64)>);
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Load many entries at once (same result as upserting them in order).
    fn bulk_load(&mut self, entries: &[(u32, i64)]) {
        for &(id, s) in entries {
            self.upsert(id, s);
        }
    }
}

/// Final scores of a batch (last write per id wins), as sorted keys.
fn sorted_keys(scores: &mut FastMap<u32, i64>, entries: &[(u32, i64)]) -> Vec<Key> {
    for &(id, s) in entries {
        scores.insert(id, s);
    }
    let mut keys: Vec<Key> = scores.iter().map(|(&id, &s)| key(id, s)).collect();
    keys.sort_unstable();
    keys
}

// ---------------------------------------------------------------- sorted vec

#[derive(Default)]
pub struct SortedVec {
    scores: FastMap<u32, i64>,
    v: Vec<Key>,
}

impl Board for SortedVec {
    fn name(&self) -> &'static str {
        "sorted-vec"
    }
    fn upsert(&mut self, id: u32, score: i64) {
        let k = key(id, score);
        match self.scores.insert(id, score) {
            Some(old) if old == score => {}
            Some(old) => {
                // Move the entry in place: one rotate over the gap instead of
                // a remove + insert that shifts both tails.
                let i = self.v.binary_search(&key(id, old)).expect("present");
                let j = self.v.partition_point(|x| *x < k);
                if j > i {
                    self.v[i..j].rotate_left(1);
                    self.v[j - 1] = k;
                } else {
                    self.v[j..=i].rotate_right(1);
                    self.v[j] = k;
                }
            }
            None => {
                let i = self.v.partition_point(|x| *x < k);
                self.v.insert(i, k);
            }
        }
    }
    fn remove(&mut self, id: u32) -> bool {
        match self.scores.remove(&id) {
            Some(s) => {
                let i = self.v.binary_search(&key(id, s)).expect("present");
                self.v.remove(i);
                true
            }
            None => false,
        }
    }
    fn rank(&self, id: u32) -> Option<usize> {
        let s = *self.scores.get(&id)?;
        self.v.binary_search(&key(id, s)).ok()
    }
    fn top(&self, n: usize, out: &mut Vec<(u32, i64)>) {
        out.extend(self.v.iter().take(n).map(|&k| unpack(k)));
    }
    fn around(&self, id: u32, k: usize, out: &mut Vec<(u32, i64)>) {
        if let Some(r) = self.rank(id) {
            let lo = r.saturating_sub(k);
            let hi = (r + k + 1).min(self.v.len());
            out.extend(self.v[lo..hi].iter().map(|&k| unpack(k)));
        }
    }
    fn len(&self) -> usize {
        self.v.len()
    }
    fn bulk_load(&mut self, entries: &[(u32, i64)]) {
        if !self.v.is_empty() {
            return entries.iter().for_each(|&(id, s)| self.upsert(id, s));
        }
        self.v = sorted_keys(&mut self.scores, entries);
    }
}

// ---------------------------------------------------------------- skip list

const NIL: u32 = u32::MAX;
const MAX_LEVEL: usize = 24;

#[derive(Clone, Copy)]
struct Link {
    next: u32,
    span: u32,
}

#[derive(Clone, Copy)]
struct SkipNode {
    key: Key,
    /// Offset of this node's links in `SkipList::links`.
    base: u32,
    height: u8,
}

/// Indexable skip list (Redis zset style): every forward link stores how many
/// level-0 steps it skips, so rank and select are O(log n). All links live in
/// one flat arena; freed slots are recycled per height.
pub struct SkipList {
    scores: FastMap<u32, i64>,
    nodes: Vec<SkipNode>,
    links: Vec<Link>,
    free: Vec<Vec<u32>>,
    level: usize,
    len: usize,
    rng: Rng,
}

impl SkipList {
    pub fn new(seed: u64) -> Self {
        SkipList {
            scores: FastMap::default(),
            nodes: vec![SkipNode {
                key: 0,
                base: 0,
                height: MAX_LEVEL as u8,
            }],
            links: vec![Link { next: NIL, span: 0 }; MAX_LEVEL],
            free: vec![Vec::new(); MAX_LEVEL + 1],
            level: 1,
            len: 0,
            rng: Rng::new(mix64(seed ^ 0x736b_6970)),
        }
    }

    #[inline]
    fn link(&self, x: u32, i: usize) -> Link {
        self.links[self.nodes[x as usize].base as usize + i]
    }

    #[inline]
    fn link_mut(&mut self, x: u32, i: usize) -> &mut Link {
        let b = self.nodes[x as usize].base as usize;
        &mut self.links[b + i]
    }

    fn random_level(&mut self) -> usize {
        // Two random bits per level (p = 1/4), drawn from one 64-bit word.
        let r = self.rng.next_u64();
        let l = 1 + (r.trailing_ones() as usize / 2);
        l.min(MAX_LEVEL)
    }

    fn alloc(&mut self, k: Key, h: usize) -> u32 {
        if let Some(n) = self.free[h].pop() {
            self.nodes[n as usize].key = k;
            let b = self.nodes[n as usize].base as usize;
            self.links[b..b + h].fill(Link { next: NIL, span: 0 });
            return n;
        }
        let base = self.links.len() as u32;
        self.links
            .extend(std::iter::repeat_n(Link { next: NIL, span: 0 }, h));
        self.nodes.push(SkipNode {
            key: k,
            base,
            height: h as u8,
        });
        (self.nodes.len() - 1) as u32
    }

    fn insert_key(&mut self, k: Key) {
        let mut update = [0u32; MAX_LEVEL];
        let mut rank = [0u32; MAX_LEVEL];
        let mut x = 0u32;
        for i in (0..self.level).rev() {
            rank[i] = if i == self.level - 1 { 0 } else { rank[i + 1] };
            loop {
                let l = self.link(x, i);
                if l.next != NIL && self.nodes[l.next as usize].key < k {
                    rank[i] += l.span;
                    x = l.next;
                } else {
                    break;
                }
            }
            update[i] = x;
        }
        let h = self.random_level();
        if h > self.level {
            for i in self.level..h {
                rank[i] = 0;
                update[i] = 0;
                self.link_mut(0, i).span = self.len as u32;
            }
            self.level = h;
        }
        let n = self.alloc(k, h);
        for i in 0..h {
            let u = self.link(update[i], i);
            let d = rank[0] - rank[i];
            *self.link_mut(n, i) = Link {
                next: u.next,
                span: u.span - d,
            };
            *self.link_mut(update[i], i) = Link {
                next: n,
                span: d + 1,
            };
        }
        for (i, &u) in update.iter().enumerate().take(self.level).skip(h) {
            self.link_mut(u, i).span += 1;
        }
        self.len += 1;
    }

    fn delete_key(&mut self, k: Key) {
        let mut update = [0u32; MAX_LEVEL];
        let mut x = 0u32;
        for i in (0..self.level).rev() {
            loop {
                let nx = self.link(x, i).next;
                if nx != NIL && self.nodes[nx as usize].key < k {
                    x = nx;
                } else {
                    break;
                }
            }
            update[i] = x;
        }
        let target = self.link(update[0], 0).next;
        debug_assert!(target != NIL && self.nodes[target as usize].key == k);
        for (i, &u) in update.iter().enumerate().take(self.level) {
            let ul = self.link(u, i);
            if ul.next == target {
                let tl = self.link(target, i);
                *self.link_mut(u, i) = Link {
                    next: tl.next,
                    span: ul.span + tl.span - 1,
                };
            } else {
                self.link_mut(u, i).span -= 1;
            }
        }
        while self.level > 1 && self.link(0, self.level - 1).next == NIL {
            self.level -= 1;
        }
        let h = self.nodes[target as usize].height as usize;
        self.free[h].push(target);
        self.len -= 1;
    }

    /// Node at 0-based position `pos`.
    fn select(&self, pos: usize) -> u32 {
        let mut x = 0u32;
        let mut r = 0usize;
        for i in (0..self.level).rev() {
            loop {
                let l = self.link(x, i);
                if l.next != NIL && r + l.span as usize <= pos + 1 {
                    r += l.span as usize;
                    x = l.next;
                } else {
                    break;
                }
            }
        }
        x
    }

    fn walk(&self, from: u32, n: usize, out: &mut Vec<(u32, i64)>) {
        let mut x = from;
        for _ in 0..n {
            if x == NIL {
                break;
            }
            out.push(unpack(self.nodes[x as usize].key));
            x = self.link(x, 0).next;
        }
    }
}

impl Board for SkipList {
    fn name(&self) -> &'static str {
        "skip-list"
    }
    fn upsert(&mut self, id: u32, score: i64) {
        if let Some(old) = self.scores.insert(id, score) {
            if old == score {
                return;
            }
            self.delete_key(key(id, old));
        }
        self.insert_key(key(id, score));
    }
    fn remove(&mut self, id: u32) -> bool {
        match self.scores.remove(&id) {
            Some(s) => {
                self.delete_key(key(id, s));
                true
            }
            None => false,
        }
    }
    fn rank(&self, id: u32) -> Option<usize> {
        let k = key(id, *self.scores.get(&id)?);
        let mut x = 0u32;
        let mut r = 0usize;
        for i in (0..self.level).rev() {
            loop {
                let l = self.link(x, i);
                if l.next != NIL && self.nodes[l.next as usize].key <= k {
                    r += l.span as usize;
                    x = l.next;
                } else {
                    break;
                }
            }
        }
        (x != 0).then(|| r - 1)
    }
    fn top(&self, n: usize, out: &mut Vec<(u32, i64)>) {
        self.walk(self.link(0, 0).next, n, out);
    }
    fn around(&self, id: u32, k: usize, out: &mut Vec<(u32, i64)>) {
        if let Some(r) = self.rank(id) {
            let lo = r.saturating_sub(k);
            self.walk(self.select(lo), r + k + 1 - lo, out);
        }
    }
    fn len(&self) -> usize {
        self.len
    }
    /// O(n) build from sorted keys: append at the tail of every level.
    fn bulk_load(&mut self, entries: &[(u32, i64)]) {
        if self.len != 0 {
            return entries.iter().for_each(|&(id, s)| self.upsert(id, s));
        }
        let keys = sorted_keys(&mut self.scores, entries);
        let mut last = [0u32; MAX_LEVEL];
        let mut last_rank = [0u32; MAX_LEVEL];
        for (r, &k) in keys.iter().enumerate() {
            let pos = r as u32 + 1;
            let h = self.random_level();
            let n = self.alloc(k, h);
            for i in 0..h {
                *self.link_mut(last[i], i) = Link {
                    next: n,
                    span: pos - last_rank[i],
                };
                last[i] = n;
                last_rank[i] = pos;
            }
            self.level = self.level.max(h);
        }
        self.len = keys.len();
        for i in 0..MAX_LEVEL {
            self.link_mut(last[i], i).span = self.len as u32 - last_rank[i];
        }
    }
}

// ---------------------------------------------------------------- treap (order-statistic tree)

#[derive(Clone, Copy)]
struct TNode {
    key: Key,
    prio: u32,
    left: u32,
    right: u32,
    size: u32,
}

/// Order-statistic treap with subtree sizes (arena-allocated, iterative
/// insert/erase; split/merge only below the insertion point).
pub struct Treap {
    scores: FastMap<u32, i64>,
    nodes: Vec<TNode>,
    free: Vec<u32>,
    root: u32,
    rng: Rng,
}

impl Treap {
    pub fn new(seed: u64) -> Self {
        // Salted so priorities never correlate with a workload generated from the same seed.
        Treap {
            scores: FastMap::default(),
            nodes: vec![],
            free: vec![],
            root: NIL,
            rng: Rng::new(mix64(seed ^ 0x0074_7265_6170)),
        }
    }
    #[inline]
    fn size(&self, t: u32) -> u32 {
        if t == NIL {
            0
        } else {
            self.nodes[t as usize].size
        }
    }
    #[inline]
    fn pull(&mut self, t: u32) {
        let (l, r) = (self.nodes[t as usize].left, self.nodes[t as usize].right);
        self.nodes[t as usize].size = 1 + self.size(l) + self.size(r);
    }
    /// Split into (< k, >= k).
    fn split(&mut self, t: u32, k: Key) -> (u32, u32) {
        if t == NIL {
            return (NIL, NIL);
        }
        if self.nodes[t as usize].key < k {
            let (a, b) = self.split(self.nodes[t as usize].right, k);
            self.nodes[t as usize].right = a;
            self.pull(t);
            (t, b)
        } else {
            let (a, b) = self.split(self.nodes[t as usize].left, k);
            self.nodes[t as usize].left = b;
            self.pull(t);
            (a, t)
        }
    }
    fn merge(&mut self, a: u32, b: u32) -> u32 {
        if a == NIL {
            return b;
        }
        if b == NIL {
            return a;
        }
        if self.nodes[a as usize].prio > self.nodes[b as usize].prio {
            let r = self.merge(self.nodes[a as usize].right, b);
            self.nodes[a as usize].right = r;
            self.pull(a);
            a
        } else {
            let l = self.merge(a, self.nodes[b as usize].left);
            self.nodes[b as usize].left = l;
            self.pull(b);
            b
        }
    }
    fn alloc(&mut self, k: Key) -> u32 {
        let node = TNode {
            key: k,
            prio: self.rng.next_u64() as u32,
            left: NIL,
            right: NIL,
            size: 1,
        };
        if let Some(f) = self.free.pop() {
            self.nodes[f as usize] = node;
            f
        } else {
            self.nodes.push(node);
            (self.nodes.len() - 1) as u32
        }
    }
    #[inline]
    fn set_child(&mut self, parent: u32, left: bool, child: u32) {
        if parent == NIL {
            self.root = child;
        } else if left {
            self.nodes[parent as usize].left = child;
        } else {
            self.nodes[parent as usize].right = child;
        }
    }
    fn insert_key(&mut self, k: Key) {
        let n = self.alloc(k);
        let prio = self.nodes[n as usize].prio;
        let (mut parent, mut left, mut t) = (NIL, false, self.root);
        while t != NIL && self.nodes[t as usize].prio >= prio {
            self.nodes[t as usize].size += 1;
            parent = t;
            left = k < self.nodes[t as usize].key;
            t = if left {
                self.nodes[t as usize].left
            } else {
                self.nodes[t as usize].right
            };
        }
        let (a, b) = self.split(t, k);
        self.nodes[n as usize].left = a;
        self.nodes[n as usize].right = b;
        self.pull(n);
        self.set_child(parent, left, n);
    }
    fn erase_key(&mut self, k: Key) {
        let (mut parent, mut left, mut t) = (NIL, false, self.root);
        while self.nodes[t as usize].key != k {
            self.nodes[t as usize].size -= 1;
            parent = t;
            left = k < self.nodes[t as usize].key;
            t = if left {
                self.nodes[t as usize].left
            } else {
                self.nodes[t as usize].right
            };
        }
        let TNode {
            left: l, right: r, ..
        } = self.nodes[t as usize];
        let m = self.merge(l, r);
        self.set_child(parent, left, m);
        self.free.push(t);
    }
    /// In-order walk of `count` entries starting at 0-based position `pos`.
    fn range(&self, mut pos: usize, count: usize, out: &mut Vec<(u32, i64)>) {
        // Descend to `pos`, stacking ancestors whose key follows (in-order successors).
        let mut stack: Vec<u32> = Vec::with_capacity(48);
        let mut t = self.root;
        while t != NIL {
            let n = &self.nodes[t as usize];
            let ls = self.size(n.left) as usize;
            if pos < ls {
                stack.push(t);
                t = n.left;
            } else if pos == ls {
                stack.push(t);
                break;
            } else {
                pos -= ls + 1;
                t = n.right;
            }
        }
        let mut left = count;
        while left > 0 {
            let Some(t) = stack.pop() else { break };
            out.push(unpack(self.nodes[t as usize].key));
            left -= 1;
            let mut c = self.nodes[t as usize].right;
            while c != NIL {
                stack.push(c);
                c = self.nodes[c as usize].left;
            }
        }
    }
}

impl Board for Treap {
    fn name(&self) -> &'static str {
        "treap"
    }
    fn upsert(&mut self, id: u32, score: i64) {
        if let Some(old) = self.scores.insert(id, score) {
            if old == score {
                return;
            }
            self.erase_key(key(id, old));
        }
        self.insert_key(key(id, score));
    }
    fn remove(&mut self, id: u32) -> bool {
        match self.scores.remove(&id) {
            Some(s) => {
                self.erase_key(key(id, s));
                true
            }
            None => false,
        }
    }
    fn rank(&self, id: u32) -> Option<usize> {
        let k = key(id, *self.scores.get(&id)?);
        let mut t = self.root;
        let mut r = 0usize;
        while t != NIL {
            let n = &self.nodes[t as usize];
            if k < n.key {
                t = n.left;
            } else {
                r += self.size(n.left) as usize;
                if k == n.key {
                    return Some(r);
                }
                r += 1;
                t = n.right;
            }
        }
        None
    }
    fn top(&self, n: usize, out: &mut Vec<(u32, i64)>) {
        self.range(0, n.min(self.len()), out);
    }
    fn around(&self, id: u32, k: usize, out: &mut Vec<(u32, i64)>) {
        if let Some(r) = self.rank(id) {
            let lo = r.saturating_sub(k);
            self.range(lo, (r + k + 1).min(self.len()) - lo, out);
        }
    }
    fn len(&self) -> usize {
        self.size(self.root) as usize
    }
    /// O(n) Cartesian-tree build from sorted keys (stack of the right spine).
    fn bulk_load(&mut self, entries: &[(u32, i64)]) {
        if self.root != NIL {
            return entries.iter().for_each(|&(id, s)| self.upsert(id, s));
        }
        let keys = sorted_keys(&mut self.scores, entries);
        let mut spine: Vec<u32> = Vec::new();
        for k in keys {
            let n = self.alloc(k);
            let p = self.nodes[n as usize].prio;
            let mut last = NIL;
            while let Some(&top) = spine.last() {
                if self.nodes[top as usize].prio >= p {
                    break;
                }
                last = spine.pop().expect("non-empty");
            }
            self.nodes[n as usize].left = last;
            if let Some(&top) = spine.last() {
                self.nodes[top as usize].right = n;
            }
            spine.push(n);
        }
        self.root = spine.first().copied().unwrap_or(NIL);
        // Sizes bottom-up via an explicit post-order.
        let mut order = Vec::with_capacity(self.nodes.len());
        let mut stack = vec![self.root];
        while let Some(t) = stack.pop() {
            if t == NIL {
                continue;
            }
            order.push(t);
            stack.push(self.nodes[t as usize].left);
            stack.push(self.nodes[t as usize].right);
        }
        for &t in order.iter().rev() {
            self.pull(t);
        }
    }
}

// ---------------------------------------------------------------- brute force oracle

#[derive(Default)]
pub struct Brute {
    scores: FastMap<u32, i64>,
}

impl Brute {
    fn sorted(&self) -> Vec<Key> {
        let mut v: Vec<Key> = self.scores.iter().map(|(id, s)| key(*id, *s)).collect();
        v.sort_unstable();
        v
    }
}

impl Board for Brute {
    fn name(&self) -> &'static str {
        "brute"
    }
    fn upsert(&mut self, id: u32, score: i64) {
        self.scores.insert(id, score);
    }
    fn remove(&mut self, id: u32) -> bool {
        self.scores.remove(&id).is_some()
    }
    fn rank(&self, id: u32) -> Option<usize> {
        let s = *self.scores.get(&id)?;
        Some(
            self.scores
                .iter()
                .filter(|(i, v)| key(**i, **v) < key(id, s))
                .count(),
        )
    }
    fn top(&self, n: usize, out: &mut Vec<(u32, i64)>) {
        out.extend(self.sorted().into_iter().take(n).map(unpack));
    }
    fn around(&self, id: u32, k: usize, out: &mut Vec<(u32, i64)>) {
        if let Some(r) = self.rank(id) {
            let v = self.sorted();
            out.extend(
                v[r.saturating_sub(k)..(r + k + 1).min(v.len())]
                    .iter()
                    .map(|&k| unpack(k)),
            );
        }
    }
    fn len(&self) -> usize {
        self.scores.len()
    }
}

/// Construct an engine by name.
pub fn make(name: &str, seed: u64) -> Option<Box<dyn Board>> {
    Some(match name {
        "sorted-vec" => Box::new(SortedVec::default()),
        "skip-list" => Box::new(SkipList::new(seed)),
        "treap" => Box::new(Treap::new(seed)),
        "brute" => Box::new(Brute::default()),
        _ => return None,
    })
}

pub const ENGINES: [&str; 3] = ["sorted-vec", "skip-list", "treap"];

// ---------------------------------------------------------------- workload

#[derive(Debug, Clone, Copy)]
pub enum LbOp {
    Update(u32, i64),
    Remove(u32),
    Rank(u32),
    Top(usize),
    Around(u32, usize),
}

/// Query mix in percent; the remainder after these is updates.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Mix {
    pub rank: u64,
    pub top: u64,
    pub around: u64,
    pub remove: u64,
}

/// Generate an initial fill plus a skewed op stream (active players update more).
pub fn workload(players: u32, ops: usize, mix: Mix, seed: u64) -> (Vec<(u32, i64)>, Vec<LbOp>) {
    let mut rng = Rng::new(seed);
    let fill: Vec<(u32, i64)> = (0..players)
        .map(|id| (id, rng.range(0, 1_000_000)))
        .collect();
    let zipf = Zipf::new(players as usize, 0.9);
    // Map zipf rank -> player id through a fixed permutation.
    let mut perm: Vec<u32> = (0..players).collect();
    rng.shuffle(&mut perm);
    let mut cur: Vec<i64> = fill.iter().map(|f| f.1).collect();
    let mut out = Vec::with_capacity(ops);
    for _ in 0..ops {
        let id = perm[zipf.sample(&mut rng)];
        let roll = rng.below(100);
        let op = if roll < mix.rank {
            LbOp::Rank(id)
        } else if roll < mix.rank + mix.top {
            LbOp::Top(10)
        } else if roll < mix.rank + mix.top + mix.around {
            LbOp::Around(id, 5)
        } else if roll < mix.rank + mix.top + mix.around + mix.remove {
            LbOp::Remove(id)
        } else {
            let s = &mut cur[id as usize];
            *s = if rng.chance(0.9) {
                *s + rng.range(0, 500)
            } else {
                rng.range(0, 1_000_000)
            };
            LbOp::Update(id, *s)
        };
        out.push(op);
    }
    (fill, out)
}

/// Run a workload and fold every query answer into a checksum.
pub fn execute(board: &mut dyn Board, fill: &[(u32, i64)], ops: &[LbOp]) -> u64 {
    board.bulk_load(fill);
    let mut h = 0u64;
    let mut buf = Vec::with_capacity(32);
    let mut fold = |x: u64| h = mix64(h ^ x);
    for op in ops {
        match *op {
            LbOp::Update(id, s) => board.upsert(id, s),
            LbOp::Remove(id) => fold(u64::from(board.remove(id))),
            LbOp::Rank(id) => fold(board.rank(id).map_or(u64::MAX, |r| r as u64)),
            LbOp::Top(n) | LbOp::Around(_, n) => {
                buf.clear();
                if let LbOp::Around(id, _) = *op {
                    board.around(id, n, &mut buf);
                } else {
                    board.top(n, &mut buf);
                }
                fold(buf.len() as u64);
                for (id, s) in &buf {
                    fold(u64::from(*id) ^ (*s as u64).rotate_left(32));
                }
            }
        }
    }
    fold(board.len() as u64);
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engines_agree_with_brute_force() {
        let mix = Mix {
            rank: 20,
            top: 5,
            around: 10,
            remove: 5,
        };
        let (fill, ops) = workload(300, 5000, mix, 11);
        let expect = execute(&mut Brute::default(), &fill, &ops);
        for name in ENGINES {
            let mut b = make(name, 3).unwrap();
            assert_eq!(execute(b.as_mut(), &fill, &ops), expect, "{name}");
        }
    }

    #[test]
    fn key_packing_orders_and_round_trips() {
        for &(id, s) in &[(0u32, i64::MIN), (7, -5), (u32::MAX, 0), (3, i64::MAX)] {
            assert_eq!(unpack(key(id, s)), (id, s));
        }
        assert!(key(9, 100) < key(1, 99), "higher score first");
        assert!(key(1, 100) < key(2, 100), "ties by id");
    }

    #[test]
    fn bulk_load_matches_incremental() {
        let mix = Mix {
            rank: 30,
            top: 5,
            around: 10,
            remove: 5,
        };
        let (fill, ops) = workload(500, 3000, mix, 4);
        for name in ENGINES {
            let mut a = make(name, 2).unwrap();
            a.bulk_load(&fill);
            let ha = execute(a.as_mut(), &[], &ops);
            let mut b = make(name, 2).unwrap();
            for &(id, s) in &fill {
                b.upsert(id, s);
            }
            assert_eq!(ha, execute(b.as_mut(), &[], &ops), "{name}");
        }
    }

    #[test]
    fn ties_break_by_id_and_around_clamps() {
        for name in ENGINES {
            let mut b = make(name, 1).unwrap();
            b.upsert(5, 100);
            b.upsert(2, 100);
            b.upsert(9, 300);
            assert_eq!(b.rank(9), Some(0));
            assert_eq!(b.rank(2), Some(1), "{name}");
            assert_eq!(b.rank(5), Some(2));
            let mut out = vec![];
            b.around(9, 1, &mut out);
            assert_eq!(out, vec![(9, 300), (2, 100)]);
            assert!(b.remove(2));
            assert_eq!(b.rank(5), Some(1));
            assert_eq!(b.rank(2), None);
        }
    }
}
