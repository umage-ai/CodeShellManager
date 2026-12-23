# Releasing CodeShellManager 2 on Windows, as a drop-in replacement for the WPF app

Since 2.0.0 (`v2` merged into `main`), version 2 is **the** CodeShellManager. People who have the
WPF app (0.x, last release v0.11.0) installed by MSI, winget (`UmageAI.CodeShellManager`) or
Chocolatey (`codeshellmanager`) must get version 2 through the upgrade they already use, keep
their sessions, and never lose the WPF app's data.

This file is the audit behind that (every identity the two apps carry and what version 2 does
with it), the release checklist, and the decisions still open. The user-facing version is
[upgrading.md](upgrading.md); keep the two in step. Linux and macOS packaging lives
in its own workflow and is not covered here.

Sources compared: the WPF app at `main` (`installer/CodeShellManager.wxs`,
`.github/workflows/{build,winget,chocolatey}.yml`, `.chocolatey/`, `src/CodeShellManager`) and
this branch (`installer/CodeShellManager2.wxs`, `.github/workflows/{release-v2,winget,chocolatey}.yml`,
`.chocolatey/`, `apps/codeshell`, `crates/csm-engine/src/persist.rs`).

## Channels

`installer/CodeShellManager2.wxs` builds two products from one source, chosen with
`-d Channel=`:

