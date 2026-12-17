# CodeShellManager

[![CI](https://github.com/umage-ai/CodeShellManager/actions/workflows/ci.yml/badge.svg)](https://github.com/umage-ai/CodeShellManager/actions/workflows/ci.yml)
[![Latest Release](https://img.shields.io/github/v/release/umage-ai/CodeShellManager?label=download&cacheSeconds=3600)](https://github.com/umage-ai/CodeShellManager/releases/latest)
[![winget](https://img.shields.io/winget/v/UmageAI.CodeShellManager?label=winget)](https://winstall.app/apps/UmageAI.CodeShellManager)
[![Chocolatey](https://img.shields.io/chocolatey/v/codeshellmanager?label=chocolatey)](https://community.chocolatey.org/packages/codeshellmanager)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](LICENSE)

> **🌐 [umage.ai/products/code-shell-manager](https://umage.ai/products/code-shell-manager/)**: product page, screenshots and news

A desktop app for running **many AI coding agents side by side**: Claude Code, Codex, Gemini CLI,
GitHub Copilot, or any CLI tool, each in a real terminal, with one place that tells you which of
them needs you.

Native and GPU-rendered (Rust, egui + wgpu), on Windows, macOS and Linux. Drive it from its own window, from the
`csm` command line, or let your agents drive it over MCP.

[![Watch the demo on YouTube (1 min 23 s): CodeShellManager with several agent sessions side by side](docs/media/demo-thumbnail.png)](https://youtu.be/ScdK6EKwQP8)

[Watch the demo on YouTube](https://youtu.be/ScdK6EKwQP8) (or [download the MP4](docs/media/codeshellmanager-2-demo.mp4)).

**Install:** Windows `winget install UmageAI.CodeShellManager` · macOS
`brew install --cask umage-ai/tap/codeshellmanager` · Linux: [AppImage, .deb, .rpm and an apt
repository](docs/install-linux.md) · [all options](#installation)

> **New in 2.0:** a ground-up rewrite, now on Windows, macOS and Linux, with the Needs you inbox,
> the Board, remote access from your laptop, the `csm` CLI and MCP server, and much more.
> **[See what's new in 2.0 →](docs/whats-new.md)**
>
> **Upgrading from 0.x?** Your sessions come across on the first start: see
> [Upgrading from 0.x](#whats-new-in-20-upgrading-from-0x) and [docs/upgrading.md](docs/upgrading.md).

---

## Why CodeShellManager

Most multi-agent tools are task orchestrators: a chat UI around one vendor's agent, a handful of
parallel tasks, a diff to review. CodeShellManager is built for a different job. It hosts **many
long-lived agent sessions as real terminals**, and helps you keep track of all of them.

- **The real CLI, nothing lost.** Each session is the actual `claude` (or `codex`, `gemini`,
  `copilot`, `pwsh`…) running in a real pseudo-terminal, through your own PowerShell profile.
  Hooks, plugins, slash commands, status lines and profile functions work as they do in Windows
  Terminal.
- **One answer to "who needs me?"** Every session has one status (Starting, Working, Needs
  you, Done, Idle, Asleep, Exited, Error or Reconnecting), shown the same way in the sidebar,
  the pane header, the palette and the tray. The **Needs you** inbox lists the sessions waiting for an answer, oldest first; `Ctrl+J`
  jumps to the next one.
- **Search everything every session printed.** All output is indexed to SQLite FTS5. Find the
  session that printed that error, URL or decision, even after it was closed, and reopen it from
  the result. (A closed session's output is kept for 30 days, and the index stays under 1 GB by
  default; Settings › General › Storage.)
- **Built for fleets.** Groups with their own layout, sleep and wake to park projects without
  closing them, bulk restart, an Overview of every live session, and a Board that shows what each
  agent and its subagents are doing.
- **Your agents can use it too.** Every action in the app is a tool, so `csm` (the CLI) and
  `csm mcp` (an MCP server) can do anything the UI can. Anything risky waits for your OK on a
  consent card.
- **Your office, from your laptop.** Pair a laptop with the CodeShellManager on your office machine
  and work its sessions in a remote window, over your VPN or through a relay. A phone app is coming.
- **Local, SSH and WSL** sessions side by side. Install with winget or Chocolatey; no account; MIT.

## How it compares

A condensed view. Competitor columns as of December 2026. See
[docs/comparison.md](docs/comparison.md) for the full matrix, more tools and sources.

✅ has it · ◐ partial · 🔜 coming · ❌ doesn't · ? unconfirmed

| | **CodeShellManager** | Claude Code Desktop | Herdr | Orca | Nimbalyst | T3 Code | Emdash |
|---|---|---|---|---|---|---|---|
| Platforms | Win · Mac · Linux | Win · Mac · Linux beta | Win · Mac (Apple silicon) · Linux | Win · Mac · Linux | Win · Mac · Linux | Win · Mac · Linux | Win · Mac · Linux |
| Real terminal per session | ✅ | ❌ chat UI | ✅ | ✅ | ❌ | ❌ chat threads | ✅ |
| Any CLI agent or shell | ✅ | ❌ Claude only | ✅ | ✅ | ◐ | ◐ | ◐ |
| Full-text search across all output | ✅ incl. closed sessions | ❌ | ◐ one terminal | ◐ session history | ◐ sessions | ? | ? |
| Notes per project | ✅ | ❌ | ❌ | ❌ | ✅ | ? | ? |
| Sleep a session, keep its slot | ✅ | ◐ archive | ❌ | ✅ | ❌ | ? | ? |
| Waiting / approval detection | ✅ inbox + tray | ◐ on finish | ✅ | ✅ | ✅ | ◐ | ◐ |
| Task board across agents | ✅ with subagents | ? | ❌ | ◐ | ✅ | ? | ◐ |
| Per-session run commands | ✅ | ◐ preview servers | ◐ | ◐ | ❌ | ? | ? |
| Agents and scripts drive the app (CLI / MCP) | ✅ both, with consent cards | ◐ built-in tools | ◐ CLI, no MCP | ◐ CLI, no MCP | ◐ | ✅ | ? |
| Agents start and message other agents | ✅ over MCP, each step asks you | ◐ | ✅ | ✅ | ◐ | ✅ | ? |
| SSH sessions | ✅ | ✅ | ✅ | ✅ | ? | ? | ✅ |
| WSL sessions | ✅ | ◐ limited | ✅ | ✅ | ◐ | ◐ | ? |
| Another machine's sessions in your window | ✅ over VPN; relay 🔜 | ✅ | ✅ | ✅ | ? | ✅ | ✅ |
| Add-on / plugin system | ✅ packs and add-on programs | ✅ | ✅ | ✅ | ✅ | ? | ? |
| Phone app | 🔜 with the relay | ✅ | ✅ | ✅ | ✅ iOS | ✅ | ❌ |
| Agents survive quitting the app | ❌ tray only | ✅ cloud | ✅ herdr-core | ✅ daemon | ? | ◐ | ? |
| Git worktrees | ◐ one click | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| Diff / review view | ◐ Review add-on | ✅ | ✅ | ✅ | ✅ | ✅ | ✅ |
| Licence | MIT | Proprietary | Apache-2.0 | MIT | MIT | MIT | Apache-2.0 |

Spotted something out of date? Competitors move fast.
[Open an issue](https://github.com/umage-ai/CodeShellManager/issues) and we'll correct it.

## Feature tour

### Layouts, per group

Each group remembers its own layout. Switch from the bar above the panes:

| Layout | What it shows |
|---|---|
| **Focus** | One session; the sidebar is the switcher. |
| **Side by side** | Up to four sessions, tiled automatically (the default). |
| **Overview** | Every live session as a grid of live mini-terminals; click one to focus it. |
| **Board** | Agents and tasks in columns (see below). |
| **Grid** | Fixed presets (1, 2, 4×1, 6×1, 2×2, 3×2, 6×2, 3×3) or your own columns × rows, up to 8×8. |
| **Free** | Free-hand tiling: starts with every session tiled; drag the dividers to resize, drop a pane on another pane's edge to split it, float a pane over the canvas, or tear it off into its own window. |

**One order everywhere.** The panes show the session list's order in every layout: the first
sessions of the list are the panes, left to right and top to bottom. To change the order, drag a
row in the sidebar, drag a pane by its header onto another pane (they swap), or use **Move left /
right / up / down** in the pane's Actions menu (Ctrl+Alt+Shift+Arrow). Each changes the one order,
so the list and every layout follow. Nothing rearranges by itself: clicking a session the panes
don't show puts it in the pane you focused last, and every other pane stays where it is. To choose
the pane, drag the session's row from the sidebar onto it (Side by side and Grid). Free starts in list
order and from then on keeps its own arrangement: a swap or a divider drag there changes only Free.

A whole group can also move into its own window (for example a client's sessions on the second
monitor), with its own layout; closing that window docks it back.

![Overview: every live session as a live mini-terminal](docs/screens/04-overview.png)

### The sidebar and the Needs you inbox

- Compact rows: accent colour, name, branch, status and, for Claude sessions, how full the context
  window is. Worktrees nest under their repository.
- Three group views: a **rail** of group tabs (one group at a time, `Ctrl+1…9`), **headers**
  (every group in one collapsible list) or **flat**.
- Multi-select with Ctrl- and Shift-click, then sleep, wake, restart, close or move them together.
  Sort by name, folder, last active, branch, changes or repository.
- Drag to reorder, or onto another group to move a session there.
- The **Needs you** inbox sits on top: approvals and questions, oldest first, then finished or
  failed sessions you haven't looked at. Hide it if you like; `Ctrl+J` keeps working.

### The inspector

One panel on the right (`Ctrl+I`), with tabs for the focused session:

| Tab | What it does |
|---|---|
| **Notes** | A notepad per project folder, saved as you type and searchable. |
| **Docs** | The project's `CLAUDE.md`, `AGENTS.md`, `README.md` and friends, rendered as Markdown and refreshed when they change. |
| **Runs** | The session's run commands (see below). |
| **Git** | Branch, ahead/behind and changed files; Fetch, fast-forward Pull, Switch branch; worktrees. Read-mostly on purpose: no commit, push or merge, and nothing is ever typed into the terminal. |
| **Session** | Folder, command, connection and look; edit them here. |
| **Usage** | For Claude sessions: context fill, API-equivalent cost (today, total, subagents), cache hits and compactions. Part of the opt-in **Claude usage** add-on (below). |

### Claude usage (opt-in)

**Claude usage** is a built-in add-on, off until you turn it on in **Settings → Add-ons**. It reads
Claude Code's own transcripts on this machine for tokens and API-equivalent cost (what the tokens
would cost at API list prices, not what a subscription bills): the inspector's Usage tab, a usage
dashboard (ranges, per day, per session, project and model, cache hit rate and cache-miss cost),
cost on the sidebar chips and in Settings → Usage, and the `usage_*` tools. With **Read past Claude
history** on (the default once it is on; Settings → Usage) it also imports every past transcript,
not only the sessions the app runs; turn it off to count only those, and **Forget imported
history** to delete what it imported. A `--clean` run never reads the history. Without the add-on
the sidebar still shows each Claude session's context fill, and subagents and Remote Control work
as before. Numbers only; nothing leaves the machine.

![The inspector's Docs tab showing a project's CLAUDE.md](docs/screens/20-inspector-docs.png)

### Run commands beside the agent

Each session has a list of run commands (Test, Build, Dev…). `F5` runs the default one (or shows it,
if it is already running), `Shift+F5` stops it, `Ctrl+Shift+F5` restarts it, and the output streams into the Runs tab without touching the agent's
terminal; one click copies it for the agent. New sessions get commands from their folder: one per
`package.json` script for Node projects, or the usual ones for .NET, Cargo, Python and Make. A run
can open a URL when it succeeds, or, for a local dev server, as soon as it starts listening.

![The Runs tab: a dev server running, a test run passed, a build failed](docs/screens/06-inspector-runs.png)

### The Board and subagents

The **Board** layout puts the group's agents and tasks in columns: Backlog, Working, Needs you,
Review, Idle, Done. Write a task, drag it onto an agent, confirm the exact prompt, and it is pasted
into that session; accept or reopen it when it comes back for review. Under each Claude session's
card you see the subagents and workflow runs it has started, with model, tokens and cost. Agents
can read and update their own tasks over MCP.

![The Board with a Claude session's subagents listed under its card](docs/screens/19-board-subagents.png)

### New session in a keystroke

`Ctrl+T` opens the New session dialog: type a folder name (up to seven recent folders and git
repositories are listed), press Enter, and Claude starts there. Pick another command (a shell, a
preset, an add-on profile) from the chips underneath, and a profile and group if you want them.
A **This PC / SSH / WSL** selector chooses where it runs: SSH uses your own `ssh` and its config,
WSL one of your distributions. **Start and keep open** (`Ctrl+Enter`) starts one and leaves the
dialog up for the next. `Alt+1…9` switch tabs, `Alt+R` cycles the location, `Alt+G` picks the
group, and Tab moves through every control. Add-ons can add tabs with a form of their own, such as
**New agent**.

![The New session dialog with the This PC / SSH / WSL selector](docs/screens/08-new-session.png)

### Command palette and search

`Ctrl+K` lists every command and every session, live or asleep. `Ctrl+F` searches everything any
session printed, and your notes.

![The command palette](docs/screens/07-palette.png)

### Agents and scripts can drive it: CLI and MCP

Every action in CodeShellManager is a registered tool, the same one the button calls. So:

```powershell
csm session-list                 # every tool is a csm subcommand; csm tools lists them
csm session-new --folder C:\src\app --command claude
csm mcp                          # the same tools as an MCP server, on stdio
csm setup                        # add csm mcp to Claude Code, Claude Desktop, Codex and Cursor
csm doctor                       # check the install and print the fix for anything wrong
```

Register it with Claude Code by hand with `claude mcp add codeshell -- csm mcp`, or switch on
**Settings → MCP → Offer CodeShellManager's tools to Claude sessions** for the sessions the app
starts. MCP clients see a small core set of tools and turn on more (groups, layout, runs, git,
notes, search, tasks, add-ons) when they need them.

The global flags (`--start`, `--instance`), the built-in commands and the exit codes are in [docs/cli.md](docs/cli.md).

**Consent cards.** A tool that types into a session, reads its output, starts a process, writes
files, may discard data or enables an add-on does not run for an MCP client until you answer a card
in the app: *Allow once*, *Always for this client in this project* or *Don't allow*. The card names
the client, the session it runs in and the sessions it acts on (kind, host, folder, short id), the
tool and its parameters. "Always" holds only in the project it was given in, and is never offered
for enabling an add-on. Grants are listed and revocable in Settings → MCP. An agent can never type into its own session, and a session that is mid-turn is not interrupted unless the
caller asks for it explicitly. The full catalogue is in [docs/tools.md](docs/tools.md).

### Add-ons

Add-ons extend the app: launch profiles for other agents (with status rules), run templates,
slash-command presets and palette commands, or a separate program that adds its own tools and
screens. Nothing runs until you enable it, and enabling shows what the add-on adds and asks.
Claude usage is built in and listed there too. **Settings → Add-ons → Install samples** adds the ones that ship with the app: Codex CLI, Gemini
CLI, OpenCode, GitHub Copilot CLI, Review (changed files, diffs and line comments that agents answer), Session summary, Themes
and Fun themes.
Themes come from add-on packs too: a pack lists colours (no code) and Settings → Appearance picks
the dark and the light theme. A theme can also style the window (`[theme.style]`: corners, bevelled
borders, title bar colours, and UI and terminal fonts the pack ships); **Fun themes** has Emacs,
Windows 98 and Blossom.
Write your own: [docs/build-an-addon.md](docs/build-an-addon.md) is a step-by-step guide, and
[docs/addons.md](docs/addons.md) the reference.

### Remote access

Show an office CodeShellManager's sessions on another machine: **Settings → Remote access** turns
it on and pairs a device, over a private network (WireGuard, Tailscale) or through a relay when
there is no VPN. The remote window types into the sessions and answers their consent cards;
`csm attach` shows one session in a terminal and types into it. Off until you switch it on, and
only the person at the app can. Each paired device has a level (Full, Operator or Viewer) and may
be trusted or not; an untrusted device needs your OK on the office for a tool call that types
into a session or starts a program (keystrokes in a remote window never ask). See
[docs/remote-access.md](docs/remote-access.md). The app connects to a relay, but the relay server itself (`csm-relay`, which you host) and the phone app are not released yet; both are coming. Until then they
live in the separate, private `umage-ai/csm-relay` repository.

### And more

- **Sleep and wake.** Park a session: its process stops, it stays in the sidebar with its notes,
  and Claude resumes the conversation when you wake it.
- **Restore on start.** Sessions come back when the app starts, Claude ones with `--resume`,
  launched in a stagger so Claude's shared config isn't corrupted (2 s apart by default: a waiting
  session says "Starting in 12 s", and the title bar counts the ones that have started).
- **Remote Control comes back.** A Claude session that had Remote Control on (continue it from
  claude.ai or the Claude app) gets it back with `--remote-control` when it is restored, woken or
  restarted. Turning it off in the session is remembered. Sessions from older versions are
  checked once against the end of their transcript. Settings → MCP → Claude sessions, "Turn Remote Control
  back on when a session resumes" (on by default).
- **Close warning.** Closing a busy session, or the app, lists what's still working and asks first;
  `Ctrl+Shift+T` reopens what you closed. Quitting closes Claude sessions four at a time (Settings
  → General) and keeps a safety copy of `~/.claude.json`: [docs/quit.md](docs/quit.md).
- **Keyboard control.** Everything works without the mouse: `F6` moves between regions,
  `Ctrl+Alt+Arrow` between panes, `F10` opens the main menu, `Shift+F10` a context menu, and every
  key is rebindable. See [docs/keyboard.md](docs/keyboard.md).
- **Recent sessions.** `Ctrl+Shift+E` lists the sessions you used last.
- **Send to all.** Paste the same prompt into every live session of a group.
- **Open with…** VS Code (and Insiders), Cursor, Windsurf, VSCodium, Visual Studio, JetBrains IDEs,
  Zed, Sublime Text and Notepad++ are detected; open a session's folder in one, or in Explorer.
- **Windows Terminal profiles** (opt-in): stamp a profile's colours, font size, cursor and padding
  onto a session.
- **Shell integration.** Programs can set a session's accent colour, branch and title with
  [OSC 9001](docs/shell-integration.md), and report working, waiting and done with the OSC 7501
  Program Status Protocol (Claude Code does this out of the box).
- **Backup.** Export your whole setup to a `.csm` file and import it on another machine.
- **Tray and notifications.** A tray icon with the Needs you count, system notifications, and the
  option to keep running in the tray when the window closes. A restored session stays quiet until
  you have looked at it.
- **Start at sign-in.** Settings → General → Start-up starts the app when you sign in (Windows,
  macOS, Linux), optionally minimized or hidden in the tray, with your sessions restored.
- **Drop files** on a pane to paste their paths, quoted for the session's shell.
- **Copy from Claude, cleanly.** "Copy last reply" (`Ctrl+Shift+C`) and "Copy reply…" in a Claude
  pane's menu copy a reply or one of its code blocks exactly as Claude wrote it, from the transcript;
  a selection copied from a Claude pane loses Claude's markers and wrapping (`Ctrl+Alt+C` copies it
  as shown).
- **Themes and zoom.** Catppuccin Latte and Mocha, more from theme add-ons, and interface zoom.
  The terminal font is any installed font (Settings → Appearance → Terminal) or the built-in
  JetBrains Mono, whose `0` has a slash so it never reads as `8` (Slashed zero sets it for any font).
- **SSH and localhost links.** A Ctrl+click on a `localhost` link in an SSH session opens it
  through the session's port forward, or offers to make one: [docs/ssh-ports.md](docs/ssh-ports.md).
- **Crash reports.** If the app crashes it leaves a report in `%AppData%\CodeShellManager2\logs\`,
  says so on the next start, and `csm doctor` lists it, ready to attach to a bug report.

## Requirements

- Windows 10 version 1903 or later, or Windows 11 (x64)
- macOS 11 or later (Apple silicon or Intel), or Linux with glibc 2.35 or later (x86_64 or aarch64):
  see [macOS and Linux](#macos-and-linux)

No WebView2 or .NET runtime is needed any more.

## Installation

### winget (recommended)

```powershell
winget install UmageAI.CodeShellManager
```

Update with `winget upgrade UmageAI.CodeShellManager` (or `winget upgrade --all`).

### Chocolatey

```powershell
choco install codeshellmanager
```

Update with `choco upgrade codeshellmanager` (or `choco upgrade all`).

### Download from Releases

1. Go to [**Releases**](https://github.com/umage-ai/CodeShellManager/releases/latest)
2. Download either:
   - `CodeShellManager-x.y.z-Setup.msi`: the installer (Start menu shortcut, uninstall from Apps &
     Features)
   - `CodeShellManager-x.y.z-win-x64.zip`: portable; extract and run `codeshell.exe`

The installer puts the app in `C:\Program Files\umage.ai\CodeShellManager`. That is a clean break
from 0.x, which lived under `C:\Program Files\umage\`: the upgrade removes the old folder, so
**taskbar pins to the old app need re-pinning**. Release builds are code-signed.
If something looks wrong afterwards, `csm doctor` reports the install (its channel and which apps
are published), and agent registrations that `csm setup` wrote and that still name the old folder
are repaired when the app starts. The whole upgrade from 0.x, and the way back, is in
[docs/upgrading.md](docs/upgrading.md).

Both include `csm.exe`, the command line and MCP server. How releases are built and published:
[docs/release.md](docs/release.md) and [docs/distribution.md](docs/distribution.md).

### macOS and Linux

Each release also has a macOS disk image (universal, macOS 11 or later) and Linux packages
(AppImage, `.deb`, `.rpm` and a tarball, for x86_64 and aarch64). Final releases are also on
Homebrew (`brew install --cask umage-ai/tap/codeshellmanager`), an apt repository for Debian and
Ubuntu; npm (`npm install -g codeshellmanager`) and the AUR (`codeshellmanager-bin`) follow
later. Step by step: [Linux](docs/install-linux.md),
[macOS](docs/install-macos.md).

### Build from source

Requires Rust 1.97 or newer and, on Windows, PowerShell 7.

```powershell
git clone https://github.com/umage-ai/CodeShellManager.git
cd CodeShellManager
pwsh scripts/get-conpty.ps1        # once: the bundled ConPTY, signature-checked, into .conpty/
cargo run --release -p codeshell
```

See [CONTRIBUTING](.github/CONTRIBUTING.md) for the tests and checks.

### Command-line flags

| Flag | Effect |
|---|---|
| `--clean` | Start with no sessions and save nothing for the run. Your real state is left alone. |
| `--config-dir <dir>` | Keep `state.json` and the rest in `<dir>`. The `CSM_CONFIG_DIR` environment variable does the same. |
| `--open-folder <dir>` | Open the New session dialog with `<dir>` filled in (what Explorer's right-click *Open in CodeShellManager* runs). A running app shows its window with the dialog; otherwise the app starts and shows it. Nothing starts until you confirm in the dialog. Only an absolute folder that exists is accepted: relative, shell (`shell:`, `::{...}`), device (`\\?\`) and non-existent paths are refused with a message. |
| `--latte` | Start in the light theme (Catppuccin Latte). |
| `--font <file>` | Terminal font file for this run (wins over Settings). |
| `--font-size <pt>` | Terminal font size for this run (default 12). |
| `--inbox` | Use Windows' own ConPTY instead of the bundled one. |
| `--remote <host-id>` | Open a remote window onto a paired office ([docs/remote-access.md](docs/remote-access.md)). |
| `--autostart` | Set by the sign-in entry; the window opens as *Start minimized* says. |

`codeshell --help` lists every flag, including the `--demo` ones used for screenshots.

A file named `portable` next to `codeshell.exe` keeps all data in a `data` folder beside it.

### Explorer right-click entry

The installer adds *Open in CodeShellManager* (*Open in CodeShellManager (Beta)* for the beta) to
Explorer's right-click menu on folders, on the empty space inside an open folder, and on drives.
It runs `codeshell.exe --open-folder "<folder>"`. Windows 11 shows it under *Show more options*
(the classic menu). Hide it for your user in Settings › General › *Show 'Open in CodeShellManager' in
Explorer's right-click menu*, or with the tool `app_explorer_menu_set`; a copy that was not installed
with the installer (the portable zip) has no entry. The registry keys are listed in
[docs/release.md](docs/release.md).

## Keyboard shortcuts

`F1` (or `Ctrl+/`, or `?`) shows the full list in the app. Every key can be changed in
Settings › Keyboard; [docs/keyboard.md](docs/keyboard.md) has the whole list and the rules.

| Key | Action |
|---|---|
| `Ctrl+T` | New session |
| `Ctrl+Shift+T` | Reopen the last closed session |
| `Ctrl+Alt+T` | Duplicate the active session |
| `Ctrl+W` | Close the active session (or put it to sleep: Settings) |
| `Ctrl+K` | Command palette |
| `Ctrl+F` | Search all output and notes |
| `Ctrl+J` | Next session that needs you |
| `Ctrl+Shift+E` | Recent sessions |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous session |
| `Ctrl+1…9` | Rail tabs (1 is All) |
| `Ctrl+I` | Show or hide the inspector |
| `Ctrl+Shift+N` | Notes |
| `Ctrl+Shift+R` | Restart the active session |
| `Ctrl+.` | The active pane's menu |
| `Ctrl+Shift+C` | Copy Claude's last reply (in a Claude pane, nothing selected) |
| `F2` | Rename the active session |
| `F5` / `Shift+F5` / `Ctrl+Shift+F5` | Run (shows it if running) / stop / restart (asks first) the default run command |
| `F10` | Main menu: every action, by area |
| `F6` / `Shift+F6` | Next / previous keyboard region |
| `Ctrl+Alt+Arrows` | Focus the pane in that direction |
| `Ctrl+,` | Settings |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom in / out / reset |

## What's new in 2.0 (upgrading from 0.x)

CodeShellManager 2.0.0 replaces the WPF app (versions 0.x, the last being 0.11). It is a
ground-up rewrite in Rust with a native, GPU-rendered terminal instead of WebView2 and xterm.js,
and a redesigned UI. winget and Chocolatey upgrade it like any other release.
[docs/whats-new.md](docs/whats-new.md) shows the highlights with pictures, and [CHANGELOG.md](CHANGELOG.md) has the full list.

**Upgrading** is covered step by step in [docs/upgrading.md](docs/upgrading.md), including how
to go back to 0.11. In short:

- On its first start 2.0 imports your 0.x sessions and groups (**asleep**: nothing starts until
  you wake one), your notes, and the settings that mean the same in 2.0. A card asks before it
  adds 0.x's Open with editors.
- 2.0 keeps its data in `%AppData%\CodeShellManager2` and never writes to the old app's
  (`%AppData%\CodeShellManager`), so the old data stays as it was.
- The app moves to `C:\Program Files\umage.ai\CodeShellManager`. Start menu and desktop shortcuts
  are replaced; **taskbar pins need re-pinning**.

**What changed:**
- One status per session and a **Needs you** inbox, instead of dots, badges and a counter.
- Layouts belong to groups: **Focus, Side by side, Overview, Board, Grid and Free** replace the
  fixed 1–18 pane presets (which live on as Grid).
- One **inspector** panel (Notes, Docs, Runs, Git, Session, Usage) replaces the three drawers.
- A slim pane header with one Actions menu, and a command palette (`Ctrl+K`) for everything else.
- New: the Board, subagents, Claude usage and cost, the Docs tab, add-ons, the `csm` CLI and the
  MCP server with consent cards, floating and torn-off panes, remote access from another
  CodeShellManager, full keyboard control with rebindable keys, *Open in CodeShellManager* in
  Explorer, and a light theme.
- The old search history (`output.db`) is not imported: 2.0 starts a new index.
- A crash leaves a report in `%AppData%\CodeShellManager2\logs\`, and the next start says so.

## FAQ

**Does it change my `claude` command or config?** Not unless you ask. Offering the MCP tools to
Claude sessions is off by default, and `csm setup` shows the exact change first with `--dry-run`,
keeps comments, makes a backup, and `csm uninstall` removes only what it added.

**Which agents does it work with?** Any CLI. Claude Code gets the most (resume, status reporting,
usage, subagents). Codex CLI, Gemini CLI, GitHub Copilot CLI and OpenCode have sample add-ons
with launch profiles and status rules. Anything else runs as a plain terminal.

**Does anything leave my machine?** No account, no telemetry. Three things can use the network:

- **Update check.** On by default. Once a day the app asks GitHub's API whether a newer release
  exists and says so in the title bar. Nothing is downloaded and nothing about you is sent. Turn it
  off in Settings → General → Updates (*Check for updates*).
- **Remote access.** Off until you switch it on in Settings → Remote access. By default the only
  listener is a loopback connection for `csm` and `csm mcp`, authenticated with a token per launch.
  With remote access on, the app also listens on the port you chose (47300 by default) on the
  address you picked, and pairing a device is the only way in. Listening on every interface is an
  explicit choice; if the saved choice cannot be proven to be the app's own after a restart, it
  falls back to this PC only until you confirm it again. With a
  relay set up, the app also connects outbound to that relay. See
  [docs/remote-access.md](docs/remote-access.md).
- **What you start.** Git fetch, SSH and the commands in your sessions go where you point them.

**What happens to running agents when I close the window?** By default it asks: *Keep running in
the tray* or *Quit*. Settings → General → *When I close the window* can make either one the
standing answer (Ask, Tray, Quit). Quitting lists busy sessions first and gives every session a
moment to exit. In the tray, sessions keep running until you quit from the tray. Without a tray
icon, closing always quits.

**How do I start it when I sign in, out of the way?** Settings → General → Start-up: *Start
CodeShellManager when I sign in*, plus *Start minimized* (on Windows and macOS, *Start in the
tray*). The switch shows what the system says: Windows keeps it in your Run key (Task Manager's
Startup apps can turn it off), macOS in a LaunchAgent, Linux in `~/.config/autostart`. Start
minimized applies to every start; launching the app again shows the running window.

**Can I try it without touching my real sessions?** `codeshell --clean` starts empty and saves
nothing.

## Documentation

- [docs/](docs/README.md): the documentation index (keyboard, remote access, the `csm` command
  line, tools, add-ons, shell integration, design history)
- [CHANGELOG.md](CHANGELOG.md)
- [Contributing](.github/CONTRIBUTING.md) · [Security](.github/SECURITY.md) ·
  [Support](.github/SUPPORT.md) · [Code of Conduct](.github/CODE_OF_CONDUCT.md)

## Thanks

To everyone who has written code, tested, reported bugs and shared ideas:

<a href="https://github.com/mortenaslo"><img src="https://github.com/mortenaslo.png?size=64" width="48" height="48" alt="@mortenaslo"></a>
<a href="https://github.com/evest"><img src="https://github.com/evest.png?size=64" width="48" height="48" alt="@evest"></a>
<a href="https://github.com/Bitblade"><img src="https://github.com/Bitblade.png?size=64" width="48" height="48" alt="@Bitblade"></a>
<a href="https://github.com/martin-ottosen"><img src="https://github.com/martin-ottosen.png?size=64" width="48" height="48" alt="@martin-ottosen"></a>
<a href="https://github.com/ves-umage"><img src="https://github.com/ves-umage.png?size=64" width="48" height="48" alt="@ves-umage"></a>
<a href="https://github.com/koozala"><img src="https://github.com/koozala.png?size=64" width="48" height="48" alt="@koozala"></a>
<a href="https://github.com/thetai161"><img src="https://github.com/thetai161.png?size=64" width="48" height="48" alt="@thetai161"></a>

The full list, and what each person did, is in [CONTRIBUTORS.md](CONTRIBUTORS.md).

## License

MIT, see [LICENSE](LICENSE). Third-party components and their licences:
[docs/third-party-notices.md](docs/third-party-notices.md).

---

By [umage.ai](https://umage.ai)
