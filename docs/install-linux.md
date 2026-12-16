# Installing CodeShellManager on Linux

CodeShellManager 2 runs on x86_64 and aarch64 (arm64) Linux with glibc 2.35 or newer: Ubuntu
22.04 and later, Debian 12 and later, Fedora 36 and later, RHEL 9, openSUSE Tumbleweed, Arch, and
other distributions of the same age. It needs a desktop session (X11 or Wayland). The `csm` command
also runs without a display.

Every release on the [Releases page](https://github.com/umage-ai/CodeShellManager/releases) has
these files for Linux (`<version>` is e.g. `2.0.0`, or `2.0.0-rc.1` for a pre-release):

| File | What it is |
|---|---|
| `CodeShellManager-<version>-x86_64.AppImage` | One file that runs on any distribution |
| `codeshellmanager_<version>_amd64.deb` | Debian, Ubuntu, Mint, Pop!_OS |
| `codeshellmanager-<version>-1.x86_64.rpm` | Fedora, RHEL, openSUSE |
| `CodeShellManager-<version>-linux-x86_64.tar.gz` | The programs in a folder, for any distribution |
| `SHA256SUMS-linux-x86_64.txt` | Checksums of the files above |

The same files exist for aarch64 (`aarch64`, `arm64` for the .deb). A final release also has
`CodeShellManager-<version>-<arch>.AppImage.zsync`, which AppImage updaters use.

Every package contains the same four programs: `codeshell` (the app), `csm` (the command line and
MCP server), `csm-review` and `csm-session-summary` (helpers for the sample add-ons), plus the
sample add-ons.

To check a download: `sha256sum -c --ignore-missing SHA256SUMS-linux-x86_64.txt` in the folder
that holds both files.

## AppImage

```sh
chmod +x CodeShellManager-2.0.0-x86_64.AppImage
./CodeShellManager-2.0.0-x86_64.AppImage
```

- **The command line:** `./CodeShellManager-2.0.0-x86_64.AppImage csm <command>` runs `csm`.
  A symlink to the AppImage named `csm` does the same:
  `ln -s ~/Applications/CodeShellManager-2.0.0-x86_64.AppImage ~/.local/bin/csm`.
- **FUSE.** An AppImage mounts itself with FUSE. It needs the `fusermount` or `fusermount3` program
  (packages `fuse3` or `fuse`), which desktop distributions install; it does not need `libfuse2`.
  Without FUSE (some containers, some minimal installs) run it with
  `./CodeShellManager-2.0.0-x86_64.AppImage --appimage-extract-and-run`, or set
  `APPIMAGE_EXTRACT_AND_RUN=1`.
- **Menu entry.** The AppImage does not add itself to the application menu. AppImageLauncher or
  Gear Lever do that for you.
- **Updates.** Final releases carry update information: AppImageUpdate, AppImageLauncher and Gear
  Lever can update them to the newest final release, downloading only what changed. Pre-releases
  (`-beta`, `-rc`) carry none: replace the file by hand.
- **Agents (MCP).** `csm setup` run from the AppImage (`./CodeShellManager.AppImage csm setup`)
  records the AppImage file itself (`<file>.AppImage csm mcp`), so registrations keep working as
  long as the file stays where it is. Move it, and run `csm setup` again.

## Debian and Ubuntu: the apt repository (recommended)

From 2.0.0, final releases are published to an apt repository (amd64 and arm64), so
`apt upgrade` keeps CodeShellManager up to date. Add it once:

```sh
curl -fsSL https://umage-ai.github.io/CodeShellManager/apt/codeshellmanager.gpg \
  | sudo tee /usr/share/keyrings/codeshellmanager.gpg > /dev/null
echo "deb [signed-by=/usr/share/keyrings/codeshellmanager.gpg] https://umage-ai.github.io/CodeShellManager/apt stable main" \
  | sudo tee /etc/apt/sources.list.d/codeshellmanager.list
sudo apt update
sudo apt install codeshellmanager
```

The key is used only for this repository (`signed-by`), not trusted for any other. The repository
carries final releases only; pre-releases are on the Releases page. It installs the same package as
the .deb below. To remove the repository, delete the two files the commands above created.

## Debian and Ubuntu (.deb)

```sh
sudo apt install ./codeshellmanager_2.0.0_amd64.deb
```

Use `apt install` with the `./` path, not `dpkg -i`: apt also installs the libraries the package
depends on. It installs:

- the programs in `/usr/lib/codeshellmanager/`, with `/usr/bin/codeshell` and `/usr/bin/csm`
  linking to them;
- an application menu entry, its icons and the AppStream metadata (software centres show it).

It recommends the Vulkan loader and Mesa's Vulkan drivers, a Secret Service (gnome-keyring or
KWallet) and git; apt installs recommended packages by default.

A .deb installed this way is not updated by `apt upgrade`: install the next release's .deb the same
way, or add the apt repository above, which then takes over the updates.

## Fedora, RHEL and openSUSE (.rpm)

Fedora and RHEL can install straight from the release, without downloading first (on arm64, use
the `.aarch64.rpm`):

```sh
sudo dnf install https://github.com/umage-ai/CodeShellManager/releases/download/v2.0.0/codeshellmanager-2.0.0-1.x86_64.rpm
```

Or from a downloaded file:

```sh
sudo dnf install ./codeshellmanager-2.0.0-1.x86_64.rpm      # Fedora, RHEL
sudo zypper install --allow-unsigned-rpm ./codeshellmanager-2.0.0-1.x86_64.rpm   # openSUSE
```

