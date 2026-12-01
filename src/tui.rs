//! `alf tui`: manage workflows without Alfred Preferences.
//!
//! Left: workflows (filter with `/`). Right: one scrolling list with a
//! section each for keywords, external triggers, hotkey slots, variables
//! and info. Every action goes through the same functions as the CLI
//! commands, then the list reloads from disk.

use crate::workflow::{self, Var, Workflow, load_all};
use crate::{ai, alfred, gallery, hotkey};
use anyhow::Result;
use ratatui::crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::{execute, terminal};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, List, ListItem, ListState, Paragraph, Row, Table, TableState};
use ratatui::{DefaultTerminal, Frame};
use std::path::PathBuf;

/// A section of the detail list.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Tab {
    Keywords,
    Triggers,
    Hotkeys,
    Variables,
    Info,
}
/// Section order on screen; `1`-`5` jump in this order.
const TABS: [Tab; 5] = [Tab::Info, Tab::Keywords, Tab::Triggers, Tab::Hotkeys, Tab::Variables];

impl Tab {
    fn title(self) -> &'static str {
        match self {
            Tab::Keywords => "Keywords",
            Tab::Triggers => "Triggers",
            Tab::Hotkeys => "Hotkeys",
            Tab::Variables => "Variables",
            Tab::Info => "Info",
        }
    }
}

/// One row of the detail list.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Item {
    Head(Tab),
    Keyword(usize),
    Trigger(usize),
    Hotkey(usize),
    /// "+ N empty slots": Enter shows them
    MoreHotkeys(usize),
    Var(usize),
    Field(usize),
}

