//! Controller remapping validation and glyph mapping across controller families.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Canonical (position-based) gamepad inputs.
pub const CANONICAL: [&str; 22] = [
    "face_south",
    "face_east",
    "face_west",
    "face_north",
    "shoulder_l",
    "shoulder_r",
    "trigger_l",
    "trigger_r",
    "stick_l",
    "stick_r",
    "stick_l_click",
    "stick_r_click",
    "dpad_up",
    "dpad_down",
    "dpad_left",
    "dpad_right",
    "start",
    "select",
    "touchpad",
    "paddle_l",
    "home",
    "capture",
];

/// Inputs reserved by platform holders.
pub const RESERVED: [&str; 2] = ["home", "capture"];

/// Gamepad families with glyph tables.
pub const FAMILIES: [&str; 3] = ["xbox", "playstation", "switch"];

const XBOX: [&str; 22] = [
    "A", "B", "X", "Y", "LB", "RB", "LT", "RT", "LS", "RS", "LS-Click", "RS-Click", "D-Up",
    "D-Down", "D-Left", "D-Right", "Menu", "View", "", "P1", "Guide", "Share",
];
const PLAYSTATION: [&str; 22] = [
    "Cross",
    "Circle",
    "Square",
    "Triangle",
    "L1",
    "R1",
    "L2",
    "R2",
    "L-Stick",
    "R-Stick",
    "L3",
    "R3",
    "D-Up",
    "D-Down",
    "D-Left",
    "D-Right",
    "Options",
    "Create",
    "Touchpad",
    "",
    "PS",
    "Create-Hold",
];
// Switch uses the same physical positions with swapped labels.
const SWITCH: [&str; 22] = [
    "B", "A", "Y", "X", "L", "R", "ZL", "ZR", "L-Stick", "R-Stick", "L-Click", "R-Click", "D-Up",
    "D-Down", "D-Left", "D-Right", "Plus", "Minus", "", "", "Home", "Capture",
];

/// Glyph label for a canonical input on a family (None = not present).
pub fn glyph(family: &str, canonical: &str) -> Option<&'static str> {
    let i = CANONICAL.iter().position(|c| *c == canonical)?;
    let g = match family {
        "xbox" => XBOX[i],
        "playstation" => PLAYSTATION[i],
        "switch" => SWITCH[i],
        _ => return None,
    };
    (!g.is_empty()).then_some(g)
}

/// Inputs reachable by the left hand alone.
pub const LEFT_HAND: [&str; 10] = [
    "shoulder_l",
    "trigger_l",
    "stick_l",
    "stick_l_click",
    "dpad_up",
    "dpad_down",
    "dpad_left",
    "dpad_right",
    "select",
    "paddle_l",
];
/// Inputs reachable by the right hand alone.
pub const RIGHT_HAND: [&str; 8] = [
    "face_south",
    "face_east",
    "face_west",
    "face_north",
    "shoulder_r",
    "trigger_r",
    "stick_r",
    "stick_r_click",
];

/// Valid keyboard / mouse names.
pub fn valid_key(k: &str) -> bool {
    const NAMED: [&str; 30] = [
        "Space",
        "Enter",
        "Escape",
        "Tab",
        "Backspace",
        "LeftShift",
        "RightShift",
        "LeftCtrl",
        "RightCtrl",
        "LeftAlt",
        "RightAlt",
        "Up",
        "Down",
        "Left",
        "Right",
        "MouseLeft",
        "MouseRight",
        "MouseMiddle",
        "Mouse4",
        "Mouse5",
        "WheelUp",
        "WheelDown",
        "MouseMove",
        "WASD",
        "Arrows",
        "CapsLock",
        "Insert",
        "Delete",
        "Home",
        "End",
    ];
    if NAMED.contains(&k) {
        return true;
    }
    let b = k.as_bytes();
    (b.len() == 1 && b[0].is_ascii_alphanumeric() && !b[0].is_ascii_lowercase())
        || (k.starts_with('F') && k[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)))
}

fn d_ctx() -> String {
    "gameplay".into()
}
fn yes() -> bool {
    true
}

/// A logical action.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Action {
    pub name: String,
    #[serde(default = "d_ctx")]
    pub context: String,
    #[serde(default = "yes")]
    pub required: bool,
    #[serde(default)]
    pub hold: bool,
    #[serde(default)]
    pub toggle_alt: bool,
    #[serde(default)]
    pub pad: Option<String>,
    #[serde(default)]
    pub keyboard: Option<String>,
    /// Per-family canonical overrides, e.g. `switch = "face_east"`.
    #[serde(default)]
    pub overrides: BTreeMap<String, String>,
}

impl Action {
    pub fn pad_for(&self, family: &str) -> Option<&str> {
        self.overrides
            .get(family)
            .map(String::as_str)
            .or(self.pad.as_deref())
    }
}

