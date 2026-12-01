mod ai;
mod alfred;
mod gallery;
mod hotkey;
mod tui;
mod workflow;

use anyhow::{Context, Result, bail};
use clap::{CommandFactory, Parser, Subcommand};
use serde::Serialize;
use std::io::{Read, Write};
use std::process::Command;
use workflow::{Workflow, load_all, resolve};

#[derive(Parser)]
#[command(name = "alf", version, about = "Run, list and manage Alfred workflows from the terminal")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// List workflows
    #[command(visible_alias = "ls")]
    List {
        /// Filter by name / bundle id substring
        filter: Option<String>,
        #[arg(long, conflicts_with = "disabled")]
        enabled: bool,
        #[arg(long)]
        disabled: bool,
        #[arg(long)]
        json: bool,
    },
    /// Show workflow details: keywords, hotkeys, external triggers, variables
    Show {
        workflow: String,
        /// Print secret-looking variable values unmasked
        #[arg(long)]
        reveal: bool,
        #[arg(long)]
        json: bool,
    },
    /// List external triggers (runnable with `alf run`)
    #[command(visible_alias = "t")]
    Triggers {
        /// Limit to one workflow
        workflow: Option<String>,
        /// Include disabled workflows
        #[arg(short, long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// List keywords across workflows
    #[command(visible_alias = "kw")]
    Keywords {
        workflow: Option<String>,
        #[arg(short, long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Run an external trigger
    #[command(visible_alias = "r")]
    Run {
        /// Trigger id, or `WORKFLOW/TRIGGER`
        trigger: String,
        /// Argument passed to the trigger; `-` reads stdin
        arg: Option<String>,
        /// Workflow (bundle id, uid or name); optional when trigger id is unique
        #[arg(short, long)]
        workflow: Option<String>,
    },
    /// Open Alfred with a query
    #[command(visible_alias = "s")]
    Search {
        query: Vec<String>,
        /// Ask `aichat` instead of opening Alfred
        #[arg(long, visible_alias = "ai")]
        aichat: bool,
    },
    /// Show Alfred's action panel for files, URLs or text
    Action {
        #[arg(required = true)]
        items: Vec<String>,
        #[arg(long = "type", value_parser = ["file", "url", "text"])]
        as_type: Option<String>,
    },
    /// Open Alfred file navigation at a path
    Browse { path: String },
    /// Enable a workflow
    Enable { workflow: String },
    /// Disable a workflow
    Disable { workflow: String },
    /// Reload a workflow (after editing files on disk)
    Reload { workflow: String },
    /// Reveal a workflow in Alfred Preferences
    Reveal {
        workflow: String,
        /// Open its configuration sheet
        #[arg(long)]
        config: bool,
        /// Open its details sheet
        #[arg(long)]
        details: bool,
    },
    /// Print a workflow's folder path
    Path { workflow: Option<String> },
    /// Open a workflow's folder in Finder (or $EDITOR with --edit)
    Open {
        workflow: String,
        #[arg(long)]
        edit: bool,
    },
    /// Tail a workflow's debug log (~/Library/Caches/.../Workflow Data/<id>);
    /// if it has none yet, wraps its scripts to write one, then tails that
    Debug {
        workflow: String,
        /// Undo a previous wrap and restore the original scripts
        #[arg(long)]
        uninject: bool,
    },
    /// Manage workflow variables / user configuration
    #[command(subcommand)]
    Var(VarCmd),
    /// Manage workflows in a terminal UI
    Tui,
    /// Workflows with a newer version in the Alfred Gallery
    Updates {
        /// Include up-to-date gallery workflows
        #[arg(short, long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Update gallery workflows: download, then open Alfred's update dialog for each (you confirm there)
    Update {
        /// Workflows to update (default with --all: every outdated one)
        workflows: Vec<String>,
        /// Every workflow with a newer gallery version
        #[arg(short, long)]
        all: bool,
        /// Open all update dialogs at once instead of one at a time
        #[arg(long)]
        no_wait: bool,
        /// Only download and report; open nothing
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// List / set / clear workflow hotkeys
    #[command(subcommand, visible_alias = "hk")]
    Hotkey(HotkeyCmd),
    /// Install a .alfredworkflow file
    Install { file: std::path::PathBuf },
    /// Move a workflow to the Trash
    Remove {
        workflow: String,
        #[arg(short, long)]
        yes: bool,
        /// Delete without Trash (no undo) — for when Trash can't move it
        /// (e.g. Dropbox/iCloud-synced Alfred preferences)
        #[arg(long)]
        permanent: bool,
    },
    /// Switch Alfred theme
    Theme { name: String },
    /// Generate shell completions
    Completions { shell: clap_complete::Shell },
}

#[derive(Subcommand)]
enum HotkeyCmd {
    /// List hotkey slots (assigned ones unless --all)
    #[command(visible_alias = "ls")]
    List {
        workflow: Option<String>,
        /// Include slots with no key set
        #[arg(long)]
        all: bool,
        #[arg(long)]
        json: bool,
    },
    /// Set a slot's key, e.g. `alf hotkey set "Banner Be Gone" ctrl+backspace`
    Set {
        workflow: String,
        /// mod+mod+key: cmd ctrl alt shift hyper meh + a-z 0-9 f1-f20 return tab space backspace …
        keys: String,
        /// Which hotkey trigger, if the workflow has several: uid prefix or note text
        #[arg(long)]
        slot: Option<String>,
        /// Check the workflow / slot / keys, write nothing
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Remove a slot's key
    Clear {
        workflow: String,
        #[arg(long)]
        slot: Option<String>,
    },
}

#[derive(Subcommand)]
enum VarCmd {
    /// List variables
    #[command(visible_alias = "ls")]
    List {
        workflow: String,
        #[arg(long)]
        reveal: bool,
        #[arg(long)]
        json: bool,
    },
    /// Print one variable's value
    Get { workflow: String, name: String },
    /// Set a variable (or user configuration value)
    Set {
        workflow: String,
        name: String,
        value: String,
        /// Mark env variable as exportable
        #[arg(long)]
        export: bool,
    },
    /// Delete env variable / revert configuration to default
    #[command(visible_alias = "rm")]
    Unset { workflow: String, name: String },
}

fn main() {
    // Die quietly on closed pipe (`alf ls | head`) instead of panicking in println!.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_DFL) };
    if let Err(e) = run(Cli::parse()) {
        eprintln!("alf: {e:#}");
        std::process::exit(1);
    }
}

fn run(cli: Cli) -> Result<()> {
    match cli.cmd {
        Cmd::List { filter, enabled, disabled, json } => {
            let all = load_all()?;
            let f = filter.map(|f| f.to_lowercase());
            let rows: Vec<&Workflow> = all
                .iter()
                .filter(|w| !(enabled && w.disabled) && !(disabled && !w.disabled))
                .filter(|w| {
                    f.as_ref().is_none_or(|f| {
                        w.name.to_lowercase().contains(f)
                            || w.bundleid.to_lowercase().contains(f)
                            || w.uid.to_lowercase().contains(f)
                    })
                })
                .collect();
            if json {
                return print_json(&rows);
            }
            table(
                &["", "NAME", "BUNDLE ID", "KEYWORDS", "TRIGGERS"],
                rows.iter()
                    .map(|w| {
                        vec![
                            if w.disabled { "✗" } else { "✓" }.into(),
                            w.name.clone(),
                            w.id().into(),
                            join(w.keywords.iter().map(|k| k.keyword.as_str()), 40),
                            join(w.triggers.iter().map(|t| t.id.as_str()), 40),
                        ]
                    })
                    .collect(),
            );
        }
        Cmd::Show { workflow, reveal, json } => {
            let all = load_all()?;
            let w = resolve(&all, &workflow)?;
            if json {
                #[derive(Serialize)]
                struct Full<'a> {
                    #[serde(flatten)]
                    w: &'a Workflow,
                    variables: Vec<workflow::Var>,
                }
                return print_json(&Full { w, variables: masked(&w.vars, reveal) });
            }
            println!("{}  {}", w.name, if w.disabled { "(disabled)" } else { "" });
            for (k, v) in [
                ("bundle id", &w.bundleid),
                ("uid", &w.uid),
                ("version", &w.version),
                ("author", &w.createdby),
                ("about", &w.description),
            ] {
                if !v.is_empty() {
                    println!("  {k:<10} {v}");
                }
            }
            println!("  {:<10} {}", "path", w.path.display());
            if !w.keywords.is_empty() {
                println!("\nKeywords");
                table(
                    &["KEYWORD", "TYPE", "TITLE"],
                    w.keywords.iter().map(|k| vec![k.keyword.clone(), k.kind.clone(), k.title.clone()]).collect(),
                );
            }
            if !w.hotkeys.is_empty() {
                println!("\nHotkeys");
                table(&["KEYS", "TITLE"], w.hotkeys.iter().map(|h| vec![h.keys.clone(), h.title.clone()]).collect());
            }
            if !w.triggers.is_empty() {
                println!("\nExternal triggers");
                table(
                    &["TRIGGER", "URL HANDLER"],
                    w.triggers.iter().map(|t| vec![t.id.clone(), yn(t.url_handler)]).collect(),
                );
            }
            if !w.vars.is_empty() {
                println!("\nVariables");
                var_table(&masked(&w.vars, reveal));
            }
        }
        Cmd::Triggers { workflow, all: include_disabled, json } => {
            let all = load_all()?;
            let ws = scope(&all, workflow.as_deref(), include_disabled)?;
            #[derive(Serialize)]
            struct Row<'a> {
                workflow: &'a str,
                bundleid: &'a str,
                trigger: &'a str,
                disabled: bool,
            }
            let rows: Vec<Row> = ws
                .iter()
                .flat_map(|w| {
                    w.triggers.iter().map(move |t| Row {
                        workflow: &w.name,
                        bundleid: w.id(),
                        trigger: &t.id,
                        disabled: w.disabled,
                    })
                })
                .collect();
            if json {
                return print_json(&rows);
            }
            table(
                &["TRIGGER", "WORKFLOW", "BUNDLE ID"],
                rows.iter()
                    .map(|r| {
                        let name = if r.disabled { format!("{} (disabled)", r.workflow) } else { r.workflow.into() };
                        vec![r.trigger.into(), name, r.bundleid.into()]
                    })
                    .collect(),
            );
        }
        Cmd::Keywords { workflow, all: include_disabled, json } => {
            let all = load_all()?;
            let ws = scope(&all, workflow.as_deref(), include_disabled)?;
            #[derive(Serialize)]
            struct Row<'a> {
                keyword: &'a str,
                workflow: &'a str,
                kind: &'a str,
                title: &'a str,
            }
            let mut rows: Vec<Row> = ws
                .iter()
                .flat_map(|w| {
                    w.keywords.iter().map(move |k| Row {
                        keyword: &k.keyword,
                        workflow: &w.name,
                        kind: &k.kind,
                        title: &k.title,
                    })
                })
                .collect();
            rows.sort_by_key(|r| r.keyword.to_lowercase());
            if json {
                return print_json(&rows);
            }
            table(
                &["KEYWORD", "WORKFLOW", "TITLE"],
                rows.iter().map(|r| vec![r.keyword.into(), r.workflow.into(), r.title.into()]).collect(),
            );
        }
        Cmd::Run { trigger, arg, workflow } => {
            let arg = match arg.as_deref() {
                Some("-") => Some(read_stdin()?),
                Some(a) => Some(a.to_string()),
                None => None,
            };
            // Fast path (hotkeys run this on every press): with a bundle id,
            // skip reading every workflow and let Alfred check the trigger.
            // On an error fall through, so the message lists what exists.
            if let Some(w) = workflow.as_deref().filter(|w| is_bundle_id(w))
                && alfred::run_trigger(&trigger, w, arg.as_deref()).is_ok()
            {
                return Ok(());
            }
            let all = load_all()?;
            // `WF/TRIGGER` shorthand, unless WF matches nothing — then the whole string is a trigger id.
            let (wf_q, trig) = match (workflow, trigger.split_once('/')) {
                (Some(w), _) => (Some(w), trigger.clone()),
                (None, Some((w, t)))
                    if !w.is_empty()
                        && !t.is_empty()
                        && !all.iter().any(|x| x.triggers.iter().any(|tr| tr.id == trigger))
                        && workflow::resolve_quiet(&all, w).is_ok() =>
                {
                    (Some(w.to_string()), t.to_string())
                }
                _ => (None, trigger.clone()),
            };
            let w = match wf_q {
                Some(q) => {
                    let w = resolve(&all, &q)?;
                    if !w.triggers.iter().any(|t| t.id == trig) {
                        let ids: Vec<_> = w.triggers.iter().map(|t| t.id.as_str()).collect();
                        bail!("'{}' has no trigger '{trig}' (available: {})", w.name, ids.join(", "));
                    }
                    w
                }
                None => {
                    let hits: Vec<_> =
                        all.iter().filter(|w| !w.disabled && w.triggers.iter().any(|t| t.id == trig)).collect();
                    match hits.len() {
                        0 => bail!("no enabled workflow has trigger '{trig}' (see `alf triggers`)"),
                        1 => hits[0],
                        _ => {
                            let l: Vec<_> = hits.iter().map(|w| format!("  {}/{trig}", w.id())).collect();
                            bail!("trigger '{trig}' exists in several workflows, pick one:\n{}", l.join("\n"))
                        }
                    }
                }
            };
            if w.disabled {
                eprintln!("warn: '{}' is disabled; Alfred may ignore the trigger", w.name);
            }
            alfred::run_trigger(&trig, w.id(), arg.as_deref())?;
        }
        Cmd::Search { query, aichat } => {
            let q = query.join(" ");
            if aichat {
                if !Command::new("aichat").arg(&q).status()?.success() {
                    bail!("aichat failed");
                }
            } else {
                alfred::search(&q)?;
            }
        }
        Cmd::Action { items, as_type } => {
            let items: Vec<String> = items
                .into_iter()
                .map(|i| match std::fs::canonicalize(&i) {
                    Ok(p) if as_type.as_deref().is_none_or(|t| t == "file") => p.to_string_lossy().into_owned(),
                    _ => i,
                })
                .collect();
            alfred::action(&items, as_type.as_deref())?
        }
        Cmd::Browse { path } => {
            let p = std::fs::canonicalize(&path).map(|p| p.to_string_lossy().into_owned()).unwrap_or(path);
            alfred::browse(&p)?
        }
        Cmd::Enable { workflow } => set_disabled(&workflow, false)?,
        Cmd::Disable { workflow } => set_disabled(&workflow, true)?,
        Cmd::Reload { workflow } => {
            let all = load_all()?;
            alfred::reload(resolve(&all, &workflow)?.id())?
        }
        Cmd::Reveal { workflow, config, details } => {
            let all = load_all()?;
            alfred::reveal(resolve(&all, &workflow)?.id(), config, details)?
        }
        Cmd::Path { workflow } => match workflow {
            Some(q) => println!("{}", resolve(&load_all()?, &q)?.path.display()),
            None => println!("{}", workflow::prefs_dir()?.join("workflows").display()),
        },
        Cmd::Open { workflow, edit } => {
            let all = load_all()?;
            let w = resolve(&all, &workflow)?;
            let status = if edit {
                let editor = std::env::var("EDITOR").unwrap_or_else(|_| "vi".into());
                Command::new("sh")
                    .arg("-c")
                    .arg(format!("{editor} \"$1\""))
                    .arg("sh")
                    .arg(&w.path)
                    .current_dir(&w.path)
                    .status()?
            } else {
                Command::new("open").arg(&w.path).status()?
            };
            if !status.success() {
                bail!("open failed");
            }
        }
        Cmd::Debug { workflow, uninject } => {
            let all = load_all()?;
            let w = resolve(&all, &workflow)?;
            if uninject {
                workflow::uninject_debug(w)?;
                println!("restored '{}''s original scripts", w.name);
                return Ok(());
            }
            let log = match workflow::log_path(w) {
                Some(p) => p,
                None => {
                    let (p, wrapped, skipped) = workflow::inject_debug(w)?;
                    let skip_note = if skipped > 0 { format!(", {skipped} skipped (not plain shell)") } else { String::new() };
                    eprintln!(
                        "'{}' had no debug log; wrapped {wrapped} script object(s){skip_note} to log to it \
                         (undo with `alf debug --uninject {workflow}`) — trigger the workflow now",
                        w.name
                    );
                    p
                }
            };
            eprintln!("tailing {} (Ctrl-C to stop)", log.display());
            Command::new("tail").args(["-f", "-n", "200"]).arg(&log).status()?;
        }
        Cmd::Var(v) => var(v)?,
        Cmd::Hotkey(h) => hotkey_cmd(h)?,
        Cmd::Tui => tui::run()?,
        Cmd::Updates { all: every, json } => {
            let g = gallery::load()?;
            let all = load_all()?;
            let rows: Vec<gallery::Status> =
                all.iter().filter_map(|w| g.status(w)).filter(|s| every || s.newer).collect();
            if json {
                return print_json(&rows);
            }
            if rows.is_empty() {
                println!("all gallery workflows are up to date ({})", g.age());
            } else {
                table(
                    &["WORKFLOW", "INSTALLED", "LATEST", "PAGE"],
                    rows.iter()
                        .map(|s| {
                            let latest = if s.newer { format!("{} ↑", s.latest) } else { s.latest.clone() };
                            vec![s.workflow.clone(), s.installed.clone(), latest, s.page.clone()]
                        })
                        .collect(),
                );
                eprintln!("gallery index {} (Alfred refreshes it); `alf update WF` installs one", g.age());
            }
        }
        Cmd::Update { workflows, all: every, no_wait, dry_run } => {
            let all = load_all()?;
            let g = gallery::load()?;
            if workflows.is_empty() && !every {
                bail!("name workflows to update, or pass --all (see `alf updates`)");
            }
            let mut targets = vec![];
            if every {
                targets.extend(all.iter().filter_map(|w| g.status(w)).filter(|s| s.newer));
            }
            for q in &workflows {
                let w = resolve(&all, q)?;
                let s = g.status(w).with_context(|| format!("'{}' isn't from the Alfred Gallery", w.name))?;
                if !s.newer {
                    println!("'{}' is up to date ({})", w.name, s.installed);
                } else if !targets.iter().any(|t: &gallery::Status| t.bundleid == s.bundleid) {
                    targets.push(s);
                }
            }
            eprintln!("gallery index {}", g.age());
            if dry_run {
                for s in &targets {
                    match gallery::download(s) {
                        Ok(f) => println!("  ✓ {}  {} → {}  ({})", s.workflow, s.installed, s.latest, f.display()),
                        Err(e) => println!("  ✗ {}: {e:#}", s.workflow),
                    }
                }
                if targets.is_empty() {
                    println!("nothing to update");
                }
                return Ok(());
            }
            gallery::update_batch(&targets, !no_wait && std::io::IsTerminal::is_terminal(&std::io::stdin()))?;
        }
        Cmd::Install { file } => {
            if file.extension().and_then(|e| e.to_str()) != Some("alfredworkflow") {
                bail!("expected a .alfredworkflow file");
            }
            if !file.is_file() {
                bail!("{} not found", file.display());
            }
            if !Command::new("open").arg(&file).status()?.success() {
                bail!("open failed");
            }
            println!("Opened in Alfred — confirm the import there.");
        }
        Cmd::Remove { workflow, yes, permanent } => {
            let all = load_all()?;
            // Skipping the prompt demands an exact match so a substring can't trash the wrong workflow.
            let w = if yes { workflow::resolve_exact(&all, &workflow)? } else { resolve(&all, &workflow)? };
            if permanent {
                if !yes
                    && !confirm(&format!(
                        "Permanently delete '{}' ({})? This cannot be undone.",
                        w.name,
                        w.path.display()
                    ))?
                {
                    bail!("aborted");
                }
                workflow::remove_permanent(w)?;
                println!("Permanently deleted '{}'.", w.name);
                return Ok(());
            }
            if !yes && !confirm(&format!("Move '{}' ({}) to Trash?", w.name, w.path.display()))? {
                bail!("aborted");
            }
            workflow::trash(w)?;
            println!("Moved '{}' to Trash.", w.name);
        }
        Cmd::Theme { name } => alfred::set_theme(&name)?,
        Cmd::Completions { shell } => {
            clap_complete::generate(shell, &mut Cli::command(), "alf", &mut std::io::stdout());
        }
    }
    Ok(())
}

fn var(cmd: VarCmd) -> Result<()> {
    let all = load_all()?;
    match cmd {
        VarCmd::List { workflow, reveal, json } => {
            let w = resolve(&all, &workflow)?;
            let vars = masked(&w.vars, reveal);
            if json {
                return print_json(&vars);
            }
            var_table(&vars);
        }
        VarCmd::Get { workflow, name } => {
            let w = resolve(&all, &workflow)?;
            let v = w.vars.iter().find(|v| v.name == name).with_context(|| format!("no variable '{name}'"))?;
            println!("{}", v.value.clone().unwrap_or_default());
        }
        VarCmd::Set { workflow, name, value, export } => {
            let w = resolve(&all, &workflow)?;
            alfred::set_config(&name, &value, workflow::require_bundleid(w)?, export)?;
        }
        VarCmd::Unset { workflow, name } => {
            let w = resolve(&all, &workflow)?;
            alfred::remove_config(&name, workflow::require_bundleid(w)?)?;
        }
    }
    Ok(())
}

fn hotkey_cmd(h: HotkeyCmd) -> Result<()> {
    let all = load_all()?;
    match h {
        HotkeyCmd::List { workflow, all: every, json } => {
            let ws: Vec<&Workflow> = match &workflow {
                Some(q) => vec![resolve(&all, q)?],
                None => all.iter().collect(),
            };
            let mut rows = vec![];
            for w in ws {
                rows.extend(hotkey::slots(w)?.into_iter().filter(|s| every || s.keys.is_some()));
            }
            if json {
                println!("{}", serde_json::to_string_pretty(&rows)?);
            } else {
                table(
                    &["KEYS", "WORKFLOW", "SLOT", "NOTE"],
                    rows.iter()
                        .map(|s| {
                            vec![
                                s.keys.clone().unwrap_or_else(|| "-".into()),
                                s.workflow.clone(),
                                s.uid.chars().take(8).collect(),
                                s.note.clone().unwrap_or_default().lines().next().unwrap_or("").to_string(),
                            ]
                        })
                        .collect(),
                );
            }
        }
        HotkeyCmd::Set { workflow, keys, slot, dry_run } => {
            let w = resolve(&all, &workflow)?;
            let was = hotkey::set(w, slot.as_deref(), Some(&keys), dry_run)?;
            let from = was.keys.as_deref().unwrap_or("-");
            if dry_run {
                println!("would set '{}' slot {}: {from} -> {keys}", w.name, &was.uid[..8.min(was.uid.len())]);
            } else {
                println!("'{}' slot {}: {from} -> {keys}", w.name, &was.uid[..8.min(was.uid.len())]);
            }
        }
        HotkeyCmd::Clear { workflow, slot } => {
            let w = resolve(&all, &workflow)?;
            let was = hotkey::set(w, slot.as_deref(), None, false)?;
            println!("'{}' slot {}: {} -> -", w.name, &was.uid[..8.min(was.uid.len())], was.keys.as_deref().unwrap_or("-"));
        }
    }
    Ok(())
}

/// `com.example.thing`: dotted, no spaces or slashes (names and uids aren't).
fn is_bundle_id(s: &str) -> bool {
    s.contains('.') && !s.contains([' ', '/']) && !s.starts_with("user.workflow.")
}

fn set_disabled(q: &str, disabled: bool) -> Result<()> {
    let all = load_all()?;
    let w = resolve(&all, q)?;
    let what = if disabled { "disabled" } else { "enabled" };
    match workflow::set_disabled(w, disabled) {
        Ok(false) => println!("'{}' already {what}", w.name),
        Ok(true) => println!("{} '{}'", if disabled { "Disabled" } else { "Enabled" }, w.name),
        Err(e) => eprintln!("warn: {e:#}"),
    }
    Ok(())
}

/// Workflows in scope for triggers/keywords listings.
fn scope<'a>(all: &'a [Workflow], q: Option<&str>, include_disabled: bool) -> Result<Vec<&'a Workflow>> {
    Ok(match q {
        Some(q) => vec![resolve(all, q)?],
        None => all.iter().filter(|w| include_disabled || !w.disabled).collect(),
    })
}

