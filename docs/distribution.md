# Distributing CodeShellManager 2 on Windows, macOS and Linux

Status: December 2026. Decided on 2026-12-09: 2.0 ships Windows, Linux and macOS together, from
one tag (section 8). This document was written as a plan, and its checks were done by hand or in
local containers; the results of real runs are on the repository's Actions page, not here.
Windows ships through `release-v2.yml` (signed MSI and zip) and `winget.yml` / `chocolatey.yml`;
`docs/release.md` covers it. This document covers macOS and Linux, and the package managers for
all three: what the build produces, where it is published, in what order, what Allan has to set
up, and what is still broken at run time. User-facing install steps:
[install-linux.md](install-linux.md) and [install-macos.md](install-macos.md).

Windows installs under `C:\Program Files\umage.ai\<CodeShellManager|CodeShellManager Beta>` (the
company name reads "umage.ai" everywhere; clean break from 0.x's `umage` folder, see
`docs/release.md`, "The install folder moved"). winget and Chocolatey name no install location, so
nothing in their manifests changed. Reverse-DNS bundle ids on Linux and macOS (`ai.umage.*`) are
unaffected.

## 1. What the build produces

`.github/workflows/release-v2-unix.yml` builds Linux (x86_64 and aarch64) and macOS (universal) on
every `v2.*` tag, and attaches the files to the tag's GitHub release, the same release
`release-v2.yml` creates for the MSI and the zip. A final tag then runs
`.github/workflows/publish-packages.yml` (Homebrew, AUR) and starts `.github/workflows/npm.yml`
(npm).

Dry runs, as workflow artifacts only: `workflow_dispatch` or a push to `release-dry-run/<name>`
(Linux), a push to `release-macos/<name>` (macOS, unsigned), or to `release-macos/<tag>` (macOS
for an existing tag, signed when the secrets exist; the tag must point at the same commit). Delete
the branch afterwards.

| Release asset | Contents |
|---|---|
| `CodeShellManager-<ver>-linux-<arch>.tar.gz` | a folder `CodeShellManager-<ver>-linux-<arch>/`: the four programs, `samples/addons`, `share/` (desktop file, metainfo, icons), `LICENSE` |
| `CodeShellManager-<ver>-<arch>.AppImage` | the same programs; `<AppImage> csm ...` runs the CLI |
| `CodeShellManager-<ver>-<arch>.AppImage.zsync` | final releases only: for AppImageUpdate (see "AppImage notes") |
| `codeshellmanager_<ver>_<amd64\|arm64>.deb` | package version `<debver>` |
| `codeshellmanager-<ver>-1.<arch>.rpm` | package version `<debver>`, release 1 |
| `SHA256SUMS-linux-<arch>.txt` | checksums of the files above |
| `CodeShellManager-<ver>-macos-universal.dmg` | `CodeShellManager.app` (arm64 + x86_64) and an Applications link |
| `CodeShellManager-<ver>-macos-universal.zip` | the same `.app` alone (npm builds from it) |
| `SHA256SUMS-macos.txt` | checksums of the two macOS files |

`<arch>` is `x86_64` or `aarch64`. Every Linux file exists for both.

- **Versions.** `<ver>` is the semver (`2.0.0-beta.3`). `<debver>` turns it into `2.0.0~beta.3` so
  that Debian and rpm sort the pre-release before 2.0.0. File names use the semver, never `~`:
  GitHub renames release assets with special characters.
- **Linux:** built on `ubuntu-22.04` (glibc 2.35), so the binaries also run on Debian 12, Ubuntu
  22.04+ and Fedora/RHEL of the same age.
  - The .deb and the .rpm install into `/usr/lib/codeshellmanager/`, with symlinks
    `/usr/bin/codeshell` and `/usr/bin/csm`, the `.desktop` file, the AppStream metainfo
    (`/usr/share/metainfo/ai.umage.CodeShellManager.metainfo.xml`) and hicolor icons (PNG 16, 24,
    32, 48, 64, 128, 256 and 512 px, plus a scalable SVG).
  - The .deb's `Depends` line comes from `dpkg-shlibdeps` plus a fixed list of the libraries that
    winit and wgpu load with `dlopen`. `Maintainer: umage.ai <hello@umage.ai>`.
  - The .rpm is built by `rpmbuild` from `packaging/linux/codeshellmanager.spec` out of the same
    file tree (no compiling). Its `Requires` are sonames (`libxkbcommon.so.0()(64bit)`, ...): the
    `NEEDED` entries of the programs plus the same `dlopen` list, so one .rpm resolves on Fedora,
    RHEL and openSUSE. `Packager: umage.ai <hello@umage.ai>`, xz payload, no debuginfo.
  - The AppImage bundles no libraries. `./CodeShellManager.AppImage csm mcp` runs the CLI, as does
    a symlink to the AppImage named `csm`.
  - The metainfo is stamped with the version and date and checked with `appstreamcli validate`
    (errors and warnings fail the build); the `.desktop` file with `desktop-file-validate`.