impl Item {
    fn section(self) -> Tab {
        match self {
            Item::Head(t) => t,
            Item::Keyword(_) => Tab::Keywords,
            Item::Trigger(_) => Tab::Triggers,
            Item::Hotkey(_) | Item::MoreHotkeys(_) => Tab::Hotkeys,
            Item::Var(_) => Tab::Variables,
            Item::Field(_) => Tab::Info,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Pane {
    List,
    Detail,
}

/// What a text prompt is for.
enum Ask {
    RunArg { trigger: String },
    HotkeyKeys { slot: String },
    VarValue { name: String, export: bool },
    Keyword { index: usize },
    TriggerId { index: usize },
    Field { key: &'static str, label: &'static str },
}

/// One-line editor: cursor, Home/End, word and line kills.
#[derive(Default)]
struct LineEdit {
    chars: Vec<char>,
    cur: usize,
}

impl LineEdit {
    fn new(s: &str) -> Self {
        let chars: Vec<char> = s.chars().collect();
        let cur = chars.len();
        LineEdit { chars, cur }
    }
    fn text(&self) -> String {
        self.chars.iter().collect()
    }
    fn set(&mut self, s: &str) {
        *self = LineEdit::new(s);
    }
    /// true if the key was an editing key
    fn key(&mut self, k: &KeyEvent) -> bool {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let alt = k.modifiers.contains(KeyModifiers::ALT);
        match k.code {
            KeyCode::Left if alt => self.cur = self.word_back(),
            KeyCode::Right if alt => self.cur = self.word_fwd(),
            KeyCode::Left => self.cur = self.cur.saturating_sub(1),
            KeyCode::Right => self.cur = (self.cur + 1).min(self.chars.len()),
            KeyCode::Home => self.cur = 0,
            KeyCode::End => self.cur = self.chars.len(),
            KeyCode::Char('a') if ctrl => self.cur = 0,
            KeyCode::Char('e') if ctrl => self.cur = self.chars.len(),
            KeyCode::Char('b') if ctrl => self.cur = self.cur.saturating_sub(1),
            KeyCode::Char('f') if ctrl => self.cur = (self.cur + 1).min(self.chars.len()),
            KeyCode::Char('u') if ctrl => {
                self.chars.drain(..self.cur);
                self.cur = 0;
            }
            KeyCode::Char('k') if ctrl => self.chars.truncate(self.cur),
            KeyCode::Char('w') if ctrl => {
                let to = self.word_back();
                self.chars.drain(to..self.cur);
                self.cur = to;
            }
            KeyCode::Backspace if alt => {
                let to = self.word_back();
                self.chars.drain(to..self.cur);
                self.cur = to;
            }
            KeyCode::Backspace if self.cur > 0 => {
                self.cur -= 1;
                self.chars.remove(self.cur);
            }
            KeyCode::Delete | KeyCode::Char('d') if (k.code == KeyCode::Delete || ctrl) && self.cur < self.chars.len() => {
                self.chars.remove(self.cur);
            }
            KeyCode::Char(c) if !ctrl => {
                self.chars.insert(self.cur, c);
                self.cur += 1;
            }
            _ => return false,
        }
        true
    }
    fn word_back(&self) -> usize {
        let mut i = self.cur;
        while i > 0 && self.chars[i - 1].is_whitespace() {
            i -= 1;
        }
        while i > 0 && !self.chars[i - 1].is_whitespace() {
            i -= 1;
        }
        i
    }
    fn word_fwd(&self) -> usize {
        let mut i = self.cur;
        let n = self.chars.len();
        while i < n && self.chars[i].is_whitespace() {
            i += 1;
        }
        while i < n && !self.chars[i].is_whitespace() {
            i += 1;
        }
        i
    }
    /// The text with the cursor drawn as a reversed cell.
    fn line(&self) -> Line<'static> {
        let before: String = self.chars[..self.cur].iter().collect();
        let at: String = self.chars.get(self.cur).map(|c| c.to_string()).unwrap_or_else(|| " ".into());
        let after: String = self.chars.get(self.cur + 1..).map(|r| r.iter().collect()).unwrap_or_default();
        Line::from(vec![
            Span::raw(format!(" {before}")),
            Span::styled(at, Style::new().add_modifier(Modifier::REVERSED)),
            Span::raw(after),
        ])
    }
}

enum Mode {
    Normal,
    Search,
    Prompt { ask: Ask, ed: LineEdit, recording: bool },
    ConfirmTrash,
    /// shown after ConfirmTrash's `trash()` fails to actually move it (e.g.
    /// Dropbox/iCloud-synced prefs) — offers a real, undo-less delete instead
    ConfirmPermanent,
    Help,
}

struct App {
    all: Vec<Workflow>,
    filter: String,
    list: TableState,
    detail: ListState,
    /// show unassigned hotkey slots too
    all_slots: bool,
    pane: Pane,
    mode: Mode,
    reveal: bool,
    status: String,
    enhanced: bool,
    slots: Vec<hotkey::Slot>, // hotkey slots of the selected workflow
    gallery: Option<gallery::Gallery>,
    only_updates: bool,
    /// set by `A`: the event loop hands the terminal to the batch update
    batch: Vec<gallery::Status>,
    /// set by `L`: the event loop hands the terminal to `tail -f` on this log
    tail_log: Option<PathBuf>,
    /// set by Ctrl-S in the search bar: the event loop runs the aichat ranking for this query
    ai_query: Option<String>,
    ai_busy: bool,
    /// true while `ai_hits` (not `filter`) decides what's shown
    ai_active: bool,
    /// ranked indices into `all`, from the last successful AI search
    ai_hits: Vec<usize>,
    ai_err: Option<String>,
}

impl App {
    fn new(enhanced: bool) -> Result<Self> {
        let mut list = TableState::default();
        list.select(Some(0));
        let mut a = App {
            all: load_all()?,
            filter: String::new(),
            list,
            detail: ListState::default(),
            all_slots: false,
            pane: Pane::List,
            mode: Mode::Normal,
            reveal: false,
            status: "? help".into(),
            enhanced,
            slots: vec![],
            gallery: gallery::load().ok(),
            only_updates: false,
            batch: vec![],
            tail_log: None,
            ai_query: None,
            ai_busy: false,
            ai_active: false,
            ai_hits: vec![],
            ai_err: None,
        };
        a.load_slots();
        Ok(a)
    }

    fn visible(&self) -> Vec<usize> {
        let base: Vec<usize> = if self.ai_active {
            self.ai_hits.clone()
        } else {
            let q = self.filter.to_lowercase();
            self.all
                .iter()
                .enumerate()
                .filter(|(_, w)| {
                    q.is_empty()
                        || w.name.to_lowercase().contains(&q)
                        || w.bundleid.to_lowercase().contains(&q)
                        || w.description.to_lowercase().contains(&q)
                        || w.keywords.iter().any(|k| k.keyword.to_lowercase().contains(&q))
                })
                .map(|(i, _)| i)
                .collect()
        };
        base.into_iter().filter(|&i| !self.only_updates || self.update_for(&self.all[i]).is_some()).collect()
    }

    fn gallery_status(&self, w: &Workflow) -> Option<gallery::Status> {
        self.gallery.as_ref().and_then(|g| g.status(w))
    }

    fn update_for(&self, w: &Workflow) -> Option<gallery::Status> {
        self.gallery_status(w).filter(|s| s.newer)
    }

    fn current(&self) -> Option<&Workflow> {
        let v = self.visible();
        self.list.selected().and_then(|i| v.get(i)).map(|&i| &self.all[i])
    }

    fn load_slots(&mut self) {
        self.slots = self.current().and_then(|w| hotkey::slots(w).ok()).unwrap_or_default();
    }

    /// Re-read from disk, keeping the selection on the same workflow.
    fn reload(&mut self) {
        let uid = self.current().map(|w| w.uid.clone());
        match load_all() {
            Ok(all) => self.all = all,
            Err(e) => self.status = format!("reload failed: {e:#}"),
        }
        if let Some(uid) = uid
            && let Some(i) = self.visible().iter().position(|&i| self.all[i].uid == uid)
        {
            self.list.select(Some(i));
        }
        self.load_slots();
    }

    /// The detail list: sections with items; empty sections left out.
    fn items(&self) -> Vec<Item> {
        let Some(w) = self.current() else { return vec![] };
        let mut v = vec![];
        let sec = |t: Tab, items: Vec<Item>, v: &mut Vec<Item>| {
            if !items.is_empty() {
                v.push(Item::Head(t));
                v.extend(items);
            }
        };
        sec(Tab::Info, (0..workflow::FIELDS.len()).map(Item::Field).collect(), &mut v);
        sec(Tab::Keywords, (0..w.keywords.len()).map(Item::Keyword).collect(), &mut v);
        sec(Tab::Triggers, (0..w.triggers.len()).map(Item::Trigger).collect(), &mut v);
        let set: Vec<Item> = (0..self.slots.len())
            .filter(|&i| self.all_slots || self.slots[i].keys.is_some())
            .map(Item::Hotkey)
            .collect();
        let hidden = self.slots.len() - set.len();
        let mut hk = set;
        if hidden > 0 {
            hk.push(Item::MoreHotkeys(hidden));
        }
        sec(Tab::Hotkeys, hk, &mut v);
        sec(Tab::Variables, (0..w.vars.len()).map(Item::Var).collect(), &mut v);
        v
    }

    fn item(&self) -> Option<Item> {
        self.detail.selected().and_then(|i| self.items().get(i).copied())
    }

    /// Move the detail selection by `d` items, skipping section headers.
    fn step(&mut self, d: isize) {
        let items = self.items();
        if items.is_empty() {
            return;
        }
        let mut i = (self.detail.selected().unwrap_or(0) as isize).min(items.len() as isize - 1);
        if d != 0 {
            loop {
                let n = i + d;
                if n < 0 || n as usize >= items.len() {
                    break;
                }
                i = n;
                if !matches!(items[i as usize], Item::Head(_)) {
                    break;
                }
            }
        }
        if matches!(items[i as usize], Item::Head(_)) {
            i += 1; // a header at the very top: land on its first item
        }
        self.detail.select(Some((i as usize).min(items.len() - 1)));
    }

    /// First item of a section (`which`), or of the next / previous one.
    fn jump(&mut self, which: Option<Tab>, dir: isize) {
        let items = self.items();
        let cur = self.item().map(Item::section);
        let heads: Vec<(usize, Tab)> = items
            .iter()
            .enumerate()
            .filter_map(|(i, it)| if let Item::Head(t) = it { Some((i, *t)) } else { None })
            .collect();
        let pos = match which {
            Some(t) => heads.iter().position(|(_, h)| *h == t),
            None => {
                let at = heads.iter().position(|(_, h)| Some(*h) == cur).unwrap_or(0) as isize;
                Some((at + dir).clamp(0, heads.len() as isize - 1) as usize)
            }
        };
        if let Some(p) = pos.and_then(|p| heads.get(p)) {
            self.detail.select(Some(p.0 + 1));
        } else if let Some(t) = which {
            self.status = format!("no {} here", t.title().to_lowercase());
        }
    }

    /// Enter the detail pane at its first item.
    fn enter_detail(&mut self) {
        self.pane = Pane::Detail;
        self.detail.select(Some(0));
        self.step(0);
    }

    fn vars(&self) -> Vec<Var> {
        let Some(w) = self.current() else { return vec![] };
        if self.reveal {
            w.vars.clone()
        } else {
            w.vars
                .iter()
                .cloned()
                .map(|mut v| {
                    if crate::looks_secret(&v.name) && v.value.as_deref().is_some_and(|x| !x.is_empty()) {
                        v.value = Some("••••••  (m to show)".into());
                    }
                    v
                })
                .collect()
        }
    }
}

fn field_value(w: &Workflow, key: &str) -> String {
    match key {
        "name" => w.name.clone(),
        "description" => w.description.clone(),
        "bundleid" => w.bundleid.clone(),
        "version" => w.version.clone(),
        "createdby" => w.createdby.clone(),
        "webaddress" => w.webaddress.clone(),
        _ => String::new(),
    }
}

// ------------------------------------------------------------ key recording

fn unshift(c: char) -> char {
    match c {
        '!' => '1', '@' => '2', '#' => '3', '$' => '4', '%' => '5', '^' => '6', '&' => '7', '*' => '8',
        '(' => '9', ')' => '0', '_' => '-', '+' => '=', '{' => '[', '}' => ']', '|' => '\\', ':' => ';',
        '"' => '\'', '<' => ',', '>' => '.', '?' => '/', '~' => '`',
        c => c.to_ascii_lowercase(),
    }
}

/// A key press -> alf's key spec (`ctrl+cmd+c`); None for a bare modifier.
fn spec_of(k: &KeyEvent) -> Option<String> {
    let key = match k.code {
        KeyCode::Char(' ') => "space".to_string(),
        KeyCode::Char(c) => match unshift(c) {
            ',' => "comma".into(),
            '.' => "period".into(),
            '/' => "slash".into(),
            ';' => "semicolon".into(),
            '\'' => "quote".into(),
            '-' => "minus".into(),
            '=' => "equal".into(),
            '[' => "lbracket".into(),
            ']' => "rbracket".into(),
            '\\' => "backslash".into(),
            '`' => "grave".into(),
            c if c.is_ascii_alphanumeric() => c.to_string(),
            _ => return None,
        },
        KeyCode::Enter => "return".into(),
        KeyCode::Tab | KeyCode::BackTab => "tab".into(),
        KeyCode::Backspace => "backspace".into(),
        KeyCode::Delete => "delete".into(),
        KeyCode::Esc => "escape".into(),
        KeyCode::Left => "left".into(),
        KeyCode::Right => "right".into(),
        KeyCode::Up => "up".into(),
        KeyCode::Down => "down".into(),
        KeyCode::Home => "home".into(),
        KeyCode::End => "end".into(),
        KeyCode::PageUp => "pageup".into(),
        KeyCode::PageDown => "pagedown".into(),
        KeyCode::F(n) if (1..=20).contains(&n) => format!("f{n}"),
        _ => return None,
    };
    let m = k.modifiers;
    let mut parts = vec![];
    let cmd = m.contains(KeyModifiers::SUPER) || m.contains(KeyModifiers::META);
    let alt = m.contains(KeyModifiers::ALT);
    let ctrl = m.contains(KeyModifiers::CONTROL);
    let shift = m.contains(KeyModifiers::SHIFT) || k.code == KeyCode::BackTab;
    if (cmd && alt && ctrl && shift) || m.contains(KeyModifiers::HYPER) {
        parts.push("hyper");
    } else {
        for (on, n) in [(cmd, "cmd"), (alt, "alt"), (ctrl, "ctrl"), (shift, "shift")] {
            if on {
                parts.push(n);
            }
        }
    }
    let mut s = parts.join("+");
    if !s.is_empty() {
        s.push('+');
    }
    s.push_str(&key);
    Some(s)
}

// ------------------------------------------------------------ drawing

fn draw(f: &mut Frame, app: &mut App) {
    let [top, main, bottom] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(5), Constraint::Length(2)]).areas(f.area());
    let [left, right] = Layout::horizontal([Constraint::Percentage(42), Constraint::Percentage(58)]).areas(main);

