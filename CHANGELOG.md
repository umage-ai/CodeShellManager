# Changelog

All notable changes to CodeShellManager. Versions follow [Semantic Versioning](https://semver.org/).
Release notes for 0.x (the WPF app, up to 0.11) are on the
[Releases page](https://github.com/umage-ai/CodeShellManager/releases).

## Unreleased

- **CodeShellManager starts again after a crash in its window** (#248). When Windows resets the
  graphics device (a driver reset or update, resuming from standby, an RDP connect or disconnect),
  the graphics libraries CSM uses crash instead of recovering. CSM now shuts its sessions down as
  on a quit and starts again on its own, with your sessions restored, and says on start that it
  closed unexpectedly. A crash in the first minute after a start doesn't restart it, so it can't
  loop while the graphics device is still gone.
### Fixed

- **Windows: no more "Warning 1946" while installing.** On some PCs (PowerToys, OneDrive or an
  antivirus watching the desktop) the installer stopped on *Property System.AppUserModel.ID for
  shortcut CodeShellManager.lnk could not be set* until you clicked OK. The desktop shortcut no
  longer carries the app id, so the warning cannot come up. Pin the app from the Start menu or the
  running window to keep the pin and the window on one taskbar button.
- **Remote window: a copy made by the program in a session lands on your laptop.** Claude Code
  copies a selection (and Ctrl+C) by asking the terminal to set the clipboard. In a remote window
  that copy went only to the office's clipboard, so pasting on the laptop gave the old text. It now
  also goes to the laptop's clipboard, from the pane you are using, right after you type or click in it,
  when the laptop's *Let programs copy to the clipboard* setting is on. Only the laptop says
  "Copied" now, not the office as well.

## 2.0.1 (2026-12-18)

### New

- **Move between sessions without the mouse**: from anywhere in the main window, the terminal
  included, `Ctrl+Shift+Up`/`Ctrl+Shift+Down` focus the session above or below in the sidebar, across
  groups; `Ctrl+Shift+PgUp`/`Ctrl+Shift+PgDn` jump to the group above or below (to the session you
  last used there); `Ctrl+Shift+Left`/`Ctrl+Shift+Right` go back and forward through the sessions you
  focused, as a browser does. The keyboard stays in the session's terminal, so you can type at once.
  Sleeping sessions are skipped, never woken. PowerShell's own Ctrl+Shift+Left/Right (select a word)
  no longer reaches it; rebind *Back* and *Forward* in Settings › Keyboard if you need it. Tools:
  `session_focus_next`, `session_focus_prev`, `group_focus_next`, `group_focus_prev`, `session_back`,
  `session_forward`.
- **Scroll the terminal by keyboard**: `Shift+PgUp`/`Shift+PgDn` page through the scrollback,
  `Ctrl+Shift+Home`/`Ctrl+Shift+End` jump to its top and bottom. A full-screen program (vim, less)
  gets the keys.
- **Sort your groups.** Drag a group's tab up or down the rail, or right-click a group for Move
  group up / Move group down.
- **The close button can put a session to sleep instead** (Settings, Starting and closing; off by
  default). A pane's ✕ and Ctrl+W then end the process but keep the session in the sidebar. Close in
  the Actions and right-click menus still closes it.
- **Choose which pane a session shows in.** In Side by side and Grid, drag a session from the
  sidebar onto a pane to show it there; one that is already on screen swaps places with it.
- **The pane header's editor button shows your editor's own icon** instead of `{ }`, so it is
  easier to spot. The icon is read from the installed program (Windows: the program's icon
  resource; Linux: the PNG its `.desktop` file names in the icon theme), never bundled.
  `{ }` stays while it is being read, and for a program without one (a `.cmd` or `.bat`, an
  unreadable file, macOS for now).
- **A one-time "Star on GitHub" card** shows at the bottom right after seven days of use. It never takes
  the keyboard; *Later* asks again after seven more days of use, *Don't ask again* never does.

### Fixed

- **A Claude session that left a site (or another background command) running no longer shows as
  working forever.** When its turn ends it shows done, then idle, and turns up in Needs you like
  any other. It still shows working while a subagent of it runs. This is for Claude on this
  computer: over SSH and in WSL the app can't tell a site from a subagent, so there the session
  stays working until the command ends.
- **A session you click goes to the pane you focused last**, also after that pane's session went
  to sleep or you switched groups. Before, it went to the last pane (lower right) in those cases.
- **A pane no longer stays cut off after you used its session from another computer.** The session
  kept the other window's width, so long lines ran out of the pane until you resized it. Now a
  click or a key in a pane gives the session that pane's size, on either computer.
- **Copying from a remote window no longer comes up empty.** A click in a remote pane makes the
  office fit the session to it, which could drop the text being selected: Ctrl+C then copied nothing
  and said nothing. A pane now keeps its selection when its width changes, unless the program
  then draws its screen anew. With nothing highlighted, Ctrl+C goes to the program again instead of
  doing nothing; one pressed within a second of the program clearing the highlight is ignored, so it
  does not interrupt by accident.
- **A repository's worktrees share its colour again**, as in 0.x, so sessions that belong together
  look it. 2.0.0 coloured each by its own folder. A session that was asleep when you upgraded gets
  the shared colour the next time it wakes, and keeps it.
- **Windows: Ctrl+V pastes an image into Claude**, as it already did in a remote window. Claude
  Code on Windows reads an image from the clipboard on Alt+V, not Ctrl+V, so Ctrl+V with a
  screenshot did nothing. Alt+V still works. Sessions in WSL and over SSH are unchanged.
- **`--clean` works when a group tab was selected.** It starts without your groups but kept that tab
  selected, so changing the view and starting a session failed with "no group …".
- **Windows: the taskbar and Start-menu icon no longer turns into a blank page.** The shortcuts
  now take their icon from `codeshell.exe`. Before, they pointed at an icon file without an
  extension in the Windows Installer folder, which Windows sometimes failed to read (often after
  resuming from hibernation) and which an upgrade deletes. A taskbar pin made before this version
  keeps the old icon path: unpin and pin it again once.
- **Windows: the running app joins its taskbar pin.** An installed CodeShellManager now carries
  the same app id as its Start-menu shortcut, so its window shows on the pinned button rather
  than on a second button next to it. If a pin made with 2.0.0 still shows a second button, unpin it
  and pin again from the Start menu or the running window.

## 2.0.0 (2026-12-13)

CodeShellManager 2.0.0 is a ground-up rewrite of the WPF app (0.x, the last being 0.11) in Rust,
with a native, GPU-rendered terminal (egui + wgpu over Windows ConPTY) in place of WebView2 and
xterm.js, and a redesigned UI. Version numbers jump from 0.11 to 2.0 to mark the new app. It
replaces 0.x: winget and Chocolatey upgrade it like any other release.

### Lighter when idle, quicker to start

- **Output nobody can see no longer redraws the window.** The window wakes only for output in a
  pane it draws, and backs off when nothing changes; a keystroke wakes it at once. With 8 sessions
  redrawing a status line ten times a second, the app's own CPU use fell to about a quarter.
- **Background work stops when nothing changed.** The usage reader no longer re-reads unchanged
  Claude files (even with the Claude usage add-on off it read them every 2 seconds), add-on status
  checks use one worker instead of a thread per session, identical state saves are skipped, and
  the alert detector reads only Claude sessions.
- **Startup**: the emoji, symbol and CJK fonts load after the first frame (characters that need
  them can show as boxes for a moment), remote access resumes once the window is up, and restored
  sessions start at most four at a time. A session you start, focus or show goes first.
- **Remote windows**: a hidden pane picks up where it was when shown again instead of fetching
  its whole screen, devices share one snapshot, and an idle office sends nothing.
- **The output index** writes a flush in one transaction (about 5 times faster) and reads live
  usage totals about twice as fast.
- The Overview's previews refresh up to five times a second, and with the Remote page closed the
  title bar's remote indicator updates every 5 seconds.

### Security: installer log, remote limits, private data folder

- **The installer's close helper no longer logs to a shared folder** (SEC-82). The MSI may run it
  elevated, and any user can make `%ProgramData%\umage.ai` first and plant a link there. Each run
  now writes a new, randomly named `csm-installer-close-*.log` in the temp folder of the account it
  runs as, made only if the name is free, and nothing is renamed any more.
- **A paired device cannot pile up terminal threads** (SEC-83). Subscribing again to a terminal
  whose first screen is still being sent starts no new thread, and a connection may subscribe 16
  times at once, then 4 times a second. Before, each subscribe started a thread and copied the
  whole screen, so a device that looped on it could exhaust the office.
- **A device cannot make a session huge or resize it in a loop** (SEC-84). Sizes from a device are
  capped at 500 columns by 300 rows, and each terminal takes at most one size change from a
  device every 100 ms; the latest one waits and is applied then.
- **A hostile office cannot fill the laptop's memory** (SEC-85). The connection queues at most 128
  frames for the remote window and then stops reading, so a fast office meets TCP backpressure.
  Approval cards from an office are de-duplicated, at most 32 per link are open and at most 10
  new ones a second come in; the window holds at most 128 cards in all. A card's parameters over
  16 KiB are shown cut, never formatted whole, and are not kept on the card.
- **Linux and macOS: your data folders are private** (SEC-86). The state folder, the index folder,
  logs, crash reports and add-on data folders are made 0700, and `state.json`, its snapshots,
  logs, crash reports and `index.db` (with its `-wal` and `-shm`) 0600, whatever the umask. A
  folder an older build left readable by other accounts is tightened at start, and so is an old
  `index.db`. Windows is unchanged: the profile's folders are already per-user.
- **Imports check what they bring in** (SEC-87). Importing a 0.x `state.json` from somewhere other
  than 0.x's own location no longer takes its default command and launch commands unless you ask
  (`adopt_launch_settings: true`), as for a `.csm` backup. The 0.x and beta imports refuse sessions
  whose SSH config or key file is a relative or network path. Importing 0.x notes refuses a
  network path, needs a real `project_notes` table, does not trust the file's schema, and reads at
  most 100,000 notes of up to 1 MiB each.
- **The add-on Enable dialog says what an add-on can really do** (SEC-88). A process add-on runs a
  program with your full user rights, and the app cannot limit what it reads, writes or runs; the
  dialog now says so first instead of promising it keeps to its own folder. An add-on may no
  longer run the app's own `csm` or `codeshell` program, whose calls reach the app as the CLI and
  never ask.

### Consent: grants per project, untrusted devices ask before typing

- **"Always" now holds in one project** (SEC-80). A grant is for one client, one tool and the
  folder of the session the client runs in (or "no session"), and the button says where: "Always
  for clients named X in api". Grants saved by earlier builds held everywhere; they are dropped, so
  you are asked once more. Settings › MCP lists each grant's project.
- **No "always" for enabling an add-on** (SEC-76). The card for `addon_enable` has no "Always"
  button, an "always" answer counts as once, and such a grant kept from before is dropped.
- **A card shows who is who** (SEC-79). The calling session and the sessions a call acts on are
  shown by kind (local, SSH, WSL), host, folder and a short id, as they were when the card came up,
  not only by a name an agent can change. Session names lose bidi and zero-width characters
  (`session_rename`, `group_rename` and the OSC 9001 title).
- **Untrusted devices ask before typing into a session** (SEC-78). Their first keystroke into a
  session raises one card on the office; the remote window says it waits. Allow lets the held
  typing through, in order, until the device disconnects; Don't allow blocks typing into that
  session for the connection. Trusted devices are unchanged.
- **Untrusted devices ask for more tool calls** (SEC-77). Writing files, discarding data and
  enabling an add-on now need a card too, as typing and launching did; reads still do not. An
  untrusted device may revoke only its own pairing.
- **Agents and devices cannot make the app reach another machine** (SEC-74). `folder_probe`,
  `session_new_dialog`, `notes_import_wpf`, `state_export` and the git folder tools refuse a
  network path (`\\host\share`, WebDAV) from MCP clients and paired devices before looking at it,
  which could have sent your Windows credentials to that host. The app and `csm` still may.
- **An agent cannot stage a command in the New session dialog** (SEC-75). `session_new_dialog`
  refuses `command` from MCP clients (`session_new` asks instead). A staged command with invisible
  formatting characters, odd whitespace or long runs of spaces is refused. A command filled in by
  an add-on's button or a `csm` command says "Filled in by ...", and Enter does not start it in the
  first second after the dialog opened.
- **`csm mcp` knows its session without `--session`** (SEC-81). It uses `CSM_SESSION_ID` when
  `CSM_INSTANCE` names the app it talks to, so the "no typing into your own session" rule and
  per-project grants work for the `csm mcp` that `csm setup` registers.

### macOS and Linux releases, and more ways to install

- **Every release ships Windows, macOS and Linux together.** The tag's GitHub release now also
  carries a universal macOS disk image (and the `.app` as a zip), and for Linux x86_64 and aarch64
  an AppImage, a `.deb`, a new `.rpm` and a tarball, with SHA-256 checksums. Final releases are
  signed and notarized for macOS, and their AppImages can update themselves (AppImageUpdate,
  AppImageLauncher, Gear Lever).
- **New install routes for final releases:** Homebrew (`brew install --cask
  umage-ai/tap/codeshellmanager`, with `csm` on PATH) and a signed **apt repository** for Debian
  and Ubuntu (amd64 and arm64), so `apt upgrade` keeps the app current. npm and the AUR follow in
  a later release. Install guides: [Linux](docs/install-linux.md), [macOS](docs/install-macos.md).
- **Linux packages integrate with the desktop:** icons at every size (16 to 512 px, and SVG),
  AppStream metadata for software centres, and the `.deb` now names a maintainer address.
- **The macOS app ships the `theme-fun` fonts** with its sample add-ons, as Windows and Linux
  already did, and its icon has every size up to 1024 px.

### macOS and Linux: runtime fixes

- **macOS: Option types text.** Option+letter used to send Esc and the letter, so `@ [ ] { } | \ ~`
  could not be typed on German, Nordic and French layouts. Option now types what the layout puts
  on it. Settings › Terminal › *Use Option as Meta* (`OptionAsMeta`, off) brings back Esc+letter
  for shell shortcuts such as Option+B.
- **macOS: Cmd+C with nothing selected no longer interrupts.** It sent ^C, which stopped Claude
  mid-reply. On a Mac only Ctrl+C sends ^C; Cmd+X no longer sends ^X either.
- **macOS: Cmd+Q, Quit in the Dock and logging out save and shut down cleanly.** They ended the
  process without the shutdown that closing the window runs, so the last changes to sessions
  could be lost. The same shutdown now runs whichever way the app quits.
- **macOS and Linux: emoji and Chinese, Japanese and Korean text are drawn in terminals.** The
  fallback fonts were Windows-only. macOS uses Apple Color Emoji, Apple Symbols, PingFang,
  Hiragino and Apple SD Gothic Neo; Linux uses Noto Color Emoji, Noto Sans CJK, Noto Sans Symbols 2
  and DejaVu Sans where they are installed.
- **macOS: sessions get a UTF-8 locale.** The app started from Finder or the Dock has no `LANG`,
  so shells fell back to the C locale and showed `?` for accented letters and emoji. When none of
  `LANG`, `LC_ALL` and `LC_CTYPE` is set, sessions and run commands get `LANG=en_US.UTF-8`.
- **`csm setup` and Start at sign-in record a path that lasts.** From an AppImage, `csm setup`
  recorded the temporary `/tmp/.mount_*` folder, which is gone once the app quits; it now records
  the AppImage file (`<file>.AppImage csm mcp`). A macOS app opened from Downloads without being
  moved runs from a temporary copy: both now use the app in Applications when it is there, and
  `csm setup` otherwise asks you to move the app first.
- **`csm --start` finds the app on macOS and Linux.** It looked for `Codeshell.app`, but the
  bundle is `CodeShellManager.app`. It now tries, in order: the AppImage `csm` runs from, the app
  beside `csm`, the app beside the file a linked `csm` points to, and on macOS
  `CodeShellManager.app` in `/Applications` and `~/Applications`.
- **`csm` finds the running app when started by sudo, cron or ssh.** On Linux and macOS the app
  publishes where `XDG_RUNTIME_DIR` or `TMPDIR` points; a `csm` without that variable looked only
  in `/tmp/craft-<uid>` and said the app was not running. It now looks in both places.
- **macOS and Linux: PowerShell run commands work without PowerShell.** A run command in
  PowerShell mode failed to start where `pwsh` is not installed; it now runs through the login
  shell, as Process mode does. With PowerShell installed it still uses `pwsh`.
- **Linux on Wayland: the window has an app id.** GNOME and KDE showed a generic icon and could
  not pin the app, because the window did not say which `.desktop` file it belongs to. On Wayland
  it is now `ai.umage.CodeShellManager`; on X11 the window class stays `codeshell`.
- **macOS: notifications come from CodeShellManager.** They were sent without the app's bundle
  id, so the notification centre could show them under another app's name and icon. Clicking one
  still does not open its session on macOS and Linux.
- **Linux and macOS: folders that differ only in case are different folders.** Folder comparisons
  ignored case everywhere (and turned `/` into `\`), so `~/Src` and `~/src` counted as one folder
  for worktree lists and for keeping a session's Claude conversation when its folder was edited.
  Only Windows ignores case now.
- **macOS: shortcuts are labelled Cmd and Option.** The shortcuts already took Command, but key
  caps, tooltips, menus, the help list, Settings › Keyboard, captions and toasts said Ctrl and
  Alt. Saved shortcuts and `keymap_set` still write `Ctrl`.

### Upgrade from 0.x: the first start uses the 0.x theme

- **The first start after upgrading from 0.x draws in the 0.x theme.** The import ran before the
  window listened for setting changes, so a light 0.x setup opened dark until the next restart.
  Found in the Windows Sandbox upgrade rehearsal (0.11 → dev.27).
- **The title bar's search field stays clear of the buttons in a narrow window.** At about
  1000 px it ran under the ⋯ and Recent buttons. It now moves and narrows to fit between the
  name and the buttons, dropping its Ctrl K hint first.

### Remote windows: Overview shows the terminals; the strip names the office

- **Overview in a remote window shows the terminals.** Its previews said "No terminal." because
  a remote window only streamed the terminals of full-size panes. Previews are streamed too; they
  never resize the office's terminals.
- **"Connected to" names the office, not this laptop.** A pairing made before the laptop's name
  and the office's were separated stored the laptop's own name, so the strip and the window title
  said "Connected to <this laptop>". Once connected they use the name the office gives itself.
- **A restarted or woken session's pane follows the new process.** Its pane stayed on "session
  exited" until you switched away and back. The pane now asks the office for the terminal again as
  soon as the session runs. A refused terminal (no access) is not asked for again.

### A quiet installer that always leaves a log

- **No console window during install.** The installer's "close the running app" step ran
  `csm.exe`, a console program, so a black console window stayed open for the seconds it ran. It
  now runs `csm-installer-close.exe`, the same step built as a windowless program (carried inside
  the MSI only, never installed). `csm installer-close` still works by hand. The one upgrade from
  an older build still shows the window once, from the old version's own removal step.
- **Every install writes a verbose log.** Install, upgrade, repair and uninstall now leave
  `MSI*.LOG` in your `%TEMP%` folder without any `msiexec /l*v`, so a "reboot required" prompt can
  be traced to the process Windows Installer blamed. See docs/release.md, "Install logs".

### Remote Control comes back after a restore; restores say what they are waiting for

- **Remote Control comes back on.** A Claude session that had Remote Control on (so you could go
  on from claude.ai or the Claude app) now gets it back when the app restores, wakes or restarts
  it: the session remembers it was on and starts Claude with `--remote-control`. Until now the
  app relied on Claude reconnecting a resumed conversation (`--resume`) by itself, which stopped
  happening with Claude Code 2.1.339. Turning Remote Control off inside a session is
  remembered (it stays off next time); Claude exiting, sleep, restart and quitting the app are
  not taken as turning it off. Local Claude sessions only. Setting: Settings → MCP → Claude sessions, "Turn
  Remote Control back on when a session resumes" (`ResumeRemoteControl`, on by default); the
  per-session memory shows as `remote_control_was_on` in `session_get`.
- **Sessions from before this version are covered too.** The first time such a session starts,
  CSM reads the end of its Claude transcript (on a background thread, at most the last 4 MB and
  under a second; if it can't finish in time, the session just starts without Remote Control).
  It looks for the last Remote Control record: a `bridge-session` record with an id means it was
  on; one without an id, or a "Remote Control disconnected." line, means it was off. This
  happens once per session (`remote_control_seeded` in `session_get`), so a session where you
  later turn Remote Control off is not switched back on from its old transcript.
- **A restore no longer says "done" while sessions are still waiting.** Claude sessions start one
  at a time (`ClaudeLaunchStaggerMs`, 2 s by default, so ~60 sessions take about 2 minutes). The
  title bar's "Restoring 12 of 60" counts sessions whose process started and now says "48
  waiting, the last in 96 s" instead of "· done"; it stays until the last one has started. A
  session waiting for its slot says "Starting in N s" on its sidebar row and "claude in repo
  starts in N s" in its pane (it used to guess from sidebar order and could mark the wrong
  sessions "Queued"). The Settings help for the launch stagger says what it costs on a restore.

### Starts on a clean Windows; honest update checks; no stale approval cards

- **The app and `csm` no longer need the Visual C++ Redistributable.** On a Windows without it
  (a fresh install, Windows Sandbox) `codeshell.exe` and `csm.exe` failed to start with
  0xC0000135 (`VCRUNTIME140.dll` missing), and the installer's "close the running app" step,
  which runs the new `csm.exe`, failed silently. Every exe we ship (the app, `csm`, the Session
  summary and Review add-ons) now carries the C runtime inside it. The release build fails if one
  does not. See docs/release.md, "C runtime".
- **"Check now" no longer says "up to date" when it learned nothing.** An answer from GitHub that
  names no release (empty, `null`, a rate-limit or other error message, no published release)
  now says "could not check for updates" and why, in the app, over the CLI and over MCP, instead
  of claiming the app is current. A badge found by an earlier check stays.
- **An approval card goes away when the program that asked for it does.** When an MCP client
  (Claude Code through `csm mcp`, or a `csm` command) asked for approval and then closed, its card
  stayed up until the two-minute timeout, and allowing it still ran the call for nobody. The app
  now notices within a few seconds that nobody is waiting for the answer any more, takes the card
  down and never runs the call.

### Narrow panes stay inside themselves; no more tofu boxes

- **A pane draws only inside itself and the panes area.** In the Free layout and a narrow Grid,
  header controls and status dots could spill into the next pane or onto the sidebar, and a
  floating pane partly off the canvas was drawn over the sidebar. Every pane is now clipped to its
  own rect within the panes area. A narrow header keeps Close, Actions (⋯) and the status dot;
  Maximize and Minimize move to the Actions menu, and the kind badge (`SSH`, `pwsh`) and then the
  name give way before anything overlaps.
- **The Git tab has no missing glyphs.** "Switch branch ▸" and the ⎇ before branch names drew as
  boxes, because the bundled fonts lack them. Switch branch now has a chevron icon, an SSH
  session's branch the branch icon, and worktree labels and new worktree sessions read
  `name · branch` (sessions named before keep their old name). Symbols the UI fonts lack fall back
  to the bundled JetBrains Mono (▸ ▾ ● ⋯ ❯ ➜ and box drawing in session and git text), and a test
  checks every symbol in the UI's own text against the fonts.
- **The title bar's theme switch has its own icon.** It showed the moon in dark mode, the same
  icon as Sleep on pane headers and in menus. It is now a half-filled circle in both themes.

### Saving fails loudly, never silently

- **A read-only `state.json` no longer stops every save.** Windows carries the read-only mark
  along with a rename, so the first save moved it onto `state.json.bak`, and every save after that
  failed with "Access is denied". The app now clears the mark on its own files before replacing
  them and never carries it forward, so the state keeps being saved (the Board's `tasks.json`
  too). A read-only folder, a full disk or a file another program holds still fail, and say so.
- **Quitting checks that the last save worked.** Before, Quit said "Every session is closed and
  the state is saved" whether or not it was. Now, if the last save fails, the app stays open after
  closing the sessions: the shutdown board says why and names the file, `app_quit` fails with the
  same words, and the app closes by itself as soon as a retry works. **Close without saving**
  (`app_quit { force: true }`) closes anyway; the next start then says the last quit could not
  save, and why.
- **The red "NOT being saved" strip states the real cause** (access denied, disk full, another
  program holds the file) and the file that failed, instead of always suggesting to free disk
  space.
- **A read-only start restored from the backup says so** instead of "started empty", and quitting
  a read-only run says nothing was saved.

### `csm` talks to your app, not a test copy

- **A bare `csm` (and `csm mcp`) now only reaches the app on its usual data folder** (the
  installed app's, or the one `CSM_CONFIG_DIR` / `CSM_STATE_PATH` names). Before, it picked the
  newest instance that was not `--clean`, so a test copy started with `--config-dir` could receive
  commands meant for your real app. When that app is not running, `csm` lists the instances that
  are and how to name one (`--instance <pid>` or `CSM_INSTANCE`) instead of guessing.
- **Sessions are told which app started them** (`CSM_INSTANCE` is set to the app's pid), so `csm`
  typed in a session and the MCP server a Claude session starts talk to that session's app, test
  copies included.
- **`csm settings-set --key … --value null` works**, as does `--json '{"key": …, "value": null}'`:
  JSON null is accepted for a parameter whose schema allows it.

### Quoted arguments reach the program; SSH reconnect catches real drops

- **Arguments are passed as you typed them.** A session's arguments lost their quotes on the way
  to any command run through PowerShell (Claude, node, ...): `-p "Reply with one sentence"`
  reached Claude as `-p Reply`, and `node -e "console.log(1+1)"` was a PowerShell parse error.
  The command line now goes to `pwsh -NoExit -Command` as one piece, so PowerShell reads your own
  quoting, as 0.x did; a line that starts with a quoted program path
  (`"C:\Program Files\nodejs\node.exe" ...`) gets PowerShell's `&`. A shell started directly
  (`cmd /k ...`, `pwsh ...`, `bash ...`) gets the rest of its line exactly as typed. SSH, WSL and
  the remote command list were already exact; tests now cover spaces, both kinds of quotes, `$`,
  backticks and empty arguments on every path.
- **SSH sessions with Reconnect catch drops on Windows OpenSSH.** Windows' ssh (9.5p2) exits -1,
  not 255, on "Connection closed by remote host", so a dropped session ended instead of
  reconnecting. Any code a remote command cannot give (outside 0-255) now counts as a lost
  connection, as 255 does; a remote exit from 0 to 254 (you typed `exit`) still ends the session.
- **Reconnect now works while an attempt prints.** It was refused as "busy (producing output)"
  unless forced; a session that is reconnecting is no longer busy for it.
- **The exit and reconnect cards are a strip at the bottom of the pane.** They covered the whole
  pane, hiding the output they say is kept. An SSH session waiting its turn to start says
  "Connecting to ...", and `session_new` names the remote command an SSH session runs, not `claude`.

### Upgrading while the app runs no longer asks for a reboot

- **The installer now waits for the app to close.** Installing, upgrading or uninstalling while
  CodeShellManager runs shows "Closing CodeShellManager..." and waits (up to 4 minutes; with many
  Claude sessions the shutdown board can take a minute or two) until the app has quit, before
  Windows Installer looks for files in use. Before, it asked the app to quit without waiting, so
  the files were still in use and the install ended asking for a reboot.
- **`csm mcp` servers are closed too.** Each Claude Code (Codex, Cursor, Claude Desktop) session
  using CSM's MCP server runs a `csm.exe` from the install folder, which also forced a reboot. The
  installer now ends those (their client starts them again when a tool is next used), and, once
  the app is gone, remote windows and add-on programs from the install folder.
- Only processes running from **this** install's folder are touched: a beta install never closes
  the stable app or its MCP servers, nor the reverse. The app itself is never killed: if it is
  still running after the wait, the installer's own "files in use" dialog names it. Silent
  installs (`msiexec /qn`, winget, Chocolatey) do the same. The helper is `csm installer-close`
  (hidden; for the installer).
- **The installer waits until nothing runs from the install folder any more.** Before, it
  returned as soon as it had ended the helpers it saw. A program from the folder that was still
  exiting, or a `csm mcp` server that an MCP client started again a moment later, then held a file
  while the old version was removed: Windows Installer said "The setup must update files or
  services that cannot be updated while the system is running ... a reboot will be required" (a
  windowless program cannot be closed for you), and moved the file to `C:\Config.Msi` to be
  deleted at the next boot. The helper now waits (up to 20 seconds) until the folder has been free
  of running programs for 2 seconds, ending `csm` MCP servers again each time a client starts one;
  programs it does not know are waited for, never ended. A client that keeps starting its server
  for longer than that can still cause it, and the log now says so.
- **Every close is logged** to a new `%TEMP%\csm-installer-close-*.log` (SEC-82): the
  account and elevation the installer ran it as, the instances it found, each quit request and
  the app's answer, every process seen in the install folder and when it went, and what was left.
  An app it cannot ask to quit (another account's, or one the installer's context cannot reach)
  is named there instead of being skipped silently. See docs/release.md, "The installer-close
  log".

### Pane layouts: one order, and nothing moves by itself

Testers found the layouts hard to predict: pins in one mode, "recently used" in another, and a
click on a hidden session replacing some other pane. The clever rules are gone:

- **One order everywhere.** Side by side, Grid, Overview and Free's starting layout show the
  session list's order, left to right and top to bottom. Change it in one place and every layout
  follows: drag a row in the sidebar, **drag a pane by its header onto another pane** to swap them
  (the target lights up and says *Swap with …*), or use **Move left / right / up / down** in the
  pane's Actions menu, **Ctrl+Alt+Shift+Arrow** (Ctrl+Alt+Arrow still moves the focus). The new
  `session_swap` tool does it from the palette, the CLI and MCP.
- **Nothing rearranges by itself.** Clicking a session the panes don't show puts it in the
  **focused pane only**; every other pane stays exactly where it is (Focus just shows it).
- **Pins are gone** (`layout_pin` and `layout_unpin` with them): the top of the list is what Side
  by side (up to four) and Grid (its cells) show, so the list is the one place to say which
  sessions are in view. Older state files with pins load as before; the pins are ignored.
- **Fixed: Free showed one session and no dividers.** It now starts with every live session tiled
  in list order, a session it lacks joins it, and the dividers are always visible (lit and full
  length under the pointer) with a wider grab band. A header dropped on a pane's edge splits it,
  in its middle swaps the two; the arrangement is saved per group as before.
- **Fixed: a remote window's Board showed no subagents or workflow runs.** The office sent only
  their counts; it now sends the report the Board draws (an optional field, so an older office or
  laptop still connects; one that cannot read a newer report drops it rather than the snapshot).

### Terminal font picker (#193)

- **Pick the terminal font in Settings → Appearance → Terminal.** The list shows the fonts
  installed on this computer by family name (monospace ones first; **Show all fonts** adds the
  others), with the built-in JetBrains Mono first and the default. A pick is drawn at once, with no
  restart, in every window (a remote window draws it from its own computer's fonts, and says so if
  that computer does not have it). The font folders are read on a worker, and a
  picked font is checked there before it is drawn, as a theme's font is: a broken one falls back to
  the built-in font with a notice. `--font PATH` still works and wins for that run.
- **`TerminalFontFamily` now does something.** It was listed as a setting but nothing read it, so
  setting it changed nothing and said nothing. It takes an installed family's name (or `""` for the
  built-in font); from the CLI or an MCP client, a family that is not installed is an error that
  names close ones. The new `font_list` tool lists the installed families. 0.x's CSS font list
  (the old default value) reads as the built-in font.
- **Slashed zero** is a setting (`TerminalSlashedZero`): Automatic (the default) slashes the
  built-in font's `0` and draws a picked font as designed; On and Off override it.

### Remote windows: live updates, names and quick access

- **Fixed: a remote window updated only while it had the focus or the mouse moved over it.** The
  link's worker now wakes the window for every snapshot, change, reply, event, link state and
  terminal output, coalesced to about one repaint a frame; with nothing arriving it draws nothing.
- **Fixed: pairing mixed up the two computers' names.** The connect dialog's one name field was
  sent as the *office's* label, so a laptop paired as "Allans Laptop" said "Connected to Allans
  Laptop" while it was connected to the office, and the office listed the laptop under its computer
  name. The dialog now asks for each name separately: *What to call the other computer* (by default
  the name the office reports, its computer name, instead of its address) and *This computer's name,
  as the other one shows it* (sent in the pairing hello, which always had a field for it). No
  protocol change.
- **Rename a paired computer** without pairing again: **Rename** in the connect dialog's list, or
  the `peer_host_rename` tool (the app's own window only). Existing pairings keep working and keep
  their names until renamed.
- **Fixed: a remote window showed the office's own remote-access pill** ("*laptop* connected") in
  its title bar. It no longer shows or polls it; its strip says where it is connected.
- **Quicker access to paired computers:** `Ctrl+Alt+R` (rebindable) opens the only paired
  computer's window or a picker, most recently used first; the palette has an **Open remote
  window: *name*** row per paired computer; the main menu has a **Remote** area with each of them
  and **Connect to another…**. Opening an office whose window is already open brings that window
  to the front instead of starting a second one.

### Upgrading from 0.x

The step-by-step guide, including how to go back to 0.11, is [docs/upgrading.md](docs/upgrading.md).

- 2.0 keeps its data in its own folder (`%AppData%\CodeShellManager2`) and never writes to 0.x's
  (`%AppData%\CodeShellManager`), which it only reads.
- **On the first start, 2.0 imports 0.x by itself**: sessions and groups (they arrive asleep, so
  nothing starts until you wake one), the per-folder notes from 0.x's `output.db`, and the settings
  that mean the same in 2.0 (theme, default folder and command, launch commands, restore and
  resume, the Claude launch stagger, the close warning, notifications, git branch, Windows Terminal
  profiles, group view, the status probe, terminal font size). 0.x's Open with list is only
  offered: a card, *Use these editors from CodeShellManager 0.x?*, asks once. The palette commands
  *Import from CodeShellManager 0.x…* and *Import notes from CodeShellManager 0.x…* do the same by
  hand later; they add what is missing and keep what is there (a newer note wins).
- Not carried over: 0.x's search history (`output.db` output; 2.0 starts a new index), the API
  key (nothing in 2.0 uses it), the xterm.js font settings, window positions and 0.x's layouts.
- A `.csm` backup from 0.x still imports with *Import setup*, but that **replaces** the sessions
  you have (they move to Recently closed). After the automatic import you do not need it. A 2.0
  export can be read by 0.x's Import.
- No WebView2 runtime or .NET is needed any more.
- **CodeShellManager 2 installs under `C:\Program Files\umage.ai\`** (`umage.ai\CodeShellManager`;
  the beta in `umage.ai\CodeShellManager Beta`), so the company name reads "umage.ai" everywhere.
  It is a clean break: the upgrade removes 0.x (and any older 2.x or beta) from
  `C:\Program Files\umage\` and leaves nothing there. **Taskbar pins to the old app need
  re-pinning**; Start menu and desktop shortcuts are re-created. The sign-in entry and the PATH
  entry follow the app, and the agent registrations `csm setup` wrote (Claude Code, Claude
  Desktop, Codex, Cursor) are repaired to the new `csm.exe` when CodeShellManager starts (comments
  kept, a `.csm-backup` made; `csm doctor` reports any still naming the old folder).
- **Check for updates**, as in 0.x: once a day the app asks GitHub whether a newer release is
  out and shows "Update available" in the title bar, which opens the release page. Nothing is
  downloaded. Settings › General › Updates turns it off and has *Check now*.
- **The beta runs beside the release.** *CodeShellManager Beta* has its own install folder, data
  folder (`%AppData%\CodeShellManager2-Beta`) and Start menu entry. On its first start it copies the
  release's data once (sessions, notes, add-ons; not remote access, paired devices or the Claude
  config backups), and from then on the two never share anything. Installing the release removes a
  beta; if the release has no data of its own yet, its first start offers *Import from the beta* for
  the beta's sessions and groups.

### Remote agents: reconnecting SSH sessions, secret inputs, more screen buttons

- **SSH sessions can reconnect by themselves** (`ssh.reconnect: true` in `session_new` and
  `session_edit`, or set by an add-on's remotes). When ssh loses the connection (exit code 255)
  the session shows "Reconnecting… (attempt n, next in 8 s)" in the sidebar and on its pane, keeps
  its screen, and tries again after 1, 2, 4 … seconds, then every 60 s. After the machine wakes
  from sleep it reconnects at once. **Reconnect now** and **Stop retrying** are on the pane and in
  the session's menu; the tools are `session_reconnect`, `session_reconnect_all` and
  `session_reconnect_stop`. The add-on that owns a session can hold the retries
  (`session_annotate` `reconnect: "hold"`). See docs/ssh-ports.md, "Reconnect".
- **Secret text inputs in add-on screens** (`text_input` with `secret: true`): drawn as dots, no
  copy, sent only on submit and only to the add-on that owns the screen, and never kept in the
  screen tree, the snapshot, logs or the accessibility tree.
- **Two more tools a screen button may run:** `remote_open` for the add-on's own remotes, and
  `session_new_dialog`, which now takes an optional `command` that is filled into the New session
  dialog's command row (nothing starts until you confirm).

### New

- **"Open in CodeShellManager" in Explorer's right-click menu.** The installer adds an entry on
  folders, on the empty space inside an open folder and on drives (the classic menu: Windows 11
  shows it under *Show more options*; the beta says *(Beta)* and has its own entry). It runs
  `codeshell.exe --open-folder "<folder>"`, which brings the window forward and opens the New
  session dialog with that folder filled in, in the running app if there is one; you pick the
  command and confirm, nothing starts by itself. Only an absolute folder that exists is accepted
  (shell, device and relative paths are refused with a message). Hide it for your user in
  Settings › General (*Show 'Open in CodeShellManager' in Explorer's right-click menu*, on by default;
  Windows only). Tools: `session_new_dialog` (shows the dialog; the folder is checked, nothing is
  started or created), `app_explorer_menu_get` and `app_explorer_menu_set` (the per-user switch;
  it declares the file-system-write effect, so MCP clients are asked, and it is not a `settings_set`
  key).
- **New session offers to create a folder that does not exist.** Type a path such as
  `d:\dev\shapesbyme` on This PC and the folder list gets a row, *Create folder "..." and start
  here*, when the nearest folder above it exists (a drive is never created). Enter or a click asks
  once, then makes the folder and starts the session in it. Tools: `session_new` takes
  `create_folder` (default false; it now declares the file-system-write effect, so MCP clients
  are asked), and the new read-only `folder_probe` says what would be made. SSH and WSL are
  unchanged.
- **Shift+Enter inserts a newline** in a session's prompt (Claude Code, OpenCode, Copilot CLI)
  instead of submitting it: Esc then Enter, or `CSI 13;2 u` when the program enabled the kitty
  keyboard protocol. Settings › Terminal › *Shift+Enter inserts a newline* (`ShiftEnterNewline`, on)
  turns it off for shells that read Esc then Enter as clear-and-run.
- **Fun themes sample add-on** (`theme-fun`, Settings > Add-ons > Install samples): Emacs (dark),
  Windows 98 and Blossom (light), original themes that also change how the window draws.
- **Themes can style the window, not only colour it** (`[theme.style]`, docs/addons.md, Themes):
  `corners` (rounded, square, soft), `borders` (flat or a 3D `bevel`), title bar colours, and
  `ui_font` / `terminal_font` (the bundled fonts, or a font file the theme add-on brings: read on
  a worker, at most 4 MiB, inside the add-on's folder). Invalid values are listed as problems;
  a theme without the table looks as before. The sample themes use it: Windows 98 has bevels, a
  navy title bar and the open-licensed W95FA pixel font, Emacs a monospace UI, Blossom soft corners
  and Varela Round.

- **One status vocabulary**: every session is Working, Needs you (approval or question), Done,
  Idle, Asleep or Error, shown the same way in the sidebar, pane header, palette and tray. OSC 7501
  Program Status drives it when the program reports; screen detection fills in when it doesn't.
- **Needs you inbox** at the top of the sidebar, oldest first; `Ctrl+J` jumps to the next one. It
  can be hidden and resized.
- **Keyboard**: `F6` cycles the focus between the regions of the window and `Ctrl+Alt+Arrow` moves
  between panes. Menus take arrows, Enter, Escape and access letters. **Main menu** (`F10`, or the `⋯`
  in the title bar) lists every action by area, with its shortcut;
  an action that needs a session is shown muted until one is active.
- **Dialogs by keyboard**: in the confirm, close and one-line prompt dialogs, Tab and Shift+Tab move
  between the controls, Enter presses the focused button (or the default one), Space toggles the
  "Remember my choice" box, and Escape cancels. The default button keeps a focus ring until a
  control takes the focus.
- **Quick-open by keyboard**: Tab and Shift+Tab move through the folder field, Browse, the command row, Remote, Group and the New session controls, each with a focus ring. Left and Right change the command on its row, which Tab used to cycle; Enter starts the session from the field or the row.
- **Keyboard shortcuts you can change**: Settings › Keyboard lists every action with its keys. Click
  a key and press the new one; Clear, Reset and Reset all put them back. A key another action uses
  is refused, and the message names it. The help list (F1), the palette and the menus show the same
  keys. Tools `keymap_list`, `keymap_set` and `keymap_reset` do the same for agents. See
  [docs/keyboard.md](docs/keyboard.md).
- **Lists by keyboard**: the arrows move through the sidebar rows, group headers, the rail tabs, the
  inbox, the add-on screen tabs and the inspector tabs; Space selects a row, Shift+arrows extend the
  selection, F2 renames the focused row or group, Left and Right collapse and expand a group.
  `Ctrl+PgUp`/`Ctrl+PgDn` switch the add-on screen tab (with one open) and `Ctrl+Alt+PgUp`/`Ctrl+Alt+PgDn` the rail tab.
- **Layouts per group**: Focus, Side by side (up to four), Overview (every live session as a live
  mini-terminal), Board, Grid (presets or custom up to 8×8, the last few custom sizes remembered) and Free (split tree with draggable
  dividers, floating panes, panes torn off into their own window).
- **Groups in their own window**, with their own layout; closing the window docks the group back.
- **Group views**: a rail of group tabs (`Ctrl+1…9`), collapsible headers, or flat.
- **The inspector**, one panel with Notes, Docs, Runs, Git, Session and Usage tabs, replaces the
  notes, run-output and git drawers.
- **Docs tab**: the project's `CLAUDE.md`, `AGENTS.md`, `README.md` and related files, rendered as
  Markdown and refreshed when they change.
- **Claude usage**: context-window fill per session (also as a chip in the sidebar), and, with the
  built-in **Claude usage** add-on turned on (Settings → Add-ons; off by default), API-equivalent
  cost today, in total and for subagents, cache hits, compactions, a usage dashboard (ranges, per
  day, session, project and model, cache-miss cost) and a cost summary per project in
  Settings → Usage.
- **The Board**: tasks and agents in Backlog, Working, Needs you, Review, Idle and Done columns.
  Drag a task onto an agent to send it (after a confirm showing the exact prompt), accept or reopen
  it in Review. Each Claude session's card lists its subagents and workflow runs.
- **Command palette** (`Ctrl+K`) over every command and every session.
- **Crash reports and a log file.** If the app or `csm` panics, it writes
  `%AppData%\CodeShellManager2\logs\crash-<UTC time>.log` (the newest 20 are kept). The app also
  logs to `logs\codeshell.log`, which rotates at about 5 MB and keeps three files (`CSM_LOG` sets
  the level). When the last run did not end with a normal quit, the next start says so once:
  *CodeShellManager closed unexpectedly last time*, or *hit an internal error last time*, with the
  path of the crash report. `csm doctor` warns while crash reports are saved and names the newest,
  to attach to a bug report. The beta writes to `CodeShellManager2-Beta\logs`. A `--clean` run
  leaves the log and the run marker alone.
- **The search index stays bounded.** A closed session's output is dropped 30 days after it was
  last seen, all output together stays under 1 GB (the oldest lines go first), and Claude usage rows
  older than about 13 months are removed. Settings › General › Storage has the limits (`IndexMaxMb`,
  `ClaudeUsageRetentionDays`), *Clean up now* and *Show sizes*; tools `storage_info` and
  `storage_clean`.
- **SSH sessions and localhost links.** A Ctrl+click on `localhost` or `127.x` in an SSH session
  opens it through the session's configured port forward; with none, a card offers *Forward and
  open* or *Copy link*. The Session tab lists the forwards with Stop. See
  [docs/ssh-ports.md](docs/ssh-ports.md). An SSH session's menus hide the local-folder items (Open
  folder, Open with, Open a shell here).
- **Claude Code Remote Control** shows as a phone mark on the session's sidebar row and pane header;
  a click opens its claude.ai link.
- **Copy from Claude, cleanly**: *Copy last reply* (`Ctrl+Shift+C`) and *Copy reply…* copy a reply
  or one of its code blocks from the transcript, as Claude wrote it; a selection copied from a
  Claude pane loses Claude's markers and wrapping (`Ctrl+Alt+C` copies it as shown).
- **Claude sessions follow a `/clear`**: the context fill, cost and resume move to the new
  conversation (when the session is the only Claude session the app runs in that folder).
- **Themes from add-on packs**: a pack lists colours, Settings › Appearance picks the dark and the
  light theme, and an edited theme reloads live. Tools `theme_list` and `theme_set`.
- **The inspector can be resized**: drag its left edge (up to 70% of the window); a double click
  resets it.
- **Open on GitHub** in the Git tab, for a repository whose remote is on github.com.
- **Files and images into a remote session.** In a remote window, dropping files onto a pane, or
  pasting an image (Ctrl+V with an image on the laptop's clipboard), uploads them to the office over
  the encrypted link and pastes their office paths into the session, quoted for its shell. A progress
  card shows each drop, with Cancel. Files go to the session's folder under the office's app data,
  never into a project; folders are refused. Limits: 64 MB a file, 32 MB an image, 256 MB and 20 files
  a drop. Uploads older than 7 days are removed when the office starts and every hour; the uploads folder holds at most 1 GB. A new office tool,
  `session_drop_paths`, does the paste for local and remote drops alike.
- **New session dialog** (`Ctrl+T`): type a folder, press Enter. A **This PC / SSH / WSL** selector
  replaces *Remote…*; up to eight recent folders, wrapping command chips, a profile and group, form
  tabs from add-ons (New agent), **Start** and **Start and keep open**, `Alt+1…9`, `Alt+R`,
  `Alt+G`.
- **Remote access (CSM to CSM)**: Settings › Remote access turns it on, pairs devices and can reach
  the office through a relay; remote windows and `csm attach`. Off until you switch it on. See
  docs/remote-access.md.
- **The `csm` command line**: every action in the app is a tool, and every tool is a `csm`
  subcommand. `csm setup`, `csm doctor` and `csm uninstall` connect `csm mcp` to Claude Code,
  Claude Desktop, Codex and Cursor.
- **MCP server** (`csm mcp`), with toolsets that clients turn on as needed, and **consent cards**:
  a tool that sends input, reads session content, starts a process, writes files or may discard
  data waits for *Allow once / Always for this client / Don't allow*. Grants are revocable in
  Settings → MCP. Optionally offered to the Claude sessions the app starts (off by default).
- **Add-ons**: declarative packs (agent launch profiles with status rules, run templates, slash
  presets, palette commands) and process add-ons (their own tools and screens), enabled only after
  you see what they add. Samples ship with the app: Codex CLI, GitHub Copilot CLI, Gemini CLI,
  OpenCode, Review, Session summary, Themes and Fun themes. A process add-on can also offer places
  to open a session (shown as chips under SSH and WSL in the New session dialog, and in the palette)
  and its own tab in the New session dialog with a form (`[[new_session]]`, docs/addons.md).
- **Run commands from `package.json`**: a Node project gets one run command per script; MCP
  clients can add and edit run commands (with consent); a local dev server's URL opens as soon as
  it is listening.
- **Multi-select** in the sidebar (Ctrl/Shift-click) for sleep, wake, restart, close and move;
  **sort** by name, folder, last active, branch, changes or repository.
- **Send to all sessions** of a group.
- **Light theme** (Catppuccin Latte) beside Mocha, and interface zoom.
- **Tray**: the Needs you count on the icon. Closing the window asks whether to keep running in
  the tray or quit (Remember my choice; Settings › General › When I close the window).
- **One title bar** on Windows: CSM's own, with minimize, maximize and close, in place of the OS
  title bar above it.
- **Start at sign-in**, optionally minimized or hidden in the tray (Settings → General →
  Start-up; `app_autostart_set`). Launching the app again shows the running window instead of
  opening a second one on the same sessions.
- **Remote windows reopen at start.** When the laptop starts, each office whose remote window was
  open at quit opens again (a window you closed yourself stays closed; an office no longer paired is
  skipped). Setting **Reopen remote windows at start**, Settings › Remote access, on by default.

<!-- SSH session UX (feat/ssh-session-ux) -->
- **SSH key file per session.** New session and Edit session have a *Key file* (with Browse…) for
  SSH; it is passed as `ssh -i` to the session, its run commands and its port forwards
  (`ssh.key_file` in `session_new` / `session_edit`).
- **Why a session failed at once.** A session whose process exits with an error within 10 s keeps
  its output on screen with a card: the exit code, the likely cause (missing remote folder,
  command not found, SSH login refused, connection refused, unknown host, host key, unreachable)
  and *Reconnect* / *Restart* and *Edit session…*. `session_get` has it as `exit_explanation`.
- **Port forwards say why they failed.** A forward that cannot log in without a prompt, or stops by
  itself, says so under Ports on the Session tab and in the log ("Port forwards need a login
  without a prompt: use a key (and ssh-agent for a passphrase)").
- **A one-off command in New session.** The command row's *Other…* takes any command for this
  session (local, WSL or SSH), optionally saved as a launch command.

### Kept from 0.x

Local, SSH and WSL sessions; sleep and wake; restart (single, group, all); restore with Claude
`--resume` and a launch stagger; full-text search over all output, including closed sessions
(for 30 days after they were last seen);
per-folder notes; run commands with `F5` / `Shift+F5`; git chip, fetch, fast-forward pull, switch
branch and worktrees (read-mostly: no commit, push or merge); Open with… detection; Windows
Terminal profile import; OSC 9001 shell integration; close warnings for busy sessions; Recently
closed (`Ctrl+Shift+T`) and Recent sessions (`Ctrl+Shift+E`); `.csm` backup export and import;
file drop; Claude slash-command menu; `--clean`.

### Security

- **MCP clients and paired devices may change only cosmetic settings** with `settings_set` (an allow-list; the rest is changed in the app). Paired devices are refused the "decides what runs" tools like MCP clients, and may not turn remote access off or revoke every device.
- **Git cannot run repository-defined programs**: every git call the app makes disables `core.fsmonitor`, the untracked cache and the `ext::` transport, so opening a session in a copied repo cannot run its configured programs. Hooks still run for commits and other operations you start.
- **Importing a backup** no longer takes its default command, launch commands or Claude commands unless you tick the new box; the preview lists each session's SSH and run commands, and a network or relative SSH config path refuses the import. **Exporting** needs a `.csm` name, never replaces a file unless `overwrite` is set, and never writes the API key.
- **Project docs** are read only from sessions' folders for MCP clients; links and network folders are refused. The Review add-on only works on repositories CSM knows (no network paths, at most 32 per caller).
- **Add-on pack palette commands** may call only read-only and navigation tools, and a plugin screen button may open only its own add-on's screens.
- **A terminal can set the clipboard (OSC 52) only while it is the focused session**, and a toast says which session did.
- **The terminal holds up against hostile output** (SEC-1, SEC-2, SEC-30): over-long escape strings (titles, links, OSC payloads) are cut, a cell keeps at most 16 combining marks, and replies to the program are dropped once a backlog builds up. What you type is never dropped.
- **Pasting** (SEC-28): pasting several lines into a program that did not ask for bracketed paste (a shell) asks first, since each line runs as it arrives; a paste is capped at 8 MiB; hidden (concealed) text is blanked in copies. A theme's font is checked before it is used and refused with a toast if it is broken (SEC-31).
- **Consent cards come one at a time** (SEC-7, SEC-8, SEC-18, SEC-23, SEC-27), with "+N waiting", a cap on how many a client may queue, invisible characters shown, and a short delay before a button can be pressed so a held key cannot answer one.
- **Paired devices are trusted per device** (SEC-9): a device you pair is not trusted unless you tick "Trust this device (no prompts)"; an untrusted device needs your approval on the office screen before it types into a session or starts a process, and cannot answer those approvals itself. Existing pairings were migrated as trusted. `peer_device_trust` (the app only) and a Trusted box per device change it.
- **Remote access holds up better** (COR-19 to COR-26, COR-50, SEC-33 to SEC-39): a Wi-Fi flap or a listener restart no longer makes a remote window give up for good (it takes five silent closes in a row during the handshake before calling it a refusal); a reconnect starts each terminal's follower over, so half an old screen is never glued to a new one and a lost follower asks for a fresh screen instead of resuming; a connection gets its Welcome before it is sent anything else; an open pairing link is not replayed to the relay after it expired and is sent to a relay you set up after opening it; **you choose Viewer, Operator or Full when you allow a pairing** (Full by default); the office clamps the relay's announced rates so one frame always fits and sends control messages first; one stalled device no longer holds up the others (each connection has its own bounded queue and writer, and consent answers are capped); a host added without a name gets a short valid name; a device may hold up to four connections at once (the oldest beyond that is replaced) instead of a second one cutting off the first. Security: remote access that comes back at start says so ("Remote access resumed: N devices, listening on ..."), and a saved "every interface" choice is only honoured when its keyed hash (key in the keychain) shows this app wrote it, otherwise the office listens on this PC only until you confirm it in Remote access; the relay enrolment token is saved with its address and dropped if the address differs; the pre-authentication pool is separate for direct and relay connections, limited per address, evicts the oldest connection when full, expects the first frame within 3 s, and a pairing offer is no longer used up by anyone who saw its cleartext id; **each new pairing gets its own random relay routing token** (pairings made before keep the token derived from the device key until you pair again; an older laptop pairing with this office, or this laptop with an older office, falls back to that as well); the log records session-content reads and terminal subscriptions, counts repeats instead of writing them, and keeps five rotated files; keys are never written when the folder cannot be limited to your account, and the limit names your account by the SID of the process token, not by environment variables.

- **A plaintext 0.x API key is no longer kept** (SEC-25): version 2 never uses it, so it is not written to `state.json`, its `.bak`, the snapshots or an export, and an old one is removed from those files at start.
- **Claude config backups and `csm setup`** (SEC-24, SEC-40, SEC-41): the `~/.claude.json` copies are named after the folder plus a short hash of its path (no collisions between same-named profiles), kept in the local (not roaming) app data, private (0700/0600 on Unix) and pruned, torn copies included. `csm setup` copies the original file mode to its config and backups, writes through a symlinked config, makes temp files with `create_new`, keeps the newest three backups, and re-reads the file just before the rename and stops if it changed. The start-up repair of moved registrations waits while a Claude process is running.
- **The per-session MCP config folder** (SEC-26) is per-user (local app data, or `XDG_RUNTIME_DIR`), never the shared temp folder; 0700, refused if owned by someone else, files made new with 0600.
- **A beta's first-run copy** of the stable app's data leaves out remote access (`peer`), paired hosts (`peer-client`) and the Claude config backups (SEC-49).
- **Cleanup batch** (SEC-29, SEC-61 to SEC-65, COR-4, COR-9, COR-14, COR-17, COR-18, COR-46 to COR-49): a link in a remote window that points at a private network (192.168.x, 10.x, `.local`, a bare host name, link-local, IPv6 unique-local) asks before it opens, like a loopback link; `peer_status` hides the pairing check code from everyone but the app's window; a remote window will not mirror more than about 4 million terminal cells in all; add-on tool text reaching MCP clients is labelled as written by the add-on; the add-on confirm shows deeply nested parameters in full; on Windows the discovery folder `Craft` is limited to your account when it is created. A custom Shift+punctuation chord is no longer shadowed by the same chord without Shift. An agent can no longer edit a task after handing it in for review. The quit's start gaps are measured from the real previous start. The Windows environment block keeps `=C:`-style variables, a failed exit-monitor duplicate or a failed reader or writer now kills the new process instead of reporting it exited, and a failed Job Object is logged as an error.
- **A hardened release pipeline** (SEC-89 to SEC-94): building and signing run on separate runners, so the Windows and Apple signing keys never share a machine with the compiler or third-party build code; signing and package publishing sit behind protected GitHub environments; the winget submission uses one komac release checked against a pinned SHA-256 instead of an action that installed the newest one unchecked; tag builds no longer restore build caches.
- **Releases only publish what was built from the tag**, and a hotfix on an older line (2.0.1 after 2.1.0) no longer takes the "latest" release from the newer one (SEC-93).
- **A repository's filter programs no longer run while the app reads it** (SEC-70): a repo's config can name a program for a filter driver, and git ran it on a plain `git status` once a file's timestamp changed. The app's own status, diff and file reads now switch off every driver the repository's config sets (your own global ones, such as Git LFS, stay on). Pull, switch and other operations you start keep them.
- **A dropped file's name can no longer run code** (SEC-71): on Windows a dropped path is put in double quotes, and PowerShell and Git Bash still run `$(...)`, `$var` and backticks there. A path with `$`, a backtick or a curly double quote is now left out of the drop, like one with a `"`; the other dropped paths still go in.
- **Pasted text no longer runs without your OK in a plain shell** (SEC-72): a program that has not turned on bracketed paste (cmd, Windows PowerShell 5.1, plain `sh`) reads a line break as Enter. Pasting one line that ends in a line break now leaves the break out, so the line waits at the prompt; several lines still ask first. `session_send_text`, `session_send_text_many` and `task_assign` without `submit` leave out a trailing line break there and refuse text with a line break inside. Such a paste also drops bidi controls, zero-width characters and the BOM, which could make it read differently from what runs.
- **Tokens printed in a session stay out of the search index** (SEC-73): every line of output is stored on disk for search, and `claude setup-token` (run by the NEXUS add-on) prints a long-lived token. Anthropic, OpenAI, GitHub, AWS and Slack tokens are now stored as their prefix and `…[redacted]`, and a private key's body is not stored at all. The terminal itself still shows them.


### Fixed

- **Resizing no longer freezes the window** (#200, #201). On Windows the app now draws with DX12
  (GL as the fallback) instead of Vulkan, which wgpu picked first: AMD's Vulkan driver stalled about
  2 s on every resize, so maximize and restore froze the window for seconds. On DX12 a resize takes
  well under a tenth of a second. The `WGPU_BACKEND` environment variable still overrides the choice.
- **Open folder uses your file manager.** It goes through the Shell's default verb, so a
  replacement for Explorer (File Pilot, Directory Opus) opens it; Explorer is the fallback.
- **The quit prompt counts only sessions that are really busy**: a running process that reports
  working or waiting, or is printing. A quiet session with an old "needs you" alert, or one whose
  process already ended, no longer makes the app ask.
- **"Open Review" from the palette opens the review.** Typing it listed the add-on's own *Open the review* command first, which failed without a project, in a toast that looked like a success. Now the screen's row comes first, *Open the review* opens on the active session's project, a failed command shows a red error toast that stays longer, and the add-on host logs add-on start, screen opens and screen errors at info level.

- **Suggestions fit the OS on Linux and macOS.** A fresh install's launch-command list offers `bash` on Linux and `zsh`, `bash` on macOS instead of `pwsh` and `cmd` (a saved list is never rewritten), and *Open a shell here* starts your login shell (`$SHELL`) rather than `pwsh`. WSL, which exists only on Windows, is gone from the new-session dialog (the *Where* row and Alt+R) and from the Open with settings; a WSL session restored from a Windows backup says it cannot start there instead of trying.

- **An older pre-release can no longer silently replace a newer one** (SEC-48): the MSI records a build order (see `docs/release.md`, "Version scheme") and refuses to install an older build over it, with `ALLOWOLDER=1` as the way round it. Dev builds neither check nor record.
- **A full disk no longer makes saving fail silently** (COR-5): a red strip under the title bar says sessions are not being saved, the save is retried with backoff, and it clears (with a toast) when a save works.
- **A `state.json` that is locked or unreadable is never replaced** (COR-6): the app retries the read, then starts read-only (nothing saved, nothing moved aside) with a notice, instead of treating it as corrupt and saving an empty state over it. Likewise `tasks.json`, and the Review add-on's threads (COR-28), which also keep memory and disk in step when a save fails.
- **Quit waits for a restart's old Claude** before it checks `~/.claude.json` (COR-7), and a restart whose worker thread cannot start no longer leaves the session stuck or the restart guard held (COR-8).
- **`csm setup` exits non-zero** when a client was blocked or a named one was not written (COR-30), and an update merges into the existing entry, keeping extra arguments and `env` (COR-31).
- **Beta to final** (COR-36): the stable app's first run offers to import a beta's sessions and groups (*Import from the beta*, tool `state_import_beta`). The beta's first-run copy skips a live database's `-wal`/`-shm` files and retries a partly done copy (COR-37).
- **Switching groups in a remote window** (clicking a group tab, or the next/previous tab keys) now switches the laptop's own window. It used to do nothing there and switch the office's window instead. Focusing a session from the laptop (a group tab, or a click) no longer moves the office's window either: the office only wakes the session and marks its results seen; its own focused session and group tab stay where you left them.
- **A narrow inspector no longer cuts its content off at the right edge.** It is dragged no narrower than 300 px and never so wide that the panes keep under 360 px; at any width every tab fits: long branch, upstream, worktree and command names end in `…` (paths lose their middle) with the whole name on hover, prose wraps, and button rows wrap onto a second line. The sidebar's Sessions header shortens its count (`2 · 30`, the whole count on hover) or hides it instead of running under its buttons, and group header names are cut before their count.

<!-- SSH session UX (feat/ssh-session-ux) -->
- **Saving an SSH session in Edit session no longer drops its config file and remote command**, and
  *Reopen closed session* keeps them (and the key file and the re-run setting).

### Fixed (runtime)

- **Remote Control shows on a resumed session** (for example after a restart restores your sessions). Claude Code reconnects it silently and writes no new line to the transcript, so the badge never appeared. CSM now also reads Claude's own `<config dir>/sessions/<pid>.json` file (`bridgeSessionId` present means on, with its claude.ai link), which decides on or off when it belongs to the running process; with no such file (older Claude) the transcript rule applies as before. Works with the usage add-on on or off.
- **`csm` and `csm mcp` no longer pick the highest pid** (COR-2): a `--clean` or scratch instance is skipped by default, `--instance <pid|state-path>` / `CSM_INSTANCE` select one, and a second launch is handed only to an instance on the same state file.
- **A relative add-on program** (`./bin/server.exe`) runs from the add-on folder on Windows (COR-27); one that leaves the folder is refused.
- **`addon-enable --version` and `update-dismiss --version`** work as flags again (COR-29); only names that really collide are reserved.
- **Stopping a process add-on ends its whole tree** (COR-32), not just the direct child.
- **Session summary** queues a second call that arrives while it waits for the app instead of dropping it (COR-33).
- **Overlapping add-on scans** install only the latest result (COR-34).

### Changed

- **Restored sessions do not notify** (popups or screen-text alerts) until you have addressed them.
- **`csm doctor`** reports its channel, the app id it looks for and which apps are published, and
  any crash reports the app or `csm` saved.
- Development (dispatch) builds are signed and verified like release builds.
- **A slashed zero in the terminal**: at small sizes the dot inside the default font's `0` filled in and
  it read as an `8`. The default terminal font now draws `0` with a slash through it. A font you
  chose yourself (`--font`) is drawn as designed.
- **A Sleep button in the pane header**, left of Minimize: ends the process and keeps the session in the sidebar (`session_sleep`). A header too narrow for it leaves Sleep to the Actions menu.
- **Starting a run that is already running shows it instead of restarting it.** Clicking a running run in the pane header, its dropdown, the Runs tab, the menus or the palette, or pressing `F5`, opens its output and leaves it running (the Run button reads "Running"). **Restart** is separate (`run_restart`, `Ctrl+Shift+F5`, a Restart row beside Stop) and asks first when the run has been going for more than a few seconds; the `run_start` tool no longer kills a running run.
- **Quitting closes Claude sessions several at a time** (Settings > General > "Claude sessions closed at once when quitting", `QuitClaudeConcurrency`, default 4, 1 to 8). With about 70 Claude sessions a quit took 5 to 8 minutes; it now takes around a minute and a half. Claude rewrites `~/.claude.json` as it exits, so the quit keeps a copy of it first and restores that copy if the file is left unreadable (some individual updates to it can still be lost); set the number to 1 for the old one-at-a-time quit. The shutdown board says how many close at once and shows several rows closing together. See docs/quit.md.
- **The terminal scrollback is a setting** (Settings › General › Storage, "Scrollback per session", `TerminalScrollbackLines`, 500 to 100,000 lines; the default stays 10,000). Every session kept 10,000 lines at full width, 30 to 50 MB for a busy wide session and gigabytes with many sessions open; lowering it now frees that memory. A session takes a new value from its next start; running ones keep theirs.
- The relay server (`csm-relay`) and the Phone remote add-on moved out of this repository to the private
  `umage-ai/csm-relay` repository, until they are released. The wire protocol CSM uses for its own
  peer link is vendored in `vendor/csm-remote-proto`. CSM ships no phone add-on sample any more.
- The fixed 1–18 pane layouts become the Grid layout; the default is Side by side.
- The pane toolbar becomes a slim header with one Actions menu.
- Imported sessions arrive asleep (0.x started them).

### Platforms

Windows 10 (1903 or later) and Windows 11, x64. macOS and Linux are not released yet: the release
workflow builds test packages for both (a `.deb`, an AppImage and a tarball for x86_64 and
aarch64 Linux, a universal `.dmg` for macOS), but they are not published, and a few gaps remain
before they are (docs/distribution.md, "Runtime gaps").