- **macOS:** `CodeShellManager.app` with bundle id `ai.umage.CodeShellManager`.
  - `Contents/MacOS` holds `codeshell`, `csm`, `csm-review` and `csm-session-summary`.
  - `Contents/Resources` holds `AppIcon.icns` (every slot, 16 to 1024 px) and `samples/addons`
    (with `theme-fun/fonts`; the app looks for samples in `Contents/Resources` when there are none
    beside the exe, and "Install samples" copies the `fonts/` sub-folder too).
  - Minimum macOS version: 11.
  - On a tag, when every `APPLE_*` secret exists, the app is signed with Developer ID and hardened
    runtime, then the dmg is signed, notarized and stapled, and the ticket is stapled to the `.app`
    in the zip. Otherwise the bundle is ad-hoc signed: allowed for `-beta`/`-rc` tags (with a
    warning), refused for a final tag.
- **Icons:** generated in CI by `scripts/app-icons.py` from `apps/codeshell/assets/codeshell.ico`
  (which a Rust test keeps in sync with the drawn icon). It copies the sizes the .ico holds and
  draws 512 and 1024 px and the SVG with a port of `csm_ui::app::app_icon`; it refuses to run if the
  port no longer reproduces every image in the .ico, so a changed drawing cannot ship a stale icon.
  The SVG is exact, not traced: the icon is a rounded square and three round-capped strokes.

**Attaching to the release.** Two workflows run on the same tag: `release-v2.yml` (Windows) and
`release-v2-unix.yml`. The `github-release` job (the only job with `contents: write`) waits up to
50 minutes for `release-v2.yml` to create the release, then adds its files with the same pinned
`softprops/action-gh-release` and the same flags (pre-release for `-beta`/`-rc`; "latest" only
when the tag is the highest final version released, so a hotfix on an older line does not move
it back). If the Windows release never appears, it fails rather than create a release without the
Windows files; re-run it once the release exists. Both workflows first check that the tag still
names the commit they built (SEC-93). It needs both Linux builds and macOS to succeed; re-run the
failed jobs to finish a release.

