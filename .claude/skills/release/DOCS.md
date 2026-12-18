# Documentation review

Every claim a user reads must be true of the code on `main` at the release commit. Check claims against
the code, not against other docs. For each fix, note the claim, the truth and where in the code it is.

## The documents

| Document | Check |
|---|---|
| `README.md` | Feature tour, "What's new in 2.0", requirements (platforms: what is *published*, not only built), install routes, flags (vs `apps/codeshell/src/main.rs` `USAGE`), keyboard table (vs the keymap), FAQ, comparison table matches `docs/comparison.md` |
| `CHANGELOG.md` | Every user-visible change since the last release is in it (`git log <since>..origin/main`); nothing listed that was reverted; the heading carries the version and date at release |
| `docs/upgrading.md` | Still matches `installer/CodeShellManager2.wxs`, `crates/csm-engine/src/persist.rs` and the 0.x import (`import_wpf_on_first_run`, `state_import_wpf`, `notes_import_wpf`) |
| `docs/comparison.md` | CSM's own column is true; the "last reviewed" date. Competitor columns older than about 2 months: re-check from primary sources (repos, docs, release notes), cite each claim, `?` when unconfirmed |
| `docs/tools.md` | Generated: `cargo +1.97 xtask tools` must leave it unchanged |
| `docs/cli.md`, `docs/keyboard.md`, `docs/quit.md`, `docs/shell-integration.md`, `docs/ssh-ports.md`, `docs/remote-access.md` | Flags, keys, defaults, limits and messages match the code |
| `docs/addons.md` | Manifest keys and protocol match `csm-core` add-on parsing and the engine; the samples in `samples/addons/` load |
| `docs/release.md`, `docs/distribution.md` | Workflows, versions, identities and the rc checklist match `.github/workflows/` and the installer |
| `docs/README.md` | Lists every doc; descriptions true |
| `.github/SUPPORT.md`, `.github/ISSUE_TEMPLATE/*`, `.github/SECURITY.md` | Paths (logs, crash reports), commands (`csm doctor`) and contacts current |
| `docs/third-party-notices.md`, `about.toml` | No dependency added since without its licence covered |

## Also

- Stale words: grep for "coming", "planned", "not yet", "soon", "beta", "TODO", version numbers and dates; each must still be true.
- Links: every relative link resolves; external links to our own repos and releases exist (`gh`).
- Screenshots referenced from the README and docs exist and show the current UI.
- Style: plain, concrete, short sentences, no marketing, as the existing docs.
