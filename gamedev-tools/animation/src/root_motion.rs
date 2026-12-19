//! Root-motion extraction (horizontal / vertical / yaw), locomotion speed
//! and turn-rate stats, in-place clip generation, and foot-slide detection
//! from contact heights.

use crate::bvh::{Channel, Clip};
use crate::common::{wrap_angle, AnimError, Quat, Result, Vec3};
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Extract {
    /// XZ plane translation only.
    Horizontal,
    /// Y translation only.
    Vertical,
    /// All three translation axes.
    Full,
}

#[derive(Debug, Clone)]
pub struct RootMotionOptions {
    pub root: Option<String>,
    pub extract: Extract,
    pub rotation: bool,
    pub feet: Vec<String>,
    /// Height above ground below which a foot counts as planted.
    pub contact_height: f64,
    /// Horizontal foot speed (units/s) tolerated while planted.
    pub slide_speed: f64,
    /// Total slide distance per foot (units) that fails the check.
    pub max_slide: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RootSample {
    pub time: f64,
    pub translation: [f64; 3],
    pub yaw_deg: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FootReport {
    pub foot: String,
    pub contact_frames: usize,
    pub sliding_frames: usize,
    pub max_slide_speed: f64,
    pub slide_distance: f64,
    pub ok: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct RootMotionReport {
    pub root: String,
    pub frames: usize,
    pub duration: f64,
    pub displacement: [f64; 3],
    pub path_length: f64,
    pub average_speed: f64,
    pub peak_speed: f64,
    pub total_turn_deg: f64,
    pub turn_rate_deg_s: f64,
    pub ground_height: f64,
    pub feet: Vec<FootReport>,
    pub curve: Vec<RootSample>,
    pub notes: Vec<String>,
}

impl RootMotionReport {
    pub fn passed(&self) -> bool {
        self.feet.iter().all(|f| f.ok)
    }
}

fn mask(v: Vec3, e: Extract) -> Vec3 {
    match e {
        Extract::Horizontal => v.horizontal(),
        Extract::Vertical => Vec3::new(0.0, v.y, 0.0),
        Extract::Full => v,
    }
}

pub fn analyze(clip: &Clip, opt: &RootMotionOptions) -> Result<RootMotionReport> {
    clip.check_structure()?;
    if clip.frames.len() < 2 {
        return Err(AnimError::Invalid("need at least 2 frames".into()));
    }
    let root = match &opt.root {
        Some(n) => clip
            .joint_index(n)
            .ok_or_else(|| AnimError::Invalid(format!("root joint '{n}' not found")))?,
        None => 0,
    };
    let mut feet = Vec::new();
    for f in &opt.feet {
        feet.push(
            clip.joint_index(f)
                .ok_or_else(|| AnimError::Invalid(format!("foot joint '{f}' not found")))?,
        );
    }
    let offs = clip.channel_offsets();
    let n = clip.joints.len();
    let (mut pos, mut rot) = (vec![Vec3::ZERO; n], vec![Quat::IDENTITY; n]);
    let frames = clip.frames.len();
    let mut root_pos = Vec::with_capacity(frames);
    let mut yaw = Vec::with_capacity(frames);
    let mut foot_pos = vec![Vec::with_capacity(frames); feet.len()];
    let (mut unwrapped, mut prev_raw) = (0.0, 0.0);
    for (f, frame) in clip.frames.iter().enumerate() {
        clip.fk(frame, &offs, &mut pos, &mut rot);
        root_pos.push(pos[root]);
        let y = rot[root].yaw();
        unwrapped = if f == 0 {
            y
        } else {
            unwrapped + wrap_angle(y - prev_raw)
        };
        prev_raw = y;
        yaw.push(unwrapped);
        for (k, &j) in feet.iter().enumerate() {
            foot_pos[k].push(pos[j]);
        }
    }
    let dt = clip.frame_time;
    let origin = mask(root_pos[0], opt.extract);
    let mut curve = Vec::with_capacity(frames);
    let (mut path, mut peak) = (0.0, 0.0f64);
    for f in 0..frames {
        let p = mask(root_pos[f], opt.extract) - origin;
        if f > 0 {
            let step = mask(root_pos[f] - root_pos[f - 1], opt.extract).length();
            path += step;
            peak = peak.max(step / dt);
        }
        curve.push(RootSample {
            time: f as f64 * dt,
            translation: p.into(),
            yaw_deg: if opt.rotation {
                (yaw[f] - yaw[0]).to_degrees()
            } else {
                0.0
            },
        });
    }
    let duration = clip.duration();
    let total_turn = (yaw[frames - 1] - yaw[0]).to_degrees();
    let ground = foot_pos
        .iter()
        .flatten()
        .map(|p| p.y)
        .fold(f64::INFINITY, f64::min);
    let ground = if ground.is_finite() { ground } else { 0.0 };
    let mut foot_reports = Vec::new();
    for (k, &j) in feet.iter().enumerate() {
        let fp = &foot_pos[k];
        let (mut contact, mut sliding, mut maxs, mut dist) = (0, 0, 0.0f64, 0.0);
        for f in 1..frames {
            let planted = fp[f].y - ground <= opt.contact_height
                && fp[f - 1].y - ground <= opt.contact_height;
            if !planted {
                continue;
            }
            contact += 1;
            let d = (fp[f] - fp[f - 1]).horizontal().length();
            let speed = d / dt;
            if speed > opt.slide_speed {
                sliding += 1;
                dist += d;
                maxs = maxs.max(speed);
            }
        }
        foot_reports.push(FootReport {
            foot: clip.joints[j].name.clone(),
            contact_frames: contact,
            sliding_frames: sliding,
            max_slide_speed: maxs,
            slide_distance: dist,
            ok: dist <= opt.max_slide,
        });
    }
    let mut notes = Vec::new();
    for fr in &foot_reports {
        if fr.contact_frames == 0 {
            notes.push(format!(
                "{} never touches the ground (contact height {}); raise --contact-height?",
                fr.foot, opt.contact_height
            ));
        }
    }
    let disp = mask(root_pos[frames - 1] - root_pos[0], opt.extract);
    Ok(RootMotionReport {
        root: clip.joints[root].name.clone(),
        frames,
        duration,
        displacement: disp.into(),
        path_length: path,
        average_speed: if duration > 0.0 { path / duration } else { 0.0 },
        peak_speed: peak,
        total_turn_deg: if opt.rotation { total_turn } else { 0.0 },
        turn_rate_deg_s: if opt.rotation && duration > 0.0 {
            total_turn / duration
        } else {
            0.0
        },
        ground_height: ground,
        feet: foot_reports,
        curve,
        notes,
    })
}

/// Remove the extracted root motion from the clip's root position channels
/// (and yaw, if the root's first rotation channel is Yrotation).
pub fn make_in_place(
    clip: &Clip,
    rep: &RootMotionReport,
    opt: &RootMotionOptions,
) -> (Clip, Vec<String>) {
    let mut out = clip.clone();
    let mut notes = Vec::new();
    let root = clip.joint_index(&rep.root).unwrap_or(0);
    let base = clip.channel_offsets()[root];
    let chans = &clip.joints[root].channels;
    let parent_has_rot = clip.joints[root].parent.is_some();
    if parent_has_rot {
        notes.push("root has a parent; translation removed in local space".into());
    }
    for (f, frame) in out.frames.iter_mut().enumerate() {
        let d = rep.curve[f].translation;
        for (k, ch) in chans.iter().enumerate() {
            match ch {
                Channel::Xposition => frame[base + k] -= d[0],
                Channel::Yposition => frame[base + k] -= d[1],
                Channel::Zposition => frame[base + k] -= d[2],
                _ => {}
            }
        }
    }
    if opt.rotation {
        let first_rot = chans.iter().position(|c| c.is_rotation());
        match first_rot {
            Some(k) if chans[k] == Channel::Yrotation => {
                for (f, frame) in out.frames.iter_mut().enumerate() {
                    frame[base + k] -= rep.curve[f].yaw_deg;
                }
            }
            _ => notes.push(
                "root rotation order does not start with Yrotation; yaw reported but not removed"
                    .into(),
            ),
        }
    }
    out.name = format!("{}_inplace", clip.name);
    (out, notes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bvh::{synth_walk, WalkParams};

    fn opts() -> RootMotionOptions {
        RootMotionOptions {
            root: None,
            extract: Extract::Horizontal,
            rotation: true,
            feet: vec!["LeftFoot".into(), "RightFoot".into()],
            contact_height: 0.5,
            slide_speed: 15.0,
            max_slide: 1.0,
        }
    }

    fn walk(slide: f64) -> Clip {
        synth_walk(&WalkParams {
            frames: 61,
            fps: 30.0,
            cycle: 1.0,
            step: 60.0,
            slide_speed: slide,
            noise_deg: 0.0,
            seed: 3,
        })
    }

    #[test]
    fn clean_walk_has_speed_and_no_slide() {
        let r = analyze(&walk(0.0), &opts()).unwrap();
        // 60 units per step, 2 steps per second.
        assert!((r.average_speed - 120.0).abs() < 1.0, "{}", r.average_speed);
        assert!(r.passed(), "{:?}", r.feet);
        assert!(r.feet.iter().all(|f| f.contact_frames > 10));
        assert!(r.total_turn_deg.abs() < 1e-6);
    }

    #[test]
    fn extra_root_speed_slides() {
        let r = analyze(&walk(40.0), &opts()).unwrap();
        assert!(!r.passed());
        assert!(r.feet[0].max_slide_speed > 35.0);
    }

    #[test]
    fn in_place_removes_translation() {
        let c = walk(0.0);
        let o = opts();
        let r = analyze(&c, &o).unwrap();
        let (ip, _) = make_in_place(&c, &r, &o);
        let r2 = analyze(&ip, &o).unwrap();
        assert!(r2.path_length < 1e-6, "{}", r2.path_length);
    }
}