**Build and sign are separate jobs (SEC-91).** macOS is compiled in the `macos` job, which holds no
secret and uploads the unsigned `.app` (as a tar, to keep its executable bits); `macos-sign`, on a
fresh runner that never checks out or builds anything, signs (a temporary keychain usable by
`codesign` only, locked after 15 idle minutes), makes and notarizes the dmg and uploads the packages.
It takes the `APPLE_*` secrets from the `release-signing` environment (docs/release.md, "Manual
hardening"). The Linux jobs hold no secrets; a tag build of them restores no build cache (SEC-92).

**macOS on every tag: the cost.** A macOS runner minute counts as ten Linux minutes. While the
repository is public, standard GitHub-hosted runners (macOS included) are free; if it ever goes
private, each release costs roughly 30 to 60 macOS minutes (two cargo builds plus notarization),
which is 300 to 600 billed minutes. The `release-macos/` branches stay for checking signing
without a new tag.

**Checked by hand, not recorded here.** The workflows can only run on GitHub. Locally, on
2026-12-09: every workflow parses as YAML and passes actionlint 1.7.12 (with shellcheck 0.12.0;
the remaining shellcheck notes are in steps that were already there); the metainfo passes
`appstreamcli validate`; the .rpm spec builds with `rpmbuild` in a Fedora container from a test
tree, and `dnf install` resolves its soname `Requires`; the PKGBUILD's `.SRCINFO` is identical to
`makepkg --printsrcinfo` in an Arch container; the npm packages pack and the launcher runs on
Windows. Check these on the first real run:

- **appimagetool `1.9.0` and zsync.** The download is pinned by version and SHA-256. The `.zsync`
  file is written by Ubuntu's `zsyncmake`, which appimagetool calls; the step fails if it is
  missing on a final release.
- **The release race.** The wait and the create-or-update path have not run against a real tag.
- **Signing steps.** Developer ID signing, notarization and stapling run only with real secrets on
  a tag.
- **Dispatch from main.** GitHub dispatches only a workflow that exists on `main` (the default
  branch): `gh workflow run <file>` runs main's copy.

## 2. Channels and order

| Channel | Platform | Published by | Releases | Status |
|---|---|---|---|---|
| GitHub Releases: MSI, zip | Windows | `release-v2.yml` | every tag | ready |
| GitHub Releases: tar.gz, AppImage (+ .zsync), .deb, .rpm | Linux | `release-v2-unix.yml` | every tag (.zsync: final) | ready |
| GitHub Releases: dmg, zip | macOS | `release-v2-unix.yml` | every tag | ready; a final tag needs the six `APPLE_*` secrets |
| winget `UmageAI.CodeShellManager` | Windows | `winget.yml` (dispatched) | final | ready (`WINGET_TOKEN`) |
| Chocolatey `codeshellmanager` | Windows | `chocolatey.yml` (dispatched) | final | ready (`CHOCO_API_KEY`) |
| Homebrew cask `umage-ai/tap/codeshellmanager` | macOS | `publish-packages.yml` | final | needs the repository `umage-ai/homebrew-tap` and `HOMEBREW_TAP_TOKEN` |
| AUR `codeshellmanager-bin` | Linux | `publish-packages.yml` | final | needs an AUR account, the package created once, and `AUR_SSH_PRIVATE_KEY` |
| npm `codeshellmanager` (+ 4 platform packages) | all three | `npm.yml` (dispatched by `release-v2-unix.yml`) | final | ready: trusted publishing, no secret; the five packages and their trusted publishers exist (2026-12-14). Left out of 2.0.0; first release 2.0.1 or later, once `NPM_PUBLISH` is `true` |
| Scoop `umage-ai/codeshellmanager` | Windows | the bucket's own Excavator workflow | final | needs the repository `umage-ai/scoop-bucket`; set up after 2.0.0 (packaging/scoop/README.md) |
| apt repository `umage-ai.github.io/CodeShellManager/apt` | Linux | `apt-repo.yml` (called by `release-v2-unix.yml`) | final | needs GitHub Pages (source: GitHub Actions) and `LINUX_REPO_GPG_KEY` |
| dnf repository | Linux | not yet | | later: the same key and hosting (section 4) |
| homebrew/cask (official) | macOS | not yet | | once the project meets Homebrew's notability bar |
| Nix | Linux | not yet | | a flake is cheap; nixpkgs can wait for a community packager |
| Flathub, Snap, Mac App Store | | no | | their sandboxes break the app's core job (sections 3 and 4) |

Order of work (decided 2026-12-09): Releases for all three platforms from the next tag; Apple
signing secrets before 2.0.0 final; then the tap, the AUR and npm at 2.0.0 (they publish final
releases only); the Scoop bucket right after 2.0.0 (its `checkver` follows "latest", which is the
0.x WPF app until then). The apt repository at 2.0.0 as well (decided 2026-12-12, on this
repository's GitHub Pages); a dnf repository when Fedora users ask for automatic updates.

**Pre-releases** go to GitHub Releases only. The package managers carry final releases.

### npm: the CLI and the app

Claude Code users install with npm, so `npm install -g codeshellmanager` gives them `csm` (and the
app) without another package manager. The layout is the common one for native tools (esbuild,
Biome): the main package `codeshellmanager` has the bins `codeshell` and `csm` and a small
launcher (`packaging/npm/codeshellmanager/lib/launch.js`); the binaries are in per-platform
packages listed as `optionalDependencies` with `os` and `cpu`, so npm installs only the matching
one. Nothing downloads at install time (no `postinstall`).

| Package | `os` / `cpu` | Contents |
|---|---|---|
| `@umage.ai/codeshellmanager-win32-x64` | win32 / x64 | the Windows zip (signed exes, ConPTY, samples) |
| `@umage.ai/codeshellmanager-linux-x64` | linux / x64 | the x86_64 tarball |
| `@umage.ai/codeshellmanager-linux-arm64` | linux / arm64 | the aarch64 tarball |
| `@umage.ai/codeshellmanager-darwin-universal` | darwin / arm64, x64 | the signed, notarized `CodeShellManager.app` from the macOS zip |

The scope is the npm organisation `umage.ai` (with a dot; the GitHub organisation is `umage-ai`),
which also holds Redline and decks. The main package stays unscoped, `codeshellmanager`, like the
Homebrew, Chocolatey and AUR names (decided 2026-12-14); it is owned by a maintainer's account and
shared with the organisation's `developers` team. `codeshell` and `csm` are other people's packages
(only bin names collide, if someone installs both globally). The names were reserved on
2026-12-14 with a `0.0.0-placeholder` version each (npm allows a trusted publisher only on a
package that exists); deprecate those once 2.x is out.

**Decision: npm ships the GUI too, on every platform.** On macOS an npm install is not an
installed app: the `.app` stays inside the global npm folder, so it is not in Applications,
Launchpad or Spotlight, and `codeshell` starts it from the terminal (the launcher runs
`CodeShellManager.app/Contents/MacOS/codeshell`, so macOS still sees the bundle, its icon and its
privacy prompts). The bundle keeps its Developer ID signature (npm keeps file contents; npm does
not set the quarantine flag, so Gatekeeper does not check it). Shipping the CLI only would save
about half the macOS package size but would make `csm --start` unable to start the app. The docs
point GUI users to the dmg and Homebrew, and npm users to `csm`. On Windows the launcher starts the
app detached (it is a GUI program); everything else runs in the foreground with the caller's
standard streams, so `csm mcp` works through it. `csm setup` records the platform package's path,
which moves when the user switches Node versions (nvm): the guides say to re-run it.

**Publishing: `npm.yml`, trusted publishing (decided 2026-12-14).** No npm token is stored: npm
accepts a publish from `npm.yml` in this repository and the `package-publish` environment only, and
records provenance itself. Publishing is switched on by the repository variable `NPM_PUBLISH`
(`true`); unset, the release skips npm and a dispatched `npm.yml` packs but publishes nothing. npm checks the workflow a run *starts* from, so `npm.yml` is never
called from another workflow: on a final tag, `release-v2-unix.yml` dispatches it on the tag
(`gh workflow run npm.yml --ref vX.Y.Z -f tag=vX.Y.Z`; GitHub lets a workflow's own token start a
dispatch but no other event), and a person runs the same command to retry. Its `build` job (no
environment, no identity token) checks that the tag names the commit a release run built, waits
for the Windows zip, verifies the checksums and packs the five tarballs; its `publish` job
(`package-publish`, `id-token: write`) checks out nothing and publishes them, platform packages
first, skipping versions npm already has. The highest final version gets the npm tag `latest`; an
older line's hotfix gets `release-<major>.<minor>`. A dry run packs without publishing:
`gh workflow run npm.yml --ref main -f tag=v2.0.0 -f dry_run=true`.

2.0.0 itself was tagged before `npm.yml` existed, so it cannot run on its tag: it is published from
`main` (with `main`'s packaging code) by allowing `main` on `package-publish` for that one run.
The steps are in `npm.yml`'s header.

On npmjs.com, each of the five packages has the trusted publisher GitHub Actions, `umage-ai` /
`CodeShellManager`, workflow `npm.yml`, environment `package-publish`, with **Allow npm publish**
ticked (without it npm allows only staged publishes, and a publish fails with 403; a dry run does
not show it). After the first release published this way: set each package's publishing access
to *Require two-factor authentication and disallow tokens*, and revoke the old npm token.

## 3. macOS

### Signing and notarization (required in practice)

- **Apple Developer Program:** enrolled as the organisation (decided 2026-12-09). Only the Account
  Holder can create a Developer ID certificate.
- **What notarization requires:**
  - every Mach-O is signed with Developer ID, with hardened runtime (`--options runtime`) and a
    secure timestamp;
  - there are no data files in `Contents/MacOS`, which is why `samples/addons` is in `Resources`.

  The workflow does all of this. The app needs no entitlements: the shells and CLIs it starts are
  separate signed binaries, and hardened runtime applies only to our own process.
- **Without notarization:** on macOS 15 a downloaded app cannot be opened by right-click > Open
  any more; the user has to go to System Settings > Privacy & Security > Open Anyway, or run
  `xattr -dr com.apple.quarantine`. Acceptable for testers, not for a public release, so a final
  tag fails without the secrets.

#### The six `APPLE_*` secrets: what Allan creates, step by step

Nothing here is done by a workflow or an agent. Do it on a Mac signed in as the Account Holder.

1. **Certificate signing request.** Keychain Access > Certificate Assistant > *Request a
   Certificate From a Certificate Authority*: email `hello@umage.ai`, common name
   `umage.ai ApS`, *Saved to disk*. This creates the private key in the login keychain.
2. **Developer ID Application certificate.** developer.apple.com > Certificates, IDs & Profiles >
   Certificates > **+** > *Developer ID Application* (profile type G2 Sub-CA) > upload the request >
   download `developerID_application.cer` and double-click it. (Not *Developer ID Installer*: that
   one signs `.pkg` files, which we do not make.)
3. **Export the .p12.** Keychain Access > My Certificates > *Developer ID Application: umage.ai
   ApS (TEAMID)* (expand it: the private key must be under it) > Export > `.p12`, with a new strong
   password.
4. **The identity string.** `security find-identity -v -p codesigning` prints it, e.g.
   `Developer ID Application: umage.ai ApS (AB12CD34EF)`.
5. **App Store Connect API key.** appstoreconnect.apple.com > Users and Access > Integrations >
   App Store Connect API > Team Keys > **+** (request API access first if asked): name
   `CodeShellManager notarization`, access *Developer*. Download `AuthKey_<KEYID>.p8` (it can be
   downloaded only once), and note the *Key ID* and the *Issuer ID* shown above the table.
6. **Add the repository secrets** (Settings > Secrets and variables > Actions, or `gh secret set
   <NAME> -R umage-ai/CodeShellManager` and paste the value):

   | Secret | Value |
   |---|---|
   | `APPLE_CERTIFICATE_P12` | `base64 -i DeveloperID.p12` (one line) |
   | `APPLE_CERTIFICATE_PASSWORD` | the .p12 password from step 3 |
   | `APPLE_SIGNING_IDENTITY` | the string from step 4 |
   | `APPLE_API_KEY_ID` | the Key ID from step 5 |
   | `APPLE_API_ISSUER_ID` | the Issuer ID from step 5 |
   | `APPLE_API_KEY_P8` | `base64 -i AuthKey_<KEYID>.p8` (one line) |

7. **Keep the .p12, its password and the .p8 in the company password manager**, then delete the
   files from Downloads. The certificate is valid for five years; the API key until revoked.
8. **Check it without a new tag:** push the latest tag's commit to `release-macos/<tag>` (see
   section 1). The run signs, notarizes and staples, and uploads the dmg as an artifact; delete
   the branch afterwards.

### Homebrew

- **Own tap:** the repository `umage-ai/homebrew-tap` (public) with `Casks/codeshellmanager.rb`.
  `packaging/homebrew/` holds the cask template and the tap's README.
  - The cask points at the release dmg and its sha256; `app "CodeShellManager.app"`;
    `binary "#{appdir}/CodeShellManager.app/Contents/MacOS/csm"` puts `csm` on PATH, which agents
    need for `csm mcp`; `depends_on macos: ">= :big_sur"`; `livecheck` follows the latest GitHub
    release.
  - `zap trash:` lists `~/Library/Application Support/CodeShellManager2` (state, settings, add-ons,
    logs and the index: `dirs::data_dir` and `dirs::data_local_dir` are the same folder on macOS),
    `CodeShellManager2-mcp` (MCP configs of a run that saves nothing), the pre-2.0 folder
    `CodeShellManager-rs`, and the usual `Preferences` plist and `Saved Application State`.
  - `publish-packages.yml` fills in the version and the dmg's SHA-256 (checked against
    `SHA256SUMS-macos.txt`) and pushes the cask with `HOMEBREW_TAP_TOKEN`.
- **homebrew/cask (official):**
  - The project must meet Homebrew's notability bar: GitHub stars, forks and watchers, with
    higher thresholds when the author submits the cask.
  - The app must be signed and notarized.
  - Updates arrive through `brew upgrade`. Do not mark the cask `auto_updates true` unless the
    app gets its own updater.
- **A Homebrew formula (built from source)** is possible, but it compiles the whole wgpu stack on
  the user's machine. The cask is the right shape for a GUI app.
- **No Linux formula.** A formula named `codeshellmanager` beside the cask makes
  `brew install umage-ai/tap/codeshellmanager` ambiguous on macOS, another name would be
  confusing, and Linux users have the .deb, .rpm, AppImage, AUR and npm.

### Mac App Store: not suitable

- An App Store app must run in the App Sandbox, and every process it starts inherits that sandbox.
  CodeShellManager's purpose is to start the user's own shells and CLIs (`claude`, `git`, `ssh`,
  anything on their PATH) with full access to their files and network. Inside the sandbox those
  CLIs cannot read the user's repositories, cannot run binaries that Homebrew installed, and
  cannot write `~/.claude`.
- This is why iTerm2, WezTerm, Ghostty, Alacritty and Warp all ship outside the store. There is no
  entitlement that fixes it.

### Updates on macOS

- `brew upgrade` covers Homebrew users.
- For dmg users, add later a "new version available" check against the GitHub Releases API: a
  tool, `app_check_update`, with a notice in the UI. A full in-place updater (Sparkle, or a Rust
  equivalent) adds an EdDSA key and an appcast to maintain. Postpone it until there is demand.

## 4. Linux

| Channel | Effort | Reach | Updates | Notes |
|---|---|---|---|---|
| GitHub Releases: tar.gz, AppImage, .deb, .rpm | done | everyone who finds the repo | manual; the AppImage self-updates on final releases (below) | the base for everything else |
| AUR `codeshellmanager-bin` | done (`packaging/aur/`, pushed by `publish-packages.yml`) | Arch, Manjaro, EndeavourOS: many developers | `yay`/`paru` | needs an AUR account and an SSH key |
| npm `codeshellmanager` | done (`packaging/npm/`) | Claude Code users | `npm update -g` | no menu entry; best for `csm` |
| apt repository | done (`apt-repo.yml`) | Debian, Ubuntu, Mint, Pop!_OS | `apt upgrade` | on this repository's GitHub Pages; needs the GPG key and Pages switched on. Users add a source and a key once (install-linux.md) |
| dnf repository | medium (the .rpm exists) | Fedora, RHEL, openSUSE | `dnf upgrade` | same signing and hosting story; Fedora COPR is an alternative |
| Nix | low (flake in repo) / medium (nixpkgs) | NixOS users | `nix flake update` | nixpkgs needs a maintainer and builds from source (fetches git dependencies, wgpu) |
| Flathub | high, plus an ongoing sandbox fight | the widest desktop reach, software-centre visible | automatic | see below: the sandbox conflicts with the app's purpose |
| Snap | medium, plus a manual review | Ubuntu | automatic | needs `classic` confinement, granted only after manual review |

The AUR package repackages the release tarball in the .deb's layout. Its `depends` are the Arch
names of the .deb's libraries (`glibc`, `gcc-libs`, `libx11`, `libxcursor`, `libxi`, `libxrandr`,
`libxkbcommon`, `libxkbcommon-x11`, `wayland`, `libglvnd`, `hicolor-icon-theme`); Vulkan, a Secret
Service, the portal and git are `optdepends`. `publish-packages.yml` fills in the version and the
two tarballs' SHA-256 (checked against the release's `SHA256SUMS`), and pushes `PKGBUILD` and
`.SRCINFO` over SSH with the AUR's host key pinned in the workflow.