fn looks_secret(name: &str) -> bool {
    let n = name.to_lowercase().replace("keyword", "");
    ["key", "token", "secret", "pass", "pwd", "auth", "cookie", "credential", "session"]
        .iter()
        .any(|s| n.contains(s))
}

fn masked(vars: &[workflow::Var], reveal: bool) -> Vec<workflow::Var> {
    vars.iter()
        .cloned()
        .map(|mut v| {
            if !reveal && looks_secret(&v.name) && v.value.as_deref().is_some_and(|x| !x.is_empty()) {
                v.value = Some("•••••• (--reveal)".into());
            }
            v
        })
        .collect()
}

fn var_table(vars: &[workflow::Var]) {
    table(
        &["NAME", "SOURCE", "VALUE", "EXPORT"],
        vars.iter()
            .map(|v| {
                vec![
                    v.name.clone(),
                    v.source.clone(),
                    truncate(&v.value.clone().unwrap_or_default().replace('\n', "⏎"), 60),
                    if v.source == "env" { yn(v.export) } else { String::new() },
                ]
            })
            .collect(),
    );
}

fn yn(b: bool) -> String {
    if b { "yes" } else { "no" }.into()
}

fn join<'a>(it: impl Iterator<Item = &'a str>, max: usize) -> String {
    truncate(&it.collect::<Vec<_>>().join(", "), max)
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max - 1).collect::<String>() + "…"
    }
}

