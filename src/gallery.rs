//! Updates for workflows from the Alfred Gallery.
//!
//! Alfred keeps the gallery index locally (Gallery/data/gallery.json:
//! creators -> workflows -> name, bundleIDs, latest version) and refreshes
//! it itself; we compare that with installed versions. An update downloads
//! the latest .alfredworkflow and opens it, so Alfred's own import dialog
//! (which shows what changes) does the install.

use crate::workflow::Workflow;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const RAW: &str = "https://github.com/alfredapp/gallery-workflows/raw/main/workflows";
const PAGE: &str = "https://alfred.app/workflows";

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub creator: String,
    pub slug: String,
    pub name: String,
    pub version: String,
    pub bundle_ids: Vec<String>,
}

impl Entry {
    pub fn page(&self) -> String {
        format!("{PAGE}/{}/{}/", self.creator, self.slug)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Status {
    pub workflow: String,
    pub bundleid: String,
    pub installed: String,
    pub latest: String,
    pub newer: bool,
    pub page: String,
    #[serde(skip)]
    pub entry: Entry,
}

pub struct Gallery {
    pub entries: Vec<Entry>,
    /// when Alfred last refreshed the index
    pub checked: Option<SystemTime>,
}

fn support() -> Result<PathBuf> {
    Ok(dirs::home_dir().context("no home dir")?.join("Library/Application Support/Alfred/Gallery"))
}

/// Alfred's metadata stores seconds since 2001-01-01 (Cocoa reference date).
fn cocoa_time(secs: f64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs_f64(978_307_200.0 + secs)
}

pub fn load() -> Result<Gallery> {
    let dir = support()?.join("data");
    let raw = std::fs::read_to_string(dir.join("gallery.json"))
        .context("no Alfred Gallery index yet (open the Gallery in Alfred once)")?;
    let v: serde_json::Value = serde_json::from_str(&raw).context("reading gallery.json")?;
    let mut entries = vec![];
    for (creator, c) in v["creators"].as_object().into_iter().flatten() {
        for (slug, w) in c["workflows"].as_object().into_iter().flatten() {
            entries.push(Entry {
                creator: creator.clone(),
                slug: slug.clone(),
                name: w["name"].as_str().unwrap_or(slug).to_string(),
                version: w["version"].as_str().unwrap_or("").to_string(),
                bundle_ids: w["bundleIDs"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|b| b.as_str().map(str::to_string))
                    .collect(),
            });
        }
    }
    let checked = std::fs::read_to_string(dir.join("gallery.json.metadata"))
        .ok()
        .and_then(|m| serde_json::from_str::<serde_json::Value>(&m).ok())
        .and_then(|m| m["localLastChecked"].as_f64())
        .map(cocoa_time);
    Ok(Gallery { entries, checked })
}

/// `26.10` > `26.2`; non-numeric parts compare as text.
pub fn newer(latest: &str, installed: &str) -> bool {
    let parts = |s: &str| -> Vec<String> { s.split(['.', '-', '+']).map(str::to_string).collect() };
    let (a, b) = (parts(latest), parts(installed));
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).map(String::as_str).unwrap_or("0");
        let y = b.get(i).map(String::as_str).unwrap_or("0");
        let ord = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            _ => x.cmp(y),
        };
        if ord != std::cmp::Ordering::Equal {
            return ord.is_gt();
        }
    }
    false
}

impl Gallery {
    pub fn status(&self, w: &Workflow) -> Option<Status> {
        if w.bundleid.is_empty() {
            return None;
        }
        let e = self.entries.iter().find(|e| e.bundle_ids.contains(&w.bundleid))?;
        Some(Status {
            workflow: w.name.clone(),
            bundleid: w.bundleid.clone(),
            installed: w.version.clone(),
            latest: e.version.clone(),
            newer: !e.version.is_empty() && newer(&e.version, &w.version),
            page: e.page(),
            entry: e.clone(),
        })
    }

    /// "checked 3 days ago" style age of the index.
    pub fn age(&self) -> String {
        match self.checked.and_then(|t| SystemTime::now().duration_since(t).ok()) {
            Some(d) if d.as_secs() < 3600 => "checked within the hour".into(),
            Some(d) if d.as_secs() < 86_400 => format!("checked {}h ago", d.as_secs() / 3600),
            Some(d) => format!("checked {} days ago", d.as_secs() / 86_400),
            None => "check time unknown".into(),
        }
    }
}