### Why Flatpak and Snap are a real problem for this app

CodeShellManager spawns the user's login shell in a PTY, runs `git`, `ssh`, `claude` and so on
from the user's PATH, reads `~/.claude`, and serves the `csm` CLI over a socket in
`$XDG_RUNTIME_DIR`.

- **Flatpak.** The app runs in a sandbox with its own runtime and `/usr`.
  - The user's shell and tools are not inside it. To run them it must use
    `flatpak-spawn --host`, which needs the `--talk-name=org.freedesktop.Flatpak` permission. That
    is a full sandbox escape, and Flathub accepts it only with a justification (terminals such as
    Ptyxis and BlackBox do this).
  - Each PTY then has to be created through the host-spawn D-Bus API instead of `openpty` in our
    own process. That is new code in `csm-pty`.
  - `$XDG_RUNTIME_DIR` inside the sandbox is `/run/user/<uid>/app/ai.umage.CodeShellManager`. A
    `csm` installed on the host would not find the socket, and an MCP client cannot easily
    start `flatpak run --command=csm`.
  - Filesystem access needs `--filesystem=home` or `host`.
  - The result is a sandbox in name only, plus real engineering work. Do it only when there is
    clear demand for software-centre discovery.
- **Snap.** Strict confinement cannot run arbitrary host binaries at all. `classic` confinement
  (no sandbox) is what terminals and IDEs use, and the Snap Store team must approve it by hand
  for each snap, which they do for terminals. That makes it feasible but bureaucratic. Ubuntu
  users are equally well served by the .deb or an apt repository.