    let vis = app.visible();
    let enabled = app.all.iter().filter(|w| !w.disabled).count();
    let mut hdr = vec![
        Span::styled(" alf ", Style::new().add_modifier(Modifier::BOLD | Modifier::REVERSED)),
        Span::raw(format!("  {} workflows, {enabled} enabled", app.all.len())),
    ];
    let ups = app.all.iter().filter(|w| app.update_for(w).is_some()).count();
    if let Some(g) = &app.gallery {
        hdr.push(Span::styled(
            format!("   {ups} update{} ", if ups == 1 { "" } else { "s" }),
            Style::new().fg(if ups > 0 { Color::Yellow } else { Color::DarkGray }),
        ));
        hdr.push(Span::styled(format!("(gallery {})", g.age()), Style::new().fg(Color::DarkGray)));
        if app.only_updates {
            hdr.push(Span::styled("  [only updates]", Style::new().fg(Color::Yellow)));
        }
    }
    if !app.filter.is_empty() && !matches!(app.mode, Mode::Search) {
        let mark = if app.ai_active { "🤖" } else { "/" };
        hdr.push(Span::styled(format!("   {mark}{}", app.filter), Style::new().fg(Color::Cyan)));
    }
    f.render_widget(Line::from(hdr), top);

    // workflows
    let rows: Vec<Row> = vis
        .iter()
        .map(|&i| {
            let w = &app.all[i];
            let dim = if w.disabled { Style::new().fg(Color::DarkGray) } else { Style::new() };
            Row::new(vec![
                Cell::from(Span::styled(
                    if w.disabled { "○" } else { "●" },
                    Style::new().fg(if w.disabled { Color::DarkGray } else { Color::Green }),
                )),
                Cell::from(Span::styled(w.name.clone(), dim)),
                // update available: icon + the new version
                Cell::from(
                    Line::from(Span::styled(
                        app.update_for(w).map(|s| format!("⬆ {}", s.latest)).unwrap_or_default(),
                        Style::new().fg(Color::Yellow).add_modifier(Modifier::BOLD),
                    ))
                    .right_aligned(),
                ),
            ])
        })
        .collect();
    let lb = Block::new()
        .borders(Borders::ALL)
        .title(format!(" workflows {} ", vis.len()))
        .border_style(if app.pane == Pane::List { Style::new().fg(Color::Cyan) } else { Style::new() });
    let t = Table::new(rows, [Constraint::Length(1), Constraint::Min(10), Constraint::Length(10)])
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
        .block(lb);
    f.render_stateful_widget(t, left, &mut app.list);

