//! Skyline bottom-left rectangle packer (allocation only on insert).

#[derive(Clone, Copy, Debug)]
struct Node {
    x: u32,
    y: u32,
    w: u32,
}

#[derive(Clone, Debug)]
pub struct Skyline {
    width: u32,
    height: u32,
    nodes: Vec<Node>,
    max_x: u32,
    max_y: u32,
}

impl Skyline {
    pub fn new(width: u32, height: u32) -> Self {
        Skyline {
            width,
            height,
            nodes: vec![Node {
                x: 0,
                y: 0,
                w: width,
            }],
            max_x: 0,
            max_y: 0,
        }
    }

    /// Bounding box of everything placed so far.
    pub fn used_extent(&self) -> (u32, u32) {
        (self.max_x.max(1), self.max_y.max(1))
    }

    /// y at which a `w x h` rect fits starting at node `i`, if any.
    fn fit(&self, i: usize, w: u32, h: u32) -> Option<u32> {
        let x = self.nodes[i].x;
        if x + w > self.width {
            return None;
        }
        let mut left = w;
        let mut y = 0;
        let mut j = i;
        while left > 0 {
            let n = self.nodes.get(j)?;
            y = y.max(n.y);
            if y + h > self.height {
                return None;
            }
            left = left.saturating_sub(n.w);
            j += 1;
        }
        Some(y)
    }

    /// Places a rect; returns its top-left corner.
    pub fn insert(&mut self, w: u32, h: u32) -> Option<(u32, u32)> {
        let mut best: Option<(usize, u32, u32, u32)> = None; // (i, x, y, node_w)
        for i in 0..self.nodes.len() {
            if let Some(y) = self.fit(i, w, h) {
                let n = self.nodes[i];
                let better = match best {
                    None => true,
                    Some((_, bx, by, bw)) => (y + h, n.w, n.x) < (by + h, bw, bx),
                };
                if better {
                    best = Some((i, n.x, y, n.w));
                }
            }
        }
        let (i, x, y, _) = best?;
        self.nodes.insert(i, Node { x, y: y + h, w });
        // Trim nodes now covered by the new one.
        let j = i + 1;
        while j < self.nodes.len() {
            let prev_end = self.nodes[j - 1].x + self.nodes[j - 1].w;
            let n = &mut self.nodes[j];
            if n.x >= prev_end {
                break;
            }
            let shrink = prev_end - n.x;
            if n.w <= shrink {
                self.nodes.remove(j);
            } else {
                n.x += shrink;
                n.w -= shrink;
                break;
            }
        }
        // Merge equal-height neighbours.
        let mut k = 0;
        while k + 1 < self.nodes.len() {
            if self.nodes[k].y == self.nodes[k + 1].y {
                self.nodes[k].w += self.nodes[k + 1].w;
                self.nodes.remove(k + 1);
            } else {
                k += 1;
            }
        }
        self.max_x = self.max_x.max(x + w);
        self.max_y = self.max_y.max(y + h);
        Some((x, y))
    }
}