### AppImage notes

- **Self-update.** A final release is built with
  `appimagetool -u "gh-releases-zsync|umage-ai|CodeShellManager|latest|CodeShellManager-*-<arch>.AppImage.zsync"`,
  and the `.zsync` file is attached next to the AppImage. AppImageUpdate, AppImageLauncher and
  Gear Lever can then update it. Pre-releases carry no update information: "latest" is the newest
  final release, so a beta would be offered an older version.
- **FUSE.** The type2 runtime needs `fusermount`/`fusermount3`, not `libfuse2`; without FUSE,
  `--appimage-extract-and-run` works (install-linux.md says so).
- The AppImage sets no `LD_LIBRARY_PATH`, on purpose: the shells the app starts must not inherit
  one.
- `csm setup` writes the absolute path of `csm` into MCP client configs. Run from an AppImage it
  records the AppImage file with the arguments `csm mcp` (the mount point changes on every start).

## 5. Names and IDs

| What | Value | Where / how |
|---|---|---|
| App / bundle / AppStream / Flatpak id | `ai.umage.CodeShellManager` | the macOS bundle id, the Linux `.desktop` and metainfo files. Flathub would verify ownership of `umage.ai` with a token under `https://umage.ai/.well-known/` |
| Maintainer email | `hello@umage.ai` | .deb `Maintainer`, rpm `Packager`, AUR, Homebrew tap, npm `author`, AppStream `update_contact` |
| Homebrew tap | `umage-ai/homebrew-tap` (→ `umage-ai/tap`) | create the GitHub repository |
| Cask token | `codeshellmanager` | in the tap; check it is free in homebrew/cask before applying there |
| Debian/rpm package | `codeshellmanager` | the binaries are `codeshell` and `csm`; check that `csm` does not clash in the target distributions |
| AUR | `codeshellmanager-bin` (and later `codeshellmanager` built from source) | AUR account |
| npm | `codeshellmanager`, `@umage.ai/codeshellmanager-{win32-x64,linux-x64,linux-arm64,darwin-universal}` | npm organisation `umage.ai`; reserved 2026-12-14 |
| Scoop bucket | `umage-ai/scoop-bucket`, app `codeshellmanager` | create the GitHub repository from the Scoop bucket template |
| Snap name | `codeshellmanager` | optional: register it on snapcraft.io (free), even if nothing ships |
| Apple Team / Developer ID | umage.ai organisation | Apple Developer Program (enrolled) |
| apt/rpm repository host | e.g. `https://umage-ai.github.io/CodeShellManager/apt` or Cloudsmith `umage-ai/codeshellmanager` | later (section 8) |

