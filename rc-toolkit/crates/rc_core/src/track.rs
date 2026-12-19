//! Compiled runtime track: sampled centerline, surfaces, checkpoint gates,
//! pickup spawns, racing line, and a uniform-grid spatial index.
//!
//! The same `.rctrk` bytes are loaded by the client, the server and the
//! replay verifier, so all three see bit-identical geometry. Only positions,
//! widths and surfaces are stored per sample; segment directions/lengths are
//! re-derived on load with integer math (deterministic and impossible to get
//! out of sync with the positions).

use crate::binio::{BinError, Reader, Writer};
use crate::fixed::{Ang, Fx};
use crate::hash::fnv1a64;
use crate::math::V2;
use crate::vehicle::PickupKind;
use serde::{Deserialize, Serialize};

pub const TRACK_MAGIC: &[u8; 4] = b"RCTK";
pub const TRACK_VERSION: u16 = 1;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum Surface {
    Asphalt = 0,
    Dirt = 1,
    Sand = 2,
    IndoorFloor = 3,
    /// Run-off area between the track edge and the wall.
    Verge = 4,
}

impl Surface {
    pub const COUNT: usize = 5;
    pub const ALL: [Surface; 5] = [
        Surface::Asphalt,
        Surface::Dirt,
        Surface::Sand,
        Surface::IndoorFloor,
        Surface::Verge,
    ];
    pub fn from_u8(v: u8) -> Option<Self> {
        Self::ALL.get(v as usize).copied()
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
#[repr(u8)]
pub enum TrackKind {
    Street = 0,
    OffRoad = 1,
    Indoor = 2,
}

impl TrackKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        [TrackKind::Street, TrackKind::OffRoad, TrackKind::Indoor]
            .get(v as usize)
            .copied()
    }
    /// Surfaces a designer may legitimately use on this kind of track.
    pub fn allowed_surfaces(self) -> &'static [Surface] {
        match self {
            TrackKind::Street => &[Surface::Asphalt, Surface::Dirt],
            TrackKind::OffRoad => &[Surface::Dirt, Surface::Sand, Surface::Asphalt],
            TrackKind::Indoor => &[Surface::IndoorFloor, Surface::Asphalt],
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct TrackMeta {
    pub name: String,
    pub kind: TrackKind,
    pub laps: u8,
    /// Designer-declared floor for a legitimate lap (anti-cheat sanity bound).
    pub min_lap_ms: u32,
    /// Distance beyond the track edge where the wall sits.
    pub wall_margin: Fx,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackSample {
    pub pos: V2,
    pub half_width: Fx,
    pub surface: Surface,
    /// Derived: unit direction toward the next sample.
    pub dir: V2,
    /// Derived: length of the segment to the next sample.
    pub len: Fx,
    /// Derived: centerline distance from sample 0.
    pub dist: Fx,
}

impl TrackSample {
    pub fn new(pos: V2, half_width: Fx, surface: Surface) -> Self {
        TrackSample {
            pos,
            half_width,
            surface,
            dir: V2::ZERO,
            len: Fx::ZERO,
            dist: Fx::ZERO,
        }
    }
}

/// A gate line across the track at `sample`. Cars must cross gates in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Checkpoint {
    pub sample: u32,
    pub a: V2,
    pub b: V2,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PickupSpawn {
    pub pos: V2,
    pub kind: PickupKind,
}

/// Uniform grid in CSR form: `items[cell_start[c]..cell_start[c+1]]` are the
/// segment indices whose (width-expanded) bounds overlap cell `c`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpatialGrid {
    pub origin: V2,
    pub cell: Fx,
    pub cols: u32,
    pub rows: u32,
    pub cell_start: Vec<u32>,
    pub items: Vec<u32>,
}

impl SpatialGrid {
    pub fn build(samples: &[TrackSample], margin: Fx, cell: Fx) -> SpatialGrid {
        let n = samples.len();
        let slack = Fx::from_int(2);
        let max_hw = samples
            .iter()
            .map(|s| s.half_width)
            .max()
            .unwrap_or(Fx::ZERO);
        let pad = max_hw + margin + slack + cell;
        let (mut lo, mut hi) = (samples[0].pos, samples[0].pos);
        for s in samples {
            lo = V2::new(lo.x.min(s.pos.x), lo.y.min(s.pos.y));
            hi = V2::new(hi.x.max(s.pos.x), hi.y.max(s.pos.y));
        }
        let origin = V2::new(lo.x - pad, lo.y - pad);
        let span = |a: Fx, b: Fx| (((b - a).0 as i64 + pad.0 as i64) / cell.0 as i64 + 1) as u32;
        let cols = span(origin.x, hi.x);
        let rows = span(origin.y, hi.y);
        let mut grid = SpatialGrid {
            origin,
            cell,
            cols,
            rows,
            cell_start: Vec::new(),
            items: Vec::new(),
        };

        let seg_cells = |i: usize| {
            let a = samples[i].pos;
            let b = samples[(i + 1) % n].pos;
            let ext = samples[i].half_width.max(samples[(i + 1) % n].half_width) + margin + slack;
            let c0 = grid.cell_xy(V2::new(a.x.min(b.x) - ext, a.y.min(b.y) - ext));
            let c1 = grid.cell_xy(V2::new(a.x.max(b.x) + ext, a.y.max(b.y) + ext));
            (c0, c1)
        };
        let ncells = (cols * rows) as usize;
        let mut counts = vec![0u32; ncells + 1];
        for i in 0..n {
            let ((x0, y0), (x1, y1)) = seg_cells(i);
            for y in y0..=y1 {
                for x in x0..=x1 {
                    counts[(y * cols + x) as usize] += 1;
                }
            }
        }
        let mut start = vec![0u32; ncells + 1];
        for c in 0..ncells {
            start[c + 1] = start[c] + counts[c];
        }
        let mut fill = start.clone();
        let mut items = vec![0u32; start[ncells] as usize];
        for i in 0..n {
            let ((x0, y0), (x1, y1)) = seg_cells(i);
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let c = (y * cols + x) as usize;
                    items[fill[c] as usize] = i as u32;
                    fill[c] += 1;
                }
            }
        }
        grid.cell_start = start;
        grid.items = items;
        grid
    }

