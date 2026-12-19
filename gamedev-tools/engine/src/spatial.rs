//! 2D spatial indices for AABB overlap queries and nearest-hit raycasts:
//! brute force (reference), uniform grid (CSR cells), implicit loose quadtree
//! and a binned-SAH BVH. All return identical results (ties broken by id).

use crate::common::Rng;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: [f32; 2],
    pub max: [f32; 2],
}

impl Aabb {
    pub const EMPTY: Aabb = Aabb {
        min: [f32::MAX; 2],
        max: [f32::MIN; 2],
    };
    #[inline]
    pub fn overlaps(&self, o: &Aabb) -> bool {
        self.min[0] <= o.max[0]
            && self.max[0] >= o.min[0]
            && self.min[1] <= o.max[1]
            && self.max[1] >= o.min[1]
    }
    #[inline]
    pub fn union(&self, o: &Aabb) -> Aabb {
        Aabb {
            min: [self.min[0].min(o.min[0]), self.min[1].min(o.min[1])],
            max: [self.max[0].max(o.max[0]), self.max[1].max(o.max[1])],
        }
    }
    #[inline]
    pub fn center(&self, a: usize) -> f32 {
        0.5 * (self.min[a] + self.max[a])
    }
    #[inline]
    pub fn extent(&self) -> f32 {
        (self.max[0] - self.min[0]).max(self.max[1] - self.min[1])
    }
    #[inline]
    pub fn half_perimeter(&self) -> f32 {
        if self.max[0] < self.min[0] {
            return 0.0;
        }
        (self.max[0] - self.min[0]) + (self.max[1] - self.min[1])
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Ray {
    pub o: [f32; 2],
    pub d: [f32; 2],
    pub inv: [f32; 2],
    pub tmax: f32,
}

impl Ray {
    pub fn new(o: [f32; 2], d: [f32; 2], tmax: f32) -> Ray {
        Ray {
            o,
            d,
            inv: [1.0 / d[0], 1.0 / d[1]],
            tmax,
        }
    }
}

/// Slab test: entry distance in [0, limit], or None.
#[inline]
pub fn ray_aabb(r: &Ray, b: &Aabb, limit: f32) -> Option<f32> {
    let tx1 = (b.min[0] - r.o[0]) * r.inv[0];
    let tx2 = (b.max[0] - r.o[0]) * r.inv[0];
    let ty1 = (b.min[1] - r.o[1]) * r.inv[1];
    let ty2 = (b.max[1] - r.o[1]) * r.inv[1];
    let tnear = tx1.min(tx2).max(ty1.min(ty2)).max(0.0);
    let tfar = tx1.max(tx2).min(ty1.max(ty2));
    (tnear <= tfar && tnear <= limit).then_some(tnear)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hit {
    pub t: f32,
    pub id: u32,
}

pub const NO_HIT: Hit = Hit {
    t: f32::INFINITY,
    id: u32::MAX,
};

#[inline]
fn consider(best: &mut Hit, r: &Ray, b: &Aabb, id: u32) {
    if let Some(t) = ray_aabb(r, b, best.t.min(r.tmax)) {
        if t < best.t || (t == best.t && id < best.id) {
            *best = Hit { t, id };
        }
    }
}

pub struct Scene {
    pub world: f32,
    pub boxes: Vec<Aabb>,
    pub queries: Vec<Aabb>,
    pub rays: Vec<Ray>,
}

/// Mostly-small objects with a 5% tail of large ones, all inside [0, world]^2.
pub fn gen_scene(n: usize, q: usize, rays: usize, seed: u64) -> Scene {
    let world = 1000.0f32;
    let mut r = Rng::new(seed);
    let mut boxes = Vec::with_capacity(n);
    for _ in 0..n {
        let s = if r.chance(0.05) {
            r.range(20.0, 80.0)
        } else {
            r.range(1.0, 8.0)
        };
        let w = s * r.range(0.5, 1.0);
        let h = s * r.range(0.5, 1.0);
        let x = r.range(0.0, world - w);
        let y = r.range(0.0, world - h);
        boxes.push(Aabb {
            min: [x, y],
            max: [x + w, y + h],
        });
    }
    let queries = (0..q)
        .map(|_| {
            let s = r.range(10.0, 60.0);
            let x = r.range(-20.0, world);
            let y = r.range(-20.0, world);
            Aabb {
                min: [x, y],
                max: [x + s, y + s * r.range(0.5, 1.5)],
            }
        })
        .collect();
    let rays = (0..rays)
        .map(|_| {
            let a = r.range(0.0, std::f32::consts::TAU) + 1e-3;
            let (s, c) = a.sin_cos();
            Ray::new(
                [r.range(0.0, world), r.range(0.0, world)],
                [c, s],
                r.range(50.0, 400.0),
            )
        })
        .collect();
    Scene {
        world,
        boxes,
        queries,
        rays,
    }
}

/// Per-thread traversal stacks, reused so queries never allocate.
pub struct Scratch {
    stack: Vec<u32>,
    tstack: Vec<(u32, f32)>,
}

impl Default for Scratch {
    fn default() -> Self {
        Scratch {
            stack: Vec::with_capacity(256),
            tstack: Vec::with_capacity(256),
        }
    }
}

pub trait SpatialIndex {
    fn query(&self, q: &Aabb, s: &mut Scratch, out: &mut Vec<u32>);
    fn raycast(&self, r: &Ray, s: &mut Scratch) -> Hit;
}

pub struct Brute<'a>(pub &'a [Aabb]);

impl SpatialIndex for Brute<'_> {
    fn query(&self, q: &Aabb, _: &mut Scratch, out: &mut Vec<u32>) {
        for (i, b) in self.0.iter().enumerate() {
            if b.overlaps(q) {
                out.push(i as u32);
            }
        }
    }
    fn raycast(&self, r: &Ray, _: &mut Scratch) -> Hit {
        let mut best = NO_HIT;
        for (i, b) in self.0.iter().enumerate() {
            consider(&mut best, r, b, i as u32);
        }
        best
    }
}

// ------------------------------------------------------------------ grid

/// Uniform grid in CSR form. Each cell's entries store the object's AABB
/// inline (sequential memory, no indirection) plus its id and first cell.
/// Duplicates across cells are removed with the reference-point rule (an
/// object is reported only in the first cell shared by query and object), so
/// queries need no mark array.
pub struct Grid {
    cell: f32,
    inv: f32,
    n: i32,
    start: Vec<u32>,
    ids: Vec<u32>,
    bx: Vec<Aabb>,
    first: Vec<[u16; 2]>,
}

impl Grid {
    pub fn build(boxes: &[Aabb], world: f32, cell: f32) -> Grid {
        let n = ((world / cell).ceil() as i32).clamp(1, 4096);
        let mut g = Grid {
            cell,
            inv: 1.0 / cell,
            n,
            start: vec![0; (n * n) as usize + 1],
            ids: Vec::new(),
            bx: Vec::new(),
            first: Vec::new(),
        };
        for b in boxes {
            let (x0, y0, x1, y1) = g.range(b);
            for y in y0..=y1 {
                let row = (y * n) as usize + 1;
                for c in &mut g.start[row + x0 as usize..=row + x1 as usize] {
                    *c += 1;
                }
            }
        }
        for i in 0..(n * n) as usize {
            g.start[i + 1] += g.start[i];
        }
        let total = *g.start.last().unwrap_or(&0) as usize;
        let mut fill = g.start.clone();
        g.ids = vec![0; total];
        g.bx = vec![Aabb::EMPTY; total];
        g.first = vec![[0; 2]; total];
        for (i, b) in boxes.iter().enumerate() {
            let (x0, y0, x1, y1) = g.range(b);
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let c = (y * n + x) as usize;
                    let k = fill[c] as usize;
                    g.ids[k] = i as u32;
                    g.bx[k] = *b;
                    g.first[k] = [x0 as u16, y0 as u16];
                    fill[c] += 1;
                }
            }
        }
        g
    }
    /// Total cell references (objects spanning k cells count k times).
    pub fn items_len(&self) -> usize {
        self.ids.len()
    }
    #[inline]
    fn coord(&self, v: f32) -> i32 {
        ((v * self.inv).floor() as i32).clamp(0, self.n - 1)
    }
    #[inline]
    fn range(&self, b: &Aabb) -> (i32, i32, i32, i32) {
        (
            self.coord(b.min[0]),
            self.coord(b.min[1]),
            self.coord(b.max[0]),
            self.coord(b.max[1]),
        )
    }
    #[inline]
    fn cell_range(&self, x: i32, y: i32) -> std::ops::Range<usize> {
        let c = (y * self.n + x) as usize;
        self.start[c] as usize..self.start[c + 1] as usize
    }
}

