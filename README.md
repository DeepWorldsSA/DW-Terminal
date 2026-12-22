# DW Terminal

A simple, very fast terminal for [Claude Code](https://claude.com/claude-code), with a zen design.
Made for vibe coding: you run several Claude sessions side by side, you see at a glance which one
works, which one waits for you, and what is left to test.

![DW Terminal](docs/screenshot.png)

## Why

- **Instant.** It opens in about 300 ms, renders on the GPU (wgpu / DirectX 12) and draws text with
  DirectWrite. Only the session you open starts; the others wake up when you click them.
- **Made for Claude.** It reads what Claude Code prints and gives it a calm layout: code blocks and
  diffs in soft frames, your messages in cards, a clean prompt panel, clickable links and paths.
- **Zen.** Few borders, soft colors, slow breathing instead of blinking, no noise.

## Features

### Sessions
- A sidebar with one tab per session. Each tab has its own color. Double-click to rename.
- A second line under each name: folder, state and age (`BL\ETL · working 4 min`).
- The title strip shows the active session: color, name, folder and git branch.
- **New session** (`Ctrl+T`). Right-click it for the launcher: other folders, favorites, recents,
  and launch modes (new, continue, resume, plain shell).
- **Session restore.** On close, every tab is saved with its name, color, state and Claude
  conversation. On the next launch, the tabs come back and resume their conversation
  (`claude --resume`).

### Know where each task is
- A state icon left of each name: a spinner while Claude works, an amber `!` when it waits for you,
  a ✦ when a task is done.
- When a task finishes in a background tab, the tab lights up, then breathes slowly with a small ✦
  until you open it. The taskbar icon flashes.
- An optional chime when a task finishes and the window is in the background, or only when all
  tasks are done. It plays the Windows notification sound; to use your own, put a 16-bit PCM WAV at
  `%APPDATA%\DWTerminal\done.wav`.

### Organize the work
- Right-click a tab to mark it **To test**, **Done** or **Set aside**. Marked tabs move into groups
  below the active sessions.
- A green check on **To test** tabs marks them **Done** in one click.
- Done and set-aside sessions are paused: their Claude process is suspended and uses no CPU.

### Reading Claude
- Code blocks and `Update` diffs in framed panels with an accent bar.
- Your messages in soft cards; the prompt in a rounded panel.
- The mode line in compact chips on the left above the prompt: `⏵⏵ auto`, `← 1 agent`. Plan usage
  (5 h and week) as small gauges: yellow from 75 %, red from 90 %.
- Command suggestions (`/`) in a floating card, the selected command highlighted.
- Agent teams: the list of teammates in one card, with who works, who idles and the token count.
- URLs and file paths (`C:\...\report.html`, `src/main.rs:120`) open on click, even when they wrap.
- Inline code (`BL.Test.Sum`) is selected and copied in one click.
- Artifact links show as chips.
- Tables as soft cards with a header and striped rows; box drawings as clean vector lines.
- Selection menus as cards: number badges, the selected option on a pill, drawn checkboxes.

### Built-in viewer
- A click on an artifact chip or a local `.html` path opens it in a panel right of the terminal.
- The header has back, reload, open in the browser and close; drag the left edge to resize.
- `Ctrl+click` in the page, or on its chip, shows it full screen. `Esc` or `Ctrl+click` goes back to the panel.
- `Ctrl+Shift+A` shows or hides the panel. Sign in to claude.ai once in the panel: the sign-in stays.
- Turn it off in **Settings → Open artifacts in the built-in viewer** to use the browser.

### Live view and remote control
- With the sync on, a session that runs on another PC shows **live**: open its tab, and the screen
  follows the other PC. The server relays sealed screens; it cannot read them.
- **Read only** by default. Click **Ask for control by mail** on the chip: a code goes to the address
  of the account (the server admin sets it with `dw-sync email`). Type the code in the tab, press
  Enter: this PC may type in the sessions of the others for 24 hours. Click the chip to give it back.
- The PC that runs the session shows who watches it in the sidebar. It takes keys from the other PCs
  only when **Settings → Other PCs may type here** is on: off by default, and set on each PC.

### Comfort
- `Ctrl+C`, `Ctrl+V`, `Ctrl+X`. Paste images and files.
- Drop files on the window to type their paths.
- Smooth scrolling, color transitions between sessions, animated backdrop: each can be turned off.
- 5 themes (Ember, Abyss, Grove, Graphite, Paper), font size, ClearType option for LCD screens.

## Install

1. Install [Claude Code](https://docs.claude.com/en/docs/claude-code/setup) so that `claude` runs in
   a terminal.
2. Download `DW-Terminal-Setup.exe` from the [latest release](../../releases/latest) (Windows 10/11,
   x64) and run it.
3. Open **DW Terminal** from the Start menu or the desktop. It opens a Claude session in the folder set
   in **Settings → Claude folder** (your user folder by default).

The setup installs for your user account only, without administrator rights, in
`%LOCALAPPDATA%\Programs\DW Terminal`. It adds a Start menu shortcut, a desktop shortcut and an
entry in **Settings → Apps** to uninstall. To update, run a newer setup: it replaces the program and
keeps your sessions. Uninstalling keeps your settings and sessions in `%APPDATA%\DWTerminal`.
`DW-Terminal-Setup.exe /S` installs without dialogs.

**Portable:** download `dw-terminal.exe` instead and run it from any folder.

`dw-terminal.exe <program> [args]` runs another program instead of Claude, for example
`dw-terminal.exe pwsh`.

### macOS (experimental)

The macOS build is new and still being tested on real Macs: expect rough edges.

1. Install [Claude Code](https://docs.claude.com/en/docs/claude-code/setup) so that `claude` runs in
   a terminal.
2. Download `DW-Terminal-macOS.zip` from the [latest release](../../releases/latest) (macOS 11 or
   later, Apple silicon and Intel), unzip it and move **DW Terminal** to **Applications**.
3. The app is not notarized. Before the first open, remove the quarantine in a terminal:
   `xattr -dr com.apple.quarantine "/Applications/DW Terminal.app"`.

On macOS, `Cmd` replaces `Ctrl` in the shortcuts below (`Cmd+T`, `Cmd+C`, `Cmd+V`, `Cmd+Shift+1`…), and
`Cmd+1` … `Cmd+9` open a session. `Ctrl+C` always reaches the program. Settings and sessions are in
`~/Library/Application Support/DWTerminal`. The app only reports a new version: download it again to
update. Not yet on macOS: ClearType, the built-in viewer for local `.html` files (they open in the
browser), and the plan usage chip when Claude keeps its token in the Keychain.

## Updates

The installed version checks GitHub for a new release 20 seconds after start, then every 6 hours.
When one exists, it downloads and installs it in the background, then shows **Restart to update** in
the title bar. Your sessions come back after the restart. A portable copy only shows that a new
version is available. Turn it off in **Settings → Automatic updates**.

## Shortcuts

| Keys | Action |
| --- | --- |
| `Ctrl+T` | New session |
| `Ctrl+C` | Copy the selection (does nothing in a Claude session when nothing is selected) |
| `Ctrl+Shift+A` | Show or hide the built-in viewer |
| `Ctrl+click` on an artifact | Full screen; `Esc` goes back |
| `Ctrl+V` | Paste text, images or files |
| `Ctrl+X` | Copy the selection, like `Ctrl+C` |
| Select with the mouse | Copies the selection |
| Right-click in the terminal | Paste |
| Double-click a tab | Rename it |
| Right-click a tab | To test, Done, Set aside |
| Right-click **New session** | Launcher |
| `Ctrl+Shift+1` … `Ctrl+Shift+9` | Run the action of that tile (shortcut shown on the tile) |
| Right-click an action tile | Edit the action |

## Settings and data

Settings and saved sessions are plain text files in `%APPDATA%\DWTerminal`:
`config.txt` and `sessions.txt`. Nothing leaves your computer, unless you sign in to a sync server.

## Build from source

Requires Rust 1.85 or later.

```
cargo build --release
cargo build --release --manifest-path installer/Cargo.toml
```

On macOS, `sh macos/bundle.sh` builds `target/DW Terminal.app` (universal) and
`dist/DW-Terminal-macOS.zip`.

The program is `target\release\dw-terminal.exe`. The setup is
`installer\target\release\dw-terminal-setup.exe`: it embeds the program built by the first command
(set `DW_TERMINAL_EXE` to embed another build).

## License

MIT. See [LICENSE](LICENSE).
