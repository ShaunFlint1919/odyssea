//! Track source (designer JSON) → validated, compiled `.rctrk`.
//!
//! Pipeline: parse → structural validation → Catmull-Rom sampling →
//! geometric validation (self-intersection, corner radius vs width, parallel
//! sections too close) → gates/pickups/racing line → [`rc_core::Track::build`].

use rc_core::diag::{has_errors, Diagnostic};
use rc_core::track::{PickupSpawn, Surface, TrackKind, TrackMeta, TrackParts, TrackSample};
use rc_core::vehicle::PickupKind;
use rc_core::{Fx, Track, V2};
use serde::{Deserialize, Serialize};

fn default_laps() -> u8 {
    3
}
fn default_true() -> bool {
    true
}
fn default_margin() -> f64 {
    1.5
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct TrackSource {
    pub name: String,
    pub kind: TrackKind,
    #[serde(default = "default_laps")]
    pub laps: u8,
    /// Fastest legitimate lap the designer believes possible (anti-cheat floor).
    #[serde(default)]
    pub min_lap_ms: u32,
    #[serde(default = "default_true")]
    pub closed: bool,
    #[serde(default)]
    pub default_surface: Option<Surface>,
    #[serde(default = "default_margin")]
    pub wall_margin: f64,
    #[serde(default)]
    pub bounds: Option<Bounds>,
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub surface_zones: Vec<SurfaceZone>,
    pub checkpoints: Vec<usize>,
    #[serde(default)]
    pub pickups: Vec<PickupPlacement>,
    #[serde(default)]
    pub racing_line: Vec<[f64; 2]>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    pub min: [f64; 2],
    pub max: [f64; 2],
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Node {
    pub pos: [f64; 2],
    pub width: f64,
    #[serde(default)]
    pub surface: Option<Surface>,
}

/// Overrides the surface of segments `from..=to` (segment i runs node i → i+1).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct SurfaceZone {
    pub from: usize,
    pub to: usize,
    pub surface: Surface,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct PickupPlacement {
    pub node: usize,
    /// Lateral offset from the centerline in metres (left positive).
    #[serde(default)]
    pub offset: f64,
    pub kind: PickupKind,
}

#[derive(Clone, Debug)]
pub struct CompileOptions {
    pub sample_spacing: f64,
    pub grid_cell: f64,
    pub min_width: f64,
    pub max_width: f64,
    pub min_checkpoints: usize,
    pub min_checkpoint_spacing: f64,
}

impl Default for CompileOptions {
    fn default() -> Self {
        CompileOptions {
            sample_spacing: 1.0,
            grid_cell: 8.0,
            min_width: 3.0,
            max_width: 40.0,
            min_checkpoints: 3,
            min_checkpoint_spacing: 10.0,
        }
    }
}

pub fn parse_source(text: &str) -> Result<TrackSource, Diagnostic> {
    serde_json::from_str(text).map_err(|e| {
        Diagnostic::error("E000", format!("invalid track JSON: {e}")).at(format!(
            "line {} col {}",
            e.line(),
            e.column()
        ))
    })
}

fn default_surface(kind: TrackKind) -> Surface {
    match kind {
        TrackKind::Street => Surface::Asphalt,
        TrackKind::OffRoad => Surface::Dirt,
        TrackKind::Indoor => Surface::IndoorFloor,
    }
}

/// Structural checks that don't need sampled geometry.
pub fn validate_structure(src: &TrackSource, opts: &CompileOptions) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    let n = src.nodes.len();
    if !src.closed {
        d.push(
            Diagnostic::error("E102", "track is not a closed loop (`closed: false`)")
                .hint("circuit racing needs a loop; set `closed: true` and make the last node lead back to node 0"),
        );
    }
    if n < 4 {
        d.push(Diagnostic::error(
            "E100",
            format!("track has {n} nodes; at least 4 are required"),
        ));
        return d;
    }
    if src.laps == 0 {
        d.push(Diagnostic::error("E112", "laps must be >= 1"));
    }
    if src.wall_margin < 0.0 || src.wall_margin > 20.0 {
        d.push(Diagnostic::error(
            "E113",
            format!("wall_margin {} outside 0..=20 m", src.wall_margin),
        ));
    }
    for (i, node) in src.nodes.iter().enumerate() {
        let [x, y] = node.pos;
        if !x.is_finite() || !y.is_finite() || !node.width.is_finite() {
            d.push(
                Diagnostic::error("E101", "non-finite coordinate or width").at(format!("node {i}")),
            );
            continue;
        }
        if x.abs() > 15_000.0 || y.abs() > 15_000.0 {
            d.push(
                Diagnostic::error(
                    "E104",
                    format!("node at ({x}, {y}) exceeds the ±15 km fixed-point world"),
                )
                .at(format!("node {i}")),
            );
        }
        if node.width < opts.min_width || node.width > opts.max_width {
            d.push(
                Diagnostic::error(
                    "E103",
                    format!(
                        "width {} m outside allowed {}..={} m",
                        node.width, opts.min_width, opts.max_width
                    ),
                )
                .at(format!("node {i}")),
            );
        }
        if let Some(b) = src.bounds {
            if x < b.min[0] || y < b.min[1] || x > b.max[0] || y > b.max[1] {
                d.push(
                    Diagnostic::error(
                        "E104",
                        format!(
                            "node ({x}, {y}) is outside declared bounds {:?}..{:?}",
                            b.min, b.max
                        ),
                    )
                    .at(format!("node {i}")),
                );
            }
        }
        let next = &src.nodes[(i + 1) % n];
        let gap = ((next.pos[0] - x).powi(2) + (next.pos[1] - y).powi(2)).sqrt();
        if gap < 0.1 && i != n - 1 {
            d.push(
                Diagnostic::error("E101", "duplicate consecutive node (< 0.1 m apart)")
                    .at(format!("node {i}")),
            );
        }
        if let Some(s) = node.surface {
            check_surface(src.kind, s, &format!("node {i}"), &mut d);
        }
    }
    if let Some(s) = src.default_surface {
        check_surface(src.kind, s, "default_surface", &mut d);
    }
    // Checkpoints.
    let cps = &src.checkpoints;
    if cps.len() < opts.min_checkpoints {
        d.push(Diagnostic::error(
            "E105",
            format!(
                "{} checkpoints; at least {} required",
                cps.len(),
                opts.min_checkpoints
            ),
        ));
    }
    if cps.first().copied() != Some(0) {
        d.push(Diagnostic::error(
            "E105",
            "checkpoint list must start with node 0 (start/finish line)",
        ));
    }
    for w in cps.windows(2) {
        if w[1] <= w[0] {
            d.push(
                Diagnostic::error(
                    "E105",
                    format!(
                        "checkpoints out of order: node {} follows node {}",
                        w[1], w[0]
                    ),
                )
                .hint("list checkpoint nodes in strictly increasing driving order"),
            );
        }
    }
    for &c in cps {
        if c >= n {
            d.push(Diagnostic::error(
                "E105",
                format!("checkpoint references node {c} but track has {n} nodes"),
            ));
        }
    }
    // Zones.
    let mut covered = vec![false; n];
    for (zi, z) in src.surface_zones.iter().enumerate() {
        let loc = format!("surface_zones[{zi}]");
        if z.from > z.to || z.to >= n {
            d.push(
                Diagnostic::error(
                    "E106",
                    format!("invalid range {}..={} (track has {n} nodes)", z.from, z.to),
                )
                .at(loc),
            );
            continue;
        }
        for c in covered.iter_mut().take(z.to + 1).skip(z.from) {
            if *c {
                d.push(
                    Diagnostic::error("E106", "overlaps an earlier surface zone").at(loc.clone()),
                );
                break;
            }
            *c = true;
        }
        check_surface(src.kind, z.surface, &loc, &mut d);
    }
    for (pi, p) in src.pickups.iter().enumerate() {
        if p.node >= n {
            d.push(
                Diagnostic::error(
                    "E110",
                    format!("pickup references node {} (track has {n})", p.node),
                )
                .at(format!("pickups[{pi}]")),
            );
        } else if p.offset.abs() > src.nodes[p.node].width / 2.0 - 0.5 {
            d.push(
                Diagnostic::error(
                    "E110",
                    format!(
                        "offset {} m puts the pickup off the track surface",
                        p.offset
                    ),
                )
                .at(format!("pickups[{pi}]")),
            );
        }
    }
    if src.min_lap_ms == 0 {
        d.push(
            Diagnostic::warning(
                "W204",
                "min_lap_ms is 0, so the replay verifier cannot flag impossibly fast laps",
            )
            .hint("set it to ~90% of the developer best lap"),
        );
    }
    d
}

fn check_surface(kind: TrackKind, s: Surface, loc: &str, d: &mut Vec<Diagnostic>) {
    if s == Surface::Verge {
        d.push(
            Diagnostic::error(
                "E107",
                "`verge` is reserved for run-off areas and cannot be painted",
            )
            .at(loc),
        );
    } else if !kind.allowed_surfaces().contains(&s) {
        d.push(
            Diagnostic::warning(
                "W107",
                format!("surface {s:?} is unusual for a {kind:?} track"),
            )
            .at(loc),
        );
    }
}

fn catmull(p0: [f64; 2], p1: [f64; 2], p2: [f64; 2], p3: [f64; 2], t: f64) -> [f64; 2] {
    let t2 = t * t;
    let t3 = t2 * t;
    let f = |a: f64, b: f64, c: f64, d: f64| {
        0.5 * ((2.0 * b)
            + (-a + c) * t
            + (2.0 * a - 5.0 * b + 4.0 * c - d) * t2
            + (-a + 3.0 * b - 3.0 * c + d) * t3)
    };
    [f(p0[0], p1[0], p2[0], p3[0]), f(p0[1], p1[1], p2[1], p3[1])]
}

/// Sampled centerline in f64 (compile-time only) plus node→sample map.
pub struct Sampled {
    pub pos: Vec<[f64; 2]>,
    pub width: Vec<f64>,
    pub surface: Vec<Surface>,
    pub node_sample: Vec<usize>,
}

pub fn sample(src: &TrackSource, nodes: &[Node], spacing: f64) -> Sampled {
    let n = nodes.len();
    let base = src.default_surface.unwrap_or(default_surface(src.kind));
    let seg_surface = |i: usize| {
        src.surface_zones
            .iter()
            .find(|z| i >= z.from && i <= z.to)
            .map(|z| z.surface)
            .or(nodes[i].surface)
            .unwrap_or(base)
    };
    let mut out = Sampled {
        pos: vec![],
        width: vec![],
        surface: vec![],
        node_sample: vec![],
    };
    for i in 0..n {
        let p0 = nodes[(i + n - 1) % n].pos;
        let p1 = nodes[i].pos;
        let p2 = nodes[(i + 1) % n].pos;
        let p3 = nodes[(i + 2) % n].pos;
        let chord = ((p2[0] - p1[0]).powi(2) + (p2[1] - p1[1]).powi(2)).sqrt();
        let steps = (chord / spacing).ceil().max(1.0) as usize;
        out.node_sample.push(out.pos.len());
        let surf = seg_surface(i);
        for s in 0..steps {
            let t = s as f64 / steps as f64;
            out.pos.push(catmull(p0, p1, p2, p3, t));
            out.width
                .push(nodes[i].width + (nodes[(i + 1) % n].width - nodes[i].width) * t);
            out.surface.push(surf);
        }
    }
    out
}

fn node_of(s: &Sampled, sample: usize) -> usize {
    s.node_sample
        .partition_point(|&ns| ns <= sample)
        .saturating_sub(1)
}

/// Geometric checks on the sampled centerline.
pub fn validate_geometry(s: &Sampled, margin: f64, opts: &CompileOptions) -> Vec<Diagnostic> {
    let mut d = Vec::new();
    let n = s.pos.len();
    let dist = |a: [f64; 2], b: [f64; 2]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
    // Cumulative distance.
    let mut cum = vec![0.0; n + 1];
    for i in 0..n {
        cum[i + 1] = cum[i] + dist(s.pos[i], s.pos[(i + 1) % n]);
    }
    let total = cum[n];

    // Self-intersection (exact, in fixed point).
    let fx: Vec<V2> = s.pos.iter().map(|p| V2::from_f64(p[0], p[1])).collect();
    let mut reported = 0;
    'outer: for i in 0..n {
        for j in (i + 2)..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            if rc_core::math::segments_intersect(fx[i], fx[(i + 1) % n], fx[j], fx[(j + 1) % n]) {
                d.push(
                    Diagnostic::error(
                        "E108",
                        format!(
                            "centerline crosses itself (near node {} and node {})",
                            node_of(s, i),
                            node_of(s, j)
                        ),
                    )
                    .at(format!("({:.1}, {:.1})", s.pos[i][0], s.pos[i][1]))
                    .hint("move nodes apart; overpasses are not supported by the 2D rules"),
                );
                reported += 1;
                if reported >= 5 {
                    break 'outer;
                }
            }
        }
    }

    // Corner radius vs half width, measured over a ~3 m baseline.
    let k = ((3.0 / opts.sample_spacing).round() as usize).max(1);
    let mut last_warn_node = usize::MAX;
    for i in 0..n {
        let a = s.pos[(i + n - k) % n];
        let b = s.pos[i];
        let c = s.pos[(i + k) % n];
        let (ab, bc, ca) = (dist(a, b), dist(b, c), dist(c, a));
        let area2 = ((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs();
        if area2 < 1e-9 {
            continue;
        }
        let radius = ab * bc * ca / (2.0 * area2);
        let hw = s.width[i] / 2.0;
        let node = node_of(s, i);
        if radius < hw && node != last_warn_node {
            last_warn_node = node;
            d.push(
                Diagnostic::warning(
                    "W201",
                    format!("corner radius {radius:.1} m is tighter than the half-width {hw:.1} m; the inner edge folds over"),
                )
                .at(format!("node {node}"))
                .hint("widen the corner, add a node, or narrow the track here"),
            );
        }
    }

    // Distinct parts of the track whose walls overlap.
    let mut close_pairs = 0;
    let stride = ((2.0 / opts.sample_spacing).round() as usize).max(1);
    for i in (0..n).step_by(stride) {
        for j in ((i + stride)..n).step_by(stride) {
            let along = (cum[j] - cum[i]).min(total - (cum[j] - cum[i]));
            let need = s.width[i] / 2.0 + s.width[j] / 2.0 + 2.0 * margin;
            if along < need * 2.5 {
                continue;
            }
            let gap = dist(s.pos[i], s.pos[j]);
            if gap < need {
                close_pairs += 1;
                if close_pairs <= 3 {
                    d.push(
                        Diagnostic::warning(
                            "W203",
                            format!(
                                "track sections near node {} and node {} are {gap:.1} m apart but need {need:.1} m (walls overlap)",
                                node_of(s, i),
                                node_of(s, j)
                            ),
                        )
                        .hint("the spatial lookup may snap cars to the wrong section here"),
                    );
                }
            }
        }
    }
    if total < 50.0 {
        d.push(Diagnostic::warning(
            "W202",
            format!("lap length is only {total:.1} m"),
        ));
    }
    d
}

pub struct CompileOutput {
    pub track: Track,
    pub diagnostics: Vec<Diagnostic>,
}

/// Full pipeline. Returns `Err(diagnostics)` if any error-level diagnostic fired.
pub fn compile(src: &TrackSource, opts: &CompileOptions) -> Result<CompileOutput, Vec<Diagnostic>> {
    let mut diags = validate_structure(src, opts);
    if has_errors(&diags) {
        return Err(diags);
    }
    let mut nodes = src.nodes.clone();
    let n = nodes.len();
    let (f, l) = (nodes[0].pos, nodes[n - 1].pos);
    if ((f[0] - l[0]).powi(2) + (f[1] - l[1]).powi(2)).sqrt() < 0.1 {
        diags.push(
            Diagnostic::warning(
                "W101",
                "last node duplicates node 0; dropping it (loops close implicitly)",
            )
            .at(format!("node {}", n - 1)),
        );
        nodes.pop();
    }
    let sampled = sample(src, &nodes, opts.sample_spacing);
    diags.extend(validate_geometry(&sampled, src.wall_margin, opts));
    if has_errors(&diags) {
        return Err(diags);
    }

    let samples: Vec<TrackSample> = (0..sampled.pos.len())
        .map(|i| {
            TrackSample::new(
                V2::from_f64(sampled.pos[i][0], sampled.pos[i][1]),
                Fx::from_f64(sampled.width[i] / 2.0),
                sampled.surface[i],
            )
        })
        .collect();
    let checkpoint_samples: Vec<u32> = src
        .checkpoints
        .iter()
        .map(|&c| sampled.node_sample[c.min(nodes.len() - 1)] as u32)
        .collect();
    // Gate spacing.
    for w in src.checkpoints.windows(2) {
        let (a, b) = (
            sampled.pos[sampled.node_sample[w[0]]],
            sampled.pos[sampled.node_sample[w[1]]],
        );
        let gap = ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
        if gap < opts.min_checkpoint_spacing {
            diags.push(Diagnostic::warning(
                "W109",
                format!(
                    "checkpoints at nodes {} and {} are only {gap:.1} m apart",
                    w[0], w[1]
                ),
            ));
        }
    }
    let pickups = src
        .pickups
        .iter()
        .map(|p| {
            let si = sampled.node_sample[p.node];
            let a = sampled.pos[si];
            let b = sampled.pos[(si + 1) % sampled.pos.len()];
            let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
            let l = (dx * dx + dy * dy).sqrt().max(1e-9);
            PickupSpawn {
                pos: V2::from_f64(a[0] - dy / l * p.offset, a[1] + dx / l * p.offset),
                kind: p.kind,
            }
        })
        .collect();
    let racing_line: Vec<V2> = src
        .racing_line
        .iter()
        .map(|p| V2::from_f64(p[0], p[1]))
        .collect();
    let track = Track::build(TrackParts {
        meta: TrackMeta {
            name: src.name.clone(),
            kind: src.kind,
            laps: src.laps,
            min_lap_ms: src.min_lap_ms,
            wall_margin: Fx::from_f64(src.wall_margin),
        },
        samples,
        checkpoint_samples,
        pickups,
        racing_line,
        grid_cell: Fx::from_f64(opts.grid_cell),
    });
    for (i, p) in track.racing_line.iter().enumerate() {
        let ok = track
            .locate(*p)
            .is_some_and(|tp| tp.lateral.abs() <= tp.half_width);
        if !ok {
            diags.push(
                Diagnostic::error(
                    "E111",
                    "racing line point lies outside the drivable surface",
                )
                .at(format!("racing_line[{i}]")),
            );
        }
    }
    if has_errors(&diags) {
        return Err(diags);
    }
    Ok(CompileOutput {
        track,
        diagnostics: diags,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(width: f64) -> TrackSource {
        let pts = [
            [0.0, 0.0],
            [40.0, 0.0],
            [80.0, 0.0],
            [100.0, 20.0],
            [100.0, 60.0],
            [80.0, 80.0],
            [40.0, 80.0],
            [0.0, 80.0],
            [-20.0, 60.0],
            [-20.0, 20.0],
        ];
        TrackSource {
            name: "t".into(),
            kind: TrackKind::Street,
            laps: 2,
            min_lap_ms: 8000,
            closed: true,
            default_surface: None,
            wall_margin: 1.5,
            bounds: None,
            nodes: pts
                .iter()
                .map(|&pos| Node {
                    pos,
                    width,
                    surface: None,
                })
                .collect(),
            surface_zones: vec![SurfaceZone {
                from: 3,
                to: 4,
                surface: Surface::Dirt,
            }],
            checkpoints: vec![0, 3, 6],
            pickups: vec![PickupPlacement {
                node: 1,
                offset: 1.0,
                kind: PickupKind::NitroCan,
            }],
            racing_line: vec![],
        }
    }

    #[test]
    fn compiles_valid_track() {
        let out = compile(&square(10.0), &CompileOptions::default()).unwrap();
        assert_eq!(out.track.checkpoints.len(), 3);
        assert!(!has_errors(&out.diagnostics));
        let bytes = out.track.to_bytes();
        assert_eq!(Track::from_bytes(&bytes).unwrap(), out.track);
    }

    #[test]
    fn flags_bad_checkpoints_and_width() {
        let mut s = square(60.0);
        s.checkpoints = vec![0, 6, 3];
        let errs = compile(&s, &CompileOptions::default()).err().unwrap();
        let codes: Vec<&str> = errs.iter().map(|d| d.code.as_str()).collect();
        assert!(codes.contains(&"E103"));
        assert!(codes.contains(&"E105"));
    }

    #[test]
    fn flags_self_intersection() {
        let mut s = square(8.0);
        s.nodes.swap(2, 6); // bow-tie
        let errs = compile(&s, &CompileOptions::default()).err().unwrap();
        assert!(errs.iter().any(|d| d.code == "E108"), "{errs:#?}");
    }
}
