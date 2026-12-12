# codeshellmanager

[CodeShellManager](https://github.com/umage-ai/CodeShellManager) runs many terminal sessions
(Claude Code, Codex, Gemini CLI, plain shells) in one window, and comes with `csm`, a command line
and MCP server that lets agents and scripts drive it.

```sh
npm install -g codeshellmanager
codeshell          # start the app
csm --help         # the command line
csm mcp            # the MCP server (stdio), e.g. claude mcp add csm -- csm mcp
```

npm installs the build for your platform from one of these packages (no download scripts run):

| Platform | Package |
|---|---|
| Windows x64 | `@umage-ai/codeshellmanager-win32-x64` |
| Linux x64 | `@umage-ai/codeshellmanager-linux-x64` |
| Linux arm64 | `@umage-ai/codeshellmanager-linux-arm64` |
| macOS (Apple silicon and Intel) | `@umage-ai/codeshellmanager-darwin-universal` |

Do not install with `--omit=optional`: the platform package is an optional dependency.

**npm is best for the `csm` command.** For the app itself, the platform installers integrate
better: on Windows the MSI or winget (Start menu, Explorer entry), on macOS the `.dmg` or
`brew install --cask umage-ai/tap/codeshellmanager` (an app in /Applications, Launchpad and
Spotlight), on Linux the `.deb`, `.rpm`, AppImage or AUR package (an app menu entry). With npm,
`codeshell` starts the same app from the terminal, without that integration. See
[Linux](https://github.com/umage-ai/CodeShellManager/blob/main/docs/install-linux.md) and
[macOS](https://github.com/umage-ai/CodeShellManager/blob/main/docs/install-macos.md).

Linux needs the usual desktop libraries (X11 or Wayland, xkbcommon, EGL or Vulkan); a desktop
install has them.

MIT licence. Contact: hello@umage.ai.
