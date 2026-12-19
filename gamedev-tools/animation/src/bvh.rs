//! BVH parsing/writing, the shared JSON clip format, forward kinematics,
//! clip validation and a procedural walk-cycle synthesizer.

use crate::common::{parse_err, push_fixed, read_text, AnimError, Quat, Report, Result, Rng, Vec3};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Channel {
    Xposition,
    Yposition,
    Zposition,
    Xrotation,
    Yrotation,
    Zrotation,
}

impl Channel {
    pub fn parse(s: &str) -> Option<Channel> {
        Some(match s {
            "Xposition" => Channel::Xposition,
            "Yposition" => Channel::Yposition,
            "Zposition" => Channel::Zposition,
            "Xrotation" => Channel::Xrotation,
            "Yrotation" => Channel::Yrotation,
            "Zrotation" => Channel::Zrotation,
            _ => return None,
        })
    }
    pub fn is_rotation(self) -> bool {
        matches!(
            self,
            Channel::Xrotation | Channel::Yrotation | Channel::Zrotation
        )
    }
    fn axis(self) -> Vec3 {
        match self {
            Channel::Xposition | Channel::Xrotation => Vec3::new(1.0, 0.0, 0.0),
            Channel::Yposition | Channel::Yrotation => Vec3::new(0.0, 1.0, 0.0),
            Channel::Zposition | Channel::Zrotation => Vec3::new(0.0, 0.0, 1.0),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Joint {
    pub name: String,
    pub parent: Option<usize>,
    pub offset: Vec3,
    #[serde(default)]
    pub channels: Vec<Channel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_site: Option<Vec3>,
}

/// The JSON clip format shared by every tool. Frame values follow the
/// joints' channel order exactly like BVH MOTION data; rotations in degrees.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Clip {
    #[serde(default)]
    pub name: String,
    pub frame_time: f64,
    pub joints: Vec<Joint>,
    pub frames: Vec<Vec<f64>>,
}

impl Clip {
    pub fn fps(&self) -> f64 {
        if self.frame_time > 0.0 {
            1.0 / self.frame_time
        } else {
            0.0
        }
    }
    pub fn duration(&self) -> f64 {
        self.frames.len().saturating_sub(1) as f64 * self.frame_time
    }
    pub fn channel_count(&self) -> usize {
        self.joints.iter().map(|j| j.channels.len()).sum()
    }
    /// Start index of each joint's channels within a frame.
    pub fn channel_offsets(&self) -> Vec<usize> {
        let mut acc = 0;
        self.joints
            .iter()
            .map(|j| {
                let s = acc;
                acc += j.channels.len();
                s
            })
            .collect()
    }
    pub fn joint_index(&self, name: &str) -> Option<usize> {
        self.joints.iter().position(|j| j.name == name)
    }
    /// Structural checks needed before FK is safe to run.
    pub fn check_structure(&self) -> Result<()> {
        let n = self.channel_count();
        for (i, j) in self.joints.iter().enumerate() {
            if let Some(p) = j.parent {
                if p >= i {
                    return Err(AnimError::Invalid(format!(
                        "joint '{}' has parent index {p} not before itself",
                        j.name
                    )));
                }
            }
        }
        for (f, frame) in self.frames.iter().enumerate() {
            if frame.len() != n {
                return Err(AnimError::Invalid(format!(
                    "frame {f} has {} values, skeleton expects {n}",
                    frame.len()
                )));
            }
        }
        Ok(())
    }

    /// Forward kinematics for one frame into caller-provided buffers
    /// (no allocation). Returns world positions and rotations.
    pub fn fk(&self, frame: &[f64], offsets: &[usize], pos: &mut [Vec3], rot: &mut [Quat]) {
        for (i, j) in self.joints.iter().enumerate() {
            let mut t = j.offset;
            let mut r = Quat::IDENTITY;
            let base = offsets[i];
            for (k, ch) in j.channels.iter().enumerate() {
                let v = frame[base + k];
                if ch.is_rotation() {
                    r = r.compose(Quat::from_axis_angle(ch.axis(), v.to_radians()));
                } else {
                    t = t + ch.axis() * v;
                }
            }
            match j.parent {
                Some(p) => {
                    pos[i] = pos[p] + rot[p].rotate(t);
                    rot[i] = rot[p].compose(r).normalized();
                }
                None => {
                    pos[i] = t;
                    rot[i] = r.normalized();
                }
            }
        }
    }

    /// [`Clip::fk`] that reuses the rotation of any channel whose value is
    /// bit-identical to the one seen last time for that channel (constant
    /// channels are common), skipping its sin/cos. Results are identical.
    pub fn fk_cached(
        &self,
        frame: &[f64],
        offsets: &[usize],
        pos: &mut [Vec3],
        rot: &mut [Quat],
        cache: &mut FkCache,
    ) {
        if cache.last.len() != frame.len() {
            cache.last = vec![None; frame.len()];
        }
        for (i, j) in self.joints.iter().enumerate() {
            let mut t = j.offset;
            let mut r = Quat::IDENTITY;
            let base = offsets[i];
            for (k, ch) in j.channels.iter().enumerate() {
                let v = frame[base + k];
                if ch.is_rotation() {
                    let slot = &mut cache.last[base + k];
                    let q = match *slot {
                        Some((bits, q)) if bits == v.to_bits() => q,
                        _ => {
                            let q = Quat::from_axis_angle(ch.axis(), v.to_radians());
                            *slot = Some((v.to_bits(), q));
                            q
                        }
                    };
                    r = r.compose(q);
                } else {
                    t = t + ch.axis() * v;
                }
            }
            match j.parent {
                Some(p) => {
                    pos[i] = pos[p] + rot[p].rotate(t);
                    rot[i] = rot[p].compose(r).normalized();
                }
                None => {
                    pos[i] = t;
                    rot[i] = r.normalized();
                }
            }
        }
    }

    /// World positions for every frame: `[frame][joint]`.
    pub fn world_positions(&self) -> Vec<Vec<Vec3>> {
        let n = self.joints.len();
        let flat = self.world_positions_flat();
        (0..self.frames.len())
            .map(|f| flat[f * n..(f + 1) * n].to_vec())
            .collect()
    }

    /// World positions for every frame, flattened: `[frame * joints + joint]`.
    pub fn world_positions_flat(&self) -> Vec<Vec3> {
        let offs = self.channel_offsets();
        let n = self.joints.len();
        let mut rot = vec![Quat::IDENTITY; n];
        let mut cache = FkCache::default();
        let mut out = vec![Vec3::ZERO; n * self.frames.len()];
        for (f, frame) in self.frames.iter().enumerate() {
            self.fk_cached(
                frame,
                &offs,
                &mut out[f * n..(f + 1) * n],
                &mut rot,
                &mut cache,
            );
        }
        out
    }
}

/// Scratch for [`Clip::fk_cached`]: last value and rotation per channel.
#[derive(Debug, Default, Clone)]
pub struct FkCache {
    last: Vec<Option<(u64, Quat)>>,
}

// ---------------------------------------------------------------- parsing

/// Load a clip from `.bvh` or JSON.
pub fn load_clip(path: &Path) -> Result<Clip> {
    let text = read_text(path)?;
    let name = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let clip = if path.extension().and_then(|e| e.to_str()) == Some("bvh") {
        parse_bvh(&text, &name)?
    } else {
        let mut c: Clip =
            serde_json::from_str(&text).map_err(|e| parse_err(path.display().to_string(), e))?;
        if c.name.is_empty() {
            c.name = name;
        }
        c
    };
    Ok(clip)
}

/// Whitespace tokens of a BVH file. Pure-ASCII text without U+000B (which
/// is Unicode but not ASCII whitespace) takes the cheaper ASCII splitter;
/// both yield the same tokens for such text.
enum Tokens<'a> {
    Ascii(std::str::SplitAsciiWhitespace<'a>),
    Unicode(std::str::SplitWhitespace<'a>),
}

impl<'a> Tokens<'a> {
    fn new(text: &'a str) -> Self {
        if text.is_ascii() && !text.contains('\x0B') {
            Tokens::Ascii(text.split_ascii_whitespace())
        } else {
            Tokens::Unicode(text.split_whitespace())
        }
    }
}

impl<'a> Iterator for Tokens<'a> {
    type Item = &'a str;
    fn next(&mut self) -> Option<&'a str> {
        match self {
            Tokens::Ascii(t) => t.next(),
            Tokens::Unicode(t) => t.next(),
        }
    }
}

pub fn parse_bvh(text: &str, name: &str) -> Result<Clip> {
    let mut toks = Tokens::new(text);
    let err = |m: &str| parse_err("BVH", m);
    let expect = |want: &str, toks: &mut Tokens| match toks.next() {
        Some(t) if t.eq_ignore_ascii_case(want) => Ok(()),
        other => Err(parse_err(
            "BVH",
            format!("expected '{want}', got {other:?}"),
        )),
    };
    let num = |t: Option<&str>| -> Result<f64> {
        let t = t.ok_or_else(|| parse_err("BVH", "unexpected end of file"))?;
        t.parse::<f64>()
            .map_err(|e| parse_err("BVH", format!("bad number '{t}': {e}")))
    };
    expect("HIERARCHY", &mut toks)?;
    let mut joints: Vec<Joint> = Vec::new();
    let mut stack: Vec<Option<usize>> = Vec::new(); // None marks an End Site block
    let mut pending_parent: Option<usize> = None;
    loop {
        let tok = toks
            .next()
            .ok_or_else(|| err("unexpected end in HIERARCHY"))?;
        match tok {
            "ROOT" | "JOINT" => {
                let jname = toks.next().ok_or_else(|| err("missing joint name"))?;
                expect("{", &mut toks)?;
                if tok == "ROOT" && !stack.is_empty() {
                    return Err(err("ROOT nested inside another joint"));
                }
                joints.push(Joint {
                    name: jname.to_string(),
                    parent: pending_parent,
                    offset: Vec3::ZERO,
                    channels: Vec::new(),
                    end_site: None,
                });
                let idx = joints.len() - 1;
                stack.push(Some(idx));
                pending_parent = Some(idx);
            }
            "End" => {
                let _site = toks.next();
                expect("{", &mut toks)?;
                stack.push(None);
            }
            "OFFSET" => {
                let v = Vec3::new(num(toks.next())?, num(toks.next())?, num(toks.next())?);
                match stack.last() {
                    Some(Some(i)) => joints[*i].offset = v,
                    Some(None) => {
                        if let Some(Some(p)) = stack.iter().rev().nth(1) {
                            joints[*p].end_site = Some(v);
                        }
                    }
                    None => return Err(err("OFFSET outside a joint")),
                }
            }
            "CHANNELS" => {
                let n = num(toks.next())? as usize;
                let idx = match stack.last() {
                    Some(Some(i)) => *i,
                    _ => return Err(err("CHANNELS outside a joint")),
                };
                for _ in 0..n {
                    let c = toks.next().ok_or_else(|| err("missing channel name"))?;
                    let ch = Channel::parse(c)
                        .ok_or_else(|| parse_err("BVH", format!("unknown channel '{c}'")))?;
                    joints[idx].channels.push(ch);
                }
            }
            "}" => {
                stack.pop().ok_or_else(|| err("unbalanced '}'"))?;
                pending_parent = stack.iter().rev().find_map(|s| *s);
            }
            "MOTION" => {
                if !stack.is_empty() {
                    return Err(err("MOTION before hierarchy was closed"));
                }
                break;
            }
            other => return Err(parse_err("BVH", format!("unexpected token '{other}'"))),
        }
    }
    if joints.is_empty() {
        return Err(err("no joints"));
    }
    expect("Frames:", &mut toks)?;
    let frame_count = num(toks.next())? as usize;
    expect("Frame", &mut toks)?;
    expect("Time:", &mut toks)?;
    let frame_time = num(toks.next())?;
    let n: usize = joints.iter().map(|j| j.channels.len()).sum();
    let mut frames = Vec::with_capacity(frame_count);
    for f in 0..frame_count {
        let mut row = Vec::with_capacity(n);
        for _ in 0..n {
            let t = toks
                .next()
                .ok_or_else(|| parse_err("BVH", format!("frame {f} truncated")))?;
            // "nan"/"inf" parse fine so the validator can report them.
            row.push(
                t.parse::<f64>()
                    .map_err(|e| parse_err("BVH", format!("frame {f}: bad number '{t}': {e}")))?,
            );
        }
        frames.push(row);
    }
    if toks.next().is_some() {
        return Err(err("extra data after the declared frame count"));
    }
    Ok(Clip {
        name: name.to_string(),
        frame_time,
        joints,
        frames,
    })
}

pub fn write_bvh(clip: &Clip) -> String {
    let mut out = String::from("HIERARCHY\n");
    fn children(clip: &Clip, p: usize) -> impl Iterator<Item = usize> + '_ {
        (0..clip.joints.len()).filter(move |&i| clip.joints[i].parent == Some(p))
    }
    fn emit(clip: &Clip, i: usize, depth: usize, out: &mut String) {
        let ind = "  ".repeat(depth);
        let j = &clip.joints[i];
        let kw = if j.parent.is_none() { "ROOT" } else { "JOINT" };
        let _ = writeln!(out, "{ind}{kw} {}\n{ind}{{", j.name);
        let o = j.offset;
        let _ = writeln!(out, "{ind}  OFFSET {:.6} {:.6} {:.6}", o.x, o.y, o.z);
        let chans: Vec<String> = j.channels.iter().map(|c| format!("{c:?}")).collect();
        let _ = writeln!(out, "{ind}  CHANNELS {} {}", chans.len(), chans.join(" "));
        for c in children(clip, i) {
            emit(clip, c, depth + 1, out);
        }
        if let Some(e) = j.end_site {
            let _ = writeln!(
                out,
                "{ind}  End Site\n{ind}  {{\n{ind}    OFFSET {:.6} {:.6} {:.6}\n{ind}  }}",
                e.x, e.y, e.z
            );
        }
        let _ = writeln!(out, "{ind}}}");
    }
    for (i, j) in clip.joints.iter().enumerate() {
        if j.parent.is_none() {
            emit(clip, i, 0, &mut out);
        }
    }
    let _ = writeln!(
        out,
        "MOTION\nFrames: {}\nFrame Time: {:.6}",
        clip.frames.len(),
        clip.frame_time
    );
    // Same text as joining `format!("{v:.4}")` with spaces (`push_fixed`
    // reproduces `{:.4}` exactly), without the per-value allocations.
    out.reserve(clip.frames.len() * (clip.channel_count() * 9 + 1));
    for f in &clip.frames {
        for (i, v) in f.iter().enumerate() {
            if i > 0 {
                out.push(' ');
            }
            push_fixed(&mut out, *v, 4);
        }
        out.push('\n');
    }
    out
}

// ---------------------------------------------------------------- inspect

#[derive(Debug, Clone, Serialize)]
pub struct ChannelRange {
    pub joint: String,
    pub channel: Channel,
    pub min: f64,
    pub max: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClipInfo {
    pub name: String,
    pub joints: usize,
    pub channels: usize,
    pub frames: usize,
    pub fps: f64,
    pub duration: f64,
    pub depth: usize,
    pub ranges: Vec<ChannelRange>,
}

pub fn info(clip: &Clip) -> ClipInfo {
    let offs = clip.channel_offsets();
    let mut ranges = Vec::new();
    for (i, j) in clip.joints.iter().enumerate() {
        for (k, ch) in j.channels.iter().enumerate() {
            let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
            for f in &clip.frames {
                if let Some(&v) = f.get(offs[i] + k) {
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
            }
            ranges.push(ChannelRange {
                joint: j.name.clone(),
                channel: *ch,
                min: lo,
                max: hi,
            });
        }
    }
    let mut depth = 0;
    for i in 0..clip.joints.len() {
        let (mut d, mut p) = (1, clip.joints[i].parent);
        while let Some(pi) = p {
            d += 1;
            p = clip.joints.get(pi).and_then(|j| j.parent);
            if d > clip.joints.len() {
                break;
            }
        }
        depth = depth.max(d);
    }
    ClipInfo {
        name: clip.name.clone(),
        joints: clip.joints.len(),
        channels: clip.channel_count(),
        frames: clip.frames.len(),
        fps: clip.fps(),
        duration: clip.duration(),
        depth,
        ranges,
    }
}

// ---------------------------------------------------------------- validate

#[derive(Debug, Clone, Copy)]
pub struct ValidateOptions {
    /// Allowed relative bone length change (0.01 = 1%).
    pub length_tolerance: f64,
    /// Frame-to-frame rotation jump (degrees) reported as a warning.
    pub max_rotation_jump: f64,
}

pub fn validate(clip: &Clip, opt: &ValidateOptions) -> Report {
    let mut r = Report::default();
    if !(clip.frame_time > 0.0 && clip.frame_time.is_finite()) {
        r.error("bad-frame-time", format!("frame time {}", clip.frame_time));
    }
    if clip.frames.is_empty() {
        r.error("no-frames", "clip has no frames");
    }
    let mut seen = std::collections::HashMap::new();
    for (i, j) in clip.joints.iter().enumerate() {
        if let Some(prev) = seen.insert(j.name.as_str(), i) {
            r.error(
                "duplicate-joint",
                format!("'{}' at indices {prev} and {i}", j.name),
            );
        }
        match j.parent {
            None if i > 0 => r.error(
                "unparented-joint",
                format!(
                    "joint '{}' (#{i}) has no parent but is not the root",
                    j.name
                ),
            ),
            Some(p) if p >= clip.joints.len() => r.error(
                "bad-parent",
                format!("joint '{}' parent index {p} out of range", j.name),
            ),
            Some(p) if p >= i => r.error(
                "bad-parent",
                format!("joint '{}' parent #{p} is not declared before it", j.name),
            ),
            _ => {}
        }
        if !j.offset.is_finite() {
            r.error("non-finite", format!("joint '{}' offset", j.name));
        }
    }
    let n = clip.channel_count();
    let mut shape_ok = true;
    for (f, frame) in clip.frames.iter().enumerate() {
        if frame.len() != n {
            r.error(
                "frame-size",
                format!("frame {f}: {} values, expected {n}", frame.len()),
            );
            shape_ok = false;
        }
    }
    if !shape_ok {
        return r;
    }
    let offs = clip.channel_offsets();
    let mut nonfinite = 0usize;
    for (f, frame) in clip.frames.iter().enumerate() {
        for (c, v) in frame.iter().enumerate() {
            if !v.is_finite() {
                if nonfinite < 5 {
                    r.error("non-finite", format!("frame {f} channel {c} = {v}"));
                }
                nonfinite += 1;
            }
        }
    }
    if nonfinite > 5 {
        r.error(
            "non-finite",
            format!("... {} more non-finite values", nonfinite - 5),
        );
    }
    // Bone length drift: only joints with translation channels can stretch.
    for (i, j) in clip.joints.iter().enumerate() {
        if j.parent.is_none() || j.channels.iter().all(|c| c.is_rotation()) {
            continue;
        }
        let rest = j.offset.length().max(1e-6);
        let mut worst = (0.0f64, 0usize);
        for (f, frame) in clip.frames.iter().enumerate() {
            let mut t = j.offset;
            for (k, ch) in j.channels.iter().enumerate() {
                if !ch.is_rotation() {
                    t = t + ch.axis() * frame[offs[i] + k];
                }
            }
            let drift = (t.length() - rest).abs() / rest;
            if drift.is_finite() && drift > worst.0 {
                worst = (drift, f);
            }
        }
        if worst.0 > opt.length_tolerance {
            r.error(
                "bone-length-drift",
                format!(
                    "'{}' length drifts {:.1}% from rest (frame {})",
                    j.name,
                    worst.0 * 100.0,
                    worst.1
                ),
            );
        }
    }
    // Rotation discontinuities (likely Euler flips).
    for (i, j) in clip.joints.iter().enumerate() {
        for (k, ch) in j.channels.iter().enumerate() {
            if !ch.is_rotation() {
                continue;
            }
            for f in 1..clip.frames.len() {
                let d = (clip.frames[f][offs[i] + k] - clip.frames[f - 1][offs[i] + k]).abs();
                if d.is_finite() && d > opt.max_rotation_jump {
                    r.warn(
                        "rotation-jump",
                        format!("'{}' {ch:?} jumps {d:.1} deg at frame {f}", j.name),
                    );
                    break;
                }
            }
        }
    }
    r
}

// ---------------------------------------------------------------- synth

#[derive(Debug, Clone, Copy)]
pub struct WalkParams {
    pub frames: usize,
    pub fps: f64,
    /// Seconds per full gait cycle (two steps).
    pub cycle: f64,
    /// Stride length per step, in skeleton units (cm).
    pub step: f64,
    /// Extra root speed (units/s) not matched by the legs -> foot sliding.
    pub slide_speed: f64,
    /// Seeded noise amplitude (degrees) on spine and arms.
    pub noise_deg: f64,
    pub seed: u64,
}

const THIGH: f64 = 45.0;
const SHIN: f64 = 45.0;

/// Planar two-bone IK in the sagittal (YZ) plane. Returns (hip, knee)
/// X-rotations in degrees for a foot target relative to the hip.
pub fn leg_ik(dz: f64, dy: f64) -> (f64, f64) {
    let r = (dz * dz + dy * dy).sqrt().clamp(1e-6, THIGH + SHIN - 1e-6);
    // Rotation +a about X maps (0,-1,0) to (0,-cos a,-sin a).
    let dir = (-dz).atan2(-dy);
    let cos_knee = ((THIGH * THIGH + SHIN * SHIN - r * r) / (2.0 * THIGH * SHIN)).clamp(-1.0, 1.0);
    let bend = std::f64::consts::PI - cos_knee.acos();
    let cos_hip = ((THIGH * THIGH + r * r - SHIN * SHIN) / (2.0 * THIGH * r)).clamp(-1.0, 1.0);
    let hip = dir - cos_hip.acos();
    (hip.to_degrees(), bend.to_degrees())
}

/// Procedural walk with planted feet (via analytic leg IK) walking +Z.
pub fn synth_walk(p: &WalkParams) -> Clip {
    let rot = vec![Channel::Zrotation, Channel::Xrotation, Channel::Yrotation];
    let mut root_ch = vec![Channel::Xposition, Channel::Yposition, Channel::Zposition];
    root_ch.extend(rot.iter().copied());
    let j =
        |name: &str, parent: Option<usize>, o: [f64; 3], ch: &[Channel], end: Option<[f64; 3]>| {
            Joint {
                name: name.into(),
                parent,
                offset: o.into(),
                channels: ch.to_vec(),
                end_site: end.map(Vec3::from),
            }
        };
    let joints = vec![
        j("Hips", None, [0.0, 0.0, 0.0], &root_ch, None),
        j("Spine", Some(0), [0.0, 10.0, 0.0], &rot, None),
        j(
            "Head",
            Some(1),
            [0.0, 50.0, 0.0],
            &rot,
            Some([0.0, 15.0, 0.0]),
        ),
        j(
            "LeftArm",
            Some(1),
            [18.0, 42.0, 0.0],
            &rot,
            Some([0.0, -55.0, 0.0]),
        ),
        j(
            "RightArm",
            Some(1),
            [-18.0, 42.0, 0.0],
            &rot,
            Some([0.0, -55.0, 0.0]),
        ),
        j("LeftUpLeg", Some(0), [10.0, 0.0, 0.0], &rot, None),
        j("LeftLeg", Some(5), [0.0, -THIGH, 0.0], &rot, None),
        j(
            "LeftFoot",
            Some(6),
            [0.0, -SHIN, 0.0],
            &rot,
            Some([0.0, 0.0, 12.0]),
        ),
        j("RightUpLeg", Some(0), [-10.0, 0.0, 0.0], &rot, None),
        j("RightLeg", Some(8), [0.0, -THIGH, 0.0], &rot, None),
        j(
            "RightFoot",
            Some(9),
            [0.0, -SHIN, 0.0],
            &rot,
            Some([0.0, 0.0, 12.0]),
        ),
    ];
    let mut rng = Rng::new(p.seed);
    let half = p.cycle * 0.5;
    let s_len = p.step;
    let lift = 8.0;
    let leg_len = 0.97 * (THIGH + SHIN);
    let mut frames = Vec::with_capacity(p.frames);
    for f in 0..p.frames {
        let t = f as f64 / p.fps;
        // u in "half-cycle radians"; start mid-stance of the left leg.
        let u = std::f64::consts::PI * (t / half) + std::f64::consts::FRAC_PI_2;
        let n = (u / std::f64::consts::PI).floor();
        let s = u - n * std::f64::consts::PI;
        let hip_z = s_len * (u / std::f64::consts::PI - 0.5);
        let stance_z = n * s_len;
        let dz_st = stance_z - hip_z;
        let hip_y = (leg_len * leg_len - dz_st * dz_st).sqrt();
        // Swing foot: smoothstep forward, sin^2 lift.
        let k = s / std::f64::consts::PI;
        let smooth = k * k * (3.0 - 2.0 * k);
        let swing_z = (n - 1.0) * s_len + 2.0 * s_len * smooth;
        let swing_y = lift * s.sin().powi(2);
        let (st_hip, st_knee) = leg_ik(dz_st, -hip_y);
        let (sw_hip, sw_knee) = leg_ik(swing_z - hip_z, swing_y - hip_y);
        let left_stance = (n as i64).rem_euclid(2) == 0;
        let (l, r) = if left_stance {
            ((st_hip, st_knee), (sw_hip, sw_knee))
        } else {
            ((sw_hip, sw_knee), (st_hip, st_knee))
        };
        let mut noise = || rng.range(-p.noise_deg, p.noise_deg);
        let arm = 0.8 * (l.0 - r.0) * 0.5;
        let root_z = hip_z + p.slide_speed * t;
        let mut row = vec![0.0, hip_y, root_z, 0.0, 0.0, 0.0];
        row.extend([noise(), 4.0 + noise(), noise()]); // Spine
        row.extend([0.0, -4.0, 0.0]); // Head
        row.extend([noise(), -arm + noise(), 0.0]); // LeftArm (opposite leg)
        row.extend([noise(), arm + noise(), 0.0]); // RightArm
        row.extend([0.0, l.0, 0.0, 0.0, l.1, 0.0]);
        row.extend([0.0, -l.0 - l.1, 0.0]); // keep left foot flat
        row.extend([0.0, r.0, 0.0, 0.0, r.1, 0.0]);
        row.extend([0.0, -r.0 - r.1, 0.0]);
        frames.push(row);
    }
    Clip {
        name: "walk".into(),
        frame_time: 1.0 / p.fps,
        joints,
        frames,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn walk() -> Clip {
        synth_walk(&WalkParams {
            frames: 31,
            fps: 30.0,
            cycle: 1.0,
            step: 60.0,
            slide_speed: 0.0,
            noise_deg: 1.0,
            seed: 7,
        })
    }

    #[test]
    fn bvh_roundtrip_preserves_structure() {
        let c = walk();
        let text = write_bvh(&c);
        let back = parse_bvh(&text, "walk").unwrap();
        assert_eq!(back.joints.len(), c.joints.len());
        assert_eq!(back.frames.len(), 31);
        assert_eq!(back.joints[7].parent, Some(6));
        assert!(back.joints[7].end_site.is_some());
        assert!((back.frames[5][1] - c.frames[5][1]).abs() < 1e-3);
        assert!((back.fps() - 30.0).abs() < 1e-3);
    }

    #[test]
    fn synthesized_stance_foot_stays_planted() {
        let c = walk();
        let wp = c.world_positions();
        let lf = c.joint_index("LeftFoot").unwrap();
        // Frames 0..7 are the left stance (mid-stance to toe-off at 30 fps).
        for f in 0..7 {
            assert!(wp[f][lf].y.abs() < 1e-6, "frame {f} y={}", wp[f][lf].y);
            assert!((wp[f][lf].z - wp[0][lf].z).abs() < 1e-6);
        }
        assert!(
            validate(
                &c,
                &ValidateOptions {
                    length_tolerance: 0.01,
                    max_rotation_jump: 90.0
                }
            )
            .errors()
                == 0
        );
    }

    #[test]
    fn validator_flags_nan_and_orphans() {
        let mut c = walk();
        c.frames[3][2] = f64::NAN;
        c.joints[2].parent = None;
        let r = validate(
            &c,
            &ValidateOptions {
                length_tolerance: 0.01,
                max_rotation_jump: 90.0,
            },
        );
        assert!(r.has_code("non-finite"));
        assert!(r.has_code("unparented-joint"));
    }

    #[test]
    fn cached_fk_matches_plain_fk() {
        let c = walk();
        let offs = c.channel_offsets();
        let n = c.joints.len();
        let (mut pos, mut rot) = (vec![Vec3::ZERO; n], vec![Quat::IDENTITY; n]);
        let wp = c.world_positions();
        for (f, frame) in c.frames.iter().enumerate() {
            c.fk(frame, &offs, &mut pos, &mut rot);
            for j in 0..n {
                let (a, b) = (pos[j], wp[f][j]);
                assert_eq!(
                    [a.x, a.y, a.z].map(f64::to_bits),
                    [b.x, b.y, b.z].map(f64::to_bits)
                );
            }
        }
    }

    #[test]
    fn unicode_and_ascii_tokenizers_agree() {
        let text = write_bvh(&walk());
        let a = parse_bvh(&text, "a").unwrap();
        // U+000B and U+00A0-free Unicode whitespace force the general path.
        let odd = text
            .replacen("MOTION", "MOTION\u{2003}", 1)
            .replace("\n", "\x0b\n");
        let b = parse_bvh(&odd, "a").unwrap();
        assert_eq!(a.frames, b.frames);
        assert_eq!(a.joints.len(), b.joints.len());
    }

    #[test]
    fn parse_rejects_truncated_motion() {
        let c = walk();
        let mut text = write_bvh(&c);
        text.truncate(text.len() - 40);
        assert!(parse_bvh(&text, "x").is_err());
    }
}