    /// Clamped cell coordinates (used during build).
    fn cell_xy(&self, p: V2) -> (u32, u32) {
        let cx = ((p.x - self.origin.x).0 as i64).div_euclid(self.cell.0 as i64);
        let cy = ((p.y - self.origin.y).0 as i64).div_euclid(self.cell.0 as i64);
        (
            cx.clamp(0, self.cols as i64 - 1) as u32,
            cy.clamp(0, self.rows as i64 - 1) as u32,
        )
    }

    #[inline]
    pub fn cell_of(&self, p: V2) -> Option<usize> {
        let cx = ((p.x - self.origin.x).0 as i64).div_euclid(self.cell.0 as i64);
        let cy = ((p.y - self.origin.y).0 as i64).div_euclid(self.cell.0 as i64);
        if cx < 0 || cy < 0 || cx >= self.cols as i64 || cy >= self.rows as i64 {
            return None;
        }
        Some((cy as usize) * self.cols as usize + cx as usize)
    }

    #[inline]
    pub fn items_in(&self, cell: usize) -> &[u32] {
        &self.items[self.cell_start[cell] as usize..self.cell_start[cell + 1] as usize]
    }
}

/// Result of projecting a world point onto the track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrackPos {
    pub seg: u32,
    /// Fraction along the segment, 0..=1.
    pub t: Fx,
    /// Closest point on the centerline.
    pub closest: V2,
    /// Signed distance from the centerline (left positive).
    pub lateral: Fx,
    /// Interpolated half-width at the closest point.
    pub half_width: Fx,
    /// Distance along the centerline from sample 0.
    pub dist: Fx,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub meta: TrackMeta,
    pub samples: Vec<TrackSample>,
    pub checkpoints: Vec<Checkpoint>,
    pub pickups: Vec<PickupSpawn>,
    pub racing_line: Vec<V2>,
    pub start_pos: V2,
    pub start_heading: Ang,
    pub grid: SpatialGrid,
    pub total_length: Fx,
    /// FNV-1a of the serialized bytes; replays/ghosts reference this.
    pub hash: u64,
}

/// Inputs to [`Track::build`]; produced by `track-compiler`.
pub struct TrackParts {
    pub meta: TrackMeta,
    pub samples: Vec<TrackSample>,
    pub checkpoint_samples: Vec<u32>,
    pub pickups: Vec<PickupSpawn>,
    pub racing_line: Vec<V2>,
    pub grid_cell: Fx,
}

