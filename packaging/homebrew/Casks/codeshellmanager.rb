# The Homebrew cask for umage-ai/homebrew-tap. This copy is a TEMPLATE:
# .github/workflows/publish-packages.yml replaces @VERSION@ and @SHA256@ for each final release
# and pushes the result to the tap as Casks/codeshellmanager.rb.
cask "codeshellmanager" do
  version "@VERSION@"
  sha256 "@SHA256@"

  url "https://github.com/umage-ai/CodeShellManager/releases/download/v#{version}/CodeShellManager-#{version}-macos-universal.dmg"
  name "CodeShellManager"
  desc "Terminal session manager for Claude Code and other coding CLIs"
  homepage "https://github.com/umage-ai/CodeShellManager"

  livecheck do
    url :url
    strategy :github_latest
  end

  depends_on macos: ">= :big_sur"

  app "CodeShellManager.app"
  # The command line and MCP server, on PATH for agents (`csm mcp`).
  binary "#{appdir}/CodeShellManager.app/Contents/MacOS/csm"

  # The app keeps everything (state, settings, add-ons, logs, the search index) in one folder,
  # Application Support/CodeShellManager2 (dirs::data_dir; crates/csm-engine/src/persist.rs).
  # CodeShellManager2-mcp holds per-session MCP configs of a run that saves nothing (--clean);
  # CodeShellManager-rs is the pre-2.0 folder name, moved on first start.
  zap trash: [
    "~/Library/Application Support/CodeShellManager-rs",
    "~/Library/Application Support/CodeShellManager2",
    "~/Library/Application Support/CodeShellManager2-mcp",
    "~/Library/Preferences/ai.umage.CodeShellManager.plist",
    "~/Library/Saved Application State/ai.umage.CodeShellManager.savedState",
  ]
end