impl SpatialIndex for Grid {
    fn query(&self, q: &Aabb, _: &mut Scratch, out: &mut Vec<u32>) {
        let (x0, y0, x1, y1) = self.range(q);
        for y in y0..=y1 {
            for x in x0..=x1 {
                let r = self.cell_range(x, y);
                for ((b, f), &id) in self.bx[r.clone()]
                    .iter()
                    .zip(&self.first[r.clone()])
                    .zip(&self.ids[r])
                {
                    if b.overlaps(q) && (f[0] as i32).max(x0) == x && (f[1] as i32).max(y0) == y {
                        out.push(id);
                    }
                }
            }
        }
    }
    fn raycast(&self, r: &Ray, _: &mut Scratch) -> Hit {
        // Amanatides-Woo DDA from the origin cell (origins lie inside the world).
        let (mut cx, mut cy) = (self.coord(r.o[0]), self.coord(r.o[1]));
        let axis = |c: i32, o: f32, d: f32, inv: f32| -> (i32, f32, f32) {
            if d > 0.0 {
                (1, ((c + 1) as f32 * self.cell - o) * inv, self.cell * inv)
            } else if d < 0.0 {
                (-1, (c as f32 * self.cell - o) * inv, -self.cell * inv)
            } else {
                (0, f32::INFINITY, f32::INFINITY)
            }
        };
        let (sx, mut tx, dx) = axis(cx, r.o[0], r.d[0], r.inv[0]);
        let (sy, mut ty, dy) = axis(cy, r.o[1], r.d[1], r.inv[1]);
        let eps = 1e-3 * self.cell;
        let mut best = NO_HIT;
        loop {
            let range = self.cell_range(cx, cy);
            for (b, &id) in self.bx[range.clone()].iter().zip(&self.ids[range]) {
                consider(&mut best, r, b, id);
            }
            let t_exit = tx.min(ty);
            if best.t < t_exit - eps || t_exit > r.tmax {
                break;
            }
            if tx < ty {
                cx += sx;
                tx += dx;
            } else {
                cy += sy;
                ty += dy;
            }
            if cx < 0 || cy < 0 || cx >= self.n || cy >= self.n {
                break;
            }
        }
        best
    }
}