/// Which hand a one-handed preset targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Hand {
    Left,
    Right,
}

/// One-handed accessibility preset.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Preset {
    pub name: String,
    pub hand: Hand,
    #[serde(default)]
    pub bindings: BTreeMap<String, String>,
}

/// Remap configuration file.
#[derive(Clone, Debug, Deserialize)]
pub struct Config {
    #[serde(rename = "action")]
    pub actions: Vec<Action>,
    #[serde(default, rename = "preset")]
    pub presets: Vec<Preset>,
    /// Action pairs allowed to share an input (e.g. chords / contextual).
    #[serde(default)]
    pub allow_shared: Vec<[String; 2]>,
}

/// Finding severity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
}

/// A validation finding.
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub severity: Severity,
    pub scope: String,
    pub code: String,
    pub detail: String,
}

fn contexts_clash(a: &str, b: &str) -> bool {
    a == b || a == "global" || b == "global"
}

fn shared_ok(cfg: &Config, a: &str, b: &str) -> bool {
    cfg.allow_shared
        .iter()
        .any(|p| (p[0] == a && p[1] == b) || (p[0] == b && p[1] == a))
}

fn conflicts<'a>(
    cfg: &Config,
    bound: &[(&'a Action, &'a str)],
    scope: &str,
    out: &mut Vec<Finding>,
) {
    for i in 0..bound.len() {
        for j in i + 1..bound.len() {
            let ((a, ia), (b, ib)) = (bound[i], bound[j]);
            if ia == ib
                && contexts_clash(&a.context, &b.context)
                && !shared_ok(cfg, &a.name, &b.name)
            {
                out.push(Finding {
                    severity: Severity::Error,
                    scope: scope.into(),
                    code: "conflict".into(),
                    detail: format!(
                        "'{}' and '{}' both on {ia} ({}/{})",
                        a.name, b.name, a.context, b.context
                    ),
                });
            }
        }
    }
}

/// Validate bindings for every family, keyboard and one-handed presets.
pub fn check(cfg: &Config) -> Vec<Finding> {
    let mut out = Vec::new();
    let f = |sev, scope: &str, code: &str, detail: String| Finding {
        severity: sev,
        scope: scope.into(),
        code: code.into(),
        detail,
    };
    for fam in FAMILIES {
        let mut bound = Vec::new();
        for a in &cfg.actions {
            match a.pad_for(fam) {
                None if a.required => out.push(f(
                    Severity::Error,
                    fam,
                    "unmapped",
                    format!("required action '{}' has no binding", a.name),
                )),
                None => {}
                Some(inp) if !CANONICAL.contains(&inp) => out.push(f(
                    Severity::Error,
                    fam,
                    "unknown-input",
                    format!("'{}' bound to unknown input '{inp}'", a.name),
                )),
                Some(inp) if RESERVED.contains(&inp) => out.push(f(
                    Severity::Error,
                    fam,
                    "reserved",
                    format!("'{}' uses reserved system button {inp}", a.name),
                )),
                Some(inp) if glyph(fam, inp).is_none() => out.push(f(
                    if a.required {
                        Severity::Error
                    } else {
                        Severity::Warning
                    },
                    fam,
                    "missing-input",
                    format!("'{}' uses {inp}, which this family lacks", a.name),
                )),
                Some(inp) => bound.push((a, inp)),
            }
        }
        conflicts(cfg, &bound, fam, &mut out);
    }
    let mut keys = Vec::new();
    for a in &cfg.actions {
        match a.keyboard.as_deref() {
            None if a.required => out.push(f(
                Severity::Error,
                "keyboard",
                "unmapped",
                format!("required action '{}' has no key", a.name),
            )),
            None => {}
            Some(k) if !valid_key(k) => out.push(f(
                Severity::Error,
                "keyboard",
                "unknown-key",
                format!("'{}' bound to unknown key '{k}'", a.name),
            )),
            Some(k) => keys.push((a, k)),
        }
    }
    conflicts(cfg, &keys, "keyboard", &mut out);
    for a in cfg.actions.iter().filter(|a| a.hold && !a.toggle_alt) {
        out.push(f(
            Severity::Warning,
            "accessibility",
            "hold-no-toggle",
            format!("'{}' requires holding with no toggle alternative", a.name),
        ));
    }
    if cfg.presets.is_empty() {
        out.push(f(
            Severity::Warning,
            "accessibility",
            "no-one-handed",
            "no one-handed preset defined".into(),
        ));
    }
    for p in &cfg.presets {
        let scope = format!("preset:{}", p.name);
        for k in p.bindings.keys() {
            if !cfg.actions.iter().any(|a| &a.name == k) {
                out.push(f(
                    Severity::Error,
                    &scope,
                    "unknown-action",
                    format!("binding for unknown action '{k}'"),
                ));
            }
        }
        let hand: &[&str] = match p.hand {
            Hand::Left => &LEFT_HAND,
            Hand::Right => &RIGHT_HAND,
        };
        let mut bound = Vec::new();
        for a in cfg
            .actions
            .iter()
            .filter(|a| a.required && a.context != "menu")
        {
            match p
                .bindings
                .get(&a.name)
                .map(String::as_str)
                .or(a.pad.as_deref())
            {
                Some(inp) if hand.contains(&inp) => bound.push((a, inp)),
                Some(inp) => out.push(f(
                    Severity::Error,
                    &scope,
                    "off-hand",
                    format!(
                        "'{}' on {inp} is not reachable with the {:?} hand",
                        a.name, p.hand
                    ),
                )),
                None => out.push(f(
                    Severity::Error,
                    &scope,
                    "unmapped",
                    format!("'{}' unbound", a.name),
                )),
            }
        }
        conflicts(cfg, &bound, &scope, &mut out);
    }
    out
}

