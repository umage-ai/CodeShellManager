# Installing CodeShellManager on macOS

CodeShellManager 2 runs on macOS 11 (Big Sur) or later. There is one universal app for Apple
silicon and Intel Macs.

Every release on the [Releases page](https://github.com/umage-ai/CodeShellManager/releases) has:

| File | What it is |
|---|---|
| `CodeShellManager-<version>-macos-universal.dmg` | The disk image: drag the app to Applications |
| `CodeShellManager-<version>-macos-universal.zip` | The same app, zipped, without a disk image |
| `SHA256SUMS-macos.txt` | Checksums of the files above |

`CodeShellManager.app` contains `codeshell` (the app), `csm` (the command line and MCP server),
`csm-review` and `csm-session-summary` (helpers for the sample add-ons) and the sample add-ons.

## Disk image

1. Open the `.dmg`.
2. Drag **CodeShellManager** onto **Applications**.
3. Eject the disk image and start CodeShellManager from Applications, Launchpad or Spotlight.

Start it from Applications, not from the disk image or from Downloads: macOS runs an app it has
not moved from a read-only, randomised location ("app translocation"), and paths the app records
(for example by `csm setup`) would then point there.

Updates: install the next release's `.dmg` the same way (replace the app in Applications).

## Homebrew

```sh
brew install --cask umage-ai/tap/codeshellmanager
```

This installs `CodeShellManager.app` in `/Applications` and puts `csm` on your PATH. Update with
`brew upgrade --cask codeshellmanager`. The cask is in umage.ai's own tap and is updated for final
releases only (no betas or release candidates).

## npm

> **Not published yet.** npm packages follow in a later release. Until then, use Homebrew or the
> disk image.

```sh
npm install -g codeshellmanager
```

This installs `csm` and `codeshell` from the package `@umage.ai/codeshellmanager-darwin-universal`,
which holds the same signed `CodeShellManager.app` (no download scripts run). It suits people who
use `csm` from Claude Code or other agents. The trade-off: the app stays inside your global npm
folder, so it is not in Applications, Launchpad or Spotlight; `codeshell` starts it from a terminal.
For the app itself, use the disk image or Homebrew. `csm setup` records the path inside the npm
folder, which changes if you switch Node versions with nvm or similar: run `csm setup` again after a
switch. Published for final releases only.

## Gatekeeper, signing and notarization

Final releases are signed with umage.ai's Developer ID and notarized by Apple, so they open like
any other downloaded app.

Pre-releases (`-beta.N`, `-rc.N`) are notarized too once the signing keys are in place, but may be
built without them; such a build is only ad-hoc signed, and macOS refuses to open it the first time
("Apple could not verify..."). To open it anyway:

- System Settings > Privacy & Security, scroll to Security, and click **Open Anyway** next to the
  message about CodeShellManager; or
- in Terminal: `xattr -dr com.apple.quarantine /Applications/CodeShellManager.app`

To check what you have: `spctl --assess --type execute --verbose /Applications/CodeShellManager.app`
says "Notarized Developer ID" for a notarized build.

The first time a command in one of its terminals touches Desktop, Documents, Downloads or a
removable or network volume, macOS asks whether CodeShellManager may access it. The prompt names
CodeShellManager because macOS attributes the shells it starts to the app.

## `csm` on your PATH

Agents start `csm mcp`, so `csm` must be on PATH. Homebrew and npm do this for you. With the disk
image, link it yourself:

```sh
sudo mkdir -p /usr/local/bin
sudo ln -sf /Applications/CodeShellManager.app/Contents/MacOS/csm /usr/local/bin/csm
```

Then `csm --help` works in a new terminal, and `csm setup` registers CodeShellManager with your
agents.

## Where CodeShellManager keeps its files

| What | Where |
|---|---|
| Sessions, settings, notes, add-ons, the search index | `~/Library/Application Support/CodeShellManager2/` |
| Logs (`codeshell.log`, rotated at 5 MB, three kept) and crash reports | `~/Library/Application Support/CodeShellManager2/logs/` |
| Per-session MCP configs of a run that saves nothing (`--clean`) | `~/Library/Application Support/CodeShellManager2-mcp/` |

The data folder is private: the app makes it 0700 and its files 0600, whatever your umask, and
tightens a folder an older version left readable by other accounts when it starts.

`csm doctor` checks the install and the agent registrations, and points at any crash reports.

## Uninstalling

| Installed with | Remove with |
|---|---|
| Disk image | Quit the app, drag `/Applications/CodeShellManager.app` to the Trash, and `sudo rm /usr/local/bin/csm` if you made that link |
| Homebrew | `brew uninstall --cask codeshellmanager`; add `--zap` to delete the data folders above too |
| npm | `npm uninstall -g codeshellmanager` |

Except `brew uninstall --zap`, none of these delete your data. To remove it too:
`rm -rf ~/Library/Application\ Support/CodeShellManager2`. If you registered `csm` with an agent
(`csm setup`), remove that registration in the agent as well.

## Known differences from Windows

The macOS build is newer than the Windows one. Option types the characters your keyboard layout
puts on it; turn on Settings › Terminal › *Use Option as Meta* for Esc+letter shell shortcuts.
Cmd+C copies and never interrupts; Ctrl+C sends an interrupt. Clicking a notification does not yet
open its session. The full list is in
[distribution.md, "Runtime gaps"](distribution.md#7-runtime-gaps-on-linux-and-macos).