// ------------------------------------------------------------------ loose quadtree

/// Implicit loose quadtree: level l has 2^l x 2^l cells; an object lives in
/// the deepest level whose cell size >= its extent, in the cell holding its
/// center. Loose bounds = cell grown by half a cell on each side. Node
/// contents are stored CSR-style with AABBs inline.
pub struct LooseQuadtree {
    world: f32,
    depth: u32,
    base: Vec<u32>,
    start: Vec<u32>,
    ids: Vec<u32>,
    bx: Vec<Aabb>,
    subtree: Vec<u32>,
}

impl LooseQuadtree {
    pub fn build(boxes: &[Aabb], world: f32, depth: u32) -> Self {
        let depth = depth.clamp(1, 11);
        let mut base = vec![0u32; depth as usize + 1];
        for l in 0..depth as usize {
            base[l + 1] = base[l] + (1u32 << (2 * l));
        }
        let cells = base[depth as usize] as usize;
        let place: Vec<u32> = boxes
            .iter()
            .map(|b| Self::cell_of(world, depth, &base, b))
            .collect();
        let mut start = vec![0u32; cells + 1];
        for &c in &place {
            start[c as usize + 1] += 1;
        }
        for i in 0..cells {
            start[i + 1] += start[i];
        }
        let mut fill = start.clone();
        let mut ids = vec![0u32; boxes.len()];
        let mut bx = vec![Aabb::EMPTY; boxes.len()];
        for (i, &c) in place.iter().enumerate() {
            let k = fill[c as usize] as usize;
            ids[k] = i as u32;
            bx[k] = boxes[i];
            fill[c as usize] += 1;
        }
        let mut subtree: Vec<u32> = (0..cells).map(|c| start[c + 1] - start[c]).collect();
        for l in (1..depth).rev() {
            let n = 1u32 << l;
            for y in 0..n {
                for x in 0..n {
                    let c = (base[l as usize] + y * n + x) as usize;
                    let p = (base[l as usize - 1] + (y / 2) * (n / 2) + x / 2) as usize;
                    subtree[p] += subtree[c];
                }
            }
        }
        LooseQuadtree {
            world,
            depth,
            base,
            start,
            ids,
            bx,
            subtree,
        }
    }
    fn cell_of(world: f32, depth: u32, base: &[u32], b: &Aabb) -> u32 {
        let e = b.extent();
        let mut l = 0;
        while l + 1 < depth && world / (1u32 << (l + 1)) as f32 >= e {
            l += 1;
        }
        let n = 1i32 << l;
        let cs = world / n as f32;
        let cx = ((b.center(0) / cs).floor() as i32).clamp(0, n - 1);
        let cy = ((b.center(1) / cs).floor() as i32).clamp(0, n - 1);
        base[l as usize] + (cy * n + cx) as u32
    }
    pub fn len(&self) -> usize {
        self.ids.len()
    }
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }
    #[inline]
    fn node_range(&self, c: u32) -> std::ops::Range<usize> {
        self.start[c as usize] as usize..self.start[c as usize + 1] as usize
    }
    #[inline]
    fn loose(&self, l: u32, x: u32, y: u32) -> Aabb {
        let cs = self.world / (1u32 << l) as f32;
        Aabb {
            min: [(x as f32 - 0.5) * cs, (y as f32 - 0.5) * cs],
            max: [(x as f32 + 1.5) * cs, (y as f32 + 1.5) * cs],
        }
    }
}

