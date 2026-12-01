//! Ranks installed workflows against a free-text query via `aichat`, mirroring
//! the sibling `csess` tool's AI search (its ai.go): the actual prompt goes
//! over stdin rather than argv, and aichat is told to answer with nothing but
//! a JSON array of index numbers, which we map back to workflows.

use crate::workflow::Workflow;
use anyhow::{Context, Result, bail};
use std::collections::HashSet;
use std::io::Write;
use std::process::{Command, Stdio};

const MAX_PROMPT_CHARS: usize = 60_000; // keeps the index well inside typical context limits
const DESC_BUDGET: usize = 240; // chars of description per entry

/// Returns indices into `all`, best match first, at most 15.
pub fn search(query: &str, all: &[Workflow]) -> Result<Vec<usize>> {
    let (prompt, n) = build_prompt(query, all);
    let out = run_aichat(&prompt)?;
    parse_ranking(&out, n)
}

fn run_aichat(prompt: &str) -> Result<String> {
    let mut child = Command::new("aichat")
        .args(["-S", "Follow the instructions above."])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("aichat not found in PATH")?;
    child.stdin.take().context("no stdin")?.write_all(prompt.as_bytes())?;
    let out = child.wait_with_output()?;
    if !out.status.success() {
        let msg = String::from_utf8_lossy(&out.stderr);
        bail!("aichat: {}", msg.lines().next().unwrap_or("failed"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Renders the instructions plus a compact numbered index of workflows that
/// fit `MAX_PROMPT_CHARS`; returns how many were included.
fn build_prompt(query: &str, all: &[Workflow]) -> (String, usize) {
    let mut s = String::from(
        "You are a search engine over a user's installed Alfred workflows.\n\
         Below is a numbered index. Each entry has a name, bundle id, enabled/disabled\n\
         status, description and keywords.\n\n\
         Find the workflows that best match the QUERY below. The query may be vague or \
         describe a task or tool rather than name one. Match on meaning, not just keywords.\n\n\
         Reply with ONLY a JSON array of entry numbers, most relevant first, at most 15, \
         e.g. [12, 3, 40]. Reply [] if nothing is relevant. No prose, no code fences.\n\n\
         INDEX:\n",
    );
    let mut n = 0;
    for (i, w) in all.iter().enumerate() {
        let entry = index_line(i, w);
        if n > 0 && s.len() + entry.len() > MAX_PROMPT_CHARS {
            break;
        }
        s.push_str(&entry);
        n += 1;
    }
    s.push_str(&format!("\nQUERY: {query}\n"));
    (s, n)
}

fn index_line(i: usize, w: &Workflow) -> String {
    let mut s = format!("[{i}] {} | {} | {}\n", w.name, w.id(), if w.disabled { "disabled" } else { "enabled" });
    if !w.description.is_empty() {
        s.push_str("  ");
        s.push_str(&clip(&w.description, DESC_BUDGET));
        s.push('\n');
    }
    if !w.keywords.is_empty() {
        s.push_str("  keywords: ");
        s.push_str(&w.keywords.iter().map(|k| k.keyword.as_str()).collect::<Vec<_>>().join(", "));
        s.push('\n');
    }
    s
}

fn clip(s: &str, max: usize) -> String {
    let s = s.replace('\n', " ");
    if s.chars().count() <= max { s } else { s.chars().take(max).collect::<String>() + "…" }
}

/// Extracts valid, de-duplicated indices < n from aichat's reply.
fn parse_ranking(out: &str, n: usize) -> Result<Vec<usize>> {
    let out = out.trim();
    let (i, j) = match (out.find('['), out.rfind(']')) {
        (Some(i), Some(j)) if j > i => (i, j),
        _ if out.is_empty() => bail!("aichat returned nothing"),
        _ => bail!("unexpected aichat reply: {}", out.lines().next().unwrap_or(out)),
    };
    let raw: Vec<i64> = serde_json::from_str(&out[i..=j]).unwrap_or_else(|_| {
        out[i..=j].split(|c: char| !c.is_ascii_digit()).filter(|s| !s.is_empty()).filter_map(|s| s.parse().ok()).collect()
    });
    let mut seen = HashSet::new();
    Ok(raw.into_iter().filter_map(|v| usize::try_from(v).ok()).filter(|&v| v < n && seen.insert(v)).collect())
}