fn derive_segments(samples: &mut [TrackSample]) -> Fx {
    let n = samples.len();
    let mut dist = Fx::ZERO;
    for i in 0..n {
        let d = samples[(i + 1) % n].pos - samples[i].pos;
        samples[i].len = d.len();
        samples[i].dir = d.normalize();
        samples[i].dist = dist;
        dist += samples[i].len;
    }
    dist
}

impl Track {
    /// Builds derived data (segment dirs, gates, grid, start pose, hash).
    pub fn build(parts: TrackParts) -> Track {
        let TrackParts {
            meta,
            mut samples,
            checkpoint_samples,
            pickups,
            racing_line,
            grid_cell,
        } = parts;
        assert!(samples.len() >= 3, "track needs at least 3 samples");
        let total_length = derive_segments(&mut samples);
        let checkpoints = checkpoint_samples
            .iter()
            .map(|&s| {
                let smp = samples[s as usize];
                let n = smp.dir.perp();
                let ext = smp.half_width + meta.wall_margin + Fx::ONE;
                Checkpoint {
                    sample: s,
                    a: smp.pos + n.scale(ext),
                    b: smp.pos - n.scale(ext),
                }
            })
            .collect();
        // Standing start ~2 m past the start/finish gate (checkpoint 0).
        let first = checkpoint_samples.first().copied().unwrap_or(0) as usize;
        let mut idx = first;
        let mut acc = Fx::ZERO;
        while acc < Fx::from_int(2) {
            acc += samples[idx].len;
            idx = (idx + 1) % samples.len();
        }
        let start_pos = samples[idx].pos;
        let [dx, dy] = samples[idx].dir.to_f64();
        let start_heading = Ang::from_radians(dy.atan2(dx));
        let grid = SpatialGrid::build(&samples, meta.wall_margin, grid_cell);
        let mut track = Track {
            meta,
            samples,
            checkpoints,
            pickups,
            racing_line,
            start_pos,
            start_heading,
            grid,
            total_length,
            hash: 0,
        };
        track.hash = fnv1a64(&track.to_bytes());
        track
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut w = Writer::header(TRACK_MAGIC, TRACK_VERSION);
        w.str(&self.meta.name);
        w.u8(self.meta.kind as u8);
        w.u8(self.meta.laps);
        w.u32(self.meta.min_lap_ms);
        w.fx(self.meta.wall_margin);
        w.v2(self.start_pos);
        w.u16(self.start_heading.0);
        w.u32(self.samples.len() as u32);
        for s in &self.samples {
            w.v2(s.pos);
            w.fx(s.half_width);
            w.u8(s.surface as u8);
        }
        w.u32(self.checkpoints.len() as u32);
        for c in &self.checkpoints {
            w.u32(c.sample);
            w.v2(c.a);
            w.v2(c.b);
        }
        w.u32(self.pickups.len() as u32);
        for p in &self.pickups {
            w.v2(p.pos);
            w.u8(p.kind as u8);
        }
        w.u32(self.racing_line.len() as u32);
        for p in &self.racing_line {
            w.v2(*p);
        }
        let g = &self.grid;
        w.v2(g.origin);
        w.fx(g.cell);
        w.u32(g.cols);
        w.u32(g.rows);
        w.u32(g.cell_start.len() as u32);
        for v in &g.cell_start {
            w.u32(*v);
        }
        w.u32(g.items.len() as u32);
        for v in &g.items {
            w.u32(*v);
        }
        w.finish_with_crc()
    }

