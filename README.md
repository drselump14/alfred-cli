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

`WF` = bundle id, folder uid, name, or unique substring of any.
Secret-looking variable values (key/token/secret/pass…) masked unless `--reveal`.
