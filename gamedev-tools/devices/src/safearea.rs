//! UI safe-area / notch checker: anchored layout rectangles against device
//! profiles (safe insets, cutouts, rounded corners, aspect ratios).

use serde::{Deserialize, Serialize};

/// Axis-aligned rectangle in points.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub fn right(&self) -> f64 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }
    pub fn intersection_area(&self, o: &Rect) -> f64 {
        let w = self.right().min(o.right()) - self.x.max(o.x);
        let h = self.bottom().min(o.bottom()) - self.y.max(o.y);
        if w > 0.0 && h > 0.0 {
            w * h
        } else {
            0.0
        }
    }
    pub fn contains(&self, o: &Rect) -> bool {
        o.x >= self.x - 1e-9
            && o.y >= self.y - 1e-9
            && o.right() <= self.right() + 1e-9
            && o.bottom() <= self.bottom() + 1e-9
    }
}

/// Safe-area insets.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Insets {
    #[serde(default)]
    pub top: f64,
    #[serde(default)]
    pub bottom: f64,
    #[serde(default)]
    pub left: f64,
    #[serde(default)]
    pub right: f64,
}

/// Device profile, described in portrait.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Device {
    pub name: String,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub corner_radius: f64,
    #[serde(default)]
    pub safe: Insets,
    #[serde(default)]
    pub cutouts: Vec<Rect>,
}

/// Device database file.
#[derive(Clone, Debug, Deserialize)]
pub struct DeviceDb {
    #[serde(rename = "device")]
    pub devices: Vec<Device>,
}

/// Screen orientation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Orientation {
    Portrait,
    Landscape,
}

/// A device resolved for an orientation.
#[derive(Clone, Debug, Serialize)]
pub struct Screen {
    pub device: String,
    pub w: f64,
    pub h: f64,
    pub radius: f64,
    pub safe: Rect,
    pub cutouts: Vec<Rect>,
}

impl Screen {
    /// Landscape = portrait rotated so the portrait top edge is on the left.
    pub fn new(d: &Device, o: Orientation) -> Screen {
        let (w, h, ins, cutouts) = match o {
            Orientation::Portrait => (d.width, d.height, d.safe, d.cutouts.clone()),
            Orientation::Landscape => (
                d.height,
                d.width,
                Insets {
                    left: d.safe.top,
                    right: d.safe.bottom,
                    top: d.safe.right,
                    bottom: d.safe.left,
                },
                d.cutouts
                    .iter()
                    .map(|c| Rect {
                        x: c.y,
                        y: d.width - c.x - c.w,
                        w: c.h,
                        h: c.w,
                    })
                    .collect(),
            ),
        };
        Screen {
            device: d.name.clone(),
            w,
            h,
            radius: d.corner_radius,
            safe: Rect {
                x: ins.left,
                y: ins.top,
                w: w - ins.left - ins.right,
                h: h - ins.top - ins.bottom,
            },
            cutouts,
        }
    }
    pub fn full(&self) -> Rect {
        Rect {
            x: 0.0,
            y: 0.0,
            w: self.w,
            h: self.h,
        }
    }
    /// Does the rect poke outside the rounded screen corners?
    pub fn corner_clipped(&self, r: &Rect) -> bool {
        let rad = self.radius;
        if rad <= 0.0 {
            return false;
        }
        let corners = [
            ([r.x, r.y], [rad, rad]),
            ([r.right(), r.y], [self.w - rad, rad]),
            ([r.x, r.bottom()], [rad, self.h - rad]),
            ([r.right(), r.bottom()], [self.w - rad, self.h - rad]),
        ];
        corners.iter().any(|(p, c)| {
            let in_x = if c[0] <= rad {
                p[0] < rad
            } else {
                p[0] > self.w - rad
            };
            let in_y = if c[1] <= rad {
                p[1] < rad
            } else {
                p[1] > self.h - rad
            };
            in_x && in_y && (p[0] - c[0]).hypot(p[1] - c[1]) > rad + 1e-9
        })
    }
}

/// Nine-point anchor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Anchor {
    TopLeft,
    Top,
    TopRight,
    Left,
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

