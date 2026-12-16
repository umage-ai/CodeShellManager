# CodeShellManager 2

CodeShellManager 2 is the cross-platform Rust rewrite (egui + wgpu) of the WPF app. Since 2.0.0
it is the app on `main` of `umage-ai/CodeShellManager`; the WPF app (0.x) is history, kept in the
repo's tags and in `docs/wpf/`. It was built on the `v2` branch, which is now frozen: work goes
to `main`. The rewrite's history (formerly `umage-ai/CodeShellManager-rs`) is merged in. **Read `docs/plan.md` first**: the architecture, decisions and
phases are there. `docs/wpf/lessons.md` is the WPF app's CLAUDE.md, the record of hard-won
behaviour (ConPTY, git, quoting, restart and shutdown races); when porting a feature, read its
section there and carry over the invariant, not the C# shape.

## Build and test

Rust 1.97 or newer (`rust-version` in Cargo.toml). The gate, which must pass before a push:

```sh
pwsh scripts/get-conpty.ps1                      # once: bundled ConPTY into .conpty/ (not committed)
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo xtask ci --skip-cargo                      # layers, source policy, tool catalogue, secrets
```

## Releases

`docs/release.md` is the checklist and the table of every identity the installer must keep.

- A tag `vX.Y.Z[-beta.N|-rc.N]` (X >= 2) builds, signs and publishes a GitHub release through
  `.github/workflows/release-v2.yml` (Windows): signed exes, a signed MSI and a portable zip.
  Never create a tag without Allan's say-so. Versions start at 2.0.0 (the WPF app is 0.x).
- Two MSI channels from `installer/CodeShellManager2.wxs`: `-beta.N` installs as
  **CodeShellManager Beta** beside the WPF app (own UpgradeCode, folder, Start-menu entry);
  `-rc.N` and final install as **CodeShellManager** with the WPF app's UpgradeCode, so they
  replace it in place (and remove a beta). Never change either UpgradeCode.
- Betas and rcs are GitHub pre-releases only (Allan, 2026-11-20). A final release is "latest"
  and goes to winget (`UmageAI.CodeShellManager`) and Chocolatey (`codeshellmanager`) by
  dispatching `winget.yml` / `chocolatey.yml` with its tag, by hand, only when Allan says so.
- A dry run (unsigned MSI and zip as a workflow artifact, no release):
  `gh workflow run release-v2.yml --ref main -f channel=beta|stable`.
- MSI versions are numeric: `2.0.0-beta.N` -> `2.0.0.N`, `-rc.N` -> `2.0.0.(100+N)`, final -> `2.0.0`.
- The channel is compiled in: `CSM_CHANNEL=beta` (set by `release-v2.yml` for beta builds;
  unset = stable, also for every local build) gives a beta its own data folders
  (`%APPDATA%\CodeShellManager2-Beta`, `%LOCALAPPDATA%\CodeShellManager2-Beta`) and IPC app id
  and pipe (`codeshell-beta`, so a beta `csm` talks only to a beta app); see `csm_core::channel`.
  A beta's first start copies the stable folders once (`persist::seed_beta_in`), never the other
  way. User-facing names say "CodeShellManager" / "CodeShellManager Beta", never "2".
- First start with no state of its own imports the WPF app's sessions, groups, notes and the
  settings that map onto ours (`persist::first_run_wpf_import`, `csm_core::wpf_settings`; the
  table is in docs/release.md). Its Open with list runs programs, so it only waits as
  `PendingOpenWith` for a yes on a one-time card (`open_with_pending_answer`). The WPF data folder
  is only read, never changed. `--clean` does none of this, and writes nothing.

## Rules (mandatory)

- **Everything is a tool** (`docs/tools.md`). Every user-visible action is a `ToolSpec` in
  `csm-engine`, dispatched by id from the UI, palette, keymap, CLI (`csm <tool>`) and MCP
  (`csm mcp`). A button that does something no tool can do is unfinished. Effects are declared
  honestly; consent for MCP callers is derived from them. Widget-level input (keystrokes into the
  focused pane, scrolling, selection, resize) goes straight to the session's terminal handle and
  is not a tool; programmatic input is (`session_send_text`).
- **Remote:** `github.com/umage-ai/CodeShellManager`. Work goes to `main` through a pull request
  from a feature branch, and only after the gate above passes. `v2` is frozen; never push to it. Agents working on
  feature branches never push and never add remotes.
- **Layering:** `csm-core` (pure) → `csm-pty`, `csm-term` → `csm-services` → `csm-engine` →
  `csm-ui` → `apps/*`. Lower crates never depend on higher ones; only `csm-ui` and apps use egui.
- **`unsafe`:** workspace lint is `deny`; every crate root has `#![forbid(unsafe_code)]` except
  `csm-pty`, whose Windows ConPTY module and one-call AppUserModelID module (`app_id.rs`) alone
  may `#[allow(unsafe_code)]`, each block with a `// SAFETY:` comment.
- **Never crash on input.** No `unwrap`/`expect`/`panic!`/indexing on values derived from PTY
  output, state files, imports, OSC payloads or git output. Tests may unwrap.
- **Never block the UI thread.** No process spawn, file or network I/O, or lock waits in egui
  frame code: send work to a background thread, poll a channel.
- **Never interpolate a value into a command line.** Build argv; exec directly; no shell unless
  the user's own command is the payload (and then follow the WSL/SSH rules in `docs/wpf/lessons.md`).
- **Load native libraries by full path only** (`conpty.dll` beside the exe, `kernel32` from
  System32). Never by bare name.
- **Untrusted vs app-authored input to a PTY are different types.** Untrusted text (clipboard,
  drops, run output) is pasted with bracketed-paste markers, never written raw.
- Colours, sizes and spacing come from theme tokens, never literals in screen code.