impl SpatialIndex for LooseQuadtree {
    fn query(&self, q: &Aabb, _: &mut Scratch, out: &mut Vec<u32>) {
        for l in 0..self.depth {
            let n = 1i32 << l;
            let inv = n as f32 / self.world;
            let lo = |v: f32| ((v * inv - 1.5).floor() as i32).clamp(0, n - 1);
            let hi = |v: f32| ((v * inv + 0.5).floor() as i32).clamp(0, n - 1);
            let (x0, x1) = (lo(q.min[0]), hi(q.max[0]));
            for y in lo(q.min[1])..=hi(q.max[1]) {
                let row = self.base[l as usize] + (y * n) as u32;
                // cells x0..=x1 of a row are contiguous in CSR: one flat scan
                let r = self.start[(row + x0 as u32) as usize] as usize
                    ..self.start[(row + x1 as u32) as usize + 1] as usize;
                for (b, &id) in self.bx[r.clone()].iter().zip(&self.ids[r]) {
                    if b.overlaps(q) {
                        out.push(id);
                    }
                }
            }
        }
    }
    fn raycast(&self, r: &Ray, s: &mut Scratch) -> Hit {
        let mut best = NO_HIT;
        let st = &mut s.tstack;
        st.clear();
        if self.subtree[0] == 0 {
            return best;
        }
        match ray_aabb(r, &self.loose(0, 0, 0), r.tmax) {
            Some(t) => st.push((0, t)), // packed (level << 24 | y << 12 | x)
            None => return best,
        }
        while let Some((code, t)) = st.pop() {
            if t > best.t {
                continue;
            }
            let (l, y, x) = (code >> 24, (code >> 12) & 0xFFF, code & 0xFFF);
            let n = 1u32 << l;
            let c = self.base[l as usize] + y * n + x;
            let range = self.node_range(c);
            for (b, &id) in self.bx[range.clone()].iter().zip(&self.ids[range]) {
                consider(&mut best, r, b, id);
            }
            if l + 1 >= self.depth {
                continue;
            }
            // Children front-to-back: push farthest first so the nearest pops next.
            let mut kids = [(0u32, f32::INFINITY); 4];
            let mut nk = 0;
            for k in 0..4 {
                let (cx, cy) = (2 * x + k % 2, 2 * y + k / 2);
                let cc = self.base[l as usize + 1] + cy * 2 * n + cx;
                if self.subtree[cc as usize] == 0 {
                    continue;
                }
                if let Some(tc) = ray_aabb(r, &self.loose(l + 1, cx, cy), best.t.min(r.tmax)) {
                    kids[nk] = (((l + 1) << 24) | (cy << 12) | cx, tc);
                    nk += 1;
                }
            }
            kids[..nk].sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
            st.extend_from_slice(&kids[..nk]);
        }
        best
    }
}

