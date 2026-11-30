//! Workflow hotkey triggers: list them (one row per slot, empty ones too)
//! and set / clear a slot's key. Only `hotkey` / `hotmod` / `hotstring` of
//! the trigger's config are written; the rest of info.plist is untouched.
//!
//! Key spec: `mod+mod+key`, e.g. `ctrl+cmd+c`, `hyper+backspace`.
//! Mods: cmd ctrl alt shift (aliases command control opt option), hyper
//! (all four), meh (ctrl+alt+shift). Keys: a-z 0-9 f1-f20 return tab space
//! backspace delete (forward) escape left right up down home end pageup
//! pagedown comma period slash semicolon quote minus equal lbracket
//! rbracket backslash grave.

use crate::workflow::Workflow;
use anyhow::{Context, Result, bail};
use plist::{Dictionary, Value};
use serde::Serialize;
use std::process::Command;

const SHIFT: i64 = 1 << 17;
const CTRL: i64 = 1 << 18;
const ALT: i64 = 1 << 19;
const CMD: i64 = 1 << 20;
const FN: i64 = 1 << 23;

/// (name, macOS virtual key code, Alfred's display string)
const KEYS: &[(&str, i64, &str)] = &[
    ("a", 0, "A"), ("s", 1, "S"), ("d", 2, "D"), ("f", 3, "F"), ("h", 4, "H"), ("g", 5, "G"),
    ("z", 6, "Z"), ("x", 7, "X"), ("c", 8, "C"), ("v", 9, "V"), ("b", 11, "B"), ("q", 12, "Q"),
    ("w", 13, "W"), ("e", 14, "E"), ("r", 15, "R"), ("y", 16, "Y"), ("t", 17, "T"), ("1", 18, "1"),
    ("2", 19, "2"), ("3", 20, "3"), ("4", 21, "4"), ("6", 22, "6"), ("5", 23, "5"), ("equal", 24, "="),
    ("9", 25, "9"), ("7", 26, "7"), ("minus", 27, "-"), ("8", 28, "8"), ("0", 29, "0"),
    ("rbracket", 30, "]"), ("o", 31, "O"), ("u", 32, "U"), ("lbracket", 33, "["), ("i", 34, "I"),
    ("p", 35, "P"), ("return", 36, "↩"), ("l", 37, "L"), ("j", 38, "J"), ("quote", 39, "'"),
    ("k", 40, "K"), ("semicolon", 41, ";"), ("backslash", 42, "\\"), ("comma", 43, ","),
    ("slash", 44, "/"), ("n", 45, "N"), ("m", 46, "M"), ("period", 47, "."), ("tab", 48, "⇥"),
    ("space", 49, " "), ("grave", 50, "`"), ("backspace", 51, "⌫"), ("escape", 53, "⎋"),
    ("f17", 64, "F17"), ("f18", 79, "F18"), ("f19", 80, "F19"), ("f20", 90, "F20"), ("f5", 96, "F5"),
    ("f6", 97, "F6"), ("f7", 98, "F7"), ("f3", 99, "F3"), ("f8", 100, "F8"), ("f9", 101, "F9"),
    ("f11", 103, "F11"), ("f13", 105, "F13"), ("f16", 106, "F16"), ("f14", 107, "F14"),
    ("f10", 109, "F10"), ("f12", 111, "F12"), ("f15", 113, "F15"), ("home", 115, "↖"),
    ("pageup", 116, "⇞"), ("delete", 117, "⌦"), ("f4", 118, "F4"), ("end", 119, "↘"),
    ("f2", 120, "F2"), ("pagedown", 121, "⇟"), ("f1", 122, "F1"), ("left", 123, "←"),
    ("right", 124, "→"), ("down", 125, "↓"), ("up", 126, "↑"),
];

/// Parse `ctrl+cmd+c` -> (hotkey, hotmod, hotstring).
pub fn parse(spec: &str) -> Result<(i64, i64, String)> {
    let toks: Vec<String> = spec.split('+').map(|t| t.trim().to_lowercase()).collect();
    let (key, mods) = toks.split_last().context("empty key")?;
    let mut m = 0;
    for t in mods {
        m |= match t.as_str() {
            "cmd" | "command" => CMD,
            "ctrl" | "control" => CTRL,
            "alt" | "opt" | "option" => ALT,
            "shift" => SHIFT,
            "hyper" => CMD | CTRL | ALT | SHIFT,
            "meh" => CTRL | ALT | SHIFT,
            _ => bail!("`{t}` is not a modifier Alfred knows (cmd ctrl alt shift hyper meh; no left/right or fn)"),
        };
    }
    let key = match key.as_str() {
        "enter" => "return",
        "esc" => "escape",
        "bs" => "backspace",
        k => k,
    };
    let (_, code, s) = KEYS.iter().find(|(n, _, _)| *n == key).with_context(|| format!("unknown key `{key}`"))?;
    Ok((*code, m, s.to_string()))
}

/// The stored values back as a spec (`ctrl+cmd+c`), None when unassigned.
pub fn spec(code: i64, m: i64, s: &str) -> Option<String> {
    if m == 0 && s.is_empty() {
        return None;
    }
    let name = KEYS.iter().find(|(_, c, _)| *c == code).map(|(n, _, _)| *n)?;
    let mut parts = vec![];
    if m & (CMD | CTRL | ALT | SHIFT) == CMD | CTRL | ALT | SHIFT {
        parts.push("hyper");
    } else {
        for (bit, n) in [(CMD, "cmd"), (ALT, "alt"), (CTRL, "ctrl"), (SHIFT, "shift")] {
            if m & bit != 0 {
                parts.push(n);
            }
        }
    }
    if m & FN != 0 {
        parts.push("fn");
    }
    parts.push(name);
    Some(parts.join("+"))
}

