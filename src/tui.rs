//! `alf tui`: manage workflows without Alfred Preferences.
//!
//! Left: workflows (filter with `/`). Right: details and tabs for keywords,
//! external triggers, hotkey slots and variables. Every action goes through
//! the same functions as the CLI commands, then the list reloads from disk.

use crate::workflow::{self, Var, Workflow, load_all};
use crate::{alfred, hotkey};
use anyhow::Result;
use ratatui::crossterm::event::{
    self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, KeyboardEnhancementFlags,
    PopKeyboardEnhancementFlags, PushKeyboardEnhancementFlags,
};
use ratatui::crossterm::{execute, terminal};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Cell, Clear, Paragraph, Row, Table, TableState, Tabs, Wrap};
use ratatui::{DefaultTerminal, Frame};

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Keywords,
    Triggers,
    Hotkeys,
    Variables,
}
const TABS: [Tab; 4] = [Tab::Keywords, Tab::Triggers, Tab::Hotkeys, Tab::Variables];

impl Tab {
    fn title(self) -> &'static str {
        match self {
            Tab::Keywords => "Keywords",
            Tab::Triggers => "Triggers",
            Tab::Hotkeys => "Hotkeys",
            Tab::Variables => "Variables",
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
}

enum Mode {
    Normal,
    Search,
    Prompt { ask: Ask, text: String, recording: bool },
    ConfirmTrash,
    Help,
}

struct App {
    all: Vec<Workflow>,
    filter: String,
    list: TableState,
    detail: TableState,
    tab: Tab,
    pane: Pane,
    mode: Mode,
    reveal: bool,
    status: String,
    enhanced: bool,
    slots: Vec<hotkey::Slot>, // hotkey slots of the selected workflow
}

impl App {
    fn new(enhanced: bool) -> Result<Self> {
        let mut list = TableState::default();
        list.select(Some(0));
        let mut a = App {
            all: load_all()?,
            filter: String::new(),
            list,
            detail: TableState::default(),
            tab: Tab::Keywords,
            pane: Pane::List,
            mode: Mode::Normal,
            reveal: false,
            status: "? help".into(),
            enhanced,
            slots: vec![],
        };
        a.load_slots();
        Ok(a)
    }

    fn visible(&self) -> Vec<usize> {
        let q = self.filter.to_lowercase();
        self.all
            .iter()
            .enumerate()
            .filter(|(_, w)| {
                q.is_empty()
                    || w.name.to_lowercase().contains(&q)
                    || w.bundleid.to_lowercase().contains(&q)
                    || w.keywords.iter().any(|k| k.keyword.to_lowercase().contains(&q))
            })
            .map(|(i, _)| i)
            .collect()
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

    fn rows_in_tab(&self) -> usize {
        let Some(w) = self.current() else { return 0 };
        match self.tab {
            Tab::Keywords => w.keywords.len(),
            Tab::Triggers => w.triggers.len(),
            Tab::Hotkeys => self.slots.len(),
            Tab::Variables => w.vars.len(),
        }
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
    if !app.filter.is_empty() || matches!(app.mode, Mode::Search) {
        hdr.push(Span::styled(format!("   /{}", app.filter), Style::new().fg(Color::Cyan)));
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
                Cell::from(Span::styled(
                    format!("{:>2} {:>2} {:>2}", w.keywords.len(), w.triggers.len(), w.hotkeys.len()),
                    Style::new().fg(Color::DarkGray),
                )),
            ])
        })
        .collect();
    let lb = Block::new()
        .borders(Borders::ALL)
        .title(format!(" workflows {} ", vis.len()))
        .title_bottom(Line::from(" kw tr hk ").right_aligned())
        .border_style(if app.pane == Pane::List { Style::new().fg(Color::Cyan) } else { Style::new() });
    let t = Table::new(rows, [Constraint::Length(1), Constraint::Min(10), Constraint::Length(8)])
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
        .block(lb);
    f.render_stateful_widget(t, left, &mut app.list);