    pub fn from_bytes(data: &[u8]) -> Result<Track, BinError> {
        let (mut r, _v) = Reader::open_checked(data, TRACK_MAGIC, "track", TRACK_VERSION)?;
        let name = r.str()?;
        let kind_raw = r.u8()?;
        let kind = TrackKind::from_u8(kind_raw).ok_or(BinError::InvalidEnum {
            what: "track kind",
            value: kind_raw as u64,
        })?;
        let laps = r.u8()?;
        let min_lap_ms = r.u32()?;
        let wall_margin = r.fx()?;
        let start_pos = r.v2()?;
        let start_heading = Ang(r.u16()?);
        let n = r.count(13)?;
        if n < 3 {
            return Err(BinError::Invalid(format!(
                "track has {n} samples (need >= 3)"
            )));
        }
        let mut samples = Vec::with_capacity(n);
        for _ in 0..n {
            let pos = r.v2()?;
            let hw = r.fx()?;
            let s = r.u8()?;
            let surface = Surface::from_u8(s).ok_or(BinError::InvalidEnum {
                what: "surface",
                value: s as u64,
            })?;
            samples.push(TrackSample::new(pos, hw, surface));
        }
        let total_length = derive_segments(&mut samples);
        let nc = r.count(20)?;
        let mut checkpoints = Vec::with_capacity(nc);
        for _ in 0..nc {
            let sample = r.u32()?;
            if sample as usize >= n {
                return Err(BinError::Invalid(format!(
                    "checkpoint sample {sample} out of range"
                )));
            }
            checkpoints.push(Checkpoint {
                sample,
                a: r.v2()?,
                b: r.v2()?,
            });
        }
        let np = r.count(9)?;
        let mut pickups = Vec::with_capacity(np);
        for _ in 0..np {
            let pos = r.v2()?;
            let k = r.u8()?;
            let kind = PickupKind::from_u8(k).ok_or(BinError::InvalidEnum {
                what: "pickup kind",
                value: k as u64,
            })?;
            pickups.push(PickupSpawn { pos, kind });
        }
        let nr = r.count(8)?;
        let mut racing_line = Vec::with_capacity(nr);
        for _ in 0..nr {
            racing_line.push(r.v2()?);
        }
        let origin = r.v2()?;
        let cell = r.fx()?;
        let cols = r.u32()?;
        let rows = r.u32()?;
        let ns = r.count(4)?;
        if ns != (cols as usize * rows as usize) + 1 || cell.0 <= 0 {
            return Err(BinError::Invalid("spatial grid header inconsistent".into()));
        }
        let cell_start = (0..ns).map(|_| r.u32()).collect::<Result<Vec<_>, _>>()?;
        let ni = r.count(4)?;
        let items = (0..ni).map(|_| r.u32()).collect::<Result<Vec<_>, _>>()?;
        if cell_start.windows(2).any(|w| w[0] > w[1])
            || cell_start.last().copied() != Some(ni as u32)
            || items.iter().any(|&i| i as usize >= n)
        {
            return Err(BinError::Invalid("spatial grid index corrupt".into()));
        }
        if !r.is_empty() {
            return Err(BinError::Invalid(format!(
                "{} trailing bytes",
                r.remaining()
            )));
        }
        Ok(Track {
            meta: TrackMeta {
                name,
                kind,
                laps,
                min_lap_ms,
                wall_margin,
            },
            samples,
            checkpoints,
            pickups,
            racing_line,
            start_pos,
            start_heading,
            grid: SpatialGrid {
                origin,
                cell,
                cols,
                rows,
                cell_start,
                items,
            },
            total_length,
            hash: fnv1a64(data),
        })
    }

    #[inline]
    pub fn segment(&self, i: usize) -> (V2, V2) {
        (
            self.samples[i].pos,
            self.samples[(i + 1) % self.samples.len()].pos,
        )
    }

    /// Projects `p` onto segment `seg`. Returns (squared distance raw, pos).
    pub fn project(&self, seg: u32, p: V2) -> (i64, TrackPos) {
        let i = seg as usize;
        let (a, b) = self.segment(i);
        let ab = b - a;
        let ap = p - a;
        let len2 = ab.len2_raw();
        let t_raw = if len2 == 0 {
            0
        } else {
            ((ap.dot_raw(ab) as i128) << 16) / len2 as i128
        };
        let t = Fx(t_raw.clamp(0, 65536) as i32);
        let closest = a + ab.scale(t);
        let d = p - closest;
        let d2 = d.len2_raw();
        let mag = d.len();
        let lateral = if ab.cross_raw(ap) < 0 { -mag } else { mag };
        let s0 = &self.samples[i];
        let s1 = &self.samples[(i + 1) % self.samples.len()];
        let half_width = s0.half_width + (s1.half_width - s0.half_width) * t;
        let dist = s0.dist + s0.len * t;
        (
            d2,
            TrackPos {
                seg,
                t,
                closest,
                lateral,
                half_width,
                dist,
            },
        )
    }