/// Latest package URL: the one Alfred cached for this workflow if it's for
/// the same version, else the gallery repo path.
fn download_url(e: &Entry) -> String {
    let cached = support()
        .ok()
        .map(|d| d.join("workflows").join(&e.creator).join(&e.slug).join("workflow.json"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        .filter(|v| v["download"]["latest"]["version"].as_str() == Some(e.version.as_str()))
        .and_then(|v| v["download"]["latest"]["url"].as_str().map(str::to_string));
    cached.unwrap_or_else(|| format!("{RAW}/{}/{}.alfredworkflow", e.creator, e.slug))
}

/// Download the latest package to a temp file.
pub fn download(s: &Status) -> Result<PathBuf> {
    let url = download_url(&s.entry);
    let dir = std::env::temp_dir().join("alf-updates");
    std::fs::create_dir_all(&dir)?;
    let file = dir.join(format!("{}-{}.alfredworkflow", s.entry.slug, s.latest));
    let out = Command::new("curl").args(["-fsSL", "--max-time", "120", "-o"]).arg(&file).arg(&url).output()?;
    if !out.status.success() {
        bail!("download failed ({url}): {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(file)
}

/// Open a package: Alfred shows its import / update dialog.
pub fn open(file: &PathBuf) -> Result<()> {
    if !Command::new("open").arg(file).status()?.success() {
        bail!("couldn't open {}", file.display());
    }
    Ok(())
}

/// Download the latest version and open it: Alfred shows its update dialog.
pub fn update(s: &Status) -> Result<PathBuf> {
    let f = download(s)?;
    open(&f)?;
    Ok(f)
}

/// Batch: download everything first, then open one at a time (`wait`:
/// after each, wait for Enter so dialogs don't pile up). Ends with which
/// workflows actually changed version.
pub fn update_batch(targets: &[Status], wait: bool) -> Result<()> {
    use std::io::{BufRead, Write};
    if targets.is_empty() {
        println!("nothing to update");
        return Ok(());
    }
    println!("downloading {} update(s)…", targets.len());
    let mut ready = vec![];
    for s in targets {
        match download(s) {
            Ok(f) => {
                println!("  ✓ {}  {} → {}", s.workflow, s.installed, s.latest);
                ready.push((s, f));
            }
            Err(e) => println!("  ✗ {}: {e:#}", s.workflow),
        }
    }
    let stdin = std::io::stdin();
    let n = ready.len();
    for (i, (s, f)) in ready.iter().enumerate() {
        open(f)?;
        print!("[{}/{n}] {}: confirm the update in Alfred", i + 1, s.workflow);
        if wait && i + 1 < n {
            print!(" — Enter for the next, s to stop: ");
            std::io::stdout().flush()?;
            let mut line = String::new();
            stdin.lock().read_line(&mut line)?;
            if line.trim().eq_ignore_ascii_case("s") {
                println!("stopped; the rest are in {}", f.parent().map(|p| p.display().to_string()).unwrap_or_default());
                break;
            }
        } else {
            println!();
            if !wait {
                std::thread::sleep(std::time::Duration::from_millis(1500));
            }
        }
    }
    if wait {
        print!("press Enter once you've confirmed the last one, to check versions: ");
        std::io::stdout().flush()?;
        let mut line = String::new();
        stdin.lock().read_line(&mut line)?;
        let now = crate::workflow::load_all()?;
        for s in targets {
            let v = now.iter().find(|w| w.bundleid == s.bundleid).map(|w| w.version.clone()).unwrap_or_default();
            let mark = if !v.is_empty() && !newer(&s.latest, &v) { "updated" } else { "not updated" };
            println!("  {}: {} ({mark})", s.workflow, if v.is_empty() { "?".into() } else { v });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(newer("26.2", "26.1"));
        assert!(newer("26.10", "26.9"));
        assert!(newer("2.0", "1.9.9"));
        assert!(!newer("1.0", "1.0.0"));
        assert!(!newer("1.0", "1.1"));
        assert!(newer("1.1-beta", "1.0"));
    }
}