    // detail: one list, a section per kind (Info first); name / state in
    // the border, gallery status along its bottom
    let body = right;
    let w = app.current().cloned();
    let width = body.width.saturating_sub(4) as usize;
    let vars = app.vars();
    let pad = |s: &str, n: usize| {
        let mut t: String = s.chars().take(n).collect();
        let len = t.chars().count();
        t.push_str(&" ".repeat(n.saturating_sub(len) + 1));
        t
    };
    let dim = Style::new().fg(Color::DarkGray);
    let rows: Vec<ListItem> = match &w {
        None => vec![],
        Some(w) => app
            .items()
            .iter()
            .map(|it| match *it {
                Item::Head(t) => {
                    let count = match t {
                        Tab::Keywords => w.keywords.len().to_string(),
                        Tab::Triggers => w.triggers.len().to_string(),
                        Tab::Hotkeys => {
                            let set = app.slots.iter().filter(|s| s.keys.is_some()).count();
                            format!("{} · {set} set", app.slots.len())
                        }
                        Tab::Variables => w.vars.len().to_string(),
                        Tab::Info => String::new(),
                    };
                    let label = if count.is_empty() { format!("── {} ", t.title()) } else { format!("── {} ({count}) ", t.title()) };
                    let fill = "─".repeat(width.saturating_sub(label.chars().count()));
                    ListItem::new(Line::from(Span::styled(
                        format!("{label}{fill}"),
                        Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD),
                    )))
                }
                Item::Keyword(i) => {
                    let k = &w.keywords[i];
                    let kw = if k.raw != k.keyword { format!("{} ({})", k.keyword, k.raw) } else { k.keyword.clone() };
                    ListItem::new(Line::from(vec![Span::raw(format!("  {}", pad(&kw, 34))), Span::styled(k.title.clone(), dim)]))
                }
                Item::Trigger(i) => {
                    let t = &w.triggers[i];
                    ListItem::new(Line::from(vec![
                        Span::raw(format!("  {}", pad(&t.id, 30))),
                        Span::styled(if t.url_handler { "url handler" } else { "" }, dim),
                    ]))
                }
                Item::Hotkey(i) => {
                    let sl = &app.slots[i];
                    let keys = sl.keys.clone().unwrap_or_else(|| "—".into());
                    let note = sl.note.clone().unwrap_or_default().lines().next().unwrap_or("").to_string();
                    ListItem::new(Line::from(vec![
                        Span::styled(format!("  {}", pad(&keys, 20)), if sl.keys.is_some() { Style::new().fg(Color::Magenta) } else { dim }),
                        Span::styled(format!("{} ", &sl.uid[..8.min(sl.uid.len())]), dim),
                        Span::raw(note),
                    ]))
                }
                Item::MoreHotkeys(n) => ListItem::new(Line::from(Span::styled(
                    format!("  + {n} empty slot{} (Enter to show)", if n == 1 { "" } else { "s" }),
                    dim,
                ))),
                Item::Var(i) => {
                    let v = &vars[i];
                    ListItem::new(Line::from(vec![
                        Span::raw(format!("  {}", pad(&v.name, 22))),
                        Span::styled(format!("{} ", pad(&v.source, 6)), dim),
                        Span::raw(v.value.clone().unwrap_or_default()),
                    ]))
                }
                Item::Field(i) => {
                    let (k, l) = workflow::FIELDS[i];
                    ListItem::new(Line::from(vec![Span::styled(format!("  {}", pad(l, 12)), dim), Span::raw(field_value(w, k))]))
                }
            })
            .collect(),
    };
    let (title, bottom_title) = match &w {
        Some(w) => (
            Line::from(vec![
                Span::styled(format!(" {} ", w.name), Style::new().add_modifier(Modifier::BOLD)),
                Span::styled(
                    if w.disabled { "○ disabled " } else { "● enabled " },
                    Style::new().fg(if w.disabled { Color::DarkGray } else { Color::Green }),
                ),
            ]),
            match app.gallery_status(w) {
                Some(s) if s.newer => Line::from(Span::styled(
                    format!(" ↑ gallery {} → {} · U update · p page ", s.installed, s.latest),
                    Style::new().fg(Color::Yellow),
                )),
                Some(s) => Line::from(Span::styled(format!(" gallery: up to date ({}) · p page ", s.latest), Style::new().fg(Color::Green))),
                None => Line::from(Span::styled(" not from the Alfred Gallery ", Style::new().fg(Color::DarkGray))),
            },
        ),
        None => (Line::raw(" no workflow "), Line::raw("")),
    };
    let list = List::new(rows)
        .highlight_style(Style::new().add_modifier(Modifier::REVERSED))
        .block(
            Block::new()
                .borders(Borders::ALL)
                .title(title)
                .title_bottom(bottom_title)
                .border_style(if app.pane == Pane::Detail { Style::new().fg(Color::Cyan) } else { Style::new() }),
        );
    if app.pane != Pane::Detail {
        app.detail.select(None);
    }
    f.render_stateful_widget(list, body, &mut app.detail);

    // footer
    let help = match (app.pane, app.item()) {
        (Pane::List, _) => "j/k move · l/Enter details · / filter (Ctrl-S: ask aichat) · u only updates · U update · A update all · space on/off · R reload · v reveal · o folder · L debug log · X trash · q quit · ? help",
        (_, Some(Item::Keyword(_))) => "keyword · Enter edit · s open in Alfred · J/K section · 1-5 jump · h back",
        (_, Some(Item::Trigger(_))) => "trigger · Enter run (optional argument) · e rename id · J/K section · 1-5 jump · h back",
        (_, Some(Item::Hotkey(_))) => "hotkey · Enter set key · x clear · z hide/show empty · J/K section · 1-5 jump · h back",
        (_, Some(Item::MoreHotkeys(_))) => "Enter show empty slots · J/K section · h back",
        (_, Some(Item::Var(_))) => "variable · Enter edit · u unset/default · m show secrets · J/K section · 1-5 jump · h back",
        (_, _) => "field · Enter edit · J/K section · 1-5 jump · h back",
    };
    f.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(format!(" {}", app.status), Style::new().fg(Color::Cyan))),
            Line::from(Span::styled(format!(" {help}"), Style::new().fg(Color::DarkGray))),
        ]),
        bottom,
    );

    match &app.mode {
        Mode::Prompt { ask, ed, recording } => {
            let (title, hint) = match ask {
                Ask::RunArg { trigger } => (format!(" run {trigger} "), "argument (empty = none) · Enter run · Esc cancel".to_string()),
                Ask::HotkeyKeys { .. } => (
                    " hotkey ".to_string(),
                    format!(
                        "e.g. ctrl+cmd+c, hyper+k{} · Enter set · Esc cancel",
                        if app.enhanced { " · Ctrl-R record" } else { "" }
                    ),
                ),
                Ask::VarValue { name, .. } => (format!(" {name} "), "Enter set · Esc cancel".to_string()),
                Ask::Keyword { .. } => (" keyword ".to_string(), "what you type in Alfred · Enter set · Esc cancel".to_string()),
                Ask::TriggerId { .. } => (
                    " trigger id ".to_string(),
                    "Enter rename · Esc cancel  (update anything that runs it: skhd `alf run`, scripts)".to_string(),
                ),
                Ask::Field { key, label } => (
                    format!(" {label} "),
                    if *key == "bundleid" {
                        "Enter set · Esc cancel  (update anything using the old id: skhd `alf run -w`, hotkeys alfred.yaml)".to_string()
                    } else {
                        "Enter set · Esc cancel".to_string()
                    },
                ),
            };
            let shown = if *recording { Line::raw(" press the key combo…") } else { ed.line() };
            let keys = "←→ Home End · ⌥←→ word · ^U ^K ^W kill · ^A ^E";
            let a = centered(f.area(), 96, 6);
            f.render_widget(Clear, a);
            f.render_widget(
                Paragraph::new(vec![
                    shown,
                    Line::raw(""),
                    Line::from(Span::styled(format!(" {hint}"), Style::new().fg(Color::DarkGray))),
                    Line::from(Span::styled(format!(" {keys}"), Style::new().fg(Color::DarkGray))),
                ])
                .block(Block::bordered().title(title)),
                a,
            );
        }
        Mode::Search => {
            let fa = f.area();
            let bar = Rect { x: fa.x, y: fa.y + fa.height.saturating_sub(4), width: fa.width, height: 4 };
            f.render_widget(Clear, bar);
            let second = if app.ai_busy {
                Line::from(Span::styled(" asking aichat…", Style::new().fg(Color::Yellow)))
            } else if let Some(e) = &app.ai_err {
                Line::from(Span::styled(format!(" aichat error: {e}"), Style::new().fg(Color::Red)))
            } else if app.ai_active {
                Line::from(Span::styled(
                    " aichat results shown, ranked · keep typing to go back to plain filtering",
                    Style::new().fg(Color::Green),
                ))
            } else {
                Line::from(Span::styled(
                    " type to filter the list live · Ctrl-S: ask aichat instead · Enter/Esc done",
                    Style::new().fg(Color::DarkGray),
                ))
            };
            f.render_widget(
                Paragraph::new(vec![Line::from(vec![Span::raw(" /"), Span::styled(app.filter.clone(), Style::new().fg(Color::Cyan))]), second])
                    .block(Block::bordered().title(" search / filter ").border_style(Style::new().fg(Color::Cyan))),
                bar,
            );
        }
        Mode::ConfirmTrash => {
            let name = app.current().map(|w| w.name.clone()).unwrap_or_default();
            popup(f, " move to Trash? ", &[&format!("'{name}' goes to the Trash (Finder can put it back)."), "", "y yes · any other key no"]);
        }
        Mode::ConfirmPermanent => {
            let name = app.current().map(|w| w.name.clone()).unwrap_or_default();
            popup(
                f,
                " Trash won't work here ",
                &[
                    &format!("'{name}' is on Dropbox/iCloud-synced prefs, which can't Trash it."),
                    "Permanently delete it instead? This cannot be undone.",
                    "",
                    "y yes · any other key no",
                ],
            );
        }
        Mode::Help => popup(f, " help ", HELP),
        _ => {}
    }
}