The same files and layout as the .deb. Its dependencies are library names (such as
`libxkbcommon.so.0`), so dnf and zypper find the right package on each distribution. The .rpm is
not GPG-signed yet; dnf installs a local file or a URL without that check. There is no dnf
repository yet: install the next release's .rpm the same way, with its version in place of `2.0.0`
(twice in the URL).

## Arch Linux (AUR)

> **Not published yet.** The AUR was not taking new accounts when 2.0.0 shipped, so
> `codeshellmanager-bin` is not there yet. Until it is, use the AppImage or the tarball.

```sh
yay -S codeshellmanager-bin        # or: paru -S codeshellmanager-bin
```

`codeshellmanager-bin` repackages the release tarball (no compiling) in the same layout as the
.deb, and updates with your AUR helper. It is published for final releases only.

## Tarball

```sh
tar -xzf CodeShellManager-2.0.0-linux-x86_64.tar.gz
./CodeShellManager-2.0.0-linux-x86_64/codeshell
```

Keep the folder together: the app finds the sample add-ons and its helper programs beside itself.
To put it on PATH and in the application menu:

```sh
mkdir -p ~/.local/bin ~/.local/lib ~/.local/share
mv CodeShellManager-2.0.0-linux-x86_64 ~/.local/lib/codeshellmanager   # or anywhere you like
ln -s ~/.local/lib/codeshellmanager/codeshell ~/.local/bin/codeshell
ln -s ~/.local/lib/codeshellmanager/csm ~/.local/bin/csm
cp -r ~/.local/lib/codeshellmanager/share/. ~/.local/share/
```

The menu entry runs `codeshell`, so `~/.local/bin` must be on your PATH (it is on most
distributions once it exists).

## npm

> **Not published yet.** npm packages follow in a later release. Until then, use one of the
> packages above.

```sh
npm install -g codeshellmanager
```

This installs `codeshell` and `csm` from the npm package for your architecture (no download
scripts run). It suits people who use `csm` from Claude Code or other agents. It adds no menu
entry; the system packages above integrate better with the desktop. `csm setup` records the path
inside your global npm folder, which changes if you switch Node versions with nvm or similar: run
`csm setup` again after a switch. Published for final releases only.

## Homebrew on Linux

Not offered: the tap has a macOS cask only. Use one of the packages above.

## Where CodeShellManager keeps its files

| What | Where |
|---|---|
| Sessions, settings, notes, add-ons, the search index | `~/.local/share/CodeShellManager2/` (`$XDG_DATA_HOME/CodeShellManager2`) |
| Logs (`codeshell.log`, rotated at 5 MB, three kept) and crash reports | `~/.local/share/CodeShellManager2/logs/` |
| Per-session MCP configs of a run that saves nothing (`--clean`) | `$XDG_RUNTIME_DIR/CodeShellManager2-mcp/` |
| The socket `csm` uses to reach the app | under `$XDG_RUNTIME_DIR` (a private 0700 folder) |

The data folder is private: the app makes it 0700 and its files 0600, whatever your umask, and
tightens a folder an older version left readable by other accounts when it starts.

`csm doctor` checks the install and the agent registrations, and points at any crash reports.

## Uninstalling

| Installed with | Remove with |
|---|---|
| .deb | `sudo apt remove codeshellmanager` |
| .rpm | `sudo dnf remove codeshellmanager` (openSUSE: `sudo zypper remove codeshellmanager`) |
| AUR | `sudo pacman -R codeshellmanager-bin` |
| AppImage | delete the file (and the `csm` symlink, if you made one) |
| Tarball | delete the folder, the two symlinks and the copied `share` files (`applications/ai.umage.CodeShellManager.desktop`, `metainfo/ai.umage.CodeShellManager.metainfo.xml`, `icons/hicolor/*/apps/ai.umage.CodeShellManager.*`) |
| npm | `npm uninstall -g codeshellmanager` |

None of these delete your data. To remove it too: `rm -rf ~/.local/share/CodeShellManager2`.
If you registered `csm` with an agent (`csm setup`), remove that registration in the agent as well.

## Desktop notes

- **Wayland and X11.** The app runs on both. On Wayland the window's app id is
  `ai.umage.CodeShellManager`; on X11 its class is `codeshell`. Either way GNOME and KDE match it to
  the menu entry and show the app's icon.
- **Graphics.** The app draws with the GPU: Vulkan when it is available, otherwise OpenGL (EGL).
  If the window stays blank, install your distribution's Vulkan loader and Mesa Vulkan drivers
  (Debian/Ubuntu: `libvulkan1 mesa-vulkan-drivers`; Fedora: `vulkan-loader mesa-vulkan-drivers`;
  Arch: `vulkan-icd-loader` plus the driver for your GPU).
- **Secret Service.** Add-ons that keep secrets (tokens, passwords) store them in the desktop's
  keyring through the Secret Service API: gnome-keyring on GNOME, KWallet on KDE. Without one, those
  add-ons cannot save their secrets; the rest of the app is unaffected.
- **Folder picker.** The folder dialog uses `xdg-desktop-portal`. GNOME, KDE and most desktops
  have it. On a bare window manager, install `xdg-desktop-portal` and a backend such as
  `xdg-desktop-portal-gtk`.
- **Tray.** There is no tray icon on Linux yet, so closing the window quits the app.
