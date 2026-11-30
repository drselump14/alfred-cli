# alf

Rust CLI to run, list and manage Alfred workflows. Reads workflow `info.plist`
files from the active preferences folder (sync folder aware, override with
`ALFRED_PREFS`) and talks to Alfred via its AppleScript dictionary.

```sh
cargo build --release && cp target/release/alf ~/.local/bin/
alf completions zsh > ~/.zfunc/_alf
```

## Commands

| Command | What |
|---|---|
| `alf ls [FILTER] [--enabled\|--disabled] [--json]` | list workflows |
| `alf show WF [--reveal] [--json]` | keywords, hotkeys, external triggers, variables |
| `alf triggers [WF] [-a]` | external triggers runnable via `alf run` |
| `alf kw [WF] [-a]` | keywords across workflows |
| `alf run TRIGGER [ARG\|-] [-w WF]` | run external trigger (`WF/TRIGGER` also works; `-` = stdin) |
| `alf search QUERY` / `alf action ITEMS --type` / `alf browse PATH` | drive Alfred UI |
| `alf enable WF` / `alf disable WF` / `alf reload WF` | manage state |
| `alf reveal WF [--config\|--details]` | open in Alfred Preferences |
| `alf path [WF]` / `alf open WF [--edit]` | workflow folder |
| `alf var ls\|get\|set\|unset WF ...` | env vars / user configuration |
| `alf install FILE.alfredworkflow` / `alf remove WF` | install / move to Trash |
| `alf theme NAME` | switch theme |
| `alf hotkey ls [WF] [--all] [--json]` / `alf hotkey set WF KEYS [--slot S] [-n]` / `alf hotkey clear WF` | workflow hotkeys (`ctrl+cmd+c`, `hyper+k`, …) |
| `alf updates [--all] [--json]` | workflows with a newer version in the Alfred Gallery |
| `alf update WF… \| --all [--no-wait]` | download the latest gallery versions, then open Alfred's update dialog for each, one at a time (Enter for the next); ends with which ones updated |
| `alf tui` | everything above in a terminal UI |

`WF` = bundle id, folder uid, name, or unique substring of any.
Secret-looking variable values (key/token/secret/pass…) masked unless `--reveal`.

## TUI

`alf tui`: workflows on the left (`/` filters by name, bundle id or keyword; `space` enables/disables; `R` reload, `v` reveal in Alfred, `o` open folder, `X` move to Trash after asking). `l`/`Enter` opens the details: one list with a section per kind, empty ones left out (`j`/`k` move, `J`/`K` jump sections, `1`-`5` jump to Info · Keywords · Triggers · Hotkeys · Variables, `h`/`Esc` back). The border shows the workflow's name and state on top, its gallery status at the bottom. `Enter` acts on the selected item:

- **Info**: edit name, description, bundle id, version, author, website
- **Keywords**: edit the keyword; `s` opens Alfred with it (keywords built from a variable are edited in Variables)
- **Triggers**: run with an optional argument; `e` renames the id
- **Hotkeys**: set the key (type it, or `Ctrl-R` to record a press in terminals with the kitty keyboard protocol); `x` clears; unassigned slots fold into "+ N empty slots" (`z` shows them)
- **Variables**: edit; `u` unsets (configuration falls back to its default); `m` shows masked secrets

Edit boxes: `←→` `Home` `End`, `⌥←→` by word, `Ctrl-A/E`, `Ctrl-U/K` kill to start/end, `Ctrl-W` kill word, `Esc` cancels. Renaming a bundle id or trigger id breaks whatever still uses the old one (skhd `alf run -w`, scripts); the TUI says so.

Updates: `⬆ <version>` marks workflows with a newer version in the Alfred Gallery (from the index Alfred keeps and refreshes itself; its age is in the header). `u` shows only those, `U` downloads the latest version and opens Alfred's own update dialog, `A` does that for all of them one by one (the TUI steps aside meanwhile), `p` opens the gallery page.

Actions go through the same code as the commands above.
