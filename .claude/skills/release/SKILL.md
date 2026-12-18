---
name: release
description: Prepares a CodeShellManager 2 release candidate or final release from `main`: runs the full gate, works through the CSM 2 Test Guide and tests what can be tested without a person, reviews every user document against the code (README, What's new, CHANGELOG, upgrade guide, comparison, CLI/tools/keyboard docs, screenshots), drafts the release notes, and stops with a report. It never tags, publishes or dispatches anything. Use when preparing `v2.0.1-rc.N`, `v2.0.1` or a later CSM 2 release, or when the user says "release", "prepare the release", "release check" or "are we ready to ship".
---

# Release preparation (CodeShellManager 2)

Prepares a release and stops. Tags, GitHub releases, `winget.yml`/`chocolatey.yml` dispatches, merges
into `main` and any Actions run happen only on Allan's explicit say-so, each time.

## Inputs

- **Version**: e.g. `2.0.0-rc.1`. Ask if not given. Check it against `docs/release.md` ("Version numbers").
- **Since**: the last release tag, or the last `release-notes/` file; ask if neither exists.

## Standing rules (from the user; do not relax)

- Work on a branch `release/<version>` in a worktree under `C:\Github\umage\csm-wt\` (from `origin/main`);
  never commit to `main` directly: it reaches `main` by a pull request.
  Push nothing until Allan has seen the report.
- At most 2 cargo builds at once; `CARGO_INCREMENTAL=0`; one task target dir, deleted at the end.
- Never run `cargo fmt` on the whole workspace (rustfmt on changed files only).
- Never start `codeshell.exe` against the real state: use `--clean`, or `--config-dir <temp dir>` when
  add-ons are needed (a `--clean` run loads none). Never send CLI/MCP calls to the running app.
- Never install an MSI on this machine. Never contact hosts other than the test VMs named in the docs.

## Workflow (copy this checklist into the task list)

1. **Preflight**: `origin/main` fetched, the release branch clean; no open PR meant for this release left unmerged
   (`gh pr list`); read `docs/release.md` and the CHANGELOG's unreleased section.
2. **Gate**: `cargo +1.97 test --workspace --no-fail-fast`,
   `cargo +1.97 clippy --workspace --all-targets -- -D warnings`, `cargo +1.97 xtask ci`,
   `cargo deny check` when it is installed. Any failure stops the release: report it, do not paper over it.
3. **Test Guide**: see [TESTING.md](TESTING.md). Result: a table of every feature with Allan's mark,
   what you tested, and what still needs a person.
4. **Documentation review**: see [DOCS.md](DOCS.md). Fix what is wrong, in small commits.
5. **Screenshots**: regenerate with
   `CSM_SCREENS_OUT="$PWD/docs/screens" cargo +1.97 test -p csm-ui --test screenshots --test board_subagents`;
   look at every changed image before committing it; a screenshot that shows a bug is a finding, not a commit.
6. **Release notes**: write `docs/release-notes/<version>.md` from the CHANGELOG and
   `git log <since>..origin/main` (user-visible changes only, grouped New / Changed / Fixed / Security / Known
   issues, plus "Upgrading" linking `docs/upgrading.md`). Same plain style as the CHANGELOG.
7. **Test Guide meta**: update `meta/guide` (build, note) only if a build for this version exists.
8. **Report** (below) and stop.

## Report

- Gate results with test counts.
- Test Guide table: tested OK / failed (with how) / needs a person (why).
- Documentation: what was wrong and is fixed (file, claim, truth, source in code), what is unverified.
- Commits on `release/<version>`.
- Blockers, then the exact next steps that need Allan: merge, tag, dispatches, the rc upgrade checks
  in `docs/release.md` that need a machine with 0.11.
