# umage-ai/homebrew-tap

Homebrew packages from [umage.ai](https://umage.ai).

```sh
brew install --cask umage-ai/tap/codeshellmanager
```

| Cask | What it installs |
|---|---|
| `codeshellmanager` | [CodeShellManager](https://github.com/umage-ai/CodeShellManager): `CodeShellManager.app` in `/Applications`, and the `csm` command (CLI and MCP server) on PATH |

Requires macOS 11 (Big Sur) or later, on Apple silicon or Intel (one universal app).

Update with `brew upgrade --cask codeshellmanager`. Remove with
`brew uninstall --cask codeshellmanager`; add `--zap` to also delete the app's data
(`~/Library/Application Support/CodeShellManager2`: sessions, settings, add-ons, logs).

## How this tap is updated

The cask is not edited by hand. For every final CodeShellManager release, the release workflow in
[umage-ai/CodeShellManager](https://github.com/umage-ai/CodeShellManager) (`publish-packages.yml`)
fills in the version and the SHA-256 of the release's `.dmg` and pushes `Casks/codeshellmanager.rb`
here. Its template lives in that repository at `packaging/homebrew/Casks/codeshellmanager.rb`.

Problems with the app: [CodeShellManager issues](https://github.com/umage-ai/CodeShellManager/issues).
Contact: hello@umage.ai.