fn yes() -> bool {
    true
}

/// A UI element.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Element {
    pub name: String,
    pub anchor: Anchor,
    #[serde(default)]
    pub offset: [f64; 2],
    pub size: [f64; 2],
    /// Stretch to the frame width minus the horizontal offsets.
    #[serde(default)]
    pub fill_width: bool,
    /// Must lie inside the safe area and clear of cutouts.
    #[serde(default = "yes")]
    pub critical: bool,
    #[serde(default)]
    pub interactive: bool,
    /// Anchor relative to the safe area rather than the full screen.
    #[serde(default = "yes")]
    pub respect_safe_area: bool,
}

fn d_touch() -> f64 {
    44.0
}

/// A layout.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Layout {
    pub name: String,
    pub orientation: Orientation,
    #[serde(default = "d_touch")]
    pub min_touch: f64,
    #[serde(rename = "element")]
    pub elements: Vec<Element>,
}

/// Issue severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// A problem with one element on one device.
#[derive(Clone, Debug, Serialize)]
pub struct Issue {
    pub element: String,
    pub kind: String,
    pub severity: Severity,
    pub detail: String,
}

/// Resolve an element rectangle on a screen.
pub fn place(e: &Element, s: &Screen) -> Rect {
    let f = if e.respect_safe_area {
        s.safe
    } else {
        s.full()
    };
    let w = if e.fill_width {
        f.w - 2.0 * e.offset[0]
    } else {
        e.size[0]
    };
    let h = e.size[1];
    use Anchor::*;
    let x = match e.anchor {
        TopLeft | Left | BottomLeft => f.x + e.offset[0],
        TopRight | Right | BottomRight => f.right() - e.offset[0] - w,
        Top | Center | Bottom => {
            f.x + (f.w - w) / 2.0 + if e.fill_width { 0.0 } else { e.offset[0] }
        }
    };
    let y = match e.anchor {
        TopLeft | Top | TopRight => f.y + e.offset[1],
        BottomLeft | Bottom | BottomRight => f.bottom() - e.offset[1] - h,
        Left | Center | Right => f.y + (f.h - h) / 2.0 + e.offset[1],
    };
    Rect { x, y, w, h }
}

/// Check a layout on a screen.
pub fn check(l: &Layout, s: &Screen) -> Vec<Issue> {
    let mut out = Vec::new();
    let rects: Vec<Rect> = l.elements.iter().map(|e| place(e, s)).collect();
    let mut issue = |e: &Element, kind: &str, sev: Severity, detail: String| {
        out.push(Issue {
            element: e.name.clone(),
            kind: kind.into(),
            severity: sev,
            detail,
        })
    };
    for (e, r) in l.elements.iter().zip(&rects) {
        if !s.full().contains(r) {
            issue(
                e,
                "off-screen",
                Severity::Error,
                format!("{r:?} exceeds {}x{}", s.w, s.h),
            );
        }
        if e.critical {
            if !s.safe.contains(r) {
                issue(
                    e,
                    "unsafe",
                    Severity::Error,
                    format!("outside safe area {:?}", s.safe),
                );
            }
            if let Some(c) = s.cutouts.iter().find(|c| c.intersection_area(r) > 0.0) {
                issue(
                    e,
                    "cutout",
                    Severity::Error,
                    format!("overlaps cutout {c:?}"),
                );
            }
            if s.corner_clipped(r) {
                issue(
                    e,
                    "corner",
                    Severity::Error,
                    format!("clipped by {:.0}pt rounded corner", s.radius),
                );
            }
        }
        if e.interactive && (r.w < l.min_touch || r.h < l.min_touch) {
            issue(
                e,
                "touch-size",
                Severity::Warning,
                format!("{:.0}x{:.0} < {:.0}pt touch target", r.w, r.h, l.min_touch),
            );
        }
    }
    for i in 0..rects.len() {
        for j in i + 1..rects.len() {
            let (a, b) = (&l.elements[i], &l.elements[j]);
            if (a.interactive || b.interactive) && rects[i].intersection_area(&rects[j]) > 0.0 {
                issue(
                    a,
                    "overlap",
                    Severity::Error,
                    format!("overlaps '{}'", b.name),
                );
            }
        }
    }
    out
}