const HELP: &[&str] = &[
    "list:     j/k ↑↓ move · / filter (name, bundle id, keyword, description) · Enter details",
    "          in that filter, Ctrl-S asks aichat to rank workflows against it instead of substring",
    "          matching (works on meaning, not just text) · typing further goes back to plain filtering",
    "          space enable/disable · R reload · v reveal in Alfred · o open folder",
    "          L tail debug log, wrapping its scripts to write one if needed (Ctrl-C back)",
    "          X move to Trash (asks first; offers permanent delete on Dropbox/iCloud) · q quit",
    "updates:  ⬆ 26.2 = newer version in the Alfred Gallery · u show only those · U update · A all",
    "          (downloads it and opens Alfred's update dialog) · p gallery page",
    "details:  l/→/Enter in · h/←/Esc out · J/K next/previous section",
    "          1 Info · 2 Keywords · 3 Triggers · 4 Hotkeys · 5 Variables",
    "          j/k move (headings are skipped) · z show/hide empty hotkey slots",
    "  Info       Enter edits name, description, bundle id, version, author, website",
    "  Keywords   Enter edits the keyword · s opens Alfred with it",
    "  Triggers   Enter runs it (optional argument) · e renames the id",
    "  Hotkeys    Enter sets the key (type it, or Ctrl-R to record) · x clears",
    "  Variables  Enter edits · u unsets (config: back to default) · m show secrets",
    "editing:  ←→ Home End · ⌥←→ word · Ctrl-A/E start/end · Ctrl-U/K kill · Ctrl-W word",
    "",
    "Everything goes through the same code as the alf commands.",
    "any key to close",
];

fn centered(area: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(area.width);
    let h = h.min(area.height);
    Rect { x: area.x + (area.width - w) / 2, y: area.y + (area.height - h) / 2, width: w, height: h }
}

fn popup(f: &mut Frame, title: &str, lines: &[&str]) {
    let w = lines.iter().map(|l| l.chars().count()).max().unwrap_or(20) as u16 + 6;
    let a = centered(f.area(), w, lines.len() as u16 + 2);
    f.render_widget(Clear, a);
    f.render_widget(
        Paragraph::new(lines.iter().map(|l| Line::raw(format!(" {l}"))).collect::<Vec<_>>()).block(Block::bordered().title(title)),
        a,
    );
}

// ------------------------------------------------------------ actions

fn done(app: &mut App, what: Result<String>) {
    app.status = match what {
        Ok(m) => m,
        Err(e) => format!("error: {}", format!("{e:#}").replace('\n', " · ")),
    };
    app.reload();
}

