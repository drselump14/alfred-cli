//! Thin bridge to Alfred's AppleScript dictionary (Alfred.sdef).
//! User values are passed through `argv`, never interpolated into script source.

use anyhow::{Result, bail};
use std::process::Command;

const APP: &str = "com.runningwithcrayons.Alfred";

fn osa(body: &str, args: &[&str]) -> Result<String> {
    // Leading "_" stops osascript option parsing so args like "-x" pass through intact.
    let script =
        format!("on run argv\nset argv to rest of argv\ntell application id \"{APP}\"\n{body}\nend tell\nend run");
    let out = Command::new("osascript").arg("-e").arg(script).arg("_").args(args).output()?;
    if !out.status.success() {
        bail!("osascript: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

pub fn run_trigger(trigger: &str, workflow: &str, arg: Option<&str>) -> Result<()> {
    match arg {
        Some(a) => osa(
            "run trigger (item 1 of argv) in workflow (item 2 of argv) with argument (item 3 of argv)",
            &[trigger, workflow, a],
        ),
        None => osa("run trigger (item 1 of argv) in workflow (item 2 of argv)", &[trigger, workflow]),
    }
    .map(drop)
}

pub fn search(query: &str) -> Result<()> {
    osa("search (item 1 of argv)", &[query]).map(drop)
}

pub fn action(items: &[String], as_type: Option<&str>) -> Result<()> {
    let mut args: Vec<&str> = vec![as_type.unwrap_or("")];
    args.extend(items.iter().map(String::as_str));
    let body = "set xs to rest of argv\nif item 1 of argv is \"\" then\naction xs\nelse\naction xs as type (item 1 of argv)\nend if";
    osa(body, &args).map(drop)
}

pub fn browse(path: &str) -> Result<()> {
    osa("browse (item 1 of argv)", &[path]).map(drop)
}

pub fn reload(workflow: &str) -> Result<()> {
    osa("reload workflow (item 1 of argv)", &[workflow]).map(drop)
}

pub fn reveal(workflow: &str, configuration: bool, details: bool) -> Result<()> {
    let body = match (configuration, details) {
        (true, _) => "reveal workflow (item 1 of argv) with configuration",
        (_, true) => "reveal workflow (item 1 of argv) with details",
        _ => "reveal workflow (item 1 of argv)",
    };
    osa(body, &[workflow]).map(drop)
}

pub fn set_config(name: &str, value: &str, workflow: &str, exportable: bool) -> Result<()> {
    let body = if exportable {
        "set configuration (item 1 of argv) to value (item 2 of argv) in workflow (item 3 of argv) with exportable"
    } else {
        "set configuration (item 1 of argv) to value (item 2 of argv) in workflow (item 3 of argv)"
    };
    osa(body, &[name, value, workflow]).map(drop)
}

pub fn remove_config(name: &str, workflow: &str) -> Result<()> {
    osa("remove configuration (item 1 of argv) in workflow (item 2 of argv)", &[name, workflow]).map(drop)
}

pub fn set_theme(name: &str) -> Result<()> {
    osa("set theme (item 1 of argv)", &[name]).map(drop)
}