| | **stable** (rc and final tags) | **beta** (`-beta.N` tags) |
|---|---|---|
| Product name (Add/Remove Programs) | CodeShellManager | CodeShellManager Beta (was "CodeShellManager 2 Beta"; same UpgradeCode, so older betas upgrade in place) |
| UpgradeCode | `3F7A9B1C-2D5E-4F8A-B0C3-6E1D9A4F2B7E` (the WPF app's) | `8B16A8B3-05F0-4048-B8DD-40B3AC84FF55` (its own) |
| What it replaces | the WPF app (any 0.x), earlier v2 stable builds, and any beta (found by the beta's UpgradeCode, not its name) | earlier betas only |
| Install folder | `C:\Program Files\umage.ai\CodeShellManager` (0.x and older 2.x: `C:\Program Files\umage\CodeShellManager`; see "The install folder moved") | `C:\Program Files\umage.ai\CodeShellManager Beta` (older betas: `...\umage\CodeShellManager Beta`) |
| Start menu / desktop / toast header | `CodeShellManager` | `CodeShellManager Beta` |
| AppUserModelID | `UmageAI.CodeShellManager` | `UmageAI.CodeShellManager.Beta` |
| HKCU key (shortcut key paths) | `Software\umage.ai\CodeShellManager` | `Software\umage.ai\CodeShellManager2Beta` (internal; the old `Software\umage\...` key is left behind in each user's hive, nothing reads it) |
| Compiled-in channel (`CSM_CHANNEL`, `csm_core::channel`) | `stable` (also every local and dev build: unset = stable) | `beta` (set by `release-v2.yml` from the tag) |
| Data folders | `%APPDATA%\CodeShellManager2`, index in `%LOCALAPPDATA%\CodeShellManager2` | `%APPDATA%\CodeShellManager2-Beta`, index in `%LOCALAPPDATA%\CodeShellManager2-Beta` |
| IPC app id (craft-ipc discovery records; Windows pipe `craft-<user>-<app id>-<pid>`) | `codeshell` | `codeshell-beta` |
| Per-session MCP configs when nothing is saved | `<local app data>\CodeShellManager2-mcp` (Linux: `$XDG_RUNTIME_DIR/CodeShellManager2-mcp`; never the shared temp folder) | `<local app data>\CodeShellManager2-Beta-mcp` |

**Beta data:** a beta build keeps its own data folders, so a beta installed
beside the stable app after 2.0 never shares its state. On its first start, when
`%APPDATA%\CodeShellManager2-Beta` does not exist yet, it copies the stable folders (roaming and
local) once per folder (`persist::seed_beta_in`: into a `.copying` folder, then renamed, with a
`.csm-seed-done` marker inside, so a copy cut short is redone, and a roaming copy that worked beside
a local one that did not is retried for the local one on the next start), so testers keep their
sessions, notes and add-ons. Left out of the copy: the stable app's remote-access identity and
enabled listener (`peer`), its paired hosts (`peer-client`) and its Claude config backups
(`claude-config-backups`), so a beta starts with remote access off and nobody paired; and a
database's `-wal`, `-shm` and `-journal` side files, which the stable app may be writing. Never the
other way: a stable build never reads or writes the beta folders on its own (see "Beta to final"
below for the one thing it offers). Not for `--clean`, `--config-dir`, `CSM_CONFIG_DIR`,
`CSM_STATE_PATH` or a portable install. A beta `csm` only finds a beta app (the app id), and
`csm --start` starts the `codeshell.exe` beside it before looking on PATH (with both installed,
PATH could hold the other channel's). The Linux and macOS packages have no separate beta
install, so `release-v2-unix.yml` builds the stable channel.

**Beta to final (COR-36).** A tester who moves from a beta to the final release would otherwise
start the stable app empty beside a full `CodeShellManager2-Beta` folder. So on the stable app's
first run (no `state.json` and no `.bak` of its own; not `--clean`, not a custom state location),
when `%APPDATA%\CodeShellManager2-Beta\state.json` exists, a strip under the title bar offers
*Import from the beta*. It runs the tool `state_import_beta` (the app and the CLI, `csm
state-import-beta`; MCP clients are refused): the beta's groups and sessions that are not here yet
arrive asleep, by id, and the beta's file is only read. Settings, notes and add-ons are not copied
(copy the folder by hand for those); *No thanks* hides the offer, and it is not made again once the
stable app has a `state.json` of its own. A 0.x import on the same first run is separate.

The beta keeps its own identity so testers can run it beside the WPF app; a beta never
upgrades or removes the WPF app. Release candidates use the stable channel so the real upgrade
path (WPF app to version 2) is what gets tested before the final release.

## Identity table

"Must match" means version 2 must carry the WPF app's value or the upgrade breaks. Values are
for the stable channel.

| Identity | WPF app (0.x) | Version 2 (stable) | Status |
|---|---|---|---|
| Product name (MSI `ProductName`, ARP DisplayName) | `CodeShellManager` | `CodeShellManager` | Must match (winget and Chocolatey find the installed app by it). Matches. |
| Manufacturer / ARP Publisher | `umage.ai` | `umage.ai` | Must match (winget correlation). Matches. |
| MSI UpgradeCode | `3F7A9B1C-2D5E-4F8A-B0C3-6E1D9A4F2B7E` | same | **Must match**: it is how MSI MajorUpgrade, and winget's installed-package correlation, find the WPF app. Changed from the beta's code for the stable channel. |
| MSI ProductCode | new per build (WiX `*`) | new per build | Must differ per version (major upgrade). OK. |
| MSI scope | `perMachine` | `perMachine` | **Must match**: a major upgrade only sees products of its own scope. Matches. |
| MajorUpgrade | default (no same-version upgrade) | `AllowSameVersionUpgrades="yes"` (re-installing the same build repairs it; pre-releases are ordered by the build-order guard, see "Version scheme") | Fine; WiX warns ICE61, expected. The old product is removed before the new one is installed (default schedule). |
| MSI ProductVersion | `0.11.0` (tag version) | final: `2.0.0` (tag version); rc: `2.0.0.(100+N)`; beta: `2.0.0.N`; dev: `2.0.0.0` (see "Version scheme") | 2.x > 0.x, so every v2 build upgrades the WPF app. A final is exactly the tag version, as the WPF app's were, so ARP shows the version winget and Chocolatey publish. |
| Package version (winget, Chocolatey, tag) | `0.11.0` | `2.0.0` | Decided: version 2 starts at 2.0.0. Higher than 0.11.x for every package manager. |
| Install folder | `ProgramFiles64\umage\CodeShellManager` | `ProgramFiles64\umage.ai\CodeShellManager` | **Differs on purpose** (the company name reads "umage.ai" everywhere). A clean break: the upgrade removes the WPF app (its files and its folder, when empty) and installs into the new folder. See "The install folder moved". |
| Main exe | `CodeShellManager.exe` | `codeshell.exe` (GUI) + `csm.exe` (CLI, MCP) + `csm-session-summary.exe`, `csm-review.exe` | Differs. See Decisions. Start-menu and desktop shortcuts are re-created (pointing at `codeshell.exe`). No `CodeShellManager.exe` ships: the folder changed, so a pin to the old path breaks either way (re-pin). |
| `csm` CLI on PATH | none | install folder appended to the system PATH | New. `csm --start` finds `codeshell.exe` beside `csm.exe` (craft-ipc `resolve("codeshell")`), which is one reason not to rename the exe. |
| Start menu shortcut | `Programs\CodeShellManager\CodeShellManager.lnk` (+ Uninstall) | same names; now carries the AppUserModelID | Matches, so the upgrade replaces it rather than adding a second entry. |
| Desktop shortcut | `CodeShellManager.lnk` | same | Matches. |
| AppUserModelID / toasts | none (tray balloon tips) | `UmageAI.CodeShellManager`, on the Start-menu shortcut and in `codeshell.aumid` beside the exe | New. Toast header shows "CodeShellManager". |
| Registry (HKCU) | `Software\umage\CodeShellManager` (StartMenu, Desktop: shortcut key paths) | `Software\umage.ai\CodeShellManager` (same values) | Differs (company name). Only shortcut key paths; the old key is removed with the old product for the installing user. |
| Protocol handlers / file associations | none (`.csm` backups only through file dialogs) | none | Nothing to migrate. |
| Autostart | none | Optional sign-in entry (HKCU Run), written by the app (Settings → General → Start-up). The MSI repairs it after an upgrade (`--autostart-refresh`, after `InstallFiles`) and removes it on uninstall (`--autostart-remove`) when it starts this exe | An old entry is repointed to the new exe; see "What holds the old exe path". |
| Explorer right-click entry | none | Per machine, written by the MSI (component `ExplorerVerb`, removed by the uninstall): `HKLM\Software\Classes\Directory\shell\<verb>`, `...\Directory\Background\shell\<verb>` and `...\Drive\shell\<verb>`, each with the verb text as its default value, `Icon` = `"<install>\codeshell.exe"` and a `command` subkey = `"<install>\codeshell.exe" --open-folder "%V"`. `<verb>` is `CodeShellManager` (stable, text *Open in CodeShellManager*) or `CodeShellManagerBeta` (beta, text *Open in CodeShellManager (Beta)*), so both channels coexist. The per-user off switch (Settings, `app_explorer_menu_set`) writes a string value `LegacyDisable` under `HKCU\Software\Classes\<same key paths>` and removes it (and the keys it leaves empty) when turned back on; the app never writes HKLM. `codeshell.exe --open-folder` only opens the New session dialog on the folder, in the running app when there is one (`session_new_dialog`). | New. Classic menu only: Windows 11 shows it under *Show more options*. |
| Single instance | none | One app per state file: a second launch asks the running app to show its window and exits. Not for `--clean`, `--demo` or `--remote`. The IPC endpoint is per channel (`codeshell` / `codeshell-beta`) | Two copies with different state files, or a stable and a beta, can run side by side; see Risks. |
| Data folder | `%APPDATA%\CodeShellManager\` : `state.json`(+`.bak`), `output.db` (search index and notes), `crash.log`, `update-cache.json`, `webview2\` | `%APPDATA%\CodeShellManager2\` : `state.json`(+`.bak`), `addons\`, `addon-data\`, `logs\` (`codeshell.log`, `crash-*.log`, `run-state`); index in `%LOCALAPPDATA%\CodeShellManager2\` (beta: `CodeShellManager2-Beta`, see Channels) | Deliberately separate: the formats differ and the WPF app's folder stays as it was, so a rollback to 0.x finds its data. |
| First-run migration | n/a | On a true first run (no v2 `state.json` or `.bak`, default location, not `--clean`), `codeshell` imports the WPF app's sessions and groups (`state_import_wpf`, sessions arrive asleep), the settings that map onto version 2's (table "0.x settings" below), its Open with list **as a pending offer** (a one-time card, see below) and project notes (`notes_import_wpf`), on a background thread | Reads the WPF files only; never writes or deletes them. Not imported: search history (output.db's indexed output) and the settings marked "not carried". The empty screen and the palette still offer the import by hand, which does the same. |
| Uninstall | removes program files and shortcuts; leaves `%APPDATA%\CodeShellManager` | same; leaves both data folders; removes the PATH entry | OK. |
| Update check | GitHub `releases/latest` of `umage-ai/CodeShellManager`, compared as `Version` | the same endpoint (a pre-release build reads the release list), a title-bar badge, `update_check`, setting `CheckForUpdates` (see "Update check") | A v2 final published as "latest" makes every running WPF app say "Update available 2.0.0" (pre-releases do not). 0.x's releases (below 2.0.0) are never offered to version 2. |
| Authenticode signing | Azure Trusted Signing (`azure/trusted-signing-action@v2.0.0`) on `CodeShellManager.exe` and the MSI; secrets `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET`, `AZURE_SIGNING_ENDPOINT`, `AZURE_SIGNING_ACCOUNT`, `AZURE_SIGNING_PROFILE` | same action and secrets, on `codeshell.exe`, `csm.exe`, `csm-session-summary.exe`, `csm-review.exe`, the MSI's close helper `csm-installer-close.exe` and the MSI (never Microsoft's ConPTY files) | Already ported. Added: signatures verified (and the signer subject checked) before publishing; any tag build (beta, rc, final) refuses to publish unsigned. The Chocolatey workflow checks the signer subject too. |
| winget | `UmageAI.CodeShellManager`, MSI, `installers-regex '\.msi$'`, komac via `vedantmgoyal9/winget-releaser@v2`, secret `WINGET_TOKEN` (classic PAT, `public_repo` + `workflow`), fork sync of `umage-ai/winget-pkgs` | same id and secret; refuses pre-release and pre-2.0 tags; komac 2.17.2 pinned by SHA-256 and run directly (no winget-releaser, SEC-89); checks the MSI's signer; fork owner from the `WINGET_FORK_OWNER` variable (default `umage-ai`) | komac reads ProductCode, UpgradeCode, scope and installer type from the new MSI. Same UpgradeCode keeps `winget upgrade` working. |
| Chocolatey | `codeshellmanager`, wraps the release MSI (`Install-ChocolateyPackage`, `/qn /norestart`), secret `CHOCO_API_KEY`, WebView2 check | same id, secret and MSI name pattern (`CodeShellManager-<ver>-Setup.msi`); WebView2 check dropped; uninstall matches exactly `CodeShellManager` (not a beta); package files taken from the tag; MSI signature checked | `choco upgrade` runs the new MSI, which major-upgrades the WPF app. |
| Release assets | `CodeShellManager-<ver>-Setup.msi`, `CodeShellManager-<ver>-win-x64.zip` | same names | Matches (Chocolatey and winget depend on the MSI name/extension). |
| Exe version resource | ProductName CodeShellManager (from .NET) | ProductName/FileDescription `CodeShellManager`, CompanyName `umage.ai` (set in `apps/codeshell/build.rs`) | Fixed on this branch (was the crate name). |
| Window title, About, tray | "CodeShellManager" | "CodeShellManager" (About said "CodeShellManager 2" and "beta" always) | Fixed: About says "pre-release" only for a pre-release version; the heading is "CodeShellManager". The version shown is the workspace version, which the release workflow stamps from the tag; local builds say 0.0.1. |
| Import wording | n/a | "Import from CodeShellManager (WPF)" (button, palette) | Renamed to "Import from CodeShellManager 0.x" (and the notes import likewise): people know the old app by its version, not its UI toolkit. |
| Third-party licences | n/a | `about.toml` / `about.hbs` configured, never generated | Fixed: the release workflow runs cargo-about and ships `THIRD-PARTY-LICENSES.html` in the MSI and zip. |
| Binary size | n/a | about 8 MB larger than before | The Simplified-Chinese UI's CJK fallback, Noto Sans SC Regular (`crates/csm-ui/assets/fonts/NotoSansSC-Regular.otf`, 8.33 MB), is `include_bytes!`-ed into `csm-ui`, so `codeshell.exe`, the MSI and the portable zip all grow by that much. Expected, not a regression; see `docs/i18n.md` ("Fonts"). |

## Release checklist (Windows)

Nothing here runs without the maintainer's say-so. Tags are created by hand.

1. **Before the first stable build:** merge `v2` into `main` (see "Merging into main" below).
   - [ ] **Merge #203 (v2 into main) before tagging 2.0.0.** Until then `main` holds the old,
     unhardened `winget.yml` / `chocolatey.yml`, which a dispatch without `--ref` runs.
   - [ ] The GitHub settings in "Manual hardening" below (environments, reviewers, secrets moved,
     the winget bot token, the tag ruleset).
2. Release candidate: tag `v2.0.0-rc.1`. `release-v2.yml` builds the **stable** channel, signs,
   and publishes a GitHub **pre-release**. Test on a machine (or VM) with the WPF app installed:
   - by MSI: install `CodeShellManager-2.0.0-rc.1-Setup.msi`. Expect one "CodeShellManager" in
     Add/Remove Programs (version 2.0.0.101), the WPF app gone from `C:\Program Files\umage\CodeShellManager`
     (and `C:\Program Files\umage` gone if nothing else was in it), version 2 in
     `C:\Program Files\umage.ai\CodeShellManager`, `%APPDATA%\CodeShellManager` untouched, and on first start the WPF sessions listed asleep
     and the notes present.
   - with a beta installed too: it is removed (by its UpgradeCode). A beta built before the
     beta data folder kept its state in `%APPDATA%\CodeShellManager2`, which the rc then uses (no
     import, not a first run); a newer beta kept its own (`CodeShellManager2-Beta`), which the rc
     does not read.
   - the 0.x settings: theme, default and launch commands, font size, as the table below says;
     and a card "Use these editors from CodeShellManager 0.x?" listing the 0.x Open with commands
     (Allow adds them, Don't allow discards them; it does not come back).
   - `codeshell --clean` on that machine: empty, no import, no card, nothing written.
   - `csm app-info` in a new terminal (PATH), a toast from a session, Start menu and desktop shortcuts.
   - a taskbar pin to the WPF app's `CodeShellManager.exe` made before the upgrade is broken
     (expected: re-pin the new app); the Start menu and desktop shortcuts work.
   - an agent registration made by `csm setup` (Claude Code, Claude Desktop, Codex or Cursor)
     before the upgrade names `...\umage\CodeShellManager\csm.exe`: start `codeshell` once and
     check it now names `...\umage.ai\CodeShellManager\csm.exe` (a `.csm-backup` was made), or run
     `csm doctor`. The sign-in (autostart) entry, if the person had turned it on, names the new exe.
   - `echo %PATH%` has `C:\Program Files\umage.ai\CodeShellManager` and no `...\umage\...` entry.
   - **upgrade while running:** the VM test plan in "Upgrading while the app runs" below.
   - the installer has no "choose folder" page (it installs to `C:\Program Files\umage.ai\...` only: that folder goes on the system PATH, so it must not be user-chosen).
   - the sign-in entry: stable uses the Run value `CodeShellManager`, beta `CodeShellManager-Beta`; a copy of the app (portable, dev build) does not take over a working entry.
3. Final: tag `v2.0.0`. The release is a normal release, marked latest.
4. Dispatch the package workflows with the tag (they never run on their own; see the comments
   in each file for why the `release` trigger does not fire):
   - `gh workflow run winget.yml --ref main -f tag=v2.0.0`
   - `gh workflow run chocolatey.yml --ref main -f tag=v2.0.0`

   (For 2.0.0 these ran with `--ref v2`, before `main` had v2's workflows; that is no longer
   needed: `--ref main` or no `--ref` runs the same files.) Once the
   `package-publish` environment allows `v*` tags only ("Manual hardening"), dispatch on the tag
   itself instead: `--ref v2.0.0`. Each run waits for a reviewer's approval of `package-publish`.
5. After the winget PR is merged: `winget upgrade UmageAI.CodeShellManager` on a machine with
   0.11.0 installed; and `choco upgrade codeshellmanager` likewise.

Dry run at any time (artifact only, nothing published): `gh workflow run release-v2.yml --ref main -f channel=stable`. It uses no environment, so it is signed only while the `AZURE_*` secrets are also repository secrets, and unsigned once they live in `release-signing` alone (recommended; "Manual hardening").

### Version numbers

Decided: version 2 starts at **2.0.0**. Tags and package versions are semver
(`2.0.0-beta.N`, `2.0.0-rc.N`, `2.0.0`); the workflow refuses tags below 2.0.0. The tag filter is
the same in `release-v2.yml` and `release-v2-unix.yml`: `vMAJOR.MINOR.PATCH[-beta.N|-rc.N]` with
MAJOR >= 2 (the workflows' Versions steps check it again with a strict ASCII regex).

#### Version scheme (the MSI ProductVersion)

MSI ProductVersion must be numeric `major.minor.build[.revision]`, and Windows Installer compares
only the first three fields. Pre-releases put their number in the fourth:

| Tag | Channel | MSI ProductVersion | Build order | GitHub release |
|---|---|---|---|---|
| (dispatch) `2.0.0-dev.<run>` | input (`beta` default) | `2.0.0.0` | `0` (no check, no record) | none (workflow artifact) |
| `v2.0.0-beta.N` | beta | `2.0.0.N` | `20000100 + N` | pre-release |
| `v2.0.0-rc.N` | stable | `2.0.0.(100+N)` | `20000200 + N` | pre-release |
| `v2.0.0` | stable | `2.0.0` | `20000300` | release, latest |

`AllowSameVersionUpgrades` is on, so any build of 2.0.0 replaces any other as far as the version
goes. Every v2 build is above the WPF app's `0.x`, so it upgrades it.

**Build order (review finding SEC-48, fixed).** Because the fourth version field is ignored, the
version cannot stop an older pre-release (beta.2) from replacing a newer one (beta.5). The release
workflow therefore computes an integer *build order* for every tagged build and passes it to WiX
(`-d BuildOrder=<n>`):

```
order = major*10^7 + minor*10^5 + patch*10^3 + stage*100 + N     stage: beta 1, rc 2, final 3
```

`N` is 1..99 for beta and rc (0 for a final); major, minor and patch are 0..99. The workflow
refuses anything outside that. Examples: `2.0.0-beta.5` is 20000105, `2.0.0-rc.1` 20000201,
`2.0.0` 20000300, `2.0.1-beta.1` 20001101. The largest value is below 10^9, under 2^31-1, because
Windows Installer conditions compare 32-bit integers (the docs say integers only, no floating
point; the 32-bit width is the installer's `int`, not stated on the condition-syntax page).

The MSI records its order in `HKLM\Software\umage.ai\CodeShellManager2Beta` (beta) or
`...\CodeShellManager` (stable), value `BuildOrder`. A search reads the recorded value of an
installed build before anything is removed, and a launch condition refuses to install when it is
greater than this build's: "A newer CodeShellManager Beta build (build order N) is already
installed. Uninstall it first to go back to an older build". It does not fire on repair, uninstall
or maintenance (`Installed`), nor when the same build is reinstalled. Stable and beta keep separate
records.

- **Escape hatch:** `msiexec /i CodeShellManager-<ver>-Setup.msi ALLOWOLDER=1` installs the older
  build anyway (the record then drops to the older build's order).
- **Dev builds** (order 0) neither check nor record, so they never block a later beta. Installing
  one over a tagged build carries the recorded order across, so it does not lower it.
- **Upgrade ordering:** the record's component has a GUID unique per build, so the old and new
  products share nothing. `MajorUpgrade` is scheduled `afterInstallValidate`, so the old product is
  removed completely (deleting only its own value) before the new one is installed and writes its
  own. After a real uninstall the value is gone and an older build installs fresh. Do not move
  `RemoveExistingProducts` after `InstallFinalize` without revisiting this: the old product's
  removal would then delete the new value.

**State files.** A `state.json` written by a newer app (its `CsmRsVersion` above what this build
writes, `persist::STATE_FILE_VERSION`) is not loaded: the app starts empty and read-only, shows a
strip ("written by a newer CodeShellManager"), and never replaces the file. Bump
`STATE_FILE_VERSION` only for a format an older app cannot use safely.

**Release hardening in the workflows.** Every third-party action is pinned to a full commit SHA
(Dependabot updates them weekly); the Windows release job restores no build cache (it signs), and
installs `cargo-about` at an exact version; a tag build fails when any signing secret is missing;
tag names reach scripts only through `env:`. Downloads are verified by SHA-256 before use:
`scripts/get-conpty.ps1` (the ConPTY nupkg, version and hash in the script's parameters; both
files must also be Microsoft-signed, and `apps/codeshell/build.rs` copies them by content hash),
and `release-v2-unix.yml` (appimagetool 1.9.0 and the type2 runtime 20251108, hashes in the
job's `env`). To change one, download the new file in a clean folder, hash it
(`sha256sum`/`Get-FileHash`), and change version and hash together.

## Release checklist (Linux, macOS and the package managers)

The same tag that builds Windows builds Linux and macOS (`release-v2-unix.yml`) and attaches their
files to the same GitHub release. `docs/distribution.md` explains every file and secret.

**Once, before the first tag that should ship macOS signed:** the six `APPLE_*` secrets
(`docs/distribution.md`, section 3). A beta or rc tag without them ships an ad-hoc signed dmg with
a warning; a final tag fails. Check them without a tag:
`git push origin <tag>:refs/heads/release-macos/<tag>`, then delete the branch.

**Once, before 2.0.0 final:** `umage-ai/homebrew-tap` and
`HOMEBREW_TAP_TOKEN`, the AUR account and `AUR_SSH_PRIVATE_KEY` (`docs/distribution.md`,
section 6, in that order). Each package job is skipped with a notice while its secret is missing.

On every tag (beta, rc or final):

1. Watch both runs: *Release (Windows)* and *Release (v2, Linux and macOS)*. Each waits for a
   reviewer to approve its signing job (`release-signing`) once the environment is protected.
   *Release (Windows)* alone creates the release; the second run waits up to 50 minutes for it
   (and fails, rather than create one itself, if it never appears: re-run that job once the
   release exists). Both refuse to publish if the tag no longer names the commit they built, and
   a final release becomes "latest" only if it is the highest final version (a 2.0.1 hotfix after
   2.1.0 does not take "latest"). The second run then adds:
   - per Linux architecture (x86_64, aarch64): `CodeShellManager-<ver>-linux-<arch>.tar.gz`,
     `CodeShellManager-<ver>-<arch>.AppImage`, `codeshellmanager_<ver>_<amd64|arm64>.deb`,
     `codeshellmanager-<ver>-1.<arch>.rpm`, `SHA256SUMS-linux-<arch>.txt`, and on a final release
     `CodeShellManager-<ver>-<arch>.AppImage.zsync`;
   - macOS: `CodeShellManager-<ver>-macos-universal.dmg`, `...-macos-universal.zip`,
     `SHA256SUMS-macos.txt`.
   If a job failed, *Re-run failed jobs*: the upload replaces files of the same name.
2. Check the release: one release, the pre-release flag as expected (set for `-beta`/`-rc`), the
   MSI, the zip and the files above.
3. **Linux**, on a test machine or VM (not a working machine):
   - Ubuntu 22.04 or 24.04: `sudo apt install ./codeshellmanager_<ver>_amd64.deb`; the app starts
     from the menu with its icon; `csm app-info` in a terminal; `sudo apt remove codeshellmanager`.
   - Fedora: `sudo dnf install ./codeshellmanager-<ver>-1.x86_64.rpm`, the same checks,
     `sudo dnf remove codeshellmanager`.
   - The AppImage on any of them: `chmod +x`, start it, `./<AppImage> csm --help`.
   - The tarball: extract, `./codeshell`.
4. **macOS**, on a Mac that has not built it: download the dmg with a browser (so it carries the
   quarantine flag), drag the app to Applications, start it: no Gatekeeper warning for a signed
   build. `spctl --assess --type execute --verbose /Applications/CodeShellManager.app` says
   "Notarized Developer ID". **Settings > Add-ons > Install samples** installs `theme-fun` with its
   fonts. `/Applications/CodeShellManager.app/Contents/MacOS/csm app-info` reaches the app.
5. **Final tags only: the package managers.** `publish-packages.yml` (Homebrew, AUR) runs as a
   job of the Linux and macOS run, and that run's `npm` job starts `npm.yml`, a run of its own (*Publish
   to npm*). Neither runs for `-beta`/`-rc`:
   - **Homebrew:** a commit `codeshellmanager <ver>` in `umage-ai/homebrew-tap`; on a Mac,
     `brew update && brew install --cask umage-ai/tap/codeshellmanager` (or `brew upgrade --cask`),
     then `which csm`.
   - **AUR:** a new commit on `aur.archlinux.org/codeshellmanager-bin`; on Arch,
     `yay -S codeshellmanager-bin`.
   - **npm** (only while the repository variable `NPM_PUBLISH` is `true`; set it before the tag):
     the *Publish to npm* run is green; `npm view codeshellmanager dist-tags` shows
     `latest: <ver>`, and the package page shows the provenance badge;
     `npm install -g codeshellmanager && csm --help` on each platform you have. A failed run: fix
     the cause, then `gh workflow run npm.yml --ref v<ver> -f tag=v<ver>` (on the tag itself; it
     refuses another ref). It skips what npm already has.
   - **Scoop** (from the first release after 2.0.0): the bucket's Excavator picks the release up
     within hours; or run `.\bin\checkver.ps1 -App codeshellmanager -Update` in the bucket.
   A job that was skipped (missing secret) or failed: fix the cause, then
   `gh workflow run publish-packages.yml --ref main -f tag=v<ver>` (or `--ref v<ver>` once
   `package-publish` allows tags only).
   It checks that the tag still names the commit a release run built. Every job skips what is
   already published.
6. winget and Chocolatey as in the Windows checklist (step 4 there).

## Merging into main

**Done.** `v2` was merged into `main` for 2.0.0 (#210, 2026-12-13), and `main` has been the
working branch since #220 (2026-12-14); `v2` is frozen. The list below is kept as a record.

`main` today holds the WPF app's `build.yml`, `winget.yml`, `chocolatey.yml`, `.chocolatey/`,
`installer/CodeShellManager.wxs` and a copy of `release-v2.yml`. When `v2` is merged into it:

- **Delete `build.yml`.** It triggers on every `v*.*.*` tag and would try to build the .NET app
  for a `v2.0.0` tag on main.
- Take `v2`'s versions of `winget.yml`, `chocolatey.yml`, `.chocolatey/` and `release-v2.yml`
  (add/add conflicts; the WPF ones must not survive: the WPF `chocolateyinstall.ps1` matches
  `CodeShellManager*`, which would also match a beta, and its nuspec describes the WPF app).
- Delete `installer/CodeShellManager.wxs` (the WPF installer); `installer/CodeShellManager2.wxs` is the one.
- `ci.yml` runs only when asked, on a push to a `ci/**` branch (Linux) or `ci-full/**` (all three
  platforms), to keep Actions minutes down; after the merge, keep it that way (do not add `main`).
- A `v2.*` tag builds Windows (`release-v2.yml`), and Linux and macOS (`release-v2-unix.yml`), into
  one GitHub release; a final tag then runs `publish-packages.yml` (Homebrew, AUR) and starts
  `npm.yml` (npm). All three must be on the default branch to be dispatched, by hand or by the
  release.
- Until the merge, a `v2.*` tag on a v2 commit runs only v2's workflows (a tag runs the files of
  the commit it points at), so betas are safe to tag now.

## 0.x settings

What `state_import_wpf` (the first-run import and "Import from CodeShellManager 0.x…") does with
each setting in the WPF app's `state.json` (`csm_core::wpf_settings`). The file is read value
by value: a value of the wrong type or out of range is skipped and logged, keys this version
does not know are logged and ignored, and a bad setting never stops the sessions importing. A
missing value keeps version 2's. Re-running the import takes the 0.x values again.

| 0.x setting | Version 2 | Notes |
|---|---|---|
| `Theme` | `Theme` | `dark`, `light` or `system` (any case); anything else skipped. Applied live. |
| `DefaultCommand` | `DefaultCommand` | Trimmed; blank, control characters or over 2000 characters skipped. |
| `DefaultWorkingFolder` | `DefaultWorkingFolder` | Trimmed; control characters skipped. |
| `LaunchCommands` | `LaunchCommands` | Trimmed; blanks, control characters and duplicates dropped; at most 64. The quick-open follows live. |
| `AutoRestoreSessions` | `AutoRestoreSessions` | |
| `AutoResumeClaude` | `AutoResumeClaude` | |
| `ClaudeLaunchStaggerMs` | `ClaudeLaunchStaggerMs` | 0 to 10000. |
| `WarnOnCloseWhenBusy` | `WarnOnCloseWhenBusy` | |
| `ShowToastNotifications`, `ShowNotificationSound` | same | |
| `ShowGitBranch` | `ShowGitBranch` | |
| `ImportWindowsTerminalProfiles` | `ImportWindowsTerminalProfiles` | |
| `GroupDisplayMode` (0 None, 1 FilterStrip, 2 InlineHeaders) | `GroupDisplayMode` (Flat, Rail, Headers) | Same numbers. |
| `ProgramStatusProbe` (0 Auto, 1 On, 2 Off) | `ProgramStatusProbe` | |
| `TerminalFontSize` (CSS px) | `TerminalFontPoints` | Version 2's points are logical pixels, as CSS px are: same number, 6 to 32. Left at 0.x's default (14) it is not carried, so version 2's own default (12) stays. |
| `OpenWith` + `OpenWithSeeded` | the Open with list, **only after consent** | Sanitised like a backup's (`sanitize_imported`: batch files dropped, programs checked at their real path); the entries not listed yet (same program and local arguments) wait in `PendingOpenWith` (state.json). A card "Use these editors from CodeShellManager 0.x?" lists each program and its arguments. Allow (`open_with_pending_answer`, `adopt_open_with: true`) adds them and makes 0.x's default the default; Don't allow discards them. Asked once; a manual re-import asks again only for entries still not listed. Never offered when `OpenWithSeeded` is false. |
| `AnthropicApiKey` | not carried | Nothing in version 2 uses it, and a secret is not copied without a need. |
| `TerminalFontFamily`, `TerminalFontWeight`, `TerminalFontLigatures`, `TerminalLetterSpacing`, `TerminalLineHeight` | not carried | xterm.js CSS values; version 2 draws its own font (built-in JetBrains Mono, a family picked in Settings → Appearance, or `--font`), always with ligatures and its own metrics. Version 2's `TerminalFontFamily` is one installed family's name; a 0.x CSS list in it reads as the built-in font. |
| `UseBundledConPty` | not carried | Version 2 ships and chooses its own ConPTY; a 0.x workaround for 0.x's bundle should not switch version 2 to the inbox one. |
| `AutoFocusTerminalOnSelect`, `FilterGridByActiveGroup`, `PerGroupLayout`, `ShowGroupsTab`, `ShowWorktreeClusters`, `UngroupedSectionExpanded`, `SearchCollapseAfterNavigate`, `MaxSearchResults`, `ShowTerminalStatusDot`, `SidebarActionIconsMode` | not carried | No such setting in version 2 (it always focuses, keeps layouts per group, shows the status glyph, and so on). |
| `IndexTerminalOutput`, `OutputRetentionDays` | not carried | Version 2's index has no switch or retention setting. |
| `DebugTerminalTrace`, `LegacyDefaultGroupCleared` | not carried | 0.x diagnostics and a 0.x one-shot migration flag. |
| Window bounds, `LastLayout`, `GroupLayouts`, `RecentlyClosed` (not settings) | not carried | Version 2 places its window and lays out panes its own way; the import runs after the window is open. |

## The install folder moved (umage.ai) and the 0.x exe name

Decided 2026-11-24: the company name must read **umage.ai** everywhere, to avoid brand confusion
(the folder was `umage`; the MSI Manufacturer, the ARP publisher and the winget publisher already
said `umage.ai`). Version 2 therefore installs to `C:\Program Files\umage.ai\<FolderName>`
(`CodeShellManager`, `CodeShellManager Beta`) and its HKCU key is `Software\umage.ai\...`. It is a
**clean break** from the 0.x folder: nothing of 0.x or of an older 2.x stays in
`C:\Program Files\umage\`.

How an upgrade behaves (MSI `MajorUpgrade`, UpgradeCodes unchanged, so the old product is found
whatever folder it is in; it is removed before the new one is installed):

| Coming from | What happens |
|---|---|
| 0.x (WPF), stable MSI | The WPF product is uninstalled by its own MSI: its files, shortcuts and (when empty) `umage\CodeShellManager` go. Version 2 is installed in `umage.ai\CodeShellManager`. Start menu and desktop shortcuts are re-created. **Taskbar pins and hand-made shortcuts to `...\umage\CodeShellManager\CodeShellManager.exe` break** (re-pin). `%APPDATA%\CodeShellManager` is untouched; the first-run import runs as before. |
| An older 2.x stable (installed under `umage`) | Same: the old product is removed, version 2 goes to the new folder. Its PATH entry goes with it and the new one is added. The sign-in entry (HKCU Run) is rewritten to the new `codeshell.exe` by the `AutostartRefresh` action (right after `InstallFiles`) and by the app at start only when the program it names is gone (per channel: stable `CodeShellManager`, beta `CodeShellManager-Beta`); `csm setup` registrations are repaired by the app's start (below). A pin made to `codeshell.exe` breaks. |
| An older beta | The beta product (its own UpgradeCode) is replaced by the new beta, or removed by a stable install, exactly as before; the folder changes from `umage\CodeShellManager Beta` to `umage.ai\CodeShellManager Beta`. |

Leftovers: the new MSI carries two components (`RemoveFolder On="install"`, never
`RemoveFolderEx`) naming `C:\Program Files\umage\<FolderName>` and `C:\Program Files\umage`.
Windows Installer deletes a folder through `RemoveFolder` only when it is empty, so other
products' files, a user's files, or a 0.x copy installed beside a beta are never removed; the old
folders were emptied by the old product's uninstall, which runs first, so they go. (Not verified
on a machine: needs the rc test in the checklist. Removal order is child before parent: the
RemoveFile ids sort that way; if the parent were tried first it would stay until the next
upgrade or repair.) The old HKCU key `Software\umage\CodeShellManager` is removed by the old product for the
installing user; other users keep a stale, unread key.

What holds the old exe path, and what repairs it:

- **PATH** (`Environment`, System, `Permanent="no"`): removed by the old product's uninstall, the
  new folder appended by the new one.
- **Autostart (HKCU Run)**: see the table. Other users' entries on the machine stay pointing at a
  missing exe (Windows skips it) until they start the app.
- **`csm setup` registrations** (Claude Code, Claude Desktop, Codex, Cursor name `csm.exe` by full
  path): at every start the app (`codeshell`, a worker thread, Windows only, not under `--clean` or
  a custom config folder) calls `csm_setup::repair_moved`: an entry setup wrote (program `csm`,
  first argument `mcp`) whose program is in `...\umage\CodeShellManager[ Beta]\` is rewritten to
  the `csm.exe` beside the running app, through setup's own plan: comments kept, a `.csm-backup`
  made, verified, rolled back on failure. It never adds an entry, never touches one setup did not
  write, and a hand-made path (another folder, `csm` on PATH) is left alone. A beta repairs its
  own old folder's entries and any whose program is gone. `csm doctor` reports an entry that
  still names the old folder, and `csm setup` rewrites it (it already updated owned entries). The
  MSI does not do this itself: its custom actions run with the installer service's environment,
  not the person's `USERPROFILE`.
- **`csm --start`** looks for `codeshell.exe` beside `csm.exe` (craft-ipc), so it has no folder
  baked in. File associations, protocol handlers and AUMID shortcuts: none exist; the AUMID
  shortcut is re-created in the Start menu. The update check names a GitHub release, not a path.
  The winget and Chocolatey manifests name no install location (the MSI decides).

**The legacy launcher is gone.** Version 2.0 first shipped a `CodeShellManager.exe` launcher
(`apps/csm-legacy-launcher`) so a 0.x taskbar pin kept working in the *same* folder. With the move
to `umage.ai` a pin to the old path breaks regardless, and in the new folder nothing names
`CodeShellManager.exe`, so the launcher would help no one. It was removed from the MSI, the portable
zip, the release workflow's staging and signing lists, and the repository; one less signed exe.

Release notes text for the upgrade: "CSM 2 installs under `C:\Program Files\umage.ai\`; taskbar
pins to the old app need re-pinning."

## Upgrading while the app runs

Windows Installer decides at `InstallValidate` which files are in use (Restart Manager). A file
that is still in use when it is replaced (`InstallFiles`) or removed (the old product's removal,
`RemoveExistingProducts`, right after `InstallValidate`) is swapped at the next boot, and the
install ends asking for a reboot. That is what happened up to this change, for three reasons:

1. The old custom action started `csm app_quit` with `asyncNoWait`: it never waited, so a quit
   that takes a minute (70 Claude sessions closing 4 at a time) was still running when the files
   were replaced.
2. Every Claude Code (Codex, Cursor, Claude Desktop) session with CSM's MCP server keeps a
   `csm.exe mcp` running **from the install folder**. These have no window, so the FilesInUse /
   MsiRMFilesInUse dialog has nothing to list, and nothing closes them: the install goes straight
   to "reboot required". Remote windows (`codeshell.exe --remote`, separate processes that outlive
   the app by design) and the add-on programs hold files the same way.
3. The action ran the **installed** `csm.exe` (`FileRef`), which on an upgrade is the old build
   and itself a file of the install folder.

What the MSI does now (`installer/CodeShellManager2.wxs`, action `CloseRunningApp`, before
`InstallValidate`, on install, upgrade, repair and uninstall alike): it runs the **new** build's
close helper from its Binary table (a temp copy) as `csm-installer-close.exe --timeout 240 --dir
"<install folder>." --dir "<pre-umage.ai folder>."`, synchronously, with the progress text
"Closing CodeShellManager...". The helper is `csm installer-close` (same code, same arguments,
same log; the command stays in `csm`, hidden, for running it by hand) built as a second binary of
`apps/csm-cli` with the Windows GUI subsystem: `csm.exe` is a console program, and the installer
gave it a console window of its own that stayed open for the seconds it ran. The helper is carried
only in the Binary table (never installed, not in the zip; the release workflow stages it in
`msi-helper\`, signs it, and checks it is a GUI program that links the C runtime statically). It
is not WiX's `WixQuietExec`: that runs a command line, so it could only start a program already on
disk (the installed, old `csm.exe`), and it would bring in the Util extension for nothing else.
The upgrade FROM a build before this change still shows one console window for a few seconds: the
removal half of a major upgrade runs the old product's own sequence, whose `CloseRunningApp` is
the old console `csm.exe` (seen in Windows Sandbox, dev.25 to this change); the new product's own
run shows none, and from then on there is no console window at all.
The command (`apps/csm-cli/src/install_close.rs`):

- asks each instance of **this channel's** app (the IPC app id compiled into this csm) whose
  `codeshell.exe` is in one of the folders to quit (`app_quit`, the normal quit with the shutdown
  board), and waits until those processes have exited; at 80% of the timeout it asks once more
  with `force: true` (stop waiting for sessions; the state is still saved);
- then ends `csm.exe` processes running from the folders (MCP servers: they keep no state and
  their clients start them again on demand) and, only when no app from the folders is left,
  remote windows, `csm-session-summary.exe`, `csm-review.exe` and orphaned `OpenConsole.exe`;
- once no app from the folders is left, waits (up to 20 s) until **no** process from the folders
  runs any more, ending those helpers again as they show up (a client may start a new `csm mcp`
  at once), and returns only after the folders have stayed empty for 2 s. Restart Manager also
  counts a process that is only exiting; a windowless one at `InstallValidate` is what makes the
  installer say "The setup must update files or services that cannot be updated while the system
  is running ... a reboot will be required". A program from the folders that is not one of the
  helpers above is waited for, never ended. While an app is left running, the helper sweep stops
  after about 5 s, as before;
- names, in its log, an app that runs from the folders but that no instance record of the
  installing account lists (another account's app, or a runtime folder the installer's context
  cannot see): such an app cannot be asked to quit, and is left to Windows Installer;
- never ends the app itself. An app still running at the timeout (or one the command cannot reach:
  another user's, or one started by a service account) is left to Windows Installer: the
  FilesInUse dialog lists it in a full-UI install, and Restart Manager shuts it down in a silent
  one (`/qn` always uses Restart Manager). A reboot request then means something really held a
  file;
- always exits 0, so it never fails an install.

Channel safety: a process is touched only when its image path is directly in one of the `--dir`
folders (never by name alone), and an app only when it is also this channel's IPC instance. A
beta install never closes the stable app or its MCP servers, nor the reverse, and a `--clean` or
dev build running from elsewhere is never touched. When the stable MSI removes a beta, the beta's
own uninstall sequence runs its own helper, which closes the beta app (builds from this change on).

The runtime folder that lists running instances is found with the known-folder API for the
installing user, not `%LOCALAPPDATA%`, which a custom action may inherit from the installer service.

### The installer-close log

Every run writes a **new file in the temp folder of the account the helper ran as**:
`%TEMP%\csm-installer-close-<UTC time>-<pid>-<random>.log` (`C:\Windows\Temp` when the installer
service or SYSTEM runs it, as under Intune). Each line carries the time in UTC and the helper's
pid. Sort by name to find the latest run. The helper may run elevated, so it never writes to a
folder a standard user could make first (such as one under `%ProgramData%`), never opens a file
that is already there, and never renames or rotates a file (SEC-82). `--log FILE` appends to a
file you name instead, for running it by hand. Windows' temp clean-up removes old logs.

A run records: the helper's version, app id and folders; the account, integrity level and
whether the Administrators group is active (`whoami`), and the environment the installer gave it;
the runtime folder it resolved (or why it could not); the instance records it found; every
`app_quit` it sent and the app's answer (or the error) with how long it took; every process seen
running from the folders, when it showed up and when it was gone, with timings from the start;
what it ended and what it could not end; an app it could not reach; and the final state ("nothing
runs from the folders any more", or what still does). Read it together with the installer's own
log (below) and the Application event log (MsiInstaller 1040/1042, RestartManager 10000/10001,
and 10005 "Machine restart is required").

A usage error of the helper (it has no console to show one) is logged too, as `csm-installer-close:
bad arguments ...`.

### Install logs

The MSI sets the `MsiLogging` property (`voicewarmupx`), so **every** install, upgrade, repair and
uninstall (double-click, Settings > Apps, `msiexec`, winget, Chocolatey) leaves a verbose log
without `/l*v`: **`%TEMP%\MSI*.LOG`** (a random name, e.g. `MSI3f2a1.LOG`) in the temp folder of
the person who ran it (`%LOCALAPPDATA%\Temp`; an install started from an elevated prompt uses that
account's temp folder; one run by SYSTEM, `C:\Windows\Temp`). Take the newest one whose start
names `CodeShellManager`. An explicit `/l*v <file>` or the machine's `Logging` policy wins over the
property (with `DisableLoggingFromPackage` the property is ignored). Only an MSI built from this
change on logs by itself; the removal half of an upgrade (the old product's own sequence) writes
into the same log.

What to look for:

- `Doing action: CloseRunningApp` and `Action ended ... CloseRunningApp. Return value 1`: the close
  helper ran (its own log has the detail).
- `RESTART MANAGER: Detected that application with id <pid>, friendly name '<name>', of type
  <n> and status <n> holds file[s] in use.` and `RESTART MANAGER: Did detect that a critical
  application holds file[s] in use, so a reboot will be necessary.`: which process Restart
  Manager blamed, at `InstallValidate`. A pid that is not ours (a service, an antivirus or
  indexer) is the false "reboot required" case; `Session id` and `Shutting down applications`
  show what it tried.
- `Info 1603. The file <path> is being held in use by the following process: Name: <exe>, Id: <pid>`
  (and `Info 1903. Scheduling reboot operation: Deleting file <path>. Must reboot to complete
  operation.`): a file that really was in use when it was replaced or removed.
- `Property(S): ReplacedInUseFiles`, `REBOOT` and `MsiSystemRebootPending` (`1` means a reboot was
  already pending before this install started), and the final `Product: ... -- Installation
  completed successfully.` with `Windows Installer requires a system restart` / exit status 3010.

Nothing hides a real problem: no `REBOOT=ReallySuppress` in the MSI (Chocolatey's `/norestart`
only defers a reboot that is still reported as exit code 3010), and `MSIRMSHUTDOWN` is left at
its default (Restart Manager does not force-kill an app that refuses to close).

The first upgrade from a build before this change also runs the new helper (it comes from the new
MSI), so it benefits at once; only the old product's own uninstall sequence still carries the old
`asyncNoWait` action, which is harmless.

### VM test plan (needs a person; never on a working machine)

Use a VM snapshot with Claude Code installed and `csm setup` done. For each run, note the
installer's exit code (`echo %ERRORLEVEL%`, 0 expected; 3010 means a reboot was requested), whether
any dialog or reboot prompt appeared, and keep the verbose log (`%TEMP%\MSI*.LOG`, see "Install
logs", or `msiexec ... /l*v install.log`; search it for `CloseRunningApp`, `RESTART MANAGER` and
`Reboot`).

1. **Upgrade with the app running, 10+ sessions.** Install build N, start it, open 10+ sessions
   (some Claude, some shells), with 3+ Claude sessions that have used a `csm` MCP tool (check
   Task Manager: several `csm.exe` from the install folder). Run build N+1's MSI with full UI.
   Expect: "Closing CodeShellManager..." while the shutdown board runs, no FilesInUse dialog, no
   reboot prompt, exit code 0; the new files in place; next start restores the sessions asleep.
   In the Claude sessions, the next `csm` tool call works (reconnect with `/mcp` if the Claude Code
   version does not restart the server by itself: record which).
2. **Many Claude sessions (the timeout).** As 1 with 30+ Claude sessions busy. Expect the wait to
   last as long as the board does (up to 240 s, with a forced quit at about 190 s), then no reboot
   prompt.
3. **Silent, winget-style.** As 1 with `msiexec /i <msi> /qn /norestart` from an elevated prompt
   (and once through `winget install --manifest` if a local manifest is at hand). Expect exit code 0.
4. **Beta beside stable.** Install stable and beta, run both with sessions and `csm mcp` servers
   of each (`csm setup` from each folder into two different clients, or check Task Manager paths).
   Upgrade the beta: only the beta closes; the stable app, its sessions and its `csm.exe` keep
   running. Then upgrade the stable channel with an rc (which removes the beta): the stable app
   closes; record whether the running beta closed without a reboot prompt (only if the installed
   beta was built from this change on).
5. **Uninstall while running.** With the app running (sessions, a remote window if a paired office
   is available, `csm mcp` servers): uninstall from Settings > Apps, and once with
   `msiexec /x <msi> /qn`. Expect the app to quit, the folder to be gone, no reboot prompt.
6. **App that does not close.** Start the app, leave a dialog that blocks quitting if there is one,
   or start a second user's app from the same folder (fast user switching). Expect: after the
   timeout, the FilesInUse dialog lists CodeShellManager (full UI); never a silent reboot request.
7. **Upgrade from a build before this change.** Install the last beta, run it with sessions and
   `csm mcp` servers, then install a build with this change: same expectations as 1.

## C runtime

Every exe we ship (`codeshell.exe`, `csm.exe`, `csm-session-summary.exe`, `csm-review.exe`, and the
MSI's close helper `csm-installer-close.exe`) links
the MSVC C runtime **statically**: `.cargo/config.toml` sets `-C target-feature=+crt-static` for
`x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc`. Before (up to 2.0.0-dev.24) they imported
`VCRUNTIME140.dll` and the `api-ms-win-crt-*` DLLs, so on a Windows without the Visual C++
Redistributable (a clean install, Windows Sandbox) both the app and `csm` failed to start with
0xC0000135, and the MSI's installer-close custom action (then the new `csm.exe` from the Binary
table) failed silently.

- It is in `.cargo/config.toml`, not in the workflow, so local release builds match the shipped
  ones. Build scripts and proc-macros build with it too (on MSVC both are fine with it). The C code
  built by `cc` (`ring`, the bundled SQLite of `libsqlite3-sys`) follows the target feature and
  compiles with `/MT`, so nothing mixes the static and the DLL runtime.
- A `RUSTFLAGS` environment variable **replaces** these flags (ci.yml sets `-D warnings`: its test
  builds use the DLL runtime, which is fine, they are not shipped). The release build must not set
  it: `release-v2.yml`'s Stage step fails if any of our exes names `vcruntime1xx`, `msvcp1xx` or an
  `api-ms-win-crt-*` DLL.
- Check a local build: `dumpbin /dependents target\release\csm.exe` lists only system DLLs
  (`kernel32`, `ntdll`, `advapi32`, `bcrypt`, ...), no `VCRUNTIME140.dll`.
- `conpty.dll` and `OpenConsole.exe` are Microsoft's prebuilt files (`scripts/get-conpty.ps1`),
  not built here. They import only the Universal CRT (`api-ms-win-crt-*`, part of Windows 10 and
  later), never `VCRUNTIME140.dll`, so they need no redistributable either.

## Update check

Version 2 ports 0.x's update check (`UpdateService.cs`: `releases/latest`, a 10 s timeout, a
badge "↑ vX available" in the title bar that opened the release page, a toast, a dismiss ×, a
24 h cache file; 0.x had no setting to turn it off).

- **Setting** `CheckForUpdates` (Settings › General › Updates, `settings_set`; on by default,
  written to `state.json` only when off). The same section has **Check now** (`update_check`).
- **When:** 5 s after start, then every 24 h while the app runs (1 h after a failed check). Never
  under `--clean` or an isolated run (no state file), and never for a local build (the workspace
  version `0.0.1`). `update_check` (app, CLI, MCP; effects `network`, no consent card) asks at once
  whatever the setting or the run says. Nothing is cached on disk.
- **How:** one HTTPS GET to `api.github.com/repos/umage-ai/CodeShellManager/…` on a worker thread
  (`csm_services::update::fetch`, ureq over rustls, already in the tree), 10 s deadline, HTTPS
  only, at most 3 redirects, body capped at 4 MB, the system proxy. The only identifying header is
  `User-Agent: CodeShellManager/<version>`.
- **What is offered** (`csm_core::update`): a final build reads `releases/latest` and is offered
  newer final releases only. A pre-release build reads the release list (`releases/latest` never
  names a pre-release) and is offered the newest of: newer finals, and newer pre-releases **of its
  own kind** (a beta sees betas, an rc sees rcs; a beta is never offered an rc, whose stable MSI
  would replace the beta install). Drafts and anything below 2.0.0 (0.x's releases) are never
  offered. The payload is untrusted: a bad tag, wrong types or garbage offer nothing; an
  unparsable answer is an error.
- **"Up to date" needs a release to compare with.** An answer that names none (`null`, an empty
  list, a list of drafts or junk, GitHub's error object such as a rate limit, a 404) is an error,
  "could not check for updates: <reason>", never "up to date". GitHub's own `message` is the
  reason when it sends one (one line, capped).
- **Shown as** a pill "Update available: 2.1.0" at the right of the title bar. A click opens the
  release page through `open_url` (the link is built from the validated tag, never taken from
  the payload); its × (`update_dismiss`) hides it for that version until the app restarts.
  Nothing is downloaded or installed. Unlike 0.x there is no OS toast: the badge stays until
  dismissed.

## Decisions

Decided on 2026-11-22 (12 on 2026-11-24): 1 (keep `codeshell.exe`), 12 (umage.ai folder), 3 and 8 (a beta data folder), 4
(import 0.x settings, Open with only after consent) and 7 (MIT).

1. **Exe name: decided, keep `codeshell.exe`**. Renaming would have needed
   `csm --start`'s lookup changed on Windows only, and bought one thing: taskbar pins and
   hand-made shortcuts to `CodeShellManager.exe` keep working. The Start-menu and desktop
   shortcuts, the only ones the WPF installer made, are re-created by the upgrade. (On
   2026-11-23 a `CodeShellManager.exe` launcher was added for the pins; on 2026-11-24 it was
   removed again with the folder move, see decision 12.)
2. **Release candidates on the stable channel.** Implemented: `-rc.N` builds the stable MSI
   (replaces the WPF app; published only as a GitHub pre-release). Recommendation: keep, so the
   upgrade is tested before the final. Alternative: rc on the beta channel, and test the stable
   MSI only through a `channel=stable` dry run.
3. **Stable removes a beta install, and betas have their own data: decided.**
   The stable MSI still removes a beta, by its UpgradeCode. Betas keep their own data
   folders (`CodeShellManager2-Beta`) and IPC app id and pipe (`codeshell-beta`), and copy the
   stable folders once on their first start (see Channels). The beta product is now named
   "CodeShellManager Beta" (was "CodeShellManager 2 Beta"; same UpgradeCode).
4. **Which WPF data is imported: decided, settings too**. Sessions, groups,
   notes and the settings in "0.x settings" above, once automatically on first run and by hand
   the same way. The Open with list is only offered (the card), never applied silently. Not
   imported: the search index's past output.
5. **winget manifest extras.** komac copies the previous manifest's metadata. Recommendation:
   after the first 2.0.0 submission, add `Commands: [csm]` and refresh the description/tags in
   the winget-pkgs PR by hand (the WPF manifest says WebView2/WPF).
6. **Chocolatey icon.** The nuspec still points at the WPF app's `app.png` pinned to a commit
   (jsDelivr). Version 2's only icon is `apps/codeshell/assets/codeshell.ico`. Recommendation:
   add a PNG of the v2 icon to the repo after the merge and pin `iconUrl` to that commit.
7. **Licence: decided, MIT**. The workspace `Cargo.toml` says
   `license = "MIT"` (every crate inherits it) and the macOS `Info.plist` says MIT, matching
   `LICENSE`, the README, the nuspec and the WPF app. `deny.toml` and `about.toml` accept MIT. The
   remaining "MIT OR Apache-2.0" mentions are third-party code (craft-anything, craft-ipc, egui,
   two-face), not ours.
8. **Data folder name: decided.** `%APPDATA%\CodeShellManager2` stays for stable; the
   beta's is `CodeShellManager2-Beta`. Neither is user-facing.
9. **Workspace version.** `Cargo.toml` is `0.0.1`; only release builds carry the real version.
   Recommendation: set it to `2.0.0-dev` after the merge so local builds and `csm app-info`
   report a 2.x version (one test, `real_engine.rs` "CodeShellManager 0.", moves with it).
10. **Package descriptions.** The nuspec description was rewritten for version 2 from the code,
   not from the user docs (another agent owns those); please read it before the first push.
11. **(New) A beta tester's later changes stay in the beta.** The copy is one way, once: a tester
   who moves from a new beta to the stable rc or final finds the stable folder as it was (or, with
   none, gets the 0.x import). Betas built before this change used `CodeShellManager2`, so nothing
   changes for them. Recommendation: accept, and say so in the beta release notes.
12. **Install folder `C:\Program Files\umage.ai\`, a clean break, no legacy launcher: decided.**
   Brand: the company reads "umage.ai" everywhere. Both channels move
   (`umage.ai\CodeShellManager`, `umage.ai\CodeShellManager Beta`), UpgradeCodes unchanged so
   MajorUpgrade still removes 0.x and older 2.x/betas; nothing stays under `umage\`. Taskbar
   pins to the old app break (re-pin); the launcher `apps/csm-legacy-launcher` is deleted. See
   "The install folder moved".

## Risks for existing WPF users

- **Taskbar pins** to the WPF app's `...\umage\CodeShellManager\CodeShellManager.exe` (and to an
  older 2.x's `codeshell.exe` there) **break** after the upgrade: Windows says the item "has been
  changed or moved". Accepted: the install folder moved to `umage.ai` and a
  launcher in the new folder would not fix a pin to the old path (it was tried on 2026-11-23 and
  removed). People re-pin the new app. Start menu and desktop shortcuts are re-created and work.
  Release notes say so: "CSM 2 installs under `C:\Program Files\umage.ai\`; taskbar pins to the
  old app need re-pinning."
- **Scripts and agent configs that name the old path** (`C:\Program Files\umage\CodeShellManager\csm.exe`):
  the ones `csm setup` wrote are repaired when the app starts; a hand-written one is not. The PATH
  entry is replaced by the installer.
- **The app running during the upgrade**: before `InstallValidate` the MSI runs the new build's close helper (`csm-installer-close.exe`, see "Upgrading while the app runs"). It asks this channel's app to quit and waits up to 240 s, then ends the `csm` MCP servers and other helpers running from the install folders. An app still running after that is left to Windows Installer's files-in-use handling. There is no close-by-name step: stable and beta both run `codeshell.exe`, so it would close the other channel's app too. The WPF app (0.x) is not an IPC instance and is left to Windows Installer.
- **Import is one-shot.** If someone starts version 2 before the WPF app has saved its last
  changes, or deletes v2's state later, the automatic import does not re-run while a v2 state
  file exists; the import is still available by hand (palette: "Import from CodeShellManager
  0.x…") and merges sessions by id, so running it again is safe (it takes the 0.x settings again).
- **Imported sessions arrive asleep**, not running, on the first start only. Waking one starts it.
- **Rollback**: reinstalling the WPF MSI over version 2 fails with "A newer version is already
  installed"; uninstall version 2 first. The WPF data is untouched, so the WPF app comes back as it was.
- **A beta's first copy** reads the stable index while the stable app may be running (SQLite);
  a torn copy only affects the beta's search index and notes, never the stable app's.
- **Two `csm` on PATH** with stable and beta both installed: the first on PATH wins, and it only
  talks to its own channel's app (`csm setup` also registers both under the MCP name `codeshell`).
- **Unsigned tag builds** can no longer be published (the workflow refuses). A dry-run
  stable MSI is signed too (since the signing secrets are set) and installing one on a real machine
  upgrades its WPF app.

## Manual hardening (maintainer) (GitHub settings; not done by any workflow)

The workflows are pinned and least-privilege as far as files can make them: actions pinned to full
commit SHAs, tag names only through `env:`, build and signing in separate jobs (the signing
secrets never reach a runner that ran cargo or a build script, SEC-91), no build cache in any job
whose output ships, the signing action's own caches off (SEC-92), komac pinned by SHA-256
(SEC-89), the tag checked against the built commit before anything is published, "latest" only for
the highest final version (SEC-93), and the Chocolatey and winget publishes check the MSI's signer.

The jobs already name two environments: `release-signing` (the `sign` job of `release-v2.yml` on a
tag; `macos-sign` of `release-v2-unix.yml` on a tag or `release-macos/<tag>` branch) and
`package-publish` (`winget.yml`, `chocolatey.yml`, and the three publishing jobs of
`publish-packages.yml`). This works before anything below is done: GitHub creates an environment
that a workflow names but that does not exist, **with no protection rules and no secrets**, and a
job in an environment still reads the repository secrets. Until the steps below are done the
environments protect nothing. Only a repository admin can do them, in this order:

1. **Create the environments** (Settings > Environments > New environment, or open the ones the
   first run created): `release-signing` and `package-publish`.
2. **Required reviewers** on both: the maintainers (one approval is enough; tick *Prevent
   self-review* if there are two or more maintainers). Every tag run then waits for an approval
   before signing, and every package publish before it runs.
3. **Deployment branches and tags:** *Selected branches and tags* > Add rule > **Tag** `v*`, on
   both. (`package-publish`: done 2026-12-14, with Allan as required reviewer. `release-signing`:
   not yet.) Consequences:
   - A `release-v2.yml` dry run (dispatched on `main`) uses no environment: it is signed
     only while the `AZURE_*` repository secrets still exist, and **unsigned** after step 4.
     Recommended: let dry runs be unsigned (a signed stable dry-run MSI upgrades a real WPF install).
     If dry runs must sign, add a **Branch** rule `main` to `release-signing` and change the `sign`
     job's `environment:` expression to name the environment for that branch too.
   - A `release-macos/<tag>` branch (checking macOS signing without a new tag) asks for
     `release-signing`; it is refused under a tags-only rule. Add a **Branch** rule
     `release-macos/v*` if you want that check (it still needs a reviewer's approval, and the
     version job refuses a branch whose tag is not the same commit), or rely on real tags.
   - A dispatched `winget.yml`, `chocolatey.yml` or `publish-packages.yml` runs on the ref it is
     dispatched with: under a tags-only rule, dispatch it **on the release tag**,
     `gh workflow run winget.yml --ref v2.0.0 -f tag=v2.0.0`, not `--ref v2` (the tag's commit
     carries v2's workflows, so this also avoids main's old copies).
4. **Move the secrets** into the environments (add each as an environment secret, then delete
   the repository secret):
   - `release-signing`: `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET`,
     `AZURE_SIGNING_ENDPOINT`, `AZURE_SIGNING_ACCOUNT`, `AZURE_SIGNING_PROFILE`,
     `APPLE_CERTIFICATE_P12`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`,
     `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID`, `APPLE_API_KEY_P8`.
   - `package-publish`: `CHOCO_API_KEY`, `WINGET_TOKEN`, `AUR_SSH_PRIVATE_KEY`,
     `HOMEBREW_TAP_TOKEN`. (`release-v2-unix.yml` still passes the repository secrets to
     `publish-packages.yml`; once those are gone the called jobs read the environment's.) npm has
     no secret: its trusted publishers name this environment, so the tags-only rule of step 3 is
     what keeps a run from a branch from publishing to npm.
5. **A bot account for `WINGET_TOKEN`** (SEC-89). komac needs a *classic* token (`public_repo`
   and `workflow`; it cannot open the winget-pkgs pull request with a fine-grained one), and those
   scopes reach every public repository the account can write to. So: create a dedicated GitHub
   account (not a person's, not a member of `umage-ai` with write access), fork
   `microsoft/winget-pkgs` to it, create the classic token there (`public_repo`, `workflow`, an
   expiry), put it in `package-publish` as `WINGET_TOKEN`, and set the repository **variable**
   `WINGET_FORK_OWNER` to the bot's login (Settings > Secrets and variables > Actions > Variables).
   Without the variable the workflow keeps using `umage-ai/winget-pkgs`. Revoke the old token.
6. **A tag ruleset** (Settings > Rules > Rulesets > New tag ruleset): target `v*`, restrict
   **creation**, **update** and **deletion**, bypass list: repository admins only. A release tag can
   then not be created by a writer, moved or re-created to run a signing build on other content
   (the workflows also refuse to publish when the tag no longer names the built commit).
7. **Protect `v2`** (unprotected today; the `baseline` ruleset covers the default branch only, with
   no-deletion and no-force-push): add `v2` to that ruleset or a new one, with pull requests
   required, no force pushes, no deletion. The tag runs the workflow files of its commit, so `v2`'s
   history is what signs.
8. **Immutable releases** (Settings > General > Releases, *Enable release immutability*; off today):
   a published release's assets and tag can then not be changed. **Not yet compatible:** the Linux
   and macOS files are attached to the release after `release-v2.yml` publishes it, which an
   immutable release refuses. Enabling it needs the release created as a draft, both workflows
   attaching to the draft, and a last step (or the maintainer) publishing it. Until then, leave it
   off; the tag ruleset covers the tag.

Follow-ups (described, not implemented):

- **OIDC for Azure signing.** Replace `AZURE_CLIENT_SECRET` with a federated credential on the app
  registration (subject `repo:umage-ai/CodeShellManager:environment:release-signing`), give the
  `sign` job `permissions: id-token: write`, sign in with `azure/login` (`client-id`, `tenant-id`,
  `subscription-id` or `allow-no-subscriptions: true`, no secret) and let
  `azure/trusted-signing-action` use the Azure CLI credential (drop its `azure-client-secret`
  input). No long-lived signing secret is then stored anywhere.
- **Dependabot** (`.github/dependabot.yml`) already updates the pinned action SHAs weekly; review
  those pull requests like code (the diff is the new commit). komac is not covered: bump
  `KOMAC_VERSION` and `KOMAC_SHA256` in `winget.yml` by hand.
- Optional: a CODEOWNERS entry for `.github/` so workflow changes need a maintainer's review.
