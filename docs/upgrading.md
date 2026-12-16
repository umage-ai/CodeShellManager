# Upgrading from CodeShellManager 0.x to 2.0

CodeShellManager 2.0 replaces the WPF app (versions 0.x, the last being 0.11). It is a new app,
written from scratch, but it installs as an upgrade of the old one, brings your sessions across
and leaves the old app's data as it was. This page says what to expect, step by step. What is new
in the app itself is in the [README](../README.md#whats-new-in-20-upgrading-from-0x) and the
[CHANGELOG](../CHANGELOG.md).

## Before you upgrade

- **Quit 0.x** (from its tray icon, if it hides there). The upgrade removes the old app, and 2.0
  reads 0.x's `state.json` on its first start, so let 0.x save its last changes first. If 0.x is
  still running, Windows may ask to close it, or ask for a restart after a silent install.
- Nothing else is needed. 2.0 needs no WebView2 runtime and no .NET.

## How to upgrade

Use the route you installed 0.x with. Each one replaces 0.x; you do not need to uninstall it first.

| You installed 0.x with | Upgrade with |
|---|---|
| winget | `winget upgrade UmageAI.CodeShellManager` (or `winget upgrade --all`) |
| Chocolatey | `choco upgrade codeshellmanager` (or `choco upgrade all`) |
| The MSI from the Releases page | Download `CodeShellManager-2.0.0-Setup.msi` from [Releases](https://github.com/umage-ai/CodeShellManager/releases/latest) and run it |
| The portable zip | Extract `CodeShellManager-2.0.0-win-x64.zip` to a new folder and run `codeshell.exe`. The first-run import below works the same, unless you keep a `portable` file beside it (see "Where your files are now") |

The installer has no folder page: 2.0 always installs to `C:\Program Files\umage.ai\CodeShellManager`.

## The first start

On its first start (no data of its own yet) 2.0 imports from 0.x by itself, on a background
thread. It only reads 0.x's files; it never changes or deletes them.

**Sessions and groups** come across from `%AppData%\CodeShellManager\state.json`. They arrive
**asleep**: nothing starts until you wake a session (click it, or *Wake* in its menu). Claude
sessions resume their conversation when they wake, as before.

**Notes** come across from 0.x's `output.db`, one per project folder.

**Settings** that mean the same thing in 2.0 come across:

- theme (dark, light or system)
- default working folder, default command and the launch commands
- restore sessions on start, resume Claude, the Claude launch stagger
- the warning when closing a busy session
- notifications and their sound
- show git branch, import Windows Terminal profiles
- how groups are shown (flat, rail or headers) and the status probe
- the terminal font size (left at 0.x's default of 14, it is not carried, and 2.0's own default applies)

A value 2.0 cannot use is skipped; the rest still import.

**Your editors (Open with).** 0.x's Open with list is a list of programs to run, so it is not
taken silently. A card asks *Use these editors from CodeShellManager 0.x?* and lists each program
and its arguments. *Allow* adds them (and makes 0.x's default the default); *Don't allow* discards
them. It asks once.

**Not carried over:**

- the search history: 0.x's indexed output stays in its `output.db`, and 2.0 starts a new index
- the Anthropic API key: nothing in 2.0 uses it
- the xterm.js font settings (family, weight, ligatures, letter spacing, line height): 2.0 draws
  its own font (JetBrains Mono, or one you pick in Settings → Appearance → Terminal, or pass with
  `--font`)
- window position and size, 0.x's pane layouts and its Recently closed list
- settings 2.0 has no equivalent for (for example the grid filter, the groups tab, sidebar icon
  mode, search result limits and output retention)

**Doing it again by hand.** The import runs once: once 2.0 has saved its own `state.json`, it does
not run again by itself. The command palette (`Ctrl+K`) has *Import from CodeShellManager 0.x…* and
*Import notes from CodeShellManager 0.x…*, and with no sessions (and 0.x's `state.json` present) the
empty screen has an *Import from CodeShellManager 0.x* button. They add the sessions and groups that are not there yet (asleep),
keep the ones you have, take 0.x's settings again, and keep your notes unless 0.x's note for that
folder is newer. Running them twice is safe.

**A `.csm` backup** exported from 0.x can also be imported (*Import setup…* in the palette), but
that is a different thing: it **replaces** all your sessions and groups with the backup's (yours
are closed and kept in Recently closed). It shows what it will change and asks first. After the
automatic import you do not need it.

## Where your files are now

2.0 keeps its data apart from 0.x's. **`%AppData%\CodeShellManager` is left untouched**, so 0.x
finds everything as it was if you ever go back.

| | 0.x | 2.0 |
|---|---|---|
| Program | `C:\Program Files\umage\CodeShellManager\CodeShellManager.exe` | `C:\Program Files\umage.ai\CodeShellManager\codeshell.exe` (and `csm.exe`, the command line) |
| Sessions and settings | `%AppData%\CodeShellManager\state.json` | `%AppData%\CodeShellManager2\state.json` (with `.bak`), add-ons in `addons\` |
| Search index and notes | `%AppData%\CodeShellManager\output.db` | `%LocalAppData%\CodeShellManager2\index.db` |
| Logs and crash reports | `%AppData%\CodeShellManager\crash.log` | `%AppData%\CodeShellManager2\logs\` (`codeshell.log`, `crash-*.log`) |

The upgrade removes the old program folder (and `C:\Program Files\umage` when nothing else is in
it). Uninstalling 2.0 later removes the program but leaves both data folders.

A portable copy (a file named `portable` beside `codeshell.exe`) keeps its data in a `data` folder
beside it instead, and does not import from 0.x by itself; use the palette commands above.

## Shortcuts, PATH and the rest of Windows

- **Start menu and desktop shortcuts** are replaced with ones that start 2.0. They keep their names.
- **Taskbar pins** to the old app stop working, because the program moved (Windows says the item
  "has been changed or moved"). Unpin it, start 2.0 and pin it again. The same goes for shortcuts
  you made yourself to `CodeShellManager.exe`, and for scripts that start it: the program is now
  `codeshell.exe` in the new folder.
- **PATH.** The installer adds `C:\Program Files\umage.ai\CodeShellManager` to the system PATH, so
  `csm` works in a new terminal (one opened before the install does not see it yet).
- **Explorer.** The installer adds *Open in CodeShellManager* to the right-click menu on folders and
  drives (on Windows 11 under *Show more options*). Settings › General can hide it for you.
- **Start at sign-in.** 0.x had no such setting. In 2.0 it is Settings › General › Start-up, off
  until you turn it on. If you used a 2.0 release candidate with it on, the upgrade points the
  entry at the new program. A beta's entry is its own and is not carried over; turn the setting on
  again in the release.
- **Agent registrations.** 0.x had no `csm`. If you ran `csm setup` with a 2.0 beta or release
  candidate installed under the old `C:\Program Files\umage\` folder, the entries it wrote for
  Claude Code, Claude Desktop, Codex or Cursor are pointed at the new `csm.exe` when 2.0 starts
  (comments kept, a `.csm-backup` made). `csm doctor` reports any that still name the old folder,
  and `csm setup` rewrites them. Entries you wrote by hand are left alone.

## Running beside the beta

*CodeShellManager Beta* is a separate install (`C:\Program Files\umage.ai\CodeShellManager Beta`,
its own Start menu entry and data folder, `%AppData%\CodeShellManager2-Beta`), so it can run next
to the release.

- Installing the release **removes an installed beta**. To have both, install the release first,
  then the beta.
- On its first start the beta copies the release's data once (sessions, notes, add-ons; not remote
  access, paired devices or Claude config backups). After that the two never share anything:
  changes made in the beta stay in the beta.
- If you move from a beta to the release and the release has no data of its own yet, its first
  start offers *Import from the beta* in a strip under the title bar. It brings the beta's sessions
  and groups across, asleep. Settings, notes and add-ons stay in the beta's folder; copy them by hand
  if you want them.
- A beta never removes or upgrades 0.x.

## Going back to 0.11

You can, and your 0.x data is still there.

1. If you used `csm setup`, run `csm uninstall` first, so Claude Code, Claude Desktop, Codex and
   Cursor are not left pointing at a `csm.exe` that is gone.
2. Uninstall **CodeShellManager** in Settings › Apps (or `winget uninstall UmageAI.CodeShellManager`,
   or `choco uninstall codeshellmanager`). Your data folders stay.
3. Download `CodeShellManager-0.11.0-Setup.msi` from the
   [0.11.0 release](https://github.com/umage-ai/CodeShellManager/releases/tag/v0.11.0) and run it.
   0.x opens with the sessions, notes and settings it had before the upgrade. Anything you changed
   in 2.0 is not in it.

Installing the 0.11 MSI while 2.0 is still installed does not work: it stops with "A newer version
of CodeShellManager is already installed. Please uninstall it first." (`ALLOWOLDER=1`, which you
may see mentioned, only lets one 2.x build replace a newer 2.x build; it does not apply to 0.11.)

While you are on 0.11, its update check will say 2.0 is available, and `winget upgrade --all` or
`choco upgrade all` will upgrade it again. To hold it, pin it: `winget pin add UmageAI.CodeShellManager`
or `choco pin add -n codeshellmanager`.

**Coming back to 2.0 later.** Install 2.0 again. Its own data is still in
`%AppData%\CodeShellManager2`, so it starts where you left it and does not import by itself. To pick
up what you changed in 0.x meanwhile, run *Import from CodeShellManager 0.x…* from the palette.

## If something goes wrong

- `csm doctor` (in a new terminal) checks the install, the channel, the agent registrations and the
  bundled ConPTY, prints a fix for anything wrong, and names the newest crash report. Add `--json` for detail.
- If 2.0 closed unexpectedly, the next start says so and names the crash report in
  `%AppData%\CodeShellManager2\logs\`. Attach it to the bug report.
- `codeshell --clean` starts with no sessions and saves nothing, to see whether a problem comes from
  your saved state.
- Report bugs at [GitHub Issues](https://github.com/umage-ai/CodeShellManager/issues/new?template=bug_report.yml)
  with the output of `csm doctor` and the Diagnostics section of Settings › About; questions go to
  [Discussions](https://github.com/umage-ai/CodeShellManager/discussions). See
  [SUPPORT.md](../.github/SUPPORT.md).