    /// Finds the nearest centerline segment using the spatial grid.
    /// `None` means the point is outside the indexed area (far off-track).
    pub fn locate(&self, p: V2) -> Option<TrackPos> {
        let cell = self.grid.cell_of(p)?;
        let mut best: Option<(i64, TrackPos)> = None;
        for &seg in self.grid.items_in(cell) {
            let (d2, tp) = self.project(seg, p);
            if best.is_none_or(|(bd, _)| d2 < bd) {
                best = Some((d2, tp));
            }
        }
        best.map(|(_, tp)| tp)
    }

    /// Surface under `p`, accounting for the verge beyond the track edge.
    pub fn surface_at(&self, p: V2) -> Surface {
        match self.locate(p) {
            Some(tp) if tp.lateral.abs() <= tp.half_width => self.samples[tp.seg as usize].surface,
            _ => Surface::Verge,
        }
    }

    /// Inside the walls (track + verge)?
    pub fn in_bounds(&self, p: V2) -> bool {
        self.locate(p).is_some_and(|tp| {
            tp.lateral.abs() <= tp.half_width + self.meta.wall_margin + Fx::from_ratio(1, 4)
        })
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use super::*;

    /// A 120 m x 60 m rounded rectangle sampled every ~2 m.
    pub fn oval_track() -> Track {
        let mut samples = Vec::new();
        let (hx, hy, r) = (60.0f64, 30.0f64, 18.0f64);
        let corners = [
            (hx - r, hy - r, 0.0),
            (-(hx - r), hy - r, 90.0),
            (-(hx - r), -(hy - r), 180.0),
            (hx - r, -(hy - r), 270.0),
        ];
        // Walk counter-clockwise: each corner arc followed by a straight.
        let mut pts: Vec<(f64, f64)> = Vec::new();
        for (cx, cy, a0) in corners {
            for k in 0..=14 {
                let a = (a0 + k as f64 * 90.0 / 14.0f64).to_radians();
                pts.push((cx + r * a.cos(), cy + r * a.sin()));
            }
        }
        // Densify straights.
        let mut dense = Vec::new();
        for i in 0..pts.len() {
            let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
            let len = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
            let steps = (len / 2.0).ceil().max(1.0) as usize;
            for s in 0..steps {
                let t = s as f64 / steps as f64;
                dense.push((a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t));
            }
        }
        // Rotate so sample 0 is mid back-straight (x=0,y=-30), heading +X.
        let start = dense
            .iter()
            .enumerate()
            .min_by(|a, b| {
                let da = a.1 .0.abs() + (a.1 .1 + hy).abs();
                let db = b.1 .0.abs() + (b.1 .1 + hy).abs();
                da.partial_cmp(&db).unwrap()
            })
            .unwrap()
            .0;
        dense.rotate_left(start);
        for (x, y) in &dense {
            samples.push(TrackSample::new(
                V2::from_f64(*x, *y),
                Fx::from_int(6),
                Surface::Asphalt,
            ));
        }
        let n = samples.len() as u32;
        Track::build(TrackParts {
            meta: TrackMeta {
                name: "test oval".into(),
                kind: TrackKind::Street,
                laps: 2,
                min_lap_ms: 5000,
                wall_margin: Fx::from_int(2),
            },
            samples,
            checkpoint_samples: vec![0, n / 4, n / 2, 3 * n / 4],
            pickups: vec![PickupSpawn {
                pos: V2::from_f64(55.0, 0.0),
                kind: PickupKind::NitroCan,
            }],
            racing_line: vec![],
            grid_cell: Fx::from_int(8),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::test_util::oval_track;
    use super::*;

    #[test]
    fn binary_roundtrip_is_identical() {
        let t = oval_track();
        let bytes = t.to_bytes();
        let back = Track::from_bytes(&bytes).unwrap();
        assert_eq!(back, t);
        assert_eq!(back.to_bytes(), bytes);
    }

    #[test]
    fn locate_and_bounds() {
        let t = oval_track();
        let on = t.locate(V2::from_f64(0.0, -30.0)).unwrap();
        assert!(on.lateral.abs() < Fx::from_ratio(1, 10));
        assert!(t.in_bounds(V2::from_f64(0.0, -25.0)));
        assert!(
            !t.in_bounds(V2::from_f64(0.0, 0.0)),
            "infield is out of bounds"
        );
        assert_eq!(t.surface_at(V2::from_f64(0.0, -37.0)), Surface::Verge);
        assert!(t.locate(V2::from_f64(5000.0, 0.0)).is_none());
    }
}