    // detail
    let [info, tabs_area, body] =
        Layout::vertical([Constraint::Length(7), Constraint::Length(1), Constraint::Min(3)]).areas(right);
    let w = app.current().cloned();
    let info_lines = match &w {
        Some(w) => vec![
            Line::from(vec![
                Span::styled(w.name.clone(), Style::new().add_modifier(Modifier::BOLD)),
                Span::styled(
                    if w.disabled { "  disabled" } else { "  enabled" },
                    Style::new().fg(if w.disabled { Color::DarkGray } else { Color::Green }),
                ),
            ]),
            Line::raw(format!("{}  v{}  by {}", w.bundleid, w.version, w.createdby)),
            Line::from(Span::styled(w.description.clone(), Style::new().fg(Color::Gray))),
            Line::from(Span::styled(w.path.display().to_string(), Style::new().fg(Color::DarkGray))),
        ],
        None => vec![Line::raw("no workflow")],
    };
    f.render_widget(
        Paragraph::new(info_lines).wrap(Wrap { trim: true }).block(Block::bordered().title(" workflow ")),
        info,
    );
    let ti = TABS.iter().position(|t| *t == app.tab).unwrap_or(0);
    f.render_widget(
        Tabs::new(TABS.iter().enumerate().map(|(i, t)| format!("{} {}", i + 1, t.title())))
            .select(ti)
            .highlight_style(Style::new().fg(Color::Cyan).add_modifier(Modifier::BOLD)),
        tabs_area,
    );
    let (head, rows, widths): (Vec<&str>, Vec<Vec<String>>, Vec<Constraint>) = match (&w, app.tab) {
        (Some(w), Tab::Keywords) => (
            vec!["KEYWORD", "TITLE"],
            w.keywords.iter().map(|k| vec![k.keyword.clone(), k.title.clone()]).collect(),
            vec![Constraint::Length(18), Constraint::Min(10)],
        ),
        (Some(w), Tab::Triggers) => (
            vec!["TRIGGER", "URL HANDLER"],
            w.triggers.iter().map(|t| vec![t.id.clone(), if t.url_handler { "yes".into() } else { String::new() }]).collect(),
            vec![Constraint::Min(20), Constraint::Length(12)],
        ),
        (Some(_), Tab::Hotkeys) => (
            vec!["KEYS", "SLOT", "NOTE"],
            app.slots
                .iter()
                .map(|s| {
                    vec![
                        s.keys.clone().unwrap_or_else(|| "—".into()),
                        s.uid.chars().take(8).collect(),
                        s.note.clone().unwrap_or_default().lines().next().unwrap_or("").to_string(),
                    ]
                })
                .collect(),
            vec![Constraint::Length(18), Constraint::Length(9), Constraint::Min(10)],
        ),
        (Some(_), Tab::Variables) => (
            vec!["NAME", "SOURCE", "VALUE"],
            app.vars()
                .iter()
                .map(|v| vec![v.name.clone(), v.source.clone(), v.value.clone().unwrap_or_default()])
                .collect(),
            vec![Constraint::Length(22), Constraint::Length(7), Constraint::Min(10)],
        ),
        (None, _) => (vec![], vec![], vec![]),
    };
    let n = rows.len();
    let dt = Table::new(rows.into_iter().map(Row::new), widths)
        .header(Row::new(head).style(Style::new().add_modifier(Modifier::BOLD)))
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED))
        .block(
            Block::new()
                .borders(Borders::ALL)
                .title(format!(" {} {n} ", app.tab.title().to_lowercase()))
                .border_style(if app.pane == Pane::Detail { Style::new().fg(Color::Cyan) } else { Style::new() }),
        );
    if app.pane != Pane::Detail {
        app.detail.select(None);
    }
    f.render_stateful_widget(dt, body, &mut app.detail);

    // footer
    let help = match (app.pane, app.tab) {
        (Pane::List, _) => "j/k move · / filter · Enter details · space on/off · R reload · v reveal · o folder · X trash · q quit · ? help",
        (_, Tab::Keywords) => "j/k · Enter open in Alfred · 1-4/←→ tab · Esc back",
        (_, Tab::Triggers) => "j/k · Enter run (asks for an argument) · 1-4/←→ tab · Esc back",
        (_, Tab::Hotkeys) => "j/k · Enter set key · x clear · 1-4/←→ tab · Esc back",
        (_, Tab::Variables) => "j/k · Enter edit · u unset/default · m show secrets · 1-4/←→ tab · Esc back",
    };
    f.render_widget(
        Paragraph::new(vec![
            Line::from(Span::styled(format!(" {}", app.status), Style::new().fg(Color::Cyan))),
            Line::from(Span::styled(format!(" {help}"), Style::new().fg(Color::DarkGray))),
        ]),
        bottom,
    );

    match &app.mode {
        Mode::Prompt { ask, text, recording } => {
            let (title, hint) = match ask {
                Ask::RunArg { trigger } => (format!(" run {trigger} "), "argument (empty = none) · Enter run · Esc cancel".to_string()),
                Ask::HotkeyKeys { .. } => (
                    " hotkey ".to_string(),
                    format!(
                        "e.g. ctrl+cmd+c, hyper+k{} · Enter set · Esc cancel",
                        if app.enhanced { " · Ctrl-R record" } else { "" }
                    ),
                ),
                Ask::VarValue { name, .. } => (format!(" {name} "), "new value · Enter set · Esc cancel".to_string()),
            };
            let shown = if *recording { "press the key combo…".to_string() } else { format!("{text}▏") };
            let a = centered(f.area(), 70, 5);
            f.render_widget(Clear, a);
            f.render_widget(
                Paragraph::new(vec![Line::raw(format!(" {shown}")), Line::raw(""), Line::from(Span::styled(format!(" {hint}"), Style::new().fg(Color::DarkGray)))])
                    .block(Block::bordered().title(title)),
                a,
            );
        }
        Mode::ConfirmTrash => {
            let name = app.current().map(|w| w.name.clone()).unwrap_or_default();
            popup(f, " move to Trash? ", &[&format!("'{name}' goes to the Trash (Finder can put it back)."), "", "y yes · any other key no"]);
        }
        Mode::Help => popup(f, " help ", HELP),
        _ => {}
    }
}