// ------------------------------------------------------------------ BVH

#[derive(Clone, Copy, Debug)]
struct Node {
    b: Aabb,
    first: u32,
    count: u32,
}

/// Bounding volume hierarchy built with 16-bin SAH. Boxes are permuted into
/// leaf order during the build, so every leaf is a contiguous slice.
pub struct Bvh {
    nodes: Vec<Node>,
    bx: Vec<Aabb>,
    ids: Vec<u32>,
}

const BINS: usize = 16;
const LEAF_MAX: u32 = 4;

struct Split {
    cost: f32,
    axis: usize,
    bin: usize,
    lo: f32,
    scale: f32,
    lb: Aabb,
    rb: Aabb,
}

impl Bvh {
    pub fn build(boxes: &[Aabb]) -> Bvh {
        let mut items: Vec<(Aabb, u32)> = boxes.iter().copied().zip(0u32..).collect();
        let mut nodes = Vec::with_capacity(2 * boxes.len() / LEAF_MAX as usize + 1);
        let root = boxes.iter().fold(Aabb::EMPTY, |a, b| a.union(b));
        nodes.push(Node {
            b: root,
            first: 0,
            count: boxes.len() as u32,
        });
        Self::subdivide(&mut nodes, &mut items, 0, 0);
        Bvh {
            nodes,
            bx: items.iter().map(|i| i.0).collect(),
            ids: items.iter().map(|i| i.1).collect(),
        }
    }

    #[inline]
    fn bin_of(b: &Aabb, axis: usize, lo: f32, scale: f32) -> usize {
        (((b.center(axis) - lo) * scale) as usize).min(BINS - 1)
    }