## 6. Accounts, repositories and secrets

All repository secrets live on `umage-ai/CodeShellManager`. Every job that uses one is skipped
with a notice when it is missing, except macOS signing on a final tag, which fails.
Once GitHub environments are set up (docs/release.md, "Manual hardening"), the signing secrets
(`AZURE_*`, `APPLE_*`) live in `release-signing` and the publishing ones (`WINGET_TOKEN`,
`CHOCO_API_KEY`, `AUR_SSH_PRIVATE_KEY`, `HOMEBREW_TAP_TOKEN`) in `package-publish`. npm needs no
secret (trusted publishing, section 2).
`WINGET_TOKEN` should belong to a dedicated bot account (same section).

| Secret | Used by | What it is |
|---|---|---|
| `APPLE_CERTIFICATE_P12`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_API_KEY_ID`, `APPLE_API_ISSUER_ID`, `APPLE_API_KEY_P8` | `release-v2-unix.yml` (macOS) | section 3, step by step |
| `HOMEBREW_TAP_TOKEN` | `publish-packages.yml` (homebrew) | fine-grained PAT; resource owner `umage-ai`; repository access: only `umage-ai/homebrew-tap`; permission Contents: read and write |
| `AUR_SSH_PRIVATE_KEY` | `publish-packages.yml` (aur) | the private half of an ed25519 key without passphrase (`ssh-keygen -t ed25519 -N "" -C "codeshellmanager-bin CI" -f aur_ci`), whose public half is on the AUR account |
| `LINUX_REPO_GPG_KEY`, `LINUX_REPO_GPG_PASSPHRASE` | `apt-repo.yml` | the ASCII-armoured private key that signs the apt repository, and its passphrase (empty if none); see step 9 |
| `AZURE_*`, `WINGET_TOKEN`, `CHOCO_API_KEY` | Windows workflows | already set (docs/release.md) |

What Allan creates, in this order:

1. **The six `APPLE_*` secrets** (section 3). Needed before 2.0.0 final; without them a beta or rc
   still ships, ad-hoc signed.
2. **npm:** the organisation `umage.ai`, the five packages and their trusted publishers (section
   2). Done 2026-12-14. No `NPM_TOKEN`: delete the secret, and revoke the npm token it held.
3. (Was `NPM_TOKEN`; no longer needed.)
4. **The repository `umage-ai/homebrew-tap`** (public; copy `packaging/homebrew/README.md` in as
   its README; the workflow adds `Casks/` on the first final release). Done 2026-12-13. The
   workflow pushes to its `main` directly, so the repository's custom property `branch-rules` is
   `exempt` (repository Settings > Custom properties): a new repository in the organisation gets
   `standard`, whose ruleset requires a pull request and would refuse the push.
5. **`HOMEBREW_TAP_TOKEN`**: the fine-grained PAT as above.
6. **An AUR account** (aur.archlinux.org > Register; maintainer email `hello@umage.ai`), with the
   public key of `aur_ci` added under My Account > SSH Public Key. The AUR was not taking new
   registrations on 2026-12-13; until there is an account the AUR job is skipped with a notice.
7. **`AUR_SSH_PRIVATE_KEY`**: the contents of `aur_ci`. The first push creates the package
   `codeshellmanager-bin` on the AUR.
8. **After 2.0.0 is released: the repository `umage-ai/scoop-bucket`** from the Scoop bucket
   template, with `packaging/scoop/codeshellmanager.json` in `bucket/` (packaging/scoop/README.md).
9. **The apt repository's signing key**, made once on a trusted machine (the key never needs to
   leave GitHub's secrets after this; keep the revocation certificate gpg writes, and a backup of
   the key, offline):
   ```sh
   gpg --quick-gen-key "CodeShellManager packages <hello@umage.ai>" rsa4096 sign never
   gpg --armor --export-secret-keys "CodeShellManager packages"   # -> LINUX_REPO_GPG_KEY
   ```
   Save the output as `LINUX_REPO_GPG_KEY` and the passphrase you chose as
   `LINUX_REPO_GPG_PASSPHRASE` (in `package-publish`, or on the repository until that exists).
   The workflow publishes the public key itself. The key does not expire on purpose: users fetch
   the public key once, and an expired key would break their `apt update` without a word from
   us. If the private key ever leaks, revoke it, make a new one, and tell users to fetch the key
   again.
10. **GitHub Pages**: Settings > Pages > Build and deployment > Source: **GitHub Actions**. Until
    then the repository is built and signed but not deployed (a notice says so). Then Settings >
    Environments > `github-pages` > Deployment branches and tags: add a **Tag** rule `v*` beside
    `main`. The deploy runs from the release tag, and the environment Pages creates allows only
    `main`. Done 2026-12-13, with the key.
11. **Later:** a dnf repository with the same key; optionally the Snap name and a Flathub domain
    verification for `umage.ai`.

## 7. Runtime gaps on Linux and macOS

The packages build, and sessions start (`$SHELL -l -i -c`, process-group kill, `xdg-open`/`open`,
editor detection, `dirs`-based config paths and the IPC socket in a 0700 directory all have
Unix paths). The gaps found in November 2026 are fixed in code (December 2026; see the CHANGELOG,
"macOS and Linux: runtime fixes"). They were checked with tests on Windows and with `cargo check`
and clippy for `aarch64-apple-darwin` and `x86_64-unknown-linux-gnu`, not yet on a real Mac or
Linux desktop: the manual checks are below.

**Fixed**

| # | Gap | Where now |
|---|---|---|
| 1 | macOS: Option typed nothing on German, Nordic and French layouts | Option types text; setting `OptionAsMeta` (off) gives Esc+letter (`csm-ui` terminal view, `keys`) |
| 2 | Process add-ons not found beside the app | `crates/csm-engine/src/proc.rs` |
| 3 | macOS: Cmd+Q, Dock Quit and logout skipped the shutdown | a run-once shutdown called from `WithMonitors::exiting` and after the loop (`apps/codeshell/src/main.rs`) |
| 4 | macOS: Cmd+C with no selection sent ^C | only Ctrl+C sends ^C on macOS (`csm-ui` terminal view) |
| 5 | No emoji or CJK fallback fonts | per-OS lists (`crates/csm-ui/src/terminal/fonts.rs`) |
| 6 | macOS: no `LANG` for sessions | `csm_core::session_env::locale_default` |
| 7 | Paths through `current_exe` that move (AppImage, translocated .app) | `csm-setup` plan, `autostart::current_program` |
| 8 | `csm --start` could not find the app | AppImage, beside `csm`, beside a linked `csm`, `/Applications` and `~/Applications` (`csm-mcp` `ipc_client`) |
| 9 | Runtime dir mismatch (sudo, cron, ssh) | `RuntimeDir::resolve_all` (`vendor/craft-ipc`, see its `CSM_PATCH.md`) |
| 10 | Single-instance guard | `csm_mcp::activate_running` (two launches at the same moment can still both start) |
| 11 | PowerShell run mode without `pwsh` | falls back to `$SHELL -lc` |
| 12 | Wayland: no app id | `ai.umage.CodeShellManager` on Wayland; X11 keeps the class `codeshell` for `StartupWMClass` |
| 14, 15 | Windows defaults and WSL on Unix | per-OS launch defaults; WSL only on Windows |
| 16 | Close-to-tray on Linux | hidden where there is no tray |
| 17 | macOS notifications under another app's name | sent with the bundle's `CFBundleIdentifier` |
| 18 | Folder comparisons ignored case | `csm_core::folder_key`: case-insensitive only on Windows |
| 19 | Shortcut labels said Ctrl on macOS | `keys::os_label`: Cmd and Option on macOS |

**Still open**

- **Notification click-through on macOS and Linux:** clicking a notification does not open its
  session (it would need a blocking wait per notification).
- **Wayland: `csm` activate cannot raise the window**: no XDG activation token
  (`crates/csm-mcp/src/ipc_server.rs`).
- **Apple Color Emoji is about 180 MB** and is read whole at start when present; watch the memory
  use on a Mac.
- **Folder picker on Linux needs `xdg-desktop-portal`** (rfd's portal backend). Most desktops
  have it. A bare window manager may not.
- **Secret storage on Linux needs a Secret Service** (gnome-keyring or KWallet). The .deb
  recommends one.

**Manual checks (needs a Mac and a Linux desktop)**

1. Mac, German layout: Option+L types `@`, Option+5/6 type `[`/`]`. With *Use Option as Meta* on,
   Option+B moves back a word in zsh.
2. Mac, Claude running: Cmd+C with nothing selected leaves it running; Ctrl+C interrupts it;
   Cmd+C copies a selection.
3. Mac: `echo 😀 漢字 한글 ✓` draws correctly; note the memory use in Activity Monitor.
4. Mac: start with `--config-dir <tmp>` (not `--clean`, which saves nothing), add a session,
   Cmd+Q at once, relaunch: the session is there. Same with Quit from the Dock.
5. Mac, started from Finder: `locale` in a session shows `en_US.UTF-8`.
6. Mac: Settings › Send a test notification shows CodeShellManager's name and icon.
7. Mac: run the app from Downloads without moving it; `csm setup` asks to move it to
   Applications; after moving, it records `/Applications/...`.
8. Mac: with the app closed, `csm --start` works from the bundle and from a symlink in
   `/usr/local/bin`.
9. Mac: tooltips, F1 help and Settings › Keyboard say Cmd and Option.
10. Linux, GNOME or KDE on Wayland: the window shows the app's icon and can be pinned; on X11 it
    still matches the `.desktop` file.
11. Linux AppImage: `./CodeShellManager.AppImage csm setup` records the AppImage; with the app
    closed, `./CodeShellManager.AppImage csm --start` starts it.
12. Linux: with the app running, `env -u XDG_RUNTIME_DIR csm app_info` finds it (macOS:
    `env -u TMPDIR`).
13. Linux without `pwsh`: a PowerShell-mode run command such as `ls` runs through the login shell.
14. Linux: sessions in `~/Src` and `~/src` get separate worktree lists.
15. Linux: emoji and CJK draw with the Noto fonts installed; Settings shows no tray options.

## 8. Decisions

Decided by Allan on 2026-12-09:

1. **2.0 ships Windows, Linux and macOS together, as soon as possible.** Every release tag builds
   all three and attaches them to one GitHub release; macOS is built on every tag (section 1 has
   the cost).
2. **Apple Developer Program: enrolled, as the organisation.** The six `APPLE_*` repository
   secrets are not set yet; section 3 lists what to create. A final tag refuses to ship macOS
   without them.
3. **Maintainer email: `hello@umage.ai`**, for the .deb `Maintainer`, the rpm `Packager`, the AUR,
   Homebrew, npm and Scoop metadata.
4. **aarch64 Linux stays**: the repository is public, so `ubuntu-22.04-arm` runners are free.
5. **Package managers at 2.0.0 final:** the own Homebrew tap, the AUR (`codeshellmanager-bin`),
   npm (`codeshellmanager`, GUI included: section 2) and a Scoop bucket, besides winget and
   Chocolatey. Pre-releases go to GitHub Releases only.
6. **Names** as in section 5: `ai.umage.CodeShellManager`, tap `umage-ai/homebrew-tap`, cask and
   package `codeshellmanager`, AUR `codeshellmanager-bin`, npm `codeshellmanager` and
   `@umage.ai/codeshellmanager-<platform>`, bucket `umage-ai/scoop-bucket`.
7. **npm by trusted publishing from its own workflow, `npm.yml`, started by the release
   (2026-12-14).** No stored npm token; section 2.

Earlier decisions that stand: Flathub, Snap and the Mac App Store not now (sections 3 and 4); the
Linux and macOS packages build the stable channel only (docs/release.md, "Channels").

Still open:

1. **apt/dnf repository hosting:** GitHub Pages (free, self-managed with `reprepro`/`createrepo`)
   or Cloudsmith (free OSS tier, hosted)? And when: at the first requests for automatic updates?
2. **Who runs the manual checks** in section 7 on a Mac and a Linux desktop before the release?
3. **Reserve the Snap name** (free, no commitment)?

## Platform differences in the UI

- Launch-command defaults: Windows `pwsh`, `cmd`; Linux `bash`; macOS `zsh`, `bash` (plus the agent entries everywhere). Only a fresh settings object gets them; a saved list is kept as is.
- *Open a shell here* starts `pwsh` on Windows and the login shell (`$SHELL`, else `/bin/sh`) elsewhere.
- WSL is offered only on Windows. On Linux and macOS the new-session dialog and Open with settings omit it, and `session_new` with `kind: wsl` and a restored WSL session refuse with "WSL sessions run on Windows only". The `wsl_distros` tool stays registered (so the tool list is the same everywhere) and returns an empty list.