fn on_key(app: &mut App, k: KeyEvent) -> bool {
    let mode = std::mem::replace(&mut app.mode, Mode::Normal);
    match mode {
        Mode::Help => {}
        Mode::ConfirmTrash => {
            if k.code == KeyCode::Char('y')
                && let Some(w) = app.current().cloned()
            {
                match workflow::trash(&w) {
                    Ok(_) => done(app, Ok(format!("moved '{}' to the Trash", w.name))),
                    Err(_) => app.mode = Mode::ConfirmPermanent,
                }
            }
        }
        Mode::ConfirmPermanent => {
            if k.code == KeyCode::Char('y')
                && let Some(w) = app.current().cloned()
            {
                done(app, workflow::remove_permanent(&w).map(|_| format!("permanently deleted '{}'", w.name)));
            }
        }
        Mode::Search => match (k.code, k.modifiers) {
            (KeyCode::Char('s'), KeyModifiers::CONTROL) => {
                let q = app.filter.trim().to_string();
                if q.is_empty() {
                    app.ai_err = Some("type something first, then Ctrl-S".into());
                } else {
                    app.ai_query = Some(q);
                    app.ai_busy = true;
                    app.ai_err = None;
                }
                app.mode = Mode::Search;
            }
            (KeyCode::Enter | KeyCode::Esc, _) => app.load_slots(),
            (KeyCode::Backspace, _) => {
                app.filter.pop();
                app.ai_active = false;
                app.list.select(Some(0));
                app.mode = Mode::Search;
            }
            (KeyCode::Char(c), _) => {
                app.filter.push(c);
                app.ai_active = false;
                app.list.select(Some(0));
                app.mode = Mode::Search;
            }
            _ => app.mode = Mode::Search,
        },
        Mode::Prompt { ask, mut ed, recording } => {
            if recording {
                let rec = match spec_of(&k) {
                    Some(spec) => {
                        ed.set(&spec);
                        let _ = execute!(std::io::stdout(), PopKeyboardEnhancementFlags);
                        false
                    }
                    None => true,
                };
                app.mode = Mode::Prompt { ask, ed, recording: rec };
                return true;
            }
            match (k.code, k.modifiers) {
                (KeyCode::Esc, _) => return true,
                (KeyCode::Char('r'), KeyModifiers::CONTROL) if matches!(ask, Ask::HotkeyKeys { .. }) && app.enhanced => {
                    let flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES;
                    let _ = execute!(std::io::stdout(), PushKeyboardEnhancementFlags(flags));
                    app.mode = Mode::Prompt { ask, ed, recording: true };
                }
                (KeyCode::Enter, _) => {
                    let t = ed.text().trim().to_string();
                    let Some(w) = app.current().cloned() else { return true };
                    let r = match &ask {
                        Ask::RunArg { trigger } => alfred::run_trigger(trigger, w.id(), Some(t.as_str()).filter(|s| !s.is_empty()))
                            .map(|_| format!("ran {trigger}")),
                        Ask::HotkeyKeys { slot } => hotkey::set(&w, Some(slot), Some(&t), false)
                            .map(|was| format!("hotkey {} -> {t}", was.keys.unwrap_or_else(|| "—".into()))),
                        Ask::VarValue { name, export } => workflow::require_bundleid(&w)
                            .and_then(|b| alfred::set_config(name, &t, b, *export))
                            .map(|_| format!("{name} set")),
                        Ask::Keyword { index } => match w.keywords.get(*index) {
                            Some(kw) => workflow::set_keyword(&w, kw, &t).map(|_| format!("keyword {} -> {t}", kw.keyword)),
                            None => Err(anyhow::anyhow!("keyword is gone")),
                        },
                        Ask::TriggerId { index } => match w.triggers.get(*index) {
                            Some(tr) => workflow::set_trigger_id(&w, tr, &t)
                                .map(|_| format!("trigger {} -> {t}; update anything that runs the old id", tr.id)),
                            None => Err(anyhow::anyhow!("trigger is gone")),
                        },
                        Ask::Field { key, label } => workflow::set_field(&w, key, &t).map(|_| {
                            if *key == "bundleid" {
                                format!("bundle id -> {t}; update anything using the old one")
                            } else {
                                format!("{label} set")
                            }
                        }),
                    };
                    done(app, r);
                }
                _ => {
                    ed.key(&k);
                    app.mode = Mode::Prompt { ask, ed, recording };
                }
            }
        }
        Mode::Normal => {
            app.status.clear();
            if app.pane == Pane::List {
                let n = app.visible().len();
                let i = app.list.selected().unwrap_or(0);
                let to = match k.code {
                    KeyCode::Char('j') | KeyCode::Down if n > 0 => Some((i + 1).min(n - 1)),
                    KeyCode::Char('k') | KeyCode::Up => Some(i.saturating_sub(1)),
                    KeyCode::Char('g') | KeyCode::Home => Some(0),
                    KeyCode::Char('G') | KeyCode::End if n > 0 => Some(n - 1),
                    KeyCode::PageDown if n > 0 => Some((i + 20).min(n - 1)),
                    KeyCode::PageUp => Some(i.saturating_sub(20)),
                    _ => None,
                };
                if let Some(to) = to {
                    app.list.select(Some(to));
                    app.all_slots = false;
                    app.load_slots();
                    return true;
                }
                if matches!(k.code, KeyCode::Char('l') | KeyCode::Right | KeyCode::Enter | KeyCode::Tab) {
                    app.enter_detail();
                    return true;
                }
            } else {
                let n = app.items().len() as isize;
                match k.code {
                    KeyCode::Char('j') | KeyCode::Down => app.step(1),
                    KeyCode::Char('k') | KeyCode::Up => app.step(-1),
                    KeyCode::PageDown => app.step(15),
                    KeyCode::PageUp => app.step(-15),
                    KeyCode::Char('g') | KeyCode::Home => {
                        app.detail.select(Some(0));
                        app.step(0);
                    }
                    KeyCode::Char('G') | KeyCode::End => {
                        app.detail.select(Some((n - 1).max(0) as usize));
                    }
                    KeyCode::Char('J') => app.jump(None, 1),
                    KeyCode::Char('K') => app.jump(None, -1),
                    KeyCode::Char(c @ '1'..='5') => app.jump(Some(TABS[c as usize - '1' as usize]), 0),
                    KeyCode::Char('z') => {
                        app.all_slots = !app.all_slots;
                        app.jump(Some(Tab::Hotkeys), 0);
                    }
                    KeyCode::Char('h') | KeyCode::Left | KeyCode::Esc | KeyCode::Tab => app.pane = Pane::List,
                    _ => {
                        // fall through to actions below
                        let _ = 0;
                    }
                }
                if matches!(
                    k.code,
                    KeyCode::Char('j' | 'k' | 'g' | 'G' | 'J' | 'K' | 'z' | 'h' | '1'..='5')
                        | KeyCode::Down
                        | KeyCode::Up
                        | KeyCode::PageDown
                        | KeyCode::PageUp
                        | KeyCode::Home
                        | KeyCode::End
                        | KeyCode::Left
                        | KeyCode::Esc
                        | KeyCode::Tab
                ) {
                    return true;
                }
            }
            let Some(w) = app.current().cloned() else {
                return !matches!(k.code, KeyCode::Char('q'));
            };
            match (app.pane, k.code) {
                (_, KeyCode::Char('q')) => return false,
                (_, KeyCode::Char('?')) => app.mode = Mode::Help,
                (_, KeyCode::Char('/')) => {
                    app.filter.clear();
                    app.ai_active = false;
                    app.ai_err = None;
                    app.pane = Pane::List;
                    app.mode = Mode::Search;
                }
                (_, KeyCode::Char(' ')) => {
                    let r = workflow::set_disabled(&w, !w.disabled)
                        .map(|_| format!("{} '{}'", if w.disabled { "enabled" } else { "disabled" }, w.name));
                    done(app, r);
                }
                (_, KeyCode::Char('R')) => done(app, alfred::reload(w.id()).map(|_| format!("reloaded '{}'", w.name))),
                (_, KeyCode::Char('v')) => {
                    app.status = match alfred::reveal(w.id(), false, false) {
                        Ok(_) => "revealed in Alfred Preferences".into(),
                        Err(e) => format!("error: {e:#}"),
                    }
                }
                (_, KeyCode::Char('o')) => {
                    let _ = std::process::Command::new("open").arg(&w.path).status();
                    app.status = "opened the folder in Finder".into();
                }
                (_, KeyCode::Char('L')) => match workflow::log_path(&w) {
                    Some(p) => app.tail_log = Some(p),
                    None => match workflow::inject_debug(&w) {
                        Ok((p, wrapped, skipped)) => {
                            app.status = format!("wrapped {wrapped} script object(s) ({skipped} skipped) to log; trigger it now");
                            app.tail_log = Some(p);
                        }
                        Err(e) => app.status = format!("error: {e:#}"),
                    },
                },
                (_, KeyCode::Char('X')) => {
                    app.mode =
                        if workflow::trash_likely_unsupported(&w) { Mode::ConfirmPermanent } else { Mode::ConfirmTrash };
                }
                (_, KeyCode::Char('U')) => {
                    app.status = match app.update_for(&w) {
                        Some(s) => match gallery::update(&s) {
                            Ok(_) => format!("{} {} → {}: opened in Alfred, confirm the update there (then R to reload)", w.name, s.installed, s.latest),
                            Err(e) => format!("error: {e:#}"),
                        },
                        None if app.gallery_status(&w).is_some() => format!("'{}' is up to date", w.name),
                        None => format!("'{}' isn't from the Alfred Gallery", w.name),
                    }
                }
                (_, KeyCode::Char('p')) => {
                    app.status = match app.gallery_status(&w) {
                        Some(s) => {
                            let _ = std::process::Command::new("open").arg(&s.page).status();
                            format!("opened {}", s.page)
                        }
                        None => format!("'{}' isn't from the Alfred Gallery", w.name),
                    }
                }
                (_, KeyCode::Char('A')) => {
                    app.batch = app.all.iter().filter_map(|w| app.update_for(w)).collect();
                    if app.batch.is_empty() {
                        app.status = "no updates".into();
                    }
                }
                (Pane::List, KeyCode::Char('u')) => {
                    app.only_updates = !app.only_updates;
                    app.list.select(Some(0));
                    app.load_slots();
                }
                (Pane::List, KeyCode::Esc) => {
                    app.filter.clear();
                    app.ai_active = false;
                }
                (Pane::Detail, KeyCode::Char('m')) => app.reveal = !app.reveal,
                (Pane::Detail, KeyCode::Enter | KeyCode::Char('e')) => match app.item() {
                    Some(Item::Keyword(i)) => {
                        app.mode = Mode::Prompt { ask: Ask::Keyword { index: i }, ed: LineEdit::new(&w.keywords[i].raw), recording: false };
                    }
                    Some(Item::Trigger(i)) if k.code == KeyCode::Char('e') => {
                        app.mode = Mode::Prompt { ask: Ask::TriggerId { index: i }, ed: LineEdit::new(&w.triggers[i].id), recording: false };
                    }
                    Some(Item::Trigger(i)) => {
                        app.mode = Mode::Prompt { ask: Ask::RunArg { trigger: w.triggers[i].id.clone() }, ed: LineEdit::default(), recording: false };
                    }
                    Some(Item::Hotkey(i)) => {
                        let sl = &app.slots[i];
                        app.mode = Mode::Prompt {
                            ask: Ask::HotkeyKeys { slot: sl.uid.clone() },
                            ed: LineEdit::new(&sl.keys.clone().unwrap_or_default()),
                            recording: false,
                        };
                    }
                    Some(Item::MoreHotkeys(_)) => {
                        app.all_slots = true;
                        app.step(0);
                    }
                    Some(Item::Var(i)) => {
                        let v = &w.vars[i];
                        app.mode = Mode::Prompt {
                            ask: Ask::VarValue { name: v.name.clone(), export: v.export },
                            ed: LineEdit::new(&v.value.clone().unwrap_or_default()),
                            recording: false,
                        };
                    }
                    Some(Item::Field(i)) => {
                        let (key, label) = workflow::FIELDS[i];
                        app.mode = Mode::Prompt { ask: Ask::Field { key, label }, ed: LineEdit::new(&field_value(&w, key)), recording: false };
                    }
                    Some(Item::Head(_)) | None => {}
                },
                (Pane::Detail, KeyCode::Char('s')) => {
                    if let Some(Item::Keyword(i)) = app.item() {
                        let kw = &w.keywords[i].keyword;
                        app.status = match alfred::search(&format!("{kw} ")) {
                            Ok(_) => format!("opened Alfred with '{kw}'"),
                            Err(e) => format!("error: {e:#}"),
                        };
                    }
                }
                (Pane::Detail, KeyCode::Char('x')) => {
                    if let Some(Item::Hotkey(i)) = app.item() {
                        let uid = app.slots[i].uid.clone();
                        let r = hotkey::set(&w, Some(&uid), None, false)
                            .map(|was| format!("cleared {}", was.keys.unwrap_or_else(|| "—".into())));
                        done(app, r);
                    }
                }
                (Pane::Detail, KeyCode::Char('u')) => {
                    if let Some(Item::Var(i)) = app.item() {
                        let name = w.vars[i].name.clone();
                        let r = workflow::require_bundleid(&w)
                            .and_then(|b| alfred::remove_config(&name, b))
                            .map(|_| format!("{name} unset"));
                        done(app, r);
                    }
                }
                _ => {}
            }
        }
    }
    true
}

