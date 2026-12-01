use anyhow::{Context, Result, bail};
use plist::{Dictionary, Value};
use serde::Serialize;
use std::collections::BTreeMap;
use std::fs;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

/// Locate the active Alfred.alfredpreferences directory.
///
/// Order: $ALFRED_PREFS, `current` in ~/Library/Application Support/Alfred/prefs.json
/// (set when syncing prefs), then the default local location.
pub fn prefs_dir() -> Result<PathBuf> {
    if let Ok(p) = std::env::var("ALFRED_PREFS") {
        return Ok(expand(&p));
    }
    let support = dirs::home_dir()
        .context("no home dir")?
        .join("Library/Application Support/Alfred");
    if let Ok(raw) = fs::read_to_string(support.join("prefs.json"))
        && let Ok(json) = serde_json::from_str::<serde_json::Value>(&raw)
        && let Some(cur) = json.get("current").and_then(|v| v.as_str())
    {
        let p = expand(cur);
        if p.is_dir() {
            return Ok(p);
        }
    }
    let p = support.join("Alfred.alfredpreferences");
    if p.is_dir() {
        return Ok(p);
    }
    bail!("Alfred preferences not found; set ALFRED_PREFS")
}

fn expand(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => dirs::home_dir().unwrap_or_default().join(rest),
        None => PathBuf::from(p),
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Keyword {
    pub keyword: String,
    pub title: String,
    pub kind: String,
    /// as written in info.plist, before `{var:…}` expansion
    #[serde(skip)]
    pub raw: String,
    /// position in info.plist `objects`
    #[serde(skip)]
    pub index: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Trigger {
    pub id: String,
    pub url_handler: bool,
    #[serde(skip)]
    pub index: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct Hotkey {
    pub keys: String,
    pub title: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Var {
    pub name: String,
    /// "env" (workflow environment variable) or "config" (user configuration)
    pub source: String,
    pub value: Option<String>,
    pub default: Option<String>,
    pub label: Option<String>,
    pub export: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Workflow {
    pub uid: String,
    pub path: PathBuf,
    pub name: String,
    pub bundleid: String,
    pub disabled: bool,
    pub version: String,
    pub createdby: String,
    pub description: String,
    pub webaddress: String,
    pub keywords: Vec<Keyword>,
    pub triggers: Vec<Trigger>,
    pub hotkeys: Vec<Hotkey>,
    #[serde(skip)]
    pub vars: Vec<Var>,
}

fn s(d: &Dictionary, k: &str) -> String {
    match d.get(k) {
        Some(Value::String(v)) => v.clone(),
        Some(Value::Integer(i)) => i.to_string(),
        Some(Value::Real(r)) => r.to_string(),
        Some(Value::Boolean(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn int(d: &Dictionary, k: &str) -> i64 {
    match d.get(k) {
        Some(Value::Integer(i)) => i.as_signed().unwrap_or(0),
        Some(Value::String(v)) => v.parse().unwrap_or(0),
        _ => 0,
    }
}

fn plain(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Integer(i) => Some(i.to_string()),
        Value::Real(r) => Some(r.to_string()),
        Value::Boolean(b) => Some(if *b { "1".into() } else { "0".into() }),
        Value::Array(a) => Some(a.iter().filter_map(plain).collect::<Vec<_>>().join(",")),
        _ => None,
    }
}

pub fn hotkey_label(cfg: &Dictionary) -> Option<String> {
    let key = s(cfg, "hotstring");
    let mods = int(cfg, "hotmod");
    if key.is_empty() && mods == 0 {
        return None;
    }
    let mut out = String::new();
    for (bit, sym) in [
        (8_388_608, "fn "),
        (262_144, "⌃"),
        (524_288, "⌥"),
        (131_072, "⇧"),
        (1_048_576, "⌘"),
    ] {
        if mods & bit != 0 {
            out.push_str(sym);
        }
    }
    out.push_str(&key);
    Some(out)
}

impl Workflow {
    pub fn load(dir: &Path) -> Result<Self> {
        let info = dir.join("info.plist");
        let root = Value::from_file(&info).with_context(|| format!("read {}", info.display()))?;
        let d = root.as_dictionary().context("info.plist is not a dict")?;
        let empty = Dictionary::new();

        let mut keywords = Vec::new();
        let mut triggers = Vec::new();
        let mut hotkeys = Vec::new();
        for (index, obj) in d.get("objects").and_then(Value::as_array).into_iter().flatten().enumerate() {
            let Some(o) = obj.as_dictionary() else { continue };
            let ty = s(o, "type");
            let cfg = o.get("config").and_then(Value::as_dictionary).unwrap_or(&empty);
            let title = {
                let t = s(cfg, "title");
                if t.is_empty() { s(cfg, "text") } else { t }
            };
            match ty.as_str() {
                "alfred.workflow.trigger.external" => triggers.push(Trigger {
                    id: s(cfg, "triggerid"),
                    url_handler: matches!(cfg.get("availableviaurlhandler"), Some(Value::Boolean(true))),
                    index,
                }),
                "alfred.workflow.trigger.hotkey" => {
                    if let Some(keys) = hotkey_label(cfg) {
                        hotkeys.push(Hotkey { keys, title });
                    }
                }
                _ => {
                    let kw = s(cfg, "keyword");
                    if !kw.is_empty() {
                        keywords.push(Keyword {
                            raw: kw.clone(),
                            keyword: kw,
                            title,
                            kind: ty.trim_start_matches("alfred.workflow.").to_string(),
                            index,
                        });
                    }
                }
            }
        }

        // Variables: info.plist env vars + user configuration, values overridden by prefs.plist.
        let prefs: Dictionary = Value::from_file(dir.join("prefs.plist"))
            .ok()
            .and_then(|v| v.into_dictionary())
            .unwrap_or_default();
        let dont_export: Vec<String> = d
            .get("variablesdontexport")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|v| v.as_string().map(str::to_string))
            .collect();
        let mut vars = Vec::new();
        let mut seen = BTreeMap::new();
        for c in d.get("userconfigurationconfig").and_then(Value::as_array).into_iter().flatten() {
            let Some(c) = c.as_dictionary() else { continue };
            let name = s(c, "variable");
            if name.is_empty() {
                continue;
            }
            let cc = c.get("config").and_then(Value::as_dictionary).unwrap_or(&empty);
            let default = cc.get("default").and_then(plain).filter(|x| !x.is_empty());
            let label = Some(s(c, "label")).filter(|x| !x.is_empty());
            seen.insert(name.clone(), ());
            vars.push(Var {
                value: prefs.get(&name).and_then(plain).or_else(|| default.clone()),
                name,
                source: "config".into(),
                default,
                label,
                export: false,
            });
        }
        if let Some(env) = d.get("variables").and_then(Value::as_dictionary) {
            for (k, v) in env {
                if seen.contains_key(k) {
                    continue;
                }
                vars.push(Var {
                    name: k.clone(),
                    source: "env".into(),
                    value: prefs.get(k).and_then(plain).or_else(|| plain(v)),
                    default: None,
                    label: None,
                    export: !dont_export.contains(k),
                });
            }
        }

        // Expand `{var:name}` placeholders in keywords using resolved variable values.
        for k in &mut keywords {
            for v in &vars {
                if let Some(val) = &v.value {
                    k.keyword = k.keyword.replace(&format!("{{var:{}}}", v.name), val);
                }
            }
        }

        Ok(Workflow {
            uid: dir.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            path: dir.to_path_buf(),
            name: s(d, "name"),
            bundleid: s(d, "bundleid"),
            disabled: matches!(d.get("disabled"), Some(Value::Boolean(true))),
            version: s(d, "version"),
            createdby: s(d, "createdby"),
            description: s(d, "description"),
            webaddress: s(d, "webaddress"),
            keywords,
            triggers,
            hotkeys,
            vars,
        })
    }

    /// Identifier Alfred's AppleScript API accepts: bundle id, else folder uid.
    pub fn id(&self) -> &str {
        if self.bundleid.is_empty() { &self.uid } else { &self.bundleid }
    }
}

pub fn load_all() -> Result<Vec<Workflow>> {
    let dir = prefs_dir()?.join("workflows");
    let mut out = Vec::new();
    for e in fs::read_dir(&dir).with_context(|| format!("read {}", dir.display()))? {
        let p = e?.path();
        if p.join("info.plist").is_file() {
            match Workflow::load(&p) {
                Ok(w) => out.push(w),
                Err(err) => eprintln!("warn: {err:#}"),
            }
        }
    }
    out.sort_by_key(|w| w.name.to_lowercase());
    Ok(out)
}

/// Enable / disable in info.plist, then reload. Ok(false) if already so.
pub fn set_disabled(w: &Workflow, disabled: bool) -> Result<bool> {
    if w.disabled == disabled {
        return Ok(false);
    }
    let st = std::process::Command::new("plutil")
        .args(["-replace", "disabled", "-bool", if disabled { "true" } else { "false" }])
        .arg(w.path.join("info.plist"))
        .status()?;
    if !st.success() {
        bail!("plutil failed");
    }
    crate::alfred::reload(w.id()).context("reload failed; restart Alfred to apply")?;
    Ok(true)
}

fn plutil_set(w: &Workflow, keypath: &str, value: &str) -> Result<()> {
    let st = std::process::Command::new("plutil")
        .args(["-replace", keypath, "-string", value])
        .arg(w.path.join("info.plist"))
        .status()?;
    if !st.success() {
        bail!("plutil failed setting {keypath}");
    }
    Ok(())
}

/// Top-level info.plist fields the TUI can edit: (key, label).
pub const FIELDS: &[(&str, &str)] = &[
    ("name", "Name"),
    ("description", "Description"),
    ("bundleid", "Bundle id"),
    ("version", "Version"),
    ("createdby", "Created by"),
    ("webaddress", "Website"),
];

/// Set a top-level field, then reload (under the new id when it changed).
pub fn set_field(w: &Workflow, key: &str, value: &str) -> Result<()> {
    if !FIELDS.iter().any(|(k, _)| *k == key) {
        bail!("'{key}' isn't an editable field");
    }
    if matches!(key, "name" | "bundleid") && value.trim().is_empty() {
        bail!("{key} can't be empty");
    }
    if key == "bundleid" && value.contains(char::is_whitespace) {
        bail!("a bundle id can't contain spaces");
    }
    plutil_set(w, key, value)?;
    let id = if key == "bundleid" { value } else { w.id() };
    crate::alfred::reload(id).context("saved, but reload failed; restart Alfred to apply")
}

/// Change a keyword (the text you type in Alfred).
pub fn set_keyword(w: &Workflow, k: &Keyword, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        bail!("keyword can't be empty");
    }
    if k.raw.contains("{var:") {
        bail!("this keyword comes from a variable ({}); edit it in Variables", k.raw);
    }
    plutil_set(w, &format!("objects.{}.config.keyword", k.index), value)?;
    crate::alfred::reload(w.id()).context("saved, but reload failed; restart Alfred to apply")
}

/// Rename an external trigger id.
pub fn set_trigger_id(w: &Workflow, t: &Trigger, value: &str) -> Result<()> {
    if value.trim().is_empty() {
        bail!("trigger id can't be empty");
    }
    plutil_set(w, &format!("objects.{}.config.triggerid", t.index), value)?;
    crate::alfred::reload(w.id()).context("saved, but reload failed; restart Alfred to apply")
}

/// Best-effort guess that Trash won't work before even trying — Dropbox and
/// iCloud Drive both put synced folders under `~/Library/CloudStorage/...`,
/// and their File Provider routinely refuses to Trash items it provides.
pub fn trash_likely_unsupported(w: &Workflow) -> bool {
    w.path.components().any(|c| c.as_os_str() == "CloudStorage")
}

/// Move the workflow folder to the Trash (Finder, so it can be put back).
/// Finder's `delete` can report success while leaving the folder in place —
/// seen with Alfred preferences synced through Dropbox/iCloud's File
/// Provider, which doesn't support Trash for items it provides — so the
/// move is verified rather than trusted, and `remove_permanent` is the
/// fallback for when that's the case.
pub fn trash(w: &Workflow) -> Result<()> {
    let out = std::process::Command::new("osascript")
        .args([
            "-e",
            "on run argv\ntell application \"Finder\" to delete (POSIX file (item 2 of argv) as alias)\nend run",
            "_",
        ])
        .arg(&w.path)
        .output()?;
    if w.path.is_dir() {
        let detail = if !out.status.success() {
            format!(": {}", String::from_utf8_lossy(&out.stderr).trim())
        } else {
            String::new()
        };
        bail!(
            "couldn't move '{}' to Trash{detail} (common with Dropbox/iCloud-synced Alfred \
             preferences, whose file provider doesn't support Trash there); `alf remove --permanent` \
             deletes without Trash (no undo)",
            w.name
        );
    }
    Ok(())
}

/// Delete a workflow without using Trash at all — no undo. Fallback for
/// when `trash` can't move it (see its doc comment).
pub fn remove_permanent(w: &Workflow) -> Result<()> {
    fs::remove_dir_all(&w.path).with_context(|| format!("delete {}", w.path.display()))
}

/// Exact match only (uid, bundle id, or case-insensitive name) — for destructive ops.
pub fn resolve_exact<'a>(all: &'a [Workflow], q: &str) -> Result<&'a Workflow> {
    let ql = q.to_lowercase();
    let hits: Vec<_> =
        all.iter().filter(|w| w.uid == q || w.bundleid == q || w.name.to_lowercase() == ql).collect();
    match hits.len() {
        1 => Ok(hits[0]),
        0 => bail!("no workflow named exactly '{q}' (use full name, bundle id or uid)"),
        _ => {
            let list: Vec<_> = hits.iter().map(|w| format!("  {} ({})", w.name, w.id())).collect();
            bail!("'{q}' matches {} workflows exactly; use bundle id or uid:\n{}", hits.len(), list.join("\n"))
        }
    }
}

/// Alfred keys a workflow's cache folder by bundle id (falling back to the
/// folder uid, same as `id()`).
fn data_dir(w: &Workflow) -> Option<PathBuf> {
    Some(dirs::home_dir()?.join("Library/Caches/com.runningwithcrayons.Alfred/Workflow Data").join(w.id()))
}

/// Path to a workflow's debug log in Alfred's cache, if it's written one yet.
/// The log file itself is usually `<id>.log` (what `inject_debug` targets),
/// but workflow authors can name it anything.
pub fn log_path(w: &Workflow) -> Option<PathBuf> {
    let dir = data_dir(w)?;
    let preferred = dir.join(format!("{}.log", w.id()));
    if preferred.is_file() {
        return Some(preferred);
    }
    fs::read_dir(&dir)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("log"))
        .max_by_key(|p| fs::metadata(p).and_then(|m| m.modified()).unwrap_or(std::time::SystemTime::UNIX_EPOCH))
}

fn debug_backup_path(w: &Workflow) -> PathBuf {
    w.path.join(".alf-debug-backup.json")
}

#[derive(Serialize, serde::Deserialize)]
struct BackedScript {
    index: usize,
    script: String,
}

/// Alfred runs an object's inline `script` by writing it to a temp file and
/// executing it, honoring a shebang line if present. So a script with a
/// non-shell shebang (python3, ruby, osascript, ...) must be skipped —
/// prepending a shell `exec` redirect would just be invalid syntax to that
/// interpreter. With no shebang it falls back to the default shell, so we
/// only skip those if they contain a strong sign of another language.
fn is_shell_script(script: &str) -> bool {
    let trimmed = script.trim_start();
    if let Some(shebang) = trimmed.lines().next().filter(|l| l.starts_with("#!")) {
        return ["bash", "zsh", "dash", "/sh", "ash"].iter().any(|m| shebang.contains(m));
    }
    const OTHER_LANG: &[&str] = &[
        "<?php",
        "tell application",
        "import ",
        "def ",
        "require ",
        "puts ",
        "use strict",
        "function(",
        "package main",
        "#!/usr/bin/env",
    ];
    !OTHER_LANG.iter().any(|m| trimmed.contains(m))
}

/// Wrap a workflow's inline Script Filter / Run Script objects (ones with no
/// separate `scriptfile`) so they log to `~/Library/Caches/.../Workflow
/// Data/<id>/<id>.log`, for workflows that don't already write one. Script
/// Filter stdout is Alfred's own result protocol, so only its stderr is
/// captured there; Run Script output (which Alfred ignores either way) gets
/// both streams. Originals are backed up next to info.plist for `uninject_debug`.
/// Returns (log path, objects wrapped, objects skipped as not plain shell).
pub fn inject_debug(w: &Workflow) -> Result<(PathBuf, usize, usize)> {
    let backup_file = debug_backup_path(w);
    if backup_file.is_file() {
        bail!("'{}' already has debug logging injected (undo with `alf debug --uninject`)", w.name);
    }
    let dir = data_dir(w).context("no home dir")?;
    fs::create_dir_all(&dir)?;
    let log = dir.join(format!("{}.log", w.id()));
    // created up front so `tail -f` doesn't sit there complaining the file is missing
    fs::OpenOptions::new().create(true).append(true).open(&log)?;

    let info = w.path.join("info.plist");
    let root = Value::from_file(&info).with_context(|| format!("read {}", info.display()))?;
    let d = root.as_dictionary().context("info.plist is not a dict")?;
    let empty = Dictionary::new();

    let mut backed = Vec::new();
    let mut skipped = 0usize;
    for (index, obj) in d.get("objects").and_then(Value::as_array).into_iter().flatten().enumerate() {
        let Some(o) = obj.as_dictionary() else { continue };
        let ty = s(o, "type");
        let is_filter = ty == "alfred.workflow.input.scriptfilter";
        let is_run = ty == "alfred.workflow.action.script";
        if !is_filter && !is_run {
            continue;
        }
        let cfg = o.get("config").and_then(Value::as_dictionary).unwrap_or(&empty);
        let script = s(cfg, "script");
        if !s(cfg, "scriptfile").is_empty() || script.is_empty() || !is_shell_script(&script) {
            skipped += 1;
            continue;
        }
        let prefix = if is_filter {
            format!("exec 2>>'{}'\n", log.display())
        } else {
            format!("exec >>'{}' 2>&1\n", log.display())
        };
        plutil_set(w, &format!("objects.{index}.config.script"), &format!("{prefix}{script}"))?;
        backed.push(BackedScript { index, script });
    }
    if backed.is_empty() {
        bail!("'{}' has no inline Script Filter / Run Script to wrap", w.name);
    }
    fs::write(&backup_file, serde_json::to_string_pretty(&backed)?)?;
    crate::alfred::reload(w.id()).context("wrapped scripts, but reload failed; restart Alfred to apply")?;
    Ok((log, backed.len(), skipped))
}

/// Undo `inject_debug`: restore the original scripts and drop the backup.
pub fn uninject_debug(w: &Workflow) -> Result<()> {
    let backup_file = debug_backup_path(w);
    let raw = fs::read_to_string(&backup_file)
        .with_context(|| format!("'{}' has no injected debug logging", w.name))?;
    let backed: Vec<BackedScript> = serde_json::from_str(&raw)?;
    for b in &backed {
        plutil_set(w, &format!("objects.{}.config.script", b.index), &b.script)?;
    }
    fs::remove_file(&backup_file)?;
    crate::alfred::reload(w.id()).context("restored scripts, but reload failed; restart Alfred to apply")
}

/// Bundle id required by Alfred's `set/remove configuration`.
pub fn require_bundleid(w: &Workflow) -> Result<&str> {
    if w.bundleid.is_empty() {
        bail!("'{}' has no bundle id; set one in Alfred Preferences first", w.name);
    }
    Ok(&w.bundleid)
}

/// Resolve a user query to exactly one workflow: exact uid/bundleid/name, then unique substring.
pub fn resolve<'a>(all: &'a [Workflow], q: &str) -> Result<&'a Workflow> {
    resolve_impl(all, q, true)
}

/// Same matching as `resolve`, but never pops an fzf picker — for probing a
/// guess (e.g. is this the WF half of `WF/TRIGGER`?) where an interactive
/// prompt would be the wrong UX for what's just a parse heuristic.
pub fn resolve_quiet<'a>(all: &'a [Workflow], q: &str) -> Result<&'a Workflow> {
    resolve_impl(all, q, false)
}