const HELP: &[&str] = &[
    "list:     j/k ↑↓ move · / filter (name, bundle id, keyword) · Enter details",
    "          space enable/disable · R reload · v reveal in Alfred · o open folder",
    "          X move to Trash (asks first) · q quit",
    "details:  1-4 or ←→ switch tab · j/k move · Esc back to the list",
    "  Keywords   Enter opens Alfred with that keyword",
    "  Triggers   Enter runs it (optional argument)",
    "  Hotkeys    Enter sets the key (type it, or Ctrl-R to record) · x clears",
    "  Variables  Enter edits · u unsets (config: back to default) · m show secrets",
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
                done(app, workflow::trash(&w).map(|_| format!("moved '{}' to the Trash", w.name)));
            }
        }
        Mode::Search => match k.code {
            KeyCode::Enter | KeyCode::Esc => app.load_slots(),
            KeyCode::Backspace => {
                app.filter.pop();
                app.list.select(Some(0));
                app.mode = Mode::Search;
            }
            KeyCode::Char(c) => {
                app.filter.push(c);
                app.list.select(Some(0));
                app.mode = Mode::Search;
            }
            _ => app.mode = Mode::Search,
        },
        Mode::Prompt { ask, mut text, recording } => {
            if recording {
                if let Some(s) = spec_of(&k) {
                    text = s;
                    let _ = execute!(std::io::stdout(), PopKeyboardEnhancementFlags);
                    app.mode = Mode::Prompt { ask, text, recording: false };
                } else {
                    app.mode = Mode::Prompt { ask, text, recording: true };
                }
                return true;
            }
            match (k.code, k.modifiers) {
                (KeyCode::Esc, _) => return true,
                (KeyCode::Char('r'), KeyModifiers::CONTROL) if matches!(ask, Ask::HotkeyKeys { .. }) && app.enhanced => {
                    let flags = KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES
                        | KeyboardEnhancementFlags::REPORT_ALL_KEYS_AS_ESCAPE_CODES;
                    let _ = execute!(std::io::stdout(), PushKeyboardEnhancementFlags(flags));
                    app.mode = Mode::Prompt { ask, text, recording: true };
                }
                (KeyCode::Backspace, _) => {
                    text.pop();
                    app.mode = Mode::Prompt { ask, text, recording };
                }
                (KeyCode::Char(c), m) if !m.contains(KeyModifiers::CONTROL) => {
                    text.push(c);
                    app.mode = Mode::Prompt { ask, text, recording };
                }
                (KeyCode::Enter, _) => {
                    let Some(w) = app.current().cloned() else { return true };
                    let t = text.trim().to_string();
                    let r = match &ask {
                        Ask::RunArg { trigger } => alfred::run_trigger(trigger, w.id(), Some(t.as_str()).filter(|s| !s.is_empty()))
                            .map(|_| format!("ran {trigger}")),
                        Ask::HotkeyKeys { slot } => hotkey::set(&w, Some(slot), Some(&t), false)
                            .map(|was| format!("hotkey {} -> {t}", was.keys.unwrap_or_else(|| "—".into()))),
                        Ask::VarValue { name, export } => workflow::require_bundleid(&w)
                            .and_then(|b| alfred::set_config(name, &t, b, *export))
                            .map(|_| format!("{name} set")),
                    };
                    done(app, r);
                }
                _ => app.mode = Mode::Prompt { ask, text, recording },
            }
        }
        Mode::Normal => {
            app.status.clear();
            let n = if app.pane == Pane::List { app.visible().len() } else { app.rows_in_tab() };
            let st = if app.pane == Pane::List { &mut app.list } else { &mut app.detail };
            let i = st.selected().unwrap_or(0);
            let moved = match k.code {
                KeyCode::Char('j') | KeyCode::Down if n > 0 => {
                    st.select(Some((i + 1).min(n - 1)));
                    true
                }
                KeyCode::Char('k') | KeyCode::Up => {
                    st.select(Some(i.saturating_sub(1)));
                    true
                }
                KeyCode::Char('g') | KeyCode::Home => {
                    st.select(Some(0));
                    true
                }
                KeyCode::Char('G') | KeyCode::End if n > 0 => {
                    st.select(Some(n - 1));
                    true
                }
                KeyCode::PageDown if n > 0 => {
                    st.select(Some((i + 20).min(n - 1)));
                    true
                }
                KeyCode::PageUp => {
                    st.select(Some(i.saturating_sub(20)));
                    true
                }
                _ => false,
            };
            if moved {
                if app.pane == Pane::List {
                    app.load_slots();
                }
                return true;
            }
            // tabs from either pane
            let ti = TABS.iter().position(|t| *t == app.tab).unwrap_or(0);
            match k.code {
                KeyCode::Char(c @ '1'..='4') => {
                    app.tab = TABS[c as usize - '1' as usize];
                    app.detail.select(Some(0));
                    return true;
                }
                KeyCode::Right | KeyCode::Char('l') => {
                    app.tab = TABS[(ti + 1) % 4];
                    app.detail.select(Some(0));
                    return true;
                }
                KeyCode::Left | KeyCode::Char('h') if app.pane == Pane::Detail => {
                    app.tab = TABS[(ti + 3) % 4];
                    app.detail.select(Some(0));
                    return true;
                }
                _ => {}
            }
            let Some(w) = app.current().cloned() else {
                return !matches!(k.code, KeyCode::Char('q'));
            };
            match (app.pane, k.code) {
                (_, KeyCode::Char('q')) => return false,
                (_, KeyCode::Char('?')) => app.mode = Mode::Help,
                (_, KeyCode::Char('/')) => {
                    app.filter.clear();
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
                (_, KeyCode::Char('X')) => app.mode = Mode::ConfirmTrash,
                (Pane::List, KeyCode::Enter | KeyCode::Tab) => {
                    app.pane = Pane::Detail;
                    app.detail.select(Some(0));
                }
                (Pane::List, KeyCode::Esc) => app.filter.clear(),
                (Pane::Detail, KeyCode::Esc | KeyCode::Tab) => app.pane = Pane::List,
                (Pane::Detail, KeyCode::Char('m')) => app.reveal = !app.reveal,
                (Pane::Detail, KeyCode::Enter) => {
                    let i = app.detail.selected().unwrap_or(0);
                    match app.tab {
                        Tab::Keywords => {
                            if let Some(kw) = w.keywords.get(i) {
                                app.status = match alfred::search(&format!("{} ", kw.keyword)) {
                                    Ok(_) => format!("opened Alfred with '{}'", kw.keyword),
                                    Err(e) => format!("error: {e:#}"),
                                };
                            }
                        }
                        Tab::Triggers => {
                            if let Some(t) = w.triggers.get(i) {
                                app.mode = Mode::Prompt { ask: Ask::RunArg { trigger: t.id.clone() }, text: String::new(), recording: false };
                            }
                        }
                        Tab::Hotkeys => {
                            if let Some(s) = app.slots.get(i) {
                                app.mode = Mode::Prompt {
                                    ask: Ask::HotkeyKeys { slot: s.uid.clone() },
                                    text: s.keys.clone().unwrap_or_default(),
                                    recording: false,
                                };
                            }
                        }
                        Tab::Variables => {
                            if let Some(v) = w.vars.get(i) {
                                app.mode = Mode::Prompt {
                                    ask: Ask::VarValue { name: v.name.clone(), export: v.export },
                                    text: v.value.clone().unwrap_or_default(),
                                    recording: false,
                                };
                            }
                        }
                    }
                }
                (Pane::Detail, KeyCode::Char('x')) if app.tab == Tab::Hotkeys => {
                    if let Some(s) = app.slots.get(app.detail.selected().unwrap_or(0)).cloned() {
                        let r = hotkey::set(&w, Some(&s.uid), None, false)
                            .map(|was| format!("cleared {}", was.keys.unwrap_or_else(|| "—".into())));
                        done(app, r);
                    }
                }
                (Pane::Detail, KeyCode::Char('u')) if app.tab == Tab::Variables => {
                    if let Some(v) = w.vars.get(app.detail.selected().unwrap_or(0)) {
                        let name = v.name.clone();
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
        for tab in TABS {
            app.tab = tab;
            term.draw(|f| draw(f, &mut app)).unwrap();
        }
        let screen: String = term.backend().buffer().content().iter().map(|c| c.symbol()).collect();
        assert!(screen.contains("workflows") && screen.contains("Variables"));
        if std::env::var_os("ALF_SHOW").is_some() {
            app.tab = Tab::Hotkeys;
            app.pane = Pane::Detail;
            term.draw(|f| draw(f, &mut app)).unwrap();
            let b = term.backend().buffer();
            for y in 0..b.area.height {
                let line: String = (0..b.area.width).map(|x| b[(x, y)].symbol().to_string()).collect();
                println!("{line}");
            }
        }
    }
}