    fn best_split(items: &[(Aabb, u32)]) -> Option<Split> {
        let cb = items.iter().fold(Aabb::EMPTY, |a, (bx, _)| {
            let c = [bx.center(0), bx.center(1)];
            a.union(&Aabb { min: c, max: c })
        });
        let count = items.len() as u32;
        let mut lo = [0.0f32; 2];
        let mut scale = [0.0f32; 2];
        let mut live = [false; 2];
        for axis in 0..2 {
            lo[axis] = cb.min[axis];
            live[axis] = cb.max[axis] > cb.min[axis];
            if live[axis] {
                scale[axis] = BINS as f32 / (cb.max[axis] - cb.min[axis]);
            }
        }
        if !live[0] && !live[1] {
            return None;
        }
        // One pass bins both axes at once.
        let mut cnt = [[0u32; BINS]; 2];
        let mut bb = [[Aabb::EMPTY; BINS]; 2];
        for (bx, _) in items {
            for axis in 0..2 {
                let k = Self::bin_of(bx, axis, lo[axis], scale[axis]);
                cnt[axis][k] += 1;
                bb[axis][k] = bb[axis][k].union(bx);
            }
        }
        let mut best: Option<Split> = None;
        for axis in (0..2).filter(|&a| live[a]) {
            let (cnt, bb) = (&cnt[axis], &bb[axis]);
            let mut right = [(0.0f32, Aabb::EMPTY); BINS];
            let (mut rb, mut rc) = (Aabb::EMPTY, 0u32);
            for k in (1..BINS).rev() {
                rb = rb.union(&bb[k]);
                rc += cnt[k];
                right[k] = (rc as f32 * rb.half_perimeter(), rb);
            }
            let (mut lb, mut lc) = (Aabb::EMPTY, 0u32);
            for k in 0..BINS - 1 {
                lb = lb.union(&bb[k]);
                lc += cnt[k];
                let cost = lc as f32 * lb.half_perimeter() + right[k + 1].0;
                if lc > 0 && lc < count && best.as_ref().is_none_or(|b| cost < b.cost) {
                    best = Some(Split {
                        cost,
                        axis,
                        bin: k,
                        lo: lo[axis],
                        scale: scale[axis],
                        lb,
                        rb: right[k + 1].1,
                    });
                }
            }
        }
        best
    }

    fn subdivide(nodes: &mut Vec<Node>, items: &mut [(Aabb, u32)], ni: usize, depth: u32) {
        let Node { b, first, count } = nodes[ni];
        if count <= LEAF_MAX || depth >= 60 {
            return;
        }
        let slice = &mut items[first as usize..(first + count) as usize];
        let Some(sp) = Self::best_split(slice) else {
            return; // all centroids coincide
        };
        if sp.cost >= count as f32 * b.half_perimeter() && count <= 16 {
            return; // a leaf is cheaper
        }
        // In-place partition by bin index (identical to the binning pass,
        // so the precomputed child bounds are exact).
        let (mut i, mut j) = (0usize, slice.len());
        while i < j {
            if Self::bin_of(&slice[i].0, sp.axis, sp.lo, sp.scale) <= sp.bin {
                i += 1;
            } else {
                j -= 1;
                slice.swap(i, j);
            }
        }
        let lc = i as u32;
        let l = nodes.len();
        nodes.push(Node {
            b: sp.lb,
            first,
            count: lc,
        });
        nodes.push(Node {
            b: sp.rb,
            first: first + lc,
            count: count - lc,
        });
        nodes[ni] = Node {
            b,
            first: l as u32,
            count: 0,
        };
        Self::subdivide(nodes, items, l, depth + 1);
        Self::subdivide(nodes, items, l + 1, depth + 1);
    }
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }
    #[inline]
    fn leaf(&self, n: &Node) -> std::ops::Range<usize> {
        n.first as usize..(n.first + n.count) as usize
    }
}

