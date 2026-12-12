# How CodeShellManager compares

*Competitor columns last reviewed: December 2026. The CodeShellManager column describes 2.0.* This
space moves fast. If something here is out of date, please
[open an issue](https://github.com/umage-ai/CodeShellManager/issues) and we'll correct it.

This compares CodeShellManager (CSM) with desktop tools for running several AI coding agents at once.
Competitor details come from each tool's own documentation, repository and release notes (linked
under [Sources](#sources)), not from hands-on benchmarking. A **?** means we couldn't confirm it
either way.

## The tools

| Tool | What it is | Platforms | Licence |
|---|---|---|---|
| **CodeShellManager** | Native terminal host for many real CLI agent sessions, with a Needs you inbox, search over all output, groups, sleep, a task Board, and CLI/MCP control | Windows, macOS, Linux | MIT |
| **Claude Code Desktop** | Anthropic's official app: chat-style UI for Claude, with panes, diffs and previews | Windows, macOS, Linux (beta) | Proprietary |
| **Herdr** | A desktop app (Rust, on Zed's GPUI) over herdr-core, a background server that keeps terminals alive; also a terminal multiplexer (the Herdr TUI) and phone apps. Tracks whether each agent is working, blocked or idle | Windows, macOS (Apple silicon), Linux | Apache-2.0 |
| **Orca** | Workspaces of agents, each in its own git worktree, with a chat UI or the raw CLI per agent, a background daemon and remote servers | Windows, macOS, Linux | MIT |
| **Nimbalyst** | Desktop workspace with agent sessions on a kanban board, plus editors and trackers | Windows, macOS, Linux | MIT |
| **T3 Code** | Chat threads over several coding agents, with a separate server and phone and web clients | Windows, macOS, Linux | MIT |
| **Emdash** | Runs provider CLIs side by side, each agent in its own worktree, with PRs and CI checks | Windows, macOS, Linux | Apache-2.0 |

The Herdr column describes the desktop app with herdr-core.

## Feature matrix

✅ has it · ◐ partial · 🔜 coming · ❌ doesn't · ? unconfirmed

| | **CSM** | Claude Code Desktop | Herdr | Orca | Nimbalyst | T3 Code | Emdash |
|---|---|---|---|---|---|---|---|
| Platforms (Win / Mac / Linux) | Win · Mac · Linux | Win · Mac · Linux beta | Win · Mac (Apple silicon) · Linux | Win · Mac · Linux | Win · Mac · Linux | Win · Mac · Linux | Win · Mac · Linux |
| **Agents and terminals** | | | | | | | |
| Real terminal per session (unmodified CLI) | ✅ | ❌ chat UI (plus a terminal pane) | ✅ | ✅ or a chat UI, per agent | ❌ | ❌ chat threads | ✅ runs provider CLIs |
| Any CLI agent or shell | ✅ | ❌ Claude only | ✅ (status needs OSC 7501 or a built-in integration) | ✅ about 35 listed, and any | ◐ | ◐ listed agents and any ACP agent | ◐ 9 listed agents |
| Sessions visible at once | ✅ every live one (Overview); grids up to 8×8 | ◐ split view, panes pop out | ✅ tiled splits and tabs per space | ✅ | ? | ? | ? |
| Add-on / plugin system | ✅ packs and process add-ons (own tools and screens) | ✅ Claude Code plugins | ✅ JavaScript mods and layouts | ✅ plugin catalogue | ✅ Extension SDK and marketplace | ? | ? |
| **Search and memory** | | | | | | | |
| Full-text search across all output | ✅ incl. closed sessions for 30 days, within 1 GB by default | ❌ | ◐ find within one terminal | ◐ session history metadata and preview | ◐ search and resume sessions | ? | ? |
| Notes per project | ✅ searchable | ❌ (edit CLAUDE.md and memory) | ❌ | ❌ | ✅ docs and trackers | ? | ? |
| **Attention and scale** | | | | | | | |
| Waiting / needs-approval detection | ✅ Needs you inbox, tray, notifications | ◐ notification on finish | ✅ priority view, desktop and phone notifications | ✅ "Needs you" | ✅ iOS push | ◐ approve from the phone | ◐ lifecycle hooks |
| Working / idle state per agent | ✅ starting · working · needs you · done · idle · asleep · exited · error | ? | ✅ working · blocked · done · idle | ✅ working · idle · blocked | ◐ | ? | ◐ lifecycle hooks |
| Sleep a session (free resources, keep its slot) | ✅ | ◐ archive (automatic after a PR merge) | ❌ | ✅ sleep, and experimental auto-hibernation | ❌ | ? | ? |
| Task board across agents | ✅ Board, with each Claude session's subagents | ? (a tasks pane, not across agents) | ❌ (the agents list shows helpers and subagents) | ◐ GitHub, Linear and Jira tasks start workspaces | ✅ kanban and trackers | ? | ◐ issues from Linear, GitHub, Jira |
| **Machines and environments** | | | | | | | |
| SSH sessions | ✅ | ✅ | ✅ | ✅ | ? | ? | ✅ SSH/SFTP projects |
| WSL sessions | ✅ | ◐ no plugins; terminal and connectors may be unavailable; file pane view-only | ✅ | ✅ | ◐ | ◐ | ? |
| Remote machines in the same window | ✅ another CSM's sessions in a remote window (one window per machine), over your VPN; through a relay 🔜 (the relay server is not yet published); and `csm attach` in a terminal | ✅ SSH hosts and cloud | ✅ SSH machines beside local ones | ✅ Remote Orca Server, SSH hosts | ? | ✅ LAN, Tailscale, T3 Connect | ✅ SSH/SFTP projects |
| Phone app | 🔜 a phone app, released together with the relay | ✅ Remote Control (claude.ai and the mobile apps) | ✅ iOS, iPadOS, Android (over SSH to herdr-core) | ✅ iOS, Android | ✅ iOS | ✅ iOS, Android, web | ❌ |
| Agents survive quitting the app | ❌ (the tray keeps them running while the app runs) | ✅ cloud sessions | ✅ herdr-core (not across a reboot) | ✅ background daemon | ? | ◐ separate server | ? |
| Cloud sandboxes | ❌ | ✅ cloud sessions | ◐ Vercel Sandbox connector in herdr-core | ✅ your own cloud VMs, per worktree (experimental) | ❌ | ❌ | ❌ |
| **Automation** | | | | | | | |
| Agents and scripts drive the app (CLI / MCP) | ✅ `csm`, `csm mcp`, with consent cards | ◐ Claude's built-in tools; no external CLI | ◐ CLI (`herdr-app do`); no MCP | ◐ `orca` CLI; no MCP server for Orca found | ◐ | ✅ MCP endpoint and `t3` CLI | ? |
| Agents start and message other agents | ✅ over MCP: start sessions, paste into them, read their output, wait for a status, assign tasks; each asks you first | ◐ Claude lists, reads, messages and archives Desktop sessions | ✅ spawn, message and wait through `hc` | ✅ orchestration | ◐ | ✅ Claude can hand off to Codex | ? |
| **Review and workflow** | | | | | | | |
| Git worktree creation | ◐ one click, not per task | ✅ per session | ✅ built in | ✅ core feature | ✅ | ✅ | ✅ per agent |
| Diff / review view | ◐ Review add-on (ships as a sample) | ✅ line comments, `/code-review`, PR monitoring | ✅ Changes panel | ✅ line notes, commit and PR drafting | ✅ | ✅ commit, push, PR | ✅ PRs, CI checks, merge |
| Browser / app preview | ❌ opens the URL in your browser | ✅ (not over SSH) | ❌ | ✅ built-in browser, Design Mode | ✅ | ? | ? |
| Per-session run commands (F5, background output) | ✅ incl. `package.json` scripts | ◐ preview servers (`.claude/launch.json`) | ◐ `hc run --bg` | ◐ `orca.yaml` setup scripts | ❌ | ? | ? |
| **Install** | | | | | | | |
| How you install it on Windows | winget · choco · signed MSI · portable zip | installer | PowerShell script | signed installer | installer | winget · scoop | MSI · portable |

Elsewhere: Claude Code Desktop has apt/.deb packages for Linux; Herdr a Homebrew cask, a DMG and a
curl script; Orca Homebrew, an AppImage and the AUR; Nimbalyst .deb and AppImage; T3 Code Homebrew
and .deb; Emdash .deb, .rpm and AppImage.

## Where CodeShellManager stands out

1. **Full-text search over everything any session printed.** All terminal output is indexed to
   SQLite FTS5. With many agents running, the question that matters is "which session printed that
   error, URL or decision?". CSM answers it across every session, including closed ones (kept for 30
   days; the index stays under 1 GB by default), and reopens a closed session from the result. Of
   the other tools, those that search at all search one terminal or the session history.

2. **One place that says who needs you, built for many sessions.** Every session has one status,
   shown the same way everywhere, and the Needs you inbox lists the sessions waiting on you, oldest
   first. Sleep parks a session without losing its place, so dozens of projects can stay in the
   sidebar while only the ones in use run. Groups have their own layouts and windows, and the
   Overview shows every live session at once.

3. **Notes per project.** Each project folder has a notepad, saved as you type and searchable with
   the output.

4. **A Board of agents and tasks.** Tasks move through Backlog, Working, Needs you, Review, Idle and
   Done columns, and each Claude session's card lists the subagents and workflow runs it started.

5. **Run commands that don't touch the agent.** F5 runs tests, a build or a dev server in a
   separate background process with its output in the inspector, ready to copy to the agent. Node
   projects get one per `package.json` script.

6. **MCP control with consent cards.** Every action is a tool: `csm <tool>` on the command line, or
   `csm mcp` for any MCP client, so agents can start, watch and brief other sessions. Tools that send
   input, read output, start processes or write files wait for your answer on a consent card first.

7. **A plain Windows install.** winget, Chocolatey, a signed MSI or a portable zip. No account, no
   daemon or background service, and no Electron, WebView, Python, tmux or WSL prerequisite.

CSM also runs the real CLI in a real terminal (ConPTY on Windows), through your PowerShell profile
(`pwsh`, or Windows PowerShell when pwsh is not installed), so hooks, plugins, the status line and
profile functions work as they do in Windows Terminal. Herdr, Orca and Emdash run real CLIs too.
Like Herdr, CSM reads the OSC 7501 status protocol, so a program that reports its state drives the
status exactly; for the rest, CSM reads the screen.

## Where it lags

- **Agents don't survive quitting the app.** Close-to-tray keeps them running while the app runs,
  and sessions are restored (Claude with `--resume`) on the next start, but quitting ends the
  processes. Orca, Herdr and Paseo keep agents in a background service.
- **No phone app yet.** It is coming, released together with the relay server.
- **Worktrees are one click, not per task.** CSM creates, lists, jumps between, prunes and removes
  worktrees, but Claude Code Desktop (per session), Orca and Emdash (per agent) make one the default.
- **Review is an add-on**, not built into the main window, and there is no commit or push: git in
  CSM is read-mostly on purpose.
- **No built-in browser preview.** A run's URL opens in your own browser.
- **macOS and Linux are newer than Windows.** They ship with every release from 2.0, but have had
  less use; see [distribution.md, "Runtime gaps"](distribution.md#7-runtime-gaps-on-linux-and-macos).

## Also worth knowing

- **Paseo**: a daemon with phone, web and desktop clients, remote daemons over an encrypted relay or
  Tailscale, a CLI, SDK and MCP; Windows, macOS, Linux. https://github.com/getpaseo/paseo
- **Claude Squad**: a Go terminal UI over tmux and git worktrees; on Windows through WSL only.
  https://github.com/smtg-ai/claude-squad
- **GridVibe**: a Python, browser-first grid of agent, SSH and WSL panes, now with an MCP server; MIT.
  https://github.com/JSstudent/gridvibe

Without a Windows build:

- **Conductor**: macOS only. https://www.conductor.build/
- **Paradev** (formerly Superset): macOS and an experimental Linux AppImage; Windows not yet
  available. https://github.com/ParadevAI/Paradev
- **cmux**: macOS only. https://github.com/manaflow-ai/cmux

## Sources

- Claude Code Desktop: [documentation](https://code.claude.com/docs/en/desktop) ·
  [changelog](https://claude.com/docs/cowork/claude-desktop-changelog)
- Herdr: [herdr.dev](https://herdr.dev/) · [mobile](https://herdr.dev/mobile/) ·
  [TUI install](https://herdr.dev/tui/docs/install/) · [TUI concepts](https://herdr.dev/tui/docs/concepts/) ·
  [herdr-app](https://github.com/herdrdev/herdr-app) and its
  [commands](https://github.com/herdrdev/herdr-app/blob/main/docs/commands.md) ·
  [herdr-core](https://github.com/herdrdev/herdr-core) ·
  [TUI releases](https://github.com/herdrdev/herdr/releases)
- Orca: [stablyai/orca](https://github.com/stablyai/orca) ·
  [hibernation](https://orca.dev/docs/agents/hibernation) ·
  [session restore](https://orca.dev/docs/model/session-restore) ·
  [terminal](https://orca.dev/docs/terminal) · [ways to run](https://orca.dev/docs/ways-to-run) ·
  [session history](https://orca.dev/docs/agents/session-history) ·
  [activity](https://orca.dev/docs/activity) · [MCP servers](https://orca.dev/docs/agents/mcp-servers) ·
  [orca.yaml](https://orca.dev/docs/model/orca-yaml)
- Nimbalyst: [nimbalyst.com](https://nimbalyst.com/) ·
  [repository](https://github.com/nimbalyst/nimbalyst) ·
  [releases](https://github.com/nimbalyst/nimbalyst/releases)
- T3 Code: [pingdotgg/t3code](https://github.com/pingdotgg/t3code) ·
  [outside agents](https://github.com/pingdotgg/t3code/blob/main/docs/user/outside-agents.md) ·
  [FAQ](https://github.com/pingdotgg/t3code/blob/main/docs/user/faq.md)
- Emdash: [generalaction/emdash](https://github.com/generalaction/emdash)
- Paseo: [getpaseo/paseo](https://github.com/getpaseo/paseo) · [docs](https://paseo.sh/docs)
- [Claude Squad](https://github.com/smtg-ai/claude-squad) ·
  [GridVibe](https://github.com/JSstudent/gridvibe) · [Conductor](https://www.conductor.build/) ·
  [Paradev](https://github.com/ParadevAI/Paradev) · [cmux](https://github.com/manaflow-ai/cmux)
- [awesome-agent-orchestrators](https://github.com/andyrewlee/awesome-agent-orchestrators)