pub fn run() -> Result<()> {
    let enhanced = terminal::supports_keyboard_enhancement().unwrap_or(false);
    let mut app = App::new(enhanced)?;
    let mut term = ratatui::init();
    let res = event_loop(&mut term, &mut app);
    let _ = execute!(std::io::stdout(), PopKeyboardEnhancementFlags);
    ratatui::restore();
    res
}

fn event_loop(term: &mut DefaultTerminal, app: &mut App) -> Result<()> {
    loop {
        term.draw(|f| draw(f, app))?;
        let Event::Key(k) = event::read()? else { continue };
        if k.kind != KeyEventKind::Press {
            continue;
        }
        if !on_key(app, k) {
            return Ok(());
        }
        if !app.batch.is_empty() {
            let batch = std::mem::take(&mut app.batch);
            ratatui::restore();
            println!();
            if let Err(e) = gallery::update_batch(&batch, true) {
                println!("update failed: {e:#}");
            }
            println!("\npress Enter to go back");
            let mut s = String::new();
            std::io::stdin().read_line(&mut s)?;
            *term = ratatui::init();
            app.gallery = gallery::load().ok();
            app.reload();
            app.status = "back from updates".into();
        }
        if let Some(log) = app.tail_log.take() {
            ratatui::restore();
            println!("tailing {} (Ctrl-C to stop)", log.display());
            let _ = std::process::Command::new("tail").args(["-f", "-n", "200"]).arg(&log).status();
            *term = ratatui::init();
            app.status = "back from log".into();
        }
        if let Some(q) = app.ai_query.take() {
            term.draw(|f| draw(f, app))?; // show the "asking aichat…" status before the blocking call
            match ai::search(&q, &app.all) {
                Ok(hits) => {
                    app.ai_hits = hits;
                    app.ai_active = true;
                    app.ai_err = None;
                }
                Err(e) => {
                    app.ai_err = Some(format!("{e:#}"));
                    app.ai_active = false;
                }
            }
            app.ai_busy = false;
            app.list.select(Some(0));
            app.load_slots();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_specs_alf_understands() {
        let ev = |c, m| KeyEvent::new(c, m);
        let hyper = KeyModifiers::SUPER | KeyModifiers::CONTROL | KeyModifiers::ALT | KeyModifiers::SHIFT;
        for (e, want) in [
            (ev(KeyCode::Char('C'), KeyModifiers::SUPER | KeyModifiers::CONTROL | KeyModifiers::SHIFT), "cmd+ctrl+shift+c"),
            (ev(KeyCode::Backspace, KeyModifiers::CONTROL), "ctrl+backspace"),
            (ev(KeyCode::Char('K'), hyper), "hyper+k"),
            (ev(KeyCode::Char('<'), KeyModifiers::SHIFT | KeyModifiers::ALT), "alt+shift+comma"),
        ] {
            let s = spec_of(&e).unwrap();
            assert_eq!(s, want);
            assert!(hotkey::parse(&s).is_ok(), "{s}");
        }
    }

    #[test]
    fn renders_real_workflows() {
        // read-only: draws whatever Alfred prefs this machine has
        let Ok(mut app) = App::new(true) else { return };
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 40)).unwrap();
        // Banner Be Gone: keywords, hotkey, variables, info -> four sections
        let i = app.visible().iter().position(|&i| app.all[i].name == "Banner Be Gone");
        if let Some(i) = i {
            app.list.select(Some(i));
            app.load_slots();
        }
        app.enter_detail();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let screen: String = term.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(screen.contains("workflows") && screen.contains("── Info"));
        assert!(!screen.contains(" workflow ─"), "no separate summary box");
        if i.is_some() {
            assert!(screen.contains("── Keywords (1)") && screen.contains("── Hotkeys (1 · 1 set)"), "sections");
            assert!(!screen.contains("── Triggers"), "empty sections are left out");
        }
        if std::env::var_os("ALF_SHOW").is_some() {
            term.draw(|f| draw(f, &mut app)).unwrap();
            let b = term.backend().buffer();
            for y in 0..b.area.height {
                let line: String = (0..b.area.width).map(|x| b[(x, y)].symbol().to_string()).collect();
                println!("{line}");
            }
        }
    }

    #[test]
    fn sections_and_panes() {
        let Ok(mut app) = App::new(false) else { return };
        let key = |c| KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE);
        // the workflow with the most sections
        let best = (0..app.visible().len())
            .max_by_key(|&i| {
                app.list.select(Some(i));
                app.load_slots();
                app.items().iter().filter(|it| matches!(it, Item::Head(_))).count()
            })
            .unwrap();
        app.list.select(Some(best));
        app.load_slots();
        on_key(&mut app, key('l'));
        assert!(app.pane == Pane::Detail);
        assert!(!matches!(app.item(), Some(Item::Head(_)) | None), "lands on an item, not a header");
        let first = app.item().unwrap().section();
        on_key(&mut app, key('J'));
        assert!(app.item().unwrap().section() != first, "J jumps to the next section");
        on_key(&mut app, key('K'));
        assert!(app.item().unwrap().section() == first);
        on_key(&mut app, key('1'));
        assert!(app.item().unwrap().section() == Tab::Info, "1 = Info, the first section");
        // j/k never stop on a header
        for _ in 0..40 {
            on_key(&mut app, key('k'));
            assert!(!matches!(app.item(), Some(Item::Head(_))));
        }
        on_key(&mut app, key('h'));
        assert!(app.pane == Pane::List);
    }

    #[test]
    fn line_editor() {
        let k = |c, m| KeyEvent::new(c, m);
        let none = KeyModifiers::NONE;
        let ctrl = KeyModifiers::CONTROL;
        let mut e = LineEdit::new("hello world");
        e.key(&k(KeyCode::Home, none));
        e.key(&k(KeyCode::Right, none));
        e.key(&k(KeyCode::Char('X'), none)); // hXello world
        assert_eq!(e.text(), "hXello world");
        e.key(&k(KeyCode::End, none));
        e.key(&k(KeyCode::Char('w'), ctrl)); // kill "world"
        assert_eq!(e.text(), "hXello ");
        e.key(&k(KeyCode::Char('a'), ctrl));
        e.key(&k(KeyCode::Char('d'), ctrl)); // delete under cursor
        assert_eq!(e.text(), "Xello ");
        e.key(&k(KeyCode::Right, none));
        e.key(&k(KeyCode::Char('k'), ctrl));
        assert_eq!(e.text(), "X");
        e.key(&k(KeyCode::Char('u'), ctrl));
        assert_eq!(e.text(), "");
        assert!(!e.key(&k(KeyCode::Esc, none)), "Esc isn't an edit key");
    }

    #[test]
    fn update_icon_in_list() {
        let Ok(mut app) = App::new(false) else { return };
        let Some(g) = app.gallery.as_mut() else { return };
        // pretend Banner Be Gone has a newer gallery version
        let Some(e) = g.entries.iter_mut().find(|e| e.bundle_ids.iter().any(|b| b == "com.alfredapp.vitor.bannerbegone")) else {
            return;
        };
        e.version = "999.0".into();
        let mut term = ratatui::Terminal::new(ratatui::backend::TestBackend::new(160, 200)).unwrap();
        app.filter = "banner".into();
        term.draw(|f| draw(f, &mut app)).unwrap();
        let screen: String = term.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(screen.contains("⬆ 999.0"), "icon + new version in the list");
        assert!(screen.contains("1 update"), "counted in the header");
    }
}
