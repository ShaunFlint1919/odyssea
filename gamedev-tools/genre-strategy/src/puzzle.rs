//! Block-pushing puzzle solver for ASCII levels.
//!
//! Symbols: `#` wall, ` `/`-`/`_` floor, `.` goal, `$` block, `*` block on
//! goal, `@` player, `+` player on goal. Levels are separated by blank lines;
//! a line starting with `;` names the level that follows.
//!
//! The solver is a breadth-first search over (player, blocks) states, so the
//! reported move count is optimal. It prunes with precomputed dead squares
//! (cells from which a block can never reach a goal) and 2x2 freeze
//! deadlocks.

use crate::common::{GsError, GsResult};
use serde::Serialize;
use std::collections::VecDeque;

#[derive(Debug, Clone)]
pub struct Level {
    pub name: String,
    pub w: usize,
    pub h: usize,
    pub wall: Vec<bool>,
    pub goal: Vec<bool>,
    pub boxes: Vec<u16>,
    pub player: u16,
}

pub fn parse_levels(text: &str) -> GsResult<Vec<Level>> {
    let mut out = Vec::new();
    let mut name = String::new();
    let mut rows: Vec<&str> = Vec::new();
    let mut flush = |name: &mut String, rows: &mut Vec<&str>| -> GsResult<()> {
        if !rows.is_empty() {
            let n = if name.is_empty() {
                format!("level {}", out.len() + 1)
            } else {
                std::mem::take(name)
            };
            out.push(parse_level(&n, rows)?);
            rows.clear();
        }
        Ok(())
    };
    for line in text.lines() {
        let t = line.trim_end();
        if let Some(n) = t.trim_start().strip_prefix(';') {
            flush(&mut name, &mut rows)?;
            name = n.trim().to_string();
        } else if t.trim().is_empty() {
            flush(&mut name, &mut rows)?;
        } else {
            rows.push(t);
        }
    }
    flush(&mut name, &mut rows)?;
    Ok(out)
}

fn parse_level(name: &str, rows: &[&str]) -> GsResult<Level> {
    let h = rows.len();
    let w = rows.iter().map(|r| r.chars().count()).max().unwrap_or(0);
    if w * h > u16::MAX as usize {
        return Err(GsError::Invalid(format!("{name}: level too large")));
    }
    let mut lv = Level {
        name: name.to_string(),
        w,
        h,
        wall: vec![false; w * h],
        goal: vec![false; w * h],
        boxes: Vec::new(),
        player: u16::MAX,
    };
    for (y, row) in rows.iter().enumerate() {
        let chars: Vec<char> = row.chars().collect();
        for x in 0..w {
            let i = y * w + x;
            match chars.get(x).copied().unwrap_or(' ') {
                '#' => lv.wall[i] = true,
                ' ' | '-' | '_' => {}
                '.' => lv.goal[i] = true,
                '$' => lv.boxes.push(i as u16),
                '*' => {
                    lv.boxes.push(i as u16);
                    lv.goal[i] = true
                }
                '@' => lv.player = i as u16,
                '+' => {
                    lv.player = i as u16;
                    lv.goal[i] = true
                }
                c => {
                    return Err(GsError::Invalid(format!(
                        "{name}: unknown symbol '{c}' at ({x},{y})"
                    )))
                }
            }
        }
    }
    if lv.player == u16::MAX {
        return Err(GsError::Invalid(format!("{name}: no player")));
    }
    let goals = lv.goal.iter().filter(|g| **g).count();
    if lv.boxes.is_empty() || goals != lv.boxes.len() {
        return Err(GsError::Invalid(format!(
            "{name}: {} blocks but {goals} goals",
            lv.boxes.len()
        )));
    }
    lv.boxes.sort_unstable();
    Ok(lv)
}

#[derive(Debug, Clone, Serialize)]
pub struct Solution {
    pub name: String,
    /// "solved", "unsolvable" or "limit".
    pub status: String,
    pub moves: Option<usize>,
    pub pushes: Option<usize>,
    /// Moves as `udlr`; uppercase letters are pushes.
    pub path: Option<String>,
    pub states_explored: usize,
    pub dead_squares: usize,
    pub difficulty: Option<f64>,
}

const DIRS: [(i32, i32, char); 4] = [(0, -1, 'u'), (0, 1, 'd'), (-1, 0, 'l'), (1, 0, 'r')];

impl Level {
    fn step(&self, pos: u16, dx: i32, dy: i32) -> Option<u16> {
        let (x, y) = (
            (pos as usize % self.w) as i32,
            (pos as usize / self.w) as i32,
        );
        let (nx, ny) = (x + dx, y + dy);
        if nx < 0 || ny < 0 || nx >= self.w as i32 || ny >= self.h as i32 {
            return None;
        }
        let i = ny as usize * self.w + nx as usize;
        (!self.wall[i]).then_some(i as u16)
    }