#[derive(Debug, Clone, Serialize)]
pub struct Slot {
    pub workflow: String,
    pub bundleid: String,
    /// workflow folder uid
    pub workflow_uid: String,
    /// hotkey trigger object uid
    pub uid: String,
    pub note: Option<String>,
    /// `ctrl+cmd+c`, None when no key is set
    pub keys: Option<String>,
    /// Alfred's display form, e.g. ⌃⌘C
    pub display: Option<String>,
    /// 0 none, 1 selection in macOS, 3 text (Alfred's `argument`)
    pub argument: i64,
    #[serde(skip)]
    index: usize,
}

fn info(w: &Workflow) -> Result<Dictionary> {
    let p = w.path.join("info.plist");
    Value::from_file(&p)
        .with_context(|| format!("read {}", p.display()))?
        .into_dictionary()
        .context("info.plist is not a dict")
}

fn int(d: &Dictionary, k: &str) -> i64 {
    match d.get(k) {
        Some(Value::Integer(i)) => i.as_signed().unwrap_or(0),
        _ => 0,
    }
}

fn st(d: &Dictionary, k: &str) -> String {
    d.get(k).and_then(Value::as_string).unwrap_or("").to_string()
}

pub fn slots(w: &Workflow) -> Result<Vec<Slot>> {
    let d = info(w)?;
    let empty = Dictionary::new();
    let ui = d.get("uidata").and_then(Value::as_dictionary).unwrap_or(&empty);
    let mut out = vec![];
    for (i, o) in d.get("objects").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let Some(o) = o.as_dictionary() else { continue };
        if st(o, "type") != "alfred.workflow.trigger.hotkey" {
            continue;
        }
        let c = o.get("config").and_then(Value::as_dictionary).unwrap_or(&empty);
        let uid = st(o, "uid");
        let (code, m, s) = (int(c, "hotkey"), int(c, "hotmod"), st(c, "hotstring"));
        let keys = spec(code, m, &s);
        out.push(Slot {
            workflow: w.name.clone(),
            bundleid: w.bundleid.clone(),
            workflow_uid: w.uid.clone(),
            note: ui
                .get(&uid)
                .and_then(Value::as_dictionary)
                .map(|u| st(u, "note").trim().to_string())
                .filter(|n| !n.is_empty()),
            display: keys.as_ref().map(|_| crate::workflow::hotkey_label(c).unwrap_or_default()),
            keys,
            uid,
            argument: int(c, "argument"),
            index: i,
        });
    }
    Ok(out)
}

/// One slot of `w`: the only one, or the one whose uid starts with / note contains `slot`.
pub fn pick(w: &Workflow, slot: Option<&str>) -> Result<Slot> {
    let all = slots(w)?;
    let hits: Vec<&Slot> = match slot {
        None => all.iter().collect(),
        Some(s) => all
            .iter()
            .filter(|x| x.uid.starts_with(s) || x.note.as_deref().is_some_and(|n| n.contains(s)))
            .collect(),
    };
    match hits.as_slice() {
        [one] => Ok((*one).clone()),
        [] if all.is_empty() => bail!("'{}' has no hotkey trigger", w.name),
        [] => bail!("'{}' has no hotkey slot matching '{}'", w.name, slot.unwrap_or("")),
        many => {
            let list: Vec<_> = many
                .iter()
                .map(|s| format!("  {}  {}  {}", &s.uid[..8.min(s.uid.len())], s.keys.as_deref().unwrap_or("-"), s.note.as_deref().unwrap_or("")))
                .collect();
            bail!("'{}' has {} hotkey slots; pass --slot <uid prefix or note>:\n{}", w.name, many.len(), list.join("\n"))
        }
    }
}

/// Write `keys` (None = clear) into the slot. Returns the slot as it was.
pub fn set(w: &Workflow, slot: Option<&str>, keys: Option<&str>, dry_run: bool) -> Result<Slot> {
    let s = pick(w, slot)?;
    let (code, m, hs) = match keys {
        Some(k) => parse(k)?,
        None => (0, 0, String::new()),
    };
    if dry_run {
        return Ok(s);
    }
    let file = w.path.join("info.plist");
    let i = s.index;
    for (k, ty, v) in [("hotkey", "-integer", code.to_string()), ("hotmod", "-integer", m.to_string()), ("hotstring", "-string", hs)] {
        let ok = Command::new("plutil")
            .args(["-replace", &format!("objects.{i}.config.{k}"), ty, &v])
            .arg(&file)
            .status()?
            .success();
        if !ok {
            bail!("plutil failed setting {k} in {}", file.display());
        }
    }
    if let Err(e) = crate::alfred::reload(w.id()) {
        eprintln!("warn: reload failed ({e}); restart Alfred to apply");
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn specs_roundtrip() {
        assert_eq!(parse("ctrl+cmd+c").unwrap(), (8, 1310720, "C".into()));
        assert_eq!(parse("ctrl+backspace").unwrap(), (51, 262144, "⌫".into()));
        assert_eq!(spec(8, 1310720, "C").as_deref(), Some("cmd+ctrl+c"));
        assert_eq!(spec(51, CMD | CTRL | ALT | SHIFT, "⌫").as_deref(), Some("hyper+backspace"));
        assert_eq!(spec(0, 0, ""), None);
        assert!(parse("lcmd+c").is_err());
        for (n, c, s) in KEYS {
            assert_eq!(parse(n).unwrap(), (*c, 0, s.to_string()));
        }
    }
}
