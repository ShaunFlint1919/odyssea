//! `ui-bindings`: input-binding conflict checker across contexts, devices
//! and platforms.

use crate::common::Issue;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Deserialize)]
pub struct Context {
    pub name: String,
    /// contexts whose bindings stay active while this one is active
    #[serde(default)]
    pub inherits: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Action {
    pub name: String,
    pub context: String,
    #[serde(default)]
    pub keyboard: Vec<String>,
    #[serde(default)]
    pub gamepad: Vec<String>,
    /// devices this action must be reachable from (default: both)
    #[serde(default = "both")]
    pub devices: Vec<String>,
    /// other actions allowed to share an input with this one
    #[serde(default)]
    pub shares_with: Vec<String>,
    #[serde(default = "yes")]
    pub remappable: bool,
}

fn both() -> Vec<String> {
    vec!["keyboard".into(), "gamepad".into()]
}
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindingSet {
    #[serde(default)]
    pub context: Vec<Context>,
    #[serde(default)]
    pub action: Vec<Action>,
    /// extra reserved inputs per platform, merged with the built-ins
    #[serde(default)]
    pub reserved: BTreeMap<String, Vec<String>>,
}

/// Canonicalize a binding: case-insensitive, modifier order sorted, gamepad
/// face-button names mapped to positional names.
pub fn normalize(input: &str) -> String {
    normalize_dev(input, false)
}

/// Like [`normalize`], applying gamepad button aliases when `gamepad` is set.
pub fn normalize_dev(input: &str, gamepad: bool) -> String {
    let parts: Vec<String> = input
        .split('+')
        .map(|p| p.trim().to_ascii_lowercase())
        .filter(|p| !p.is_empty())
        .map(|p| {
            if !gamepad {
                return match p.as_str() {
                    "control" | "lctrl" | "rctrl" => "ctrl".into(),
                    "lshift" | "rshift" => "shift".into(),
                    "lalt" | "ralt" | "option" => "alt".into(),
                    "win" | "cmd" | "super" | "meta" => "win".into(),
                    "esc" => "escape".into(),
                    "return" => "enter".into(),
                    "lmb" | "mouse0" => "mouse1".into(),
                    "rmb" => "mouse2".into(),
                    _ => p,
                };
            }
            match p.as_str() {
                "a" | "cross" => "pad_south",
                "b" | "circle" => "pad_east",
                "x" | "square" => "pad_west",
                "y" | "triangle" => "pad_north",
                "lb" | "l1" | "l" => "pad_lb",
                "rb" | "r1" | "r" => "pad_rb",
                "lt" | "l2" | "zl" => "pad_lt",
                "rt" | "r2" | "zr" => "pad_rt",
                "menu" | "start" | "options" | "plus" => "pad_start",
                "view" | "back" | "select" | "minus" => "pad_select",
                "guide" | "xbox" | "ps" | "home" => "pad_home",
                "share" | "create" | "capture" => "pad_capture",
                other => return other.to_string(),
            }
            .to_string()
        })
        .collect();
    let (mut mods, keys): (Vec<String>, Vec<String>) = parts
        .into_iter()
        .partition(|p| matches!(p.as_str(), "ctrl" | "shift" | "alt" | "win"));
    mods.sort();
    mods.dedup();
    mods.extend(keys);
    mods.join("+")
}

/// Keyboard-device namespaces are kept separate from gamepad ones because a
/// gamepad "A" and keyboard "A" are different physical inputs.
fn key_id(device: &str, input: &str) -> String {
    format!("{device}:{}", normalize_dev(input, device == "pad"))
}

/// Built-in reserved inputs per platform (system / overlay shortcuts) as
/// `(keyboard, gamepad)` lists. Every platform reserves the gamepad home button.
pub fn builtin_reserved(platform: &str) -> (Vec<&'static str>, Vec<&'static str>) {
    match platform {
        "pc" | "windows" => (
            vec![
                "Alt+F4",
                "Alt+Tab",
                "Win",
                "Ctrl+Alt+Delete",
                "Shift+Tab",
                "F12",
                "Ctrl+Escape",
            ],
            vec!["Guide"],
        ),
        "mac" => (
            vec!["Cmd+Q", "Cmd+Tab", "Cmd+H", "Cmd+M", "Cmd+Space"],
            vec!["Guide"],
        ),
        "xbox" | "playstation" | "switch" => (vec![], vec!["Guide", "Share"]),
        "steamdeck" => (vec!["Shift+Tab", "F12"], vec!["Guide", "Share"]),
        _ => (vec![], vec!["Guide"]),
    }
}

/// All contexts active together with `ctx` (itself plus transitive inherits).
fn active_set(ctx: &str, contexts: &BTreeMap<String, Vec<String>>) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut stack = vec![ctx.to_string()];
    while let Some(c) = stack.pop() {
        if seen.insert(c.clone()) {
            if let Some(parents) = contexts.get(&c) {
                stack.extend(parents.iter().cloned());
            }
        }
    }
    seen
}