    /// Cells from which a block can be pulled back from some goal ("live").
    pub fn live_squares(&self) -> Vec<bool> {
        let mut live = vec![false; self.w * self.h];
        let mut q: VecDeque<u16> = VecDeque::new();
        for (i, g) in self.goal.iter().enumerate() {
            if *g {
                live[i] = true;
                q.push_back(i as u16);
            }
        }
        while let Some(b) = q.pop_front() {
            for &(dx, dy, _) in &DIRS {
                if let Some(nb) = self.step(b, dx, dy) {
                    if self.step(nb, dx, dy).is_some() && !live[nb as usize] {
                        live[nb as usize] = true;
                        q.push_back(nb);
                    }
                }
            }
        }
        live
    }

    fn blocked(&self, x: i32, y: i32, boxes: &[u16]) -> Option<bool> {
        if x < 0 || y < 0 || x >= self.w as i32 || y >= self.h as i32 {
            return Some(false);
        }
        let i = y as usize * self.w + x as usize;
        if self.wall[i] {
            Some(false)
        } else if boxes.binary_search(&(i as u16)).is_ok() {
            Some(!self.goal[i])
        } else {
            None
        }
    }

    /// 2x2 freeze: four cells all walls/blocks, at least one block off-goal.
    fn frozen(&self, b: u16, boxes: &[u16]) -> bool {
        let (bx, by) = ((b as usize % self.w) as i32, (b as usize / self.w) as i32);
        for (ox, oy) in [(-1, -1), (0, -1), (-1, 0), (0, 0)] {
            let mut off_goal = false;
            let mut all = true;
            for (cx, cy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                match self.blocked(bx + ox + cx, by + oy + cy, boxes) {
                    Some(o) => off_goal |= o,
                    None => {
                        all = false;
                        break;
                    }
                }
            }
            if all && off_goal {
                return true;
            }
        }
        false
    }
}

/// Arena of fixed-width states (player followed by sorted blocks) with an
/// open-addressing index, so the BFS never allocates per state.
struct StateSet {
    stride: usize,
    data: Vec<u16>,
    /// Slot = (id + 1) | (hash high bits << 32); 0 = empty.
    table: Vec<u64>,
    mask: usize,
}

impl StateSet {
    fn new(stride: usize) -> Self {
        StateSet {
            stride,
            data: Vec::new(),
            table: vec![0; 1 << 12],
            mask: (1 << 12) - 1,
        }
    }

    fn len(&self) -> usize {
        self.data.len() / self.stride
    }

    fn get(&self, id: u32) -> &[u16] {
        let o = id as usize * self.stride;
        &self.data[o..o + self.stride]
    }

    fn hash(s: &[u16]) -> u64 {
        let mut h = crate::common::FxHasher::default();
        for &v in s {
            h.add(v as u64);
        }
        h.finish_u64()
    }

    /// Returns false if `s` was already present; otherwise stores it.
    fn insert(&mut self, s: &[u16]) -> bool {
        let h = Self::hash(s);
        let tag = h & 0xFFFF_FFFF_0000_0000;
        let mut i = h as usize & self.mask;
        loop {
            let slot = self.table[i];
            if slot == 0 {
                break;
            }
            if slot & 0xFFFF_FFFF_0000_0000 == tag && self.get((slot as u32) - 1) == s {
                return false;
            }
            i = (i + 1) & self.mask;
        }
        let id = self.len() as u64;
        self.table[i] = (id + 1) | tag;
        self.data.extend_from_slice(s);
        if self.len() * 2 > self.table.len() {
            self.grow();
        }
        true
    }

    fn grow(&mut self) {
        let size = self.table.len() * 2;
        let old = std::mem::replace(&mut self.table, vec![0; size]);
        self.mask = size - 1;
        for slot in old.into_iter().filter(|&s| s != 0) {
            let id = (slot as u32) - 1;
            let mut i = Self::hash(self.get(id)) as usize & self.mask;
            while self.table[i] != 0 {
                i = (i + 1) & self.mask;
            }
            self.table[i] = slot;
        }
    }
}

