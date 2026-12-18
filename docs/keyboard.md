# Keyboard

Most of CodeShellManager can be driven from the keyboard, and the keys can be changed. This page
lists them and how to change them. The list in the app (`F1`, `Ctrl+/` or `?`) is the same table,
and it is always up to date with your own settings. Some parts still need the mouse (the Grid menu,
for one); `docs/design/keyboard.md` has the current list of gaps.

## Keys

| Key | Action |
|---|---|
| `Ctrl+K` | Command palette: every command, by name |
| `Ctrl+T` | New session |
| `Ctrl+Alt+T` | Duplicate the active session |
| `Ctrl+Shift+T` | Reopen the last closed session |
| `Ctrl+W` | Close the active session, or put it to sleep when the setting for the ✕ button says so |
| `Ctrl+Shift+R` | Restart the active session |
| `F2` | Rename the active session (or the focused row or group) |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous session in this group |
| `Ctrl+Shift+Up` / `Ctrl+Shift+Down` | Session above / below in the sidebar, across groups |
| `Ctrl+Shift+PgUp` / `Ctrl+Shift+PgDn` | Group above / below (its session you last used) |
| `Ctrl+Shift+Left` / `Ctrl+Shift+Right` | Back / forward through the sessions you focused |
| `Ctrl+J` | Next session that needs you |
| `Ctrl+Shift+E` | Recent sessions (Enter: the previous one) |
| `Ctrl+1` … `Ctrl+9` | Rail tabs (1 is All) |
| `Ctrl+Alt+PgUp` / `Ctrl+Alt+PgDn` | Previous / next rail tab |
| `Ctrl+PgUp` / `Ctrl+PgDn` | Previous / next add-on screen tab (while one is open) |
| `Ctrl+Alt+Arrows` | Focus the pane in that direction |
| `Ctrl+Alt+Shift+Arrows` | Swap the active pane with the one in that direction (Move left / right / up / down; the session list follows) |
| `Ctrl+F` | Search all output and notes |
| `Ctrl+I` | Show or hide the inspector |
| `Ctrl+Shift+N` | Notes for the active session |
| `Ctrl+.` | The active pane's menu |
| `Ctrl+Shift+C` | Copy Claude's last reply (nothing selected) |
| `F5` / `Shift+F5` / `Ctrl+Shift+F5` | Run (shows it if running) / stop / restart (asks first) the default run command |
| `Ctrl+,` | Settings |
| `Ctrl+Alt+R` | Open a remote window onto a paired computer: with one, its window; with several, a picker (most recently used first); with none, the connect dialog. A window already open comes to the front |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Larger / smaller / 100% interface |
| `F10` | Main menu: every action, by area |
| `Shift+F10` | Menu of the focused item (outside the terminal) |
| `F6` / `Shift+F6` | Next / previous keyboard region (title bar, rail, sidebar, screen tabs, panes, inspector); the focus goes to the region's shown item |
| `Esc` | Close a menu, panel or dialog; from a region, back to the terminal |
| `Shift+PgUp` / `Shift+PgDn`, `Ctrl+Shift+Home` / `Ctrl+Shift+End` | Scroll the terminal a page; its top / bottom (fixed) |
| `F1`, `Ctrl+/`, `?` | The keyboard list |

Chords that stay fixed: the arrows, Home, End, Enter and Space in lists and menus; Tab and
Shift+Tab in dialogs and the quick-open; Left and Right on the quick-open command row; Ctrl+Enter
to start a session and keep the panel open; Ctrl+click on a link; Ctrl+Alt+C to copy a selection
from a Claude pane as shown.

## Moving between sessions

The session, group and back/forward keys work from anywhere in the main window, a focused terminal
included (in a torn-off window they go to its program), and the
keyboard stays in (or moves to) the terminal of the session they land on, so you can type at once.

- **Up and down** follow the sidebar as it is drawn: each group in order (worktrees under their
  repository, live sessions before sleeping ones), then the ungrouped. With group headers, a
  collapsed group is passed over; with the rail, the rail switches to the group of the session you
  land on. They stop at the first and the last session rather than wrapping round.
- **Group up and down** land on the session you last used in that group, else its first one (the
  ungrouped: always the first).
  Groups with no awake session are passed over.
- **Back and forward** work as in a browser: Back returns to the session you were in before,
  Forward undoes Back, and focusing a session any other way clears what Forward can reach.
- Sleeping sessions are skipped and never woken; closed ones drop out of the history.
- In a text field (Settings, a name you are typing) these keys stay with the field, which selects
  words and lines with them.
- `Ctrl+Tab` keeps its own behaviour: it wraps round the live sessions of the rail's tab.