impl SpatialIndex for Bvh {
    fn query(&self, q: &Aabb, s: &mut Scratch, out: &mut Vec<u32>) {
        if self.bx.is_empty() {
            return;
        }
        s.stack.clear();
        s.stack.push(0);
        while let Some(ni) = s.stack.pop() {
            let n = &self.nodes[ni as usize];
            if !n.b.overlaps(q) {
                continue;
            }
            if n.count > 0 {
                let r = self.leaf(n);
                for (b, &id) in self.bx[r.clone()].iter().zip(&self.ids[r]) {
                    if b.overlaps(q) {
                        out.push(id);
                    }
                }
            } else {
                s.stack.push(n.first);
                s.stack.push(n.first + 1);
            }
        }
    }
    fn raycast(&self, r: &Ray, s: &mut Scratch) -> Hit {
        let mut best = NO_HIT;
        if self.bx.is_empty() {
            return best;
        }
        let st = &mut s.tstack;
        st.clear();
        st.push((0, 0.0));
        while let Some((ni, t)) = st.pop() {
            if t > best.t {
                continue; // a closer hit was found after this node was pushed
            }
            let n = &self.nodes[ni as usize];
            if n.count > 0 {
                let range = self.leaf(n);
                for (b, &id) in self.bx[range.clone()].iter().zip(&self.ids[range]) {
                    consider(&mut best, r, b, id);
                }
                continue;
            }
            let lim = best.t.min(r.tmax);
            let a = ray_aabb(r, &self.nodes[n.first as usize].b, lim);
            let b = ray_aabb(r, &self.nodes[n.first as usize + 1].b, lim);
            match (a, b) {
                (Some(ta), Some(tb)) => {
                    let (l, rr) = (n.first, n.first + 1);
                    if ta <= tb {
                        st.push((rr, tb));
                        st.push((l, ta));
                    } else {
                        st.push((l, ta));
                        st.push((rr, tb));
                    }
                }
                (Some(ta), None) => st.push((n.first, ta)),
                (None, Some(tb)) => st.push((n.first + 1, tb)),
                (None, None) => {}
            }
        }
        best
    }
}

/// Suggested grid cell / quadtree depth for a scene.
pub fn auto_params(boxes: &[Aabb], world: f32) -> (f32, u32) {
    let mut ext: Vec<f32> = boxes.iter().map(|b| b.extent()).collect();
    ext.sort_by(f32::total_cmp);
    let med = ext.get(ext.len() / 2).copied().unwrap_or(1.0).max(1e-3);
    let density_cell = world / (boxes.len().max(1) as f32).sqrt();
    // 1.5x the object/density scale balances query (bigger cells) vs ray DDA (smaller).
    let cell = (3.0 * med).max(1.5 * density_cell).min(world);
    let depth = ((world / cell).log2().floor() as u32 + 1).clamp(1, 11);
    (cell, depth)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_agree(sc: &Scene) {
        let (cell, depth) = auto_params(&sc.boxes, sc.world);
        let brute = Brute(&sc.boxes);
        let grid = Grid::build(&sc.boxes, sc.world, cell);
        let qt = LooseQuadtree::build(&sc.boxes, sc.world, depth);
        let bvh = Bvh::build(&sc.boxes);
        let idx: [&dyn SpatialIndex; 3] = [&grid, &qt, &bvh];
        let mut s = Scratch::default();
        let (mut a, mut b) = (Vec::new(), Vec::new());
        for q in &sc.queries {
            a.clear();
            brute.query(q, &mut s, &mut a);
            a.sort_unstable();
            for ix in idx {
                b.clear();
                ix.query(q, &mut s, &mut b);
                b.sort_unstable();
                assert_eq!(a, b);
            }
        }
        for r in &sc.rays {
            let h = brute.raycast(r, &mut s);
            for ix in idx {
                assert_eq!(ix.raycast(r, &mut s), h);
            }
        }
    }

    #[test]
    fn structures_match_brute_force() {
        all_agree(&gen_scene(3000, 300, 300, 5));
        all_agree(&gen_scene(50, 50, 50, 6));
    }

    #[test]
    fn ray_slab_basics() {
        let b = Aabb {
            min: [2.0, -1.0],
            max: [3.0, 1.0],
        };
        let r = Ray::new([0.0, 0.0], [1.0, 0.0], 10.0);
        assert_eq!(ray_aabb(&r, &b, 10.0), Some(2.0));
        assert_eq!(ray_aabb(&r, &b, 1.5), None, "beyond limit");
        let inside = Ray::new([2.5, 0.0], [0.0, 1.0], 10.0);
        assert_eq!(ray_aabb(&inside, &b, 10.0), Some(0.0));
        let away = Ray::new([0.0, 0.0], [-1.0, 0.0], 10.0);
        assert_eq!(ray_aabb(&away, &b, 10.0), None);
    }
}
