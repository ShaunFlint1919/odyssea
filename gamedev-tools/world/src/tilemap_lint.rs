//! Tilemap JSON validator: layer sizes, unknown tile ids, collision holes and border
//! leaks, spawn points inside walls, out-of-bounds and unreachable objects.

use crate::common::{WorldError, N4};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Deserialize)]
pub struct Tilemap {
    pub width: usize,
    pub height: usize,
    pub tileset: Vec<TileInfo>,
    pub layers: Vec<Layer>,
    #[serde(default)]
    pub objects: Vec<Object>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TileInfo {
    pub id: u32,
    pub name: String,
    /// Tile visually reads as a wall; must be backed by collision.
    #[serde(default)]
    pub solid: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Layer {
    pub name: String,
    pub width: usize,
    pub height: usize,
    /// Row-major tile ids; 0 means empty.
    pub data: Vec<u32>,
    /// Marks the collision layer (non-zero = blocked).
    #[serde(default)]
    pub collision: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Object {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub x: f64,
    pub y: f64,
    #[serde(default = "one")]
    pub w: f64,
    #[serde(default = "one")]
    pub h: f64,
}

fn one() -> f64 {
    1.0
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Issue {
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct LintOptions {
    /// Allow walkable cells on the map border (e.g. levels that scroll into others).
    pub allow_open_border: bool,
}

pub fn parse(text: &str) -> Result<Tilemap, WorldError> {
    crate::common::parse_json(text)
}

pub fn lint(m: &Tilemap, opts: &LintOptions) -> Vec<Issue> {
    let mut issues = Vec::new();
    let mut push = |severity, code, message: String| {
        issues.push(Issue {
            severity,
            code,
            message,
        })
    };
    let tiles: BTreeMap<u32, &TileInfo> = m.tileset.iter().map(|t| (t.id, t)).collect();
    if tiles.len() != m.tileset.len() {
        push(
            Severity::Error,
            "duplicate-tile-id",
            "tileset contains duplicate ids".into(),
        );
    }
    let n = m.width * m.height;
    let mut valid_layers = Vec::new();
    for l in &m.layers {
        if l.width != m.width || l.height != m.height {
            push(
                Severity::Error,
                "layer-size",
                format!(
                    "layer '{}' is {}x{}, map is {}x{}",
                    l.name, l.width, l.height, m.width, m.height
                ),
            );
            continue;
        }
        if l.data.len() != n {
            push(
                Severity::Error,
                "layer-data-len",
                format!(
                    "layer '{}' has {} cells, expected {n}",
                    l.name,
                    l.data.len()
                ),
            );
            continue;
        }
        let mut unknown: BTreeSet<u32> = BTreeSet::new();
        for &id in &l.data {
            if id != 0 && !tiles.contains_key(&id) {
                unknown.insert(id);
            }
        }
        for id in unknown {
            let count = l.data.iter().filter(|&&d| d == id).count();
            push(
                Severity::Error,
                "unknown-tile",
                format!(
                    "layer '{}' uses unknown tile id {id} ({count} cells)",
                    l.name
                ),
            );
        }
        valid_layers.push(l);
    }
    let collision: Vec<&Layer> = valid_layers
        .iter()
        .copied()
        .filter(|l| l.collision)
        .collect();
    if collision.is_empty() {
        push(
            Severity::Error,
            "no-collision",
            "map has no valid collision layer".into(),
        );
        return issues;
    }
    if collision.len() > 1 {
        push(
            Severity::Warning,
            "multi-collision",
            "several collision layers; they are merged".into(),
        );
    }
    let blocked: Vec<bool> = (0..n)
        .map(|i| collision.iter().any(|l| l.data[i] != 0))
        .collect();
    // Collision holes: a visually solid tile with no collision behind it.
    for l in valid_layers.iter().filter(|l| !l.collision) {
        let mut holes = Vec::new();
        for (i, &id) in l.data.iter().enumerate() {
            if tiles.get(&id).is_some_and(|t| t.solid) && !blocked[i] {
                holes.push((i % m.width, i / m.width));
            }
        }
        if !holes.is_empty() {
            let shown: Vec<String> = holes
                .iter()
                .take(5)
                .map(|(x, y)| format!("({x},{y})"))
                .collect();
            push(
                Severity::Error,
                "collision-hole",
                format!(
                    "layer '{}': {} solid tiles without collision, e.g. {}",
                    l.name,
                    holes.len(),
                    shown.join(" ")
                ),
            );
        }
    }
    // Objects: bounds and spawn-in-wall.
    let cell = |o: &Object| -> Option<usize> {
        let (cx, cy) = (o.x.floor(), o.y.floor());
        if cx < 0.0 || cy < 0.0 || cx as usize >= m.width || cy as usize >= m.height {
            None
        } else {
            Some(cy as usize * m.width + cx as usize)
        }
    };
    let mut names = BTreeSet::new();
    for o in &m.objects {
        if !names.insert(o.name.as_str()) {
            push(
                Severity::Warning,
                "duplicate-object",
                format!("object name '{}' is used twice", o.name),
            );
        }
        let oob =
            o.x < 0.0 || o.y < 0.0 || o.x + o.w > m.width as f64 || o.y + o.h > m.height as f64;
        if oob {
            push(
                Severity::Error,
                "object-out-of-bounds",
                format!(
                    "object '{}' at ({}, {}) size {}x{} leaves the map",
                    o.name, o.x, o.y, o.w, o.h
                ),
            );
            continue;
        }
        if o.kind == "spawn" && cell(o).is_some_and(|i| blocked[i]) {
            push(
                Severity::Error,
                "spawn-in-wall",
                format!(
                    "spawn '{}' at ({}, {}) is inside collision",
                    o.name, o.x, o.y
                ),
            );
        }
    }
    // Reachability from the first valid spawn.
    let start = m
        .objects
        .iter()
        .filter(|o| o.kind == "spawn")
        .find_map(|o| cell(o).filter(|&i| !blocked[i]));
    match start {
        None => push(
            Severity::Warning,
            "no-spawn",
            "no usable spawn point; reachability not checked".into(),
        ),
        Some(s) => {
            let reach = flood(&blocked, m.width, m.height, s);
            if !opts.allow_open_border {
                let leaks: Vec<usize> = (0..n)
                    .filter(|&i| {
                        let (x, y) = (i % m.width, i / m.width);
                        reach[i] && (x == 0 || y == 0 || x + 1 == m.width || y + 1 == m.height)
                    })
                    .collect();
                if let Some(&i) = leaks.first() {
                    push(
                        Severity::Error,
                        "border-leak",
                        format!(
                            "{} reachable border cells (player can leave the map), first at ({},{})",
                            leaks.len(),
                            i % m.width,
                            i / m.width
                        ),
                    );
                }
            }
            for o in m.objects.iter().filter(|o| o.kind != "spawn") {
                if let Some(i) = cell(o) {
                    if !blocked[i] && !reach[i] {
                        push(
                            Severity::Warning,
                            "unreachable-object",
                            format!(
                                "object '{}' ({}) is not reachable from spawn",
                                o.name, o.kind
                            ),
                        );
                    }
                }
            }
        }
    }
    issues.sort_by(|a, b| b.severity.cmp(&a.severity).then(a.code.cmp(b.code)));
    issues
}

fn flood(blocked: &[bool], w: usize, h: usize, start: usize) -> Vec<bool> {
    let mut seen = vec![false; blocked.len()];
    let mut stack = vec![start];
    seen[start] = true;
    while let Some(i) = stack.pop() {
        let (x, y) = ((i % w) as i64, (i / w) as i64);
        for (ox, oy) in N4 {
            let (nx, ny) = (x + ox, y + oy);
            if nx < 0 || ny < 0 || nx >= w as i64 || ny >= h as i64 {
                continue;
            }
            let j = ny as usize * w + nx as usize;
            if !seen[j] && !blocked[j] {
                seen[j] = true;
                stack.push(j);
            }
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Tilemap {
        // 5x4 room: border walls, open interior.
        let w = 5;
        let h = 4;
        let mut walls = vec![0u32; w * h];
        for y in 0..h {
            for x in 0..w {
                if x == 0 || y == 0 || x == w - 1 || y == h - 1 {
                    walls[y * w + x] = 1;
                }
            }
        }
        Tilemap {
            width: w,
            height: h,
            tileset: vec![TileInfo {
                id: 1,
                name: "wall".into(),
                solid: true,
            }],
            layers: vec![
                Layer {
                    name: "ground".into(),
                    width: w,
                    height: h,
                    data: walls.clone(),
                    collision: false,
                },
                Layer {
                    name: "col".into(),
                    width: w,
                    height: h,
                    data: walls,
                    collision: true,
                },
            ],
            objects: vec![Object {
                name: "p1".into(),
                kind: "spawn".into(),
                x: 1.5,
                y: 1.5,
                w: 1.0,
                h: 1.0,
            }],
        }
    }

    fn codes(m: &Tilemap) -> Vec<&'static str> {
        lint(m, &LintOptions::default())
            .iter()
            .map(|i| i.code)
            .collect()
    }

    #[test]
    fn clean_map_passes() {
        assert!(codes(&base()).is_empty());
    }

    #[test]
    fn detects_spawn_in_wall_and_unknown_tile() {
        let mut m = base();
        m.objects[0].x = 0.2;
        m.layers[0].data[6] = 99;
        let c = codes(&m);
        assert!(c.contains(&"spawn-in-wall"));
        assert!(c.contains(&"unknown-tile"));
    }

    #[test]
    fn detects_hole_and_leak() {
        let mut m = base();
        m.layers[1].data[2] = 0; // remove collision at top border (2,0)
        let c = codes(&m);
        assert!(c.contains(&"collision-hole"));
        assert!(c.contains(&"border-leak"));
    }

    #[test]
    fn detects_size_mismatch() {
        let mut m = base();
        m.layers[0].width = 6;
        assert!(codes(&m).contains(&"layer-size"));
    }
}