/// ASCII preview: `#` unsafe border, `X` cutout, letters = elements.
pub fn ascii(l: &Layout, s: &Screen, cols: usize) -> String {
    let sc = s.w / cols as f64;
    let rows = ((s.h / sc) / 2.0).ceil() as usize;
    let rects: Vec<Rect> = l.elements.iter().map(|e| place(e, s)).collect();
    let mut out = String::new();
    for r in 0..rows {
        for c in 0..cols {
            let p = Rect {
                x: (c as f64 + 0.5) * sc,
                y: (r as f64 + 0.5) * sc * 2.0,
                w: 0.0,
                h: 0.0,
            };
            let ch = if let Some(i) = rects.iter().position(|e| e.contains(&p)) {
                (b'A' + (i % 26) as u8) as char
            } else if s.cutouts.iter().any(|k| k.contains(&p)) {
                'X'
            } else if s.corner_clipped(&Rect {
                w: 0.0,
                h: 0.0,
                ..p
            }) {
                ' '
            } else if !s.safe.contains(&p) {
                '#'
            } else {
                '.'
            };
            out.push(ch);
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn phone() -> Device {
        Device {
            name: "notch".into(),
            width: 390.0,
            height: 844.0,
            corner_radius: 47.0,
            safe: Insets {
                top: 47.0,
                bottom: 34.0,
                left: 0.0,
                right: 0.0,
            },
            cutouts: vec![Rect {
                x: 120.0,
                y: 0.0,
                w: 150.0,
                h: 34.0,
            }],
        }
    }

    fn el(name: &str, anchor: Anchor, safe: bool) -> Element {
        Element {
            name: name.into(),
            anchor,
            offset: [8.0, 8.0],
            size: [60.0, 44.0],
            fill_width: false,
            critical: true,
            interactive: true,
            respect_safe_area: safe,
        }
    }

    #[test]
    fn landscape_rotates_insets_and_cutouts() {
        let s = Screen::new(&phone(), Orientation::Landscape);
        assert_eq!((s.w, s.h), (844.0, 390.0));
        assert_eq!(s.safe.x, 47.0);
        assert_eq!(s.safe.right(), 844.0 - 34.0);
        let c = s.cutouts[0];
        assert_eq!((c.x, c.w, c.h), (0.0, 34.0, 150.0));
        assert!((c.y - 120.0).abs() < 1e-9);
    }

    #[test]
    fn safe_anchored_elements_pass_and_screen_anchored_fail() {
        let s = Screen::new(&phone(), Orientation::Landscape);
        let good = Layout {
            name: "g".into(),
            orientation: Orientation::Landscape,
            min_touch: 44.0,
            elements: vec![
                el("a", Anchor::TopLeft, true),
                el("b", Anchor::BottomRight, true),
            ],
        };
        assert!(
            check(&good, &s)
                .iter()
                .all(|i| i.severity != Severity::Error),
            "{:?}",
            check(&good, &s)
        );
        let bad = Layout {
            elements: vec![
                el("a", Anchor::TopLeft, false),
                el("b", Anchor::Left, false),
            ],
            ..good
        };
        let issues = check(&bad, &s);
        assert!(issues.iter().any(|i| i.kind == "unsafe"));
        assert!(issues.iter().any(|i| i.kind == "corner"));
        assert!(issues.iter().any(|i| i.kind == "cutout"));
    }

    #[test]
    fn overlap_and_touch_size_detected() {
        let s = Screen::new(&phone(), Orientation::Portrait);
        let mut small = el("small", Anchor::Center, true);
        small.size = [30.0, 30.0];
        let l = Layout {
            name: "o".into(),
            orientation: Orientation::Portrait,
            min_touch: 44.0,
            elements: vec![el("a", Anchor::Center, true), small],
        };
        let issues = check(&l, &s);
        assert!(issues.iter().any(|i| i.kind == "overlap"));
        assert!(issues
            .iter()
            .any(|i| i.kind == "touch-size" && i.severity == Severity::Warning));
    }
}