pub fn check(set: &BindingSet, platform: &str) -> Vec<Issue> {
    let mut issues = Vec::new();
    let contexts: BTreeMap<String, Vec<String>> = set
        .context
        .iter()
        .map(|c| (c.name.clone(), c.inherits.clone()))
        .collect();
    for c in &set.context {
        for p in &c.inherits {
            if !contexts.contains_key(p) {
                issues.push(Issue::error(
                    "unknown-context",
                    &c.name,
                    format!("inherits unknown context '{p}'"),
                ));
            }
        }
        if active_set(&c.name, &contexts).len() > 1 && cycles_back(&c.name, &contexts) {
            issues.push(Issue::warning(
                "context-cycle",
                &c.name,
                "context inheritance forms a cycle",
            ));
        }
    }
    let mut names = BTreeSet::new();
    for a in &set.action {
        if !names.insert(a.name.clone()) {
            issues.push(Issue::error(
                "duplicate-action",
                &a.name,
                "action defined twice",
            ));
        }
    }

    // Reserved inputs.
    let (kb_res, pad_res) = builtin_reserved(platform);
    let mut reserved: BTreeSet<String> = kb_res
        .into_iter()
        .map(|k| key_id("kb", k))
        .chain(pad_res.into_iter().map(|k| key_id("pad", k)))
        .collect();
    if let Some(extra) = set.reserved.get(platform) {
        // user entries may be prefixed "pad:" to denote gamepad inputs
        reserved.extend(extra.iter().map(|k| match k.strip_prefix("pad:") {
            Some(p) => key_id("pad", p),
            None => key_id("kb", k),
        }));
    }

    // Per action: reachability, device parity, reserved keys.
    for a in &set.action {
        if !contexts.contains_key(&a.context) {
            issues.push(Issue::error(
                "unknown-context",
                &a.name,
                format!("context '{}' is not defined", a.context),
            ));
        }
        if a.keyboard.is_empty() && a.gamepad.is_empty() {
            issues.push(Issue::error(
                "unreachable",
                &a.name,
                "action has no bindings on any device",
            ));
            continue;
        }
        for dev in &a.devices {
            let list = if dev == "keyboard" {
                &a.keyboard
            } else {
                &a.gamepad
            };
            if list.is_empty() {
                issues.push(Issue::error(
                    "missing-device",
                    &a.name,
                    format!(
                        "no {dev} binding (required devices: {})",
                        a.devices.join(", ")
                    ),
                ));
            }
        }
        for (dev, list) in [("keyboard", &a.keyboard), ("gamepad", &a.gamepad)] {
            let ns = if dev == "keyboard" { "kb" } else { "pad" };
            for k in list {
                if reserved.contains(&key_id(ns, k)) {
                    issues.push(Issue::error(
                        "reserved",
                        &a.name,
                        format!("{dev} input '{k}' is reserved by the system on {platform}"),
                    ));
                }
            }
            if !list.is_empty() && list.iter().all(|k| k.contains('+')) {
                issues.push(Issue::warning(
                    "chord-only",
                    &a.name,
                    format!("only chorded {dev} bindings; add a single-input alternative for accessibility"),
                ));
            }
        }
        if !a.remappable {
            issues.push(Issue::warning(
                "not-remappable",
                &a.name,
                "action cannot be remapped by the player",
            ));
        }
    }

    // Conflicts: same physical input, actions in contexts active together.
    let mut by_input: BTreeMap<String, Vec<&Action>> = BTreeMap::new();
    for a in &set.action {
        for k in &a.keyboard {
            by_input.entry(key_id("kb", k)).or_default().push(a);
        }
        for k in &a.gamepad {
            by_input.entry(key_id("pad", k)).or_default().push(a);
        }
    }
    let overlap = |x: &Action, y: &Action| {
        active_set(&x.context, &contexts).contains(&y.context)
            || active_set(&y.context, &contexts).contains(&x.context)
    };
    let shares =
        |x: &Action, y: &Action| x.shares_with.contains(&y.name) || y.shares_with.contains(&x.name);
    for (input, acts) in &by_input {
        for i in 0..acts.len() {
            for j in i + 1..acts.len() {
                let (x, y) = (acts[i], acts[j]);
                if x.name != y.name && overlap(x, y) && !shares(x, y) {
                    issues.push(Issue::error(
                        "conflict",
                        format!("{} / {}", x.name, y.name),
                        format!(
                            "both bound to {input} in overlapping contexts '{}' and '{}'",
                            x.context, y.context
                        ),
                    ));
                }
            }
        }
    }
    // Chord shadowing: "ctrl+s" also fires "s" in many engines.
    for (input, acts) in &by_input {
        if let Some((dev, combo)) = input.split_once(':') {
            if let Some((_, base)) = combo.rsplit_once('+') {
                if let Some(base_acts) = by_input.get(&format!("{dev}:{base}")) {
                    for x in acts {
                        for y in base_acts {
                            if x.name != y.name && overlap(x, y) && !shares(x, y) {
                                issues.push(Issue::warning(
                                    "chord-shadow",
                                    format!("{} / {}", x.name, y.name),
                                    format!(
                                        "'{combo}' contains '{base}' which is bound to {}",
                                        y.name
                                    ),
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    issues
}

fn cycles_back(start: &str, contexts: &BTreeMap<String, Vec<String>>) -> bool {
    contexts
        .get(start)
        .map(|ps| ps.iter().any(|p| active_set(p, contexts).contains(start)))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(s: &str) -> BindingSet {
        toml::from_str(s).unwrap()
    }

    #[test]
    fn normalizes() {
        assert_eq!(normalize("Shift+Ctrl+S"), normalize("ctrl+shift+s"));
        assert_eq!(normalize_dev("Cross", true), normalize_dev("A", true));
        assert_ne!(normalize("A"), normalize_dev("A", true));
        assert_eq!(normalize("LCtrl+Esc"), "ctrl+escape");
    }

    #[test]
    fn conflicts_respect_contexts() {
        let set = parse(
            r#"
            [[context]]
            name = "global"
            [[context]]
            name = "gameplay"
            inherits = ["global"]
            [[context]]
            name = "menu"
            [[action]]
            name = "pause"
            context = "global"
            keyboard = ["Escape"]
            gamepad = ["Start"]
            [[action]]
            name = "cancel"
            context = "menu"
            keyboard = ["Esc"]
            gamepad = ["B"]
            [[action]]
            name = "dodge"
            context = "gameplay"
            keyboard = ["Esc"]
            gamepad = ["Circle"]
            "#,
        );
        let issues = check(&set, "pc");
        let conflicts: Vec<_> = issues.iter().filter(|i| i.code == "conflict").collect();
        assert_eq!(conflicts.len(), 1, "{issues:?}");
        assert!(conflicts[0].location.contains("pause") && conflicts[0].location.contains("dodge"));
    }

    #[test]
    fn reserved_missing_device_and_unreachable() {
        let set = parse(
            r#"
            [[context]]
            name = "g"
            [[action]]
            name = "quit"
            context = "g"
            keyboard = ["Alt+F4"]
            [[action]]
            name = "ghost"
            context = "g"
            "#,
        );
        let issues = check(&set, "pc");
        let codes: BTreeSet<_> = issues.iter().map(|i| i.code.as_str()).collect();
        assert!(codes.contains("reserved"));
        assert!(codes.contains("missing-device"));
        assert!(codes.contains("unreachable"));
    }
}