PowerShell (PSReadLine) selects a word with Ctrl+Shift+Left and Right, and loses that while
CodeShellManager is in front. Rebind *Back* and *Forward* in Settings › Keyboard if you need it
(Ctrl+Alt+Home and Ctrl+Alt+End are free, for one). Editors that use Ctrl+Shift with the arrows or
PgUp and PgDn (micro, a configured emacs or nvim) lose those the same way.

## Scrolling a terminal

`Shift+PgUp` and `Shift+PgDn` scroll the focused terminal a page (one line stays in view), and
`Ctrl+Shift+Home` and `Ctrl+Shift+End` jump to the top and the bottom of its scrollback. Typing goes
back to the bottom. A full-screen program (vim, less, htop) has no scrollback, so it gets these keys
itself.

## Menus and lists

- In any menu, Up and Down move, Home and End jump, Enter or Space picks, Right opens a submenu,
  Left closes it, and Esc closes the menu. Pressing a letter picks the item with that underlined
  letter.
- In the sidebar, Up and Down move between rows, Shift+Up and Shift+Down extend the selection,
  Space selects the focused row, Enter focuses its session.
- Dialogs: Tab moves between the controls, Enter presses the focused button (or the default one),
  Esc cancels.
- F6 moves the focus into a region and the arrows then work in it: the sidebar moves between
  rows, the rail and the inspector between their tabs, the screen strip between its tabs.

## Terminals and these keys

Every chord in the table above (not Esc or `?`) is taken from a focused terminal (F6, F10, Ctrl+Alt+Arrows,
Ctrl+1 to Ctrl+9, Ctrl+Tab and Ctrl+J among them), with two exceptions: Shift+F10 stays with the
terminal, and Ctrl+PgUp and Ctrl+PgDn go to the screen tabs only while an add-on screen is open
(with none, a terminal keeps them; vim uses them for its tabs). Programs that use the same keys
(Midnight Commander and htop use F6 and F10, for instance) lose them while CodeShellManager is in
front: rebind them in Settings › Keyboard. Plain keys, Tab, Esc and the arrows
are never taken from a terminal. When Tab moves the focus into a terminal, the focus ring leaves the
list or bar it was on, so the keys you type go where the ring is. While a menu is open, the plain
keys it does not use (Backspace, Delete, the F-keys) and typed letters are not passed on to the
terminal either.

**Shift+Enter** types a newline in the prompt of a program that supports it (Claude Code, OpenCode,
Copilot CLI) instead of sending it. The terminal sends Esc then Enter (the Meta+Enter that Claude
Code's `/terminal-setup` sets up in other terminals), or `CSI 13;2 u` when the program has turned on
the kitty keyboard protocol. A plain shell reads Esc then Enter differently (cmd.exe clears the line
and runs it, for instance): turn off *Shift+Enter inserts a newline* in Settings › Terminal and
Shift+Enter is a plain Enter again. Ctrl+Enter and Alt+Enter are not affected.

## Changing a key

Open **Settings › Keyboard**. It lists every action with its keys.

- Click a key to record a new one: press the keys you want, and Esc cancels.
- **Clear** removes an action's keys. **Reset** puts one action back to its default, and
  **Reset all** does it for every action.

Four rules keep the keyboard usable:

- A key needs Ctrl or must be a function key (F1 to F12). Plain letters, digits, Tab, Alt+letter and
  the arrows are never shortcuts, so typing and the terminal keep them.
- Ctrl+Alt with a letter, a digit or a punctuation key cannot be recorded: on keyboards with an
  AltGr key (Danish, German and others) AltGr arrives as Ctrl+Alt, and AltGr+2 is @, AltGr+7 is {,
  AltGr+E is the euro sign. Ctrl+Alt with an arrow, PgUp, PgDn, Home, End or a function key is
  fine. Whenever a Ctrl+Alt press types a character, it is typed and no shortcut runs.
- A key can belong to one action only. If you record a key another action uses, the change is
  refused and the message names that action. Clear it there first.
- The Ctrl+letter keys a shell or Claude Code needs (Ctrl+A, C, D, E, L, R, U, Z, and Ctrl+W, which
  closes the session by default) cannot be given to another action.

The same is available to agents and scripts: `keymap_list` shows every action with its keys,
conflicts and skipped entries; `keymap_set` sets an action's keys (an empty list clears them);
`keymap_reset` resets one action or all. See [tools.md](tools.md).

Your changes are saved in `state.json`, under `Keymap`, and only the ones that differ from the
defaults are written. A damaged entry is skipped, with the rest of the file kept, and it is listed
by `keymap_list`. An action name this version does not know is kept, for a newer version.