pub fn solve(level: &Level, max_states: usize) -> Solution {
    let live = level.live_squares();
    let dead_squares = (0..live.len())
        .filter(|&i| !level.wall[i] && !live[i])
        .count();
    // nbr[d][pos]: neighbouring floor cell in direction d, or u16::MAX.
    let nbr: Vec<Vec<u16>> = DIRS
        .iter()
        .map(|&(dx, dy, _)| {
            (0..level.w * level.h)
                .map(|p| level.step(p as u16, dx, dy).unwrap_or(u16::MAX))
                .collect()
        })
        .collect();
    let stride = level.boxes.len() + 1;
    let mut states = StateSet::new(stride);
    let mut parent: Vec<(u32, u8)> = Vec::new();
    let mut start = vec![level.player];
    start.extend(&level.boxes);
    states.insert(&start);
    parent.push((u32::MAX, b' '));
    let mut q = VecDeque::from([0u32]);
    let mut cur = vec![0u16; stride];
    let mut next = vec![0u16; stride];
    let mut done = None;
    let mut status = "unsolvable";

    if level.boxes.iter().all(|b| level.goal[*b as usize]) {
        done = Some(0u32);
    }
    while done.is_none() {
        let Some(si) = q.pop_front() else { break };
        if states.len() >= max_states {
            status = "limit";
            break;
        }
        cur.copy_from_slice(states.get(si));
        for (d, &(_, _, ch)) in DIRS.iter().enumerate() {
            let step = &nbr[d];
            let np = step[cur[0] as usize];
            if np == u16::MAX {
                continue;
            }
            next.copy_from_slice(&cur);
            next[0] = np;
            let mut mv = ch as u8;
            if let Ok(k) = cur[1..].binary_search(&np) {
                let nb = step[np as usize];
                if nb == u16::MAX {
                    continue;
                }
                if cur[1..].binary_search(&nb).is_ok() || !live[nb as usize] {
                    continue;
                }
                next[1 + k] = nb;
                next[1..].sort_unstable();
                if level.frozen(nb, &next[1..]) {
                    continue;
                }
                mv = mv.to_ascii_uppercase();
            }
            if !states.insert(&next) {
                continue;
            }
            let id = (states.len() - 1) as u32;
            let solved = next[1..].iter().all(|b| level.goal[*b as usize]);
            parent.push((si, mv));
            if solved {
                done = Some(id);
                break;
            }
            q.push_back(id);
        }
    }

    let explored = states.len();
    match done {
        Some(mut id) => {
            let mut path = Vec::new();
            while parent[id as usize].0 != u32::MAX {
                path.push(parent[id as usize].1 as char);
                id = parent[id as usize].0;
            }
            path.reverse();
            let pushes = path.iter().filter(|c| c.is_ascii_uppercase()).count();
            let difficulty = pushes as f64 + 2.0 * (explored as f64).log2();
            Solution {
                name: level.name.clone(),
                status: "solved".into(),
                moves: Some(path.len()),
                pushes: Some(pushes),
                path: Some(path.into_iter().collect()),
                states_explored: explored,
                dead_squares,
                difficulty: Some((difficulty * 10.0).round() / 10.0),
            }
        }
        None => Solution {
            name: level.name.clone(),
            status: status.into(),
            moves: None,
            pushes: None,
            path: None,
            states_explored: explored,
            dead_squares,
            difficulty: None,
        },
    }
}

pub fn render(sols: &[Solution]) -> String {
    let mut s = String::new();
    for r in sols {
        match r.status.as_str() {
            "solved" => {
                s += &format!(
                    "[ok]   {}: {} moves, {} pushes, difficulty {:.1}, {} states, {} dead squares\n       {}\n",
                    r.name,
                    r.moves.unwrap_or(0),
                    r.pushes.unwrap_or(0),
                    r.difficulty.unwrap_or(0.0),
                    r.states_explored,
                    r.dead_squares,
                    r.path.as_deref().unwrap_or("")
                )
            }
            other => {
                s += &format!(
                    "[FAIL] {}: {} after {} states\n",
                    r.name, other, r.states_explored
                )
            }
        }
    }
    let bad = sols.iter().filter(|r| r.status != "solved").count();
    s += &format!(
        "{} level(s), {} failing\nRESULT: {}\n",
        sols.len(),
        bad,
        if bad == 0 { "pass" } else { "fail" }
    );
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solves_simple_level_optimally() {
        let lv = parse_levels("#####\n#@$.#\n#####\n").unwrap();
        let s = solve(&lv[0], 10_000);
        assert_eq!(s.status, "solved");
        assert_eq!(s.moves, Some(1));
        assert_eq!(s.path.as_deref(), Some("R"));
    }

    #[test]
    fn detects_unsolvable_corner_block() {
        let text = "; stuck\n######\n#$  .#\n#  @ #\n######\n";
        let lv = parse_levels(text).unwrap();
        assert_eq!(lv[0].name, "stuck");
        let s = solve(&lv[0], 10_000);
        assert_eq!(s.status, "unsolvable");
        assert!(s.dead_squares > 0);
    }

    #[test]
    fn state_set_dedupes_across_growth() {
        let mut set = StateSet::new(3);
        for i in 0..20_000u16 {
            assert!(set.insert(&[i, i / 7, 3]));
        }
        for i in (0..20_000u16).step_by(13) {
            assert!(!set.insert(&[i, i / 7, 3]));
        }
        assert_eq!(set.len(), 20_000);
        assert_eq!(set.get(1234), &[1234, 1234 / 7, 3]);
    }

    #[test]
    fn rejects_mismatched_goals() {
        assert!(parse_levels("####\n#@$#\n####\n").is_err());
    }
}