fn table(headers: &[&str], rows: Vec<Vec<String>>) {
    if rows.is_empty() {
        println!("(none)");
        return;
    }
    let width = |s: &str| s.chars().count();
    let mut w: Vec<usize> = headers.iter().map(|h| width(h)).collect();
    for r in &rows {
        for (i, c) in r.iter().enumerate() {
            w[i] = w[i].max(width(c));
        }
    }
    let line = |cells: Vec<&str>| {
        let mut out = String::new();
        for (i, c) in cells.iter().enumerate() {
            if i + 1 == cells.len() {
                out.push_str(c);
            } else {
                out.push_str(c);
                out.push_str(&" ".repeat(w[i] - width(c) + 2));
            }
        }
        out.trim_end().to_string()
    };
    let mut so = std::io::stdout().lock();
    let _ = writeln!(so, "{}", line(headers.to_vec()));
    for r in &rows {
        if writeln!(so, "{}", line(r.iter().map(String::as_str).collect())).is_err() {
            return; // broken pipe (e.g. `| head`)
        }
    }
}

fn print_json<T: Serialize>(v: &T) -> Result<()> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}

fn read_stdin() -> Result<String> {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s)?;
    Ok(s.trim_end_matches('\n').to_string())
}

fn confirm(msg: &str) -> Result<bool> {
    eprint!("{msg} [y/N] ");
    std::io::stderr().flush()?;
    let mut s = String::new();
    std::io::stdin().read_line(&mut s)?;
    Ok(matches!(s.trim(), "y" | "Y" | "yes"))
}
