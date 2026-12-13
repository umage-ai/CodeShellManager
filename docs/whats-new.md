# What's new in CodeShellManager 2.0

CodeShellManager 2.0 is a new app. It's a ground-up rewrite of the WPF app (0.x, the last being 0.11)
in Rust, with a native, GPU-rendered terminal instead of WebView2 and xterm.js, and a redesigned
UI. It runs on **Windows, macOS and Linux**.

[![Watch the demo (1 min 23 s)](media/demo-thumbnail.png)](media/codeshellmanager-2-demo.mp4)

Coming from 0.x? Your sessions come across on the first start. See
[Upgrading from 0.x](#upgrading-from-0x) below, and [upgrading.md](upgrading.md) for the details.
[CHANGELOG.md](../CHANGELOG.md) has the complete list of changes.

---

## The highlights

### Know who needs you, at a glance

Every session has one status (Starting, Working, Needs you, Done, Idle, Asleep, Exited, Error or
Reconnecting), shown the same way in the sidebar, the pane header, the palette and the tray. The
**Needs you** inbox lists the sessions waiting for an approval or an answer, oldest first, then
finished or failed ones you haven't looked at. `Ctrl+J` jumps to the next one.

![Three sessions side by side, with the Needs you inbox and the session sidebar](screens/01-main.png)

### Layouts that belong to each group

**Focus**, **Side by side**, **Overview** (every live session as a live mini-terminal), **Board**,
**Grid** (presets or your own columns × rows, up to 8×8) and **Free** (drag dividers, split,
float a pane, or tear it off into its own window). Each group remembers its own layout, and a
whole group can move into its own window, for example on a second monitor.

![Overview: every live session as a live mini-terminal](screens/04-overview.png)

### The Board and subagents

Agents and tasks in columns: Backlog, Working, Needs you, Review, Idle, Done. Drag a task onto an
agent, confirm the exact prompt, and it's pasted into that session. Under each Claude session's
card you see the subagents and workflow runs it started, with model, tokens and cost.

![The Board with a Claude session's subagents](screens/19-board-subagents.png)

### Your agents can drive it: the `csm` CLI and an MCP server

Every action in the app is a tool, the same one the button calls. `csm` runs any of them from a
script, and `csm mcp` offers them to Claude Code, Codex, Cursor and other MCP clients. Agents can
start sessions, hand work to each other, read output and wait for a status. Anything that types
into a session, reads its output or starts a program waits for your OK on a **consent card**.
See [cli.md](cli.md) and [tools.md](tools.md).

### Your office, from your laptop

Turn on **remote access** on the office machine, pair your laptop, and a remote window on the
laptop shows the office's sessions: you can type into them and answer their consent cards. It runs
over your VPN (WireGuard, Tailscale) or through a relay when there's no VPN. Each paired device has
a level (Full, Operator or Viewer), and untrusted devices need your OK before they type into a
session. `csm attach` shows one session in a plain terminal. See [remote-access.md](remote-access.md).

**Coming soon: a phone app.** A phone remote for checking on your agents and answering them on the
go is in development. It ships together with the relay server.

### An inspector for the focused session

One panel (`Ctrl+I`) with tabs: **Notes** (a notepad per project, searchable), **Docs** (the
project's `CLAUDE.md`, `AGENTS.md` and `README.md`, rendered), **Runs**, **Git** (branch, changes,
fetch, pull, worktrees), **Session** and **Usage**.

![The inspector's Docs tab](screens/20-inspector-docs.png)

### Run commands beside the agent

Test, Build, Dev… per session, detected from `package.json`, .NET, Cargo, Python or Make. `F5`
runs the default one, and its output streams into the Runs tab, not the agent's terminal. A dev
server's URL opens as soon as it's listening.

![The Runs tab: a dev server running, a test run passed, a build failed](screens/06-inspector-runs.png)

### Claude usage and cost (opt-in)

Context fill, tokens and API-equivalent cost per session, project and model, with a dashboard
over days and ranges. It reads Claude Code's own transcripts on your machine; nothing leaves it.

![The usage dashboard](screens/21-usage.png)

### Add-ons

Launch profiles for other agents (Codex CLI, Gemini CLI, GitHub Copilot CLI and OpenCode ship as
samples), run templates, palette commands, themes, and add-ons with their own tools and screens,
such as **Review** (changed files, diffs and line comments that agents answer). Nothing runs until
you enable it. See [addons.md](addons.md).

### And more

- **Search everything** any session printed, including closed sessions, plus your notes (`Ctrl+F`).
- **Command palette** (`Ctrl+K`) for every command and every session.
- **Sleep and wake** a session: its process stops, its slot and notes stay, and Claude resumes the
  conversation when you wake it.
- **Local, SSH and WSL** sessions side by side, chosen in the New session dialog.
- **Full keyboard control**, with every key rebindable.
- **Remote Control comes back:** a Claude session that had it on gets it again when it's restored.
- **Light and dark themes**, theme add-ons, and interface zoom.
- **Open in CodeShellManager** from Explorer's right-click menu.
- **Backup** your whole setup to a `.csm` file, and import it on another machine.
- **Crash reports** that `csm doctor` finds for you.

---

## Upgrading from 0.x

- **Windows:** install the `.msi` from the release, or upgrade with winget or Chocolatey as usual.
  It replaces 0.x and moves to `C:\Program Files\umage.ai\CodeShellManager`. Start menu and desktop
  shortcuts are replaced; **taskbar pins need re-pinning**.
- On its first start, 2.0 imports your 0.x sessions and groups (**asleep**: nothing starts until
  you wake one), your notes, and the settings that mean the same in 2.0. A card asks before it
  adds 0.x's Open with editors.
- 2.0 keeps its data in `%AppData%\CodeShellManager2` and never writes to the old app's folder, so
  your 0.x data stays as it was. The old search history isn't imported; 2.0 starts a new index.
- What moved: the three drawers are now the inspector; the fixed 1–18 pane presets live on as
  **Grid**; dots, badges and the counter became one status and the **Needs you** inbox; most
  buttons moved to a pane's **Actions** menu and the command palette.

Step-by-step instructions, including how to go back to 0.11: [upgrading.md](upgrading.md).