/// Fraction of required non-menu actions a preset covers with its hand.
pub fn preset_coverage(cfg: &Config, p: &Preset) -> f64 {
    let hand: &[&str] = match p.hand {
        Hand::Left => &LEFT_HAND,
        Hand::Right => &RIGHT_HAND,
    };
    let req: Vec<&Action> = cfg
        .actions
        .iter()
        .filter(|a| a.required && a.context != "menu")
        .collect();
    let ok = req
        .iter()
        .filter(|a| {
            p.bindings
                .get(&a.name)
                .map(String::as_str)
                .or(a.pad.as_deref())
                .is_some_and(|i| hand.contains(&i))
        })
        .count();
    ok as f64 / req.len().max(1) as f64
}

/// One glyph-table row.
#[derive(Clone, Debug, Serialize)]
pub struct GlyphRow {
    pub action: String,
    pub xbox: String,
    pub playstation: String,
    pub switch: String,
    pub keyboard: String,
}

/// Build the action → glyph table.
pub fn glyph_table(cfg: &Config) -> Vec<GlyphRow> {
    let g = |a: &Action, fam: &str| {
        a.pad_for(fam)
            .and_then(|i| glyph(fam, i))
            .unwrap_or("-")
            .to_string()
    };
    cfg.actions
        .iter()
        .map(|a| GlyphRow {
            action: a.name.clone(),
            xbox: g(a, "xbox"),
            playstation: g(a, "playstation"),
            switch: g(a, "switch"),
            keyboard: a.keyboard.clone().unwrap_or_else(|| "-".into()),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(src: &str) -> Config {
        toml::from_str(src).unwrap()
    }

    #[test]
    fn switch_positions_swap_labels() {
        assert_eq!(glyph("xbox", "face_south"), Some("A"));
        assert_eq!(glyph("switch", "face_south"), Some("B"));
        assert_eq!(glyph("playstation", "face_east"), Some("Circle"));
        assert_eq!(glyph("switch", "touchpad"), None);
        assert!(valid_key("F5") && valid_key("Q") && !valid_key("q") && !valid_key("F13"));
    }

    #[test]
    fn detects_conflicts_reserved_and_unmapped() {
        let c = cfg(r#"
            [[action]]
            name = "jump"
            pad = "face_south"
            keyboard = "Space"
            [[action]]
            name = "crouch"
            pad = "face_south"
            keyboard = "C"
            [[action]]
            name = "photo"
            pad = "capture"
            keyboard = "P"
            [[action]]
            name = "map"
            keyboard = "M"
        "#);
        let f = check(&c);
        assert!(f.iter().any(|x| x.code == "conflict" && x.scope == "xbox"));
        assert!(f.iter().any(|x| x.code == "reserved"));
        assert!(f
            .iter()
            .any(|x| x.code == "unmapped" && x.detail.contains("map")));
        assert!(f.iter().any(|x| x.code == "no-one-handed"));
    }

    #[test]
    fn one_handed_preset_coverage() {
        let c = cfg(r#"
            [[action]]
            name = "jump"
            pad = "face_south"
            keyboard = "Space"
            [[action]]
            name = "move"
            pad = "stick_l"
            keyboard = "WASD"
            [[action]]
            name = "pause"
            context = "menu"
            pad = "start"
            keyboard = "Escape"
            [[preset]]
            name = "left"
            hand = "left"
            bindings = { jump = "shoulder_l" }
        "#);
        assert_eq!(preset_coverage(&c, &c.presets[0]), 1.0);
        assert!(
            check(&c).iter().all(|f| f.severity != Severity::Error),
            "{:?}",
            check(&c)
        );
        let t = glyph_table(&c);
        assert_eq!(t[0].switch, "B");
        assert_eq!(t[1].keyboard, "WASD");
    }
}