fn resolve_impl<'a>(all: &'a [Workflow], q: &str, interactive: bool) -> Result<&'a Workflow> {
    let ql = q.to_lowercase();
    let exact: Vec<_> = all
        .iter()
        .filter(|w| w.uid == q || w.bundleid == q || w.name.to_lowercase() == ql)
        .collect();
    if exact.len() == 1 {
        return Ok(exact[0]);
    }
    let fuzzy: Vec<_> = if exact.is_empty() {
        all.iter()
            .filter(|w| {
                w.name.to_lowercase().contains(&ql)
                    || w.bundleid.to_lowercase().contains(&ql)
                    || w.uid.to_lowercase().contains(&ql)
            })
            .collect()
    } else {
        exact
    };
    match fuzzy.len() {
        0 => bail!("no workflow matches '{q}'"),
        1 => Ok(fuzzy[0]),
        _ => {
            if interactive && let Some(w) = fzf_pick(&fuzzy) {
                return Ok(w);
            }
            let mut list: Vec<_> = fuzzy.iter().take(15).map(|w| format!("  {} ({})", w.name, w.id())).collect();
            if fuzzy.len() > 15 {
                list.push(format!("  … {} more", fuzzy.len() - 15));
            }
            bail!("'{q}' matches {} workflows:\n{}", fuzzy.len(), list.join("\n"))
        }
    }
}

/// Offer an fzf picker over ambiguous matches. `None` if fzf isn't installed,
/// stdin/stdout isn't a terminal, or the user cancelled (Esc/Ctrl-C) —
/// callers fall back to printing the match list.
fn fzf_pick<'a>(ws: &[&'a Workflow]) -> Option<&'a Workflow> {
    if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
        return None;
    }
    let input: String =
        ws.iter().enumerate().map(|(i, w)| format!("{i}\t{}\t{}\n", w.name, w.id())).collect();
    let mut child = std::process::Command::new("fzf")
        .args(["--delimiter=\t", "--with-nth=2,3", "--height=40%", "--reverse", "--prompt=workflow> "])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .ok()?;
    child.stdin.take()?.write_all(input.as_bytes()).ok()?;
    let out = child.wait_with_output().ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout);
    let idx: usize = line.split('\t').next()?.trim().parse().ok()?;
    ws.get(idx).copied()
}
