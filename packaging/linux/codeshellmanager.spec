# The .rpm for Fedora, RHEL and openSUSE. It repackages the programs release-v2-unix.yml has
# already built (no compiling here), in the same layout as the .deb:
#   /usr/lib/codeshellmanager/   codeshell, csm, csm-review, csm-session-summary, samples/addons
#   /usr/bin/codeshell, /usr/bin/csm   symlinks into it
#   /usr/share/applications, /usr/share/metainfo, /usr/share/icons/hicolor
#
# The workflow passes:
#   --define "csm_version 2.0.0~beta.3"   (rpm sorts `~` before the release, as Debian does)
#   --define "csm_root <dir>"             the finished file tree, copied as is
#   --define "csm_requires <list>"        comma-separated sonames, e.g. libc.so.6()(64bit)
#   --target x86_64 | aarch64
#
# Requires are sonames, not package names, so the same .rpm resolves on Fedora, RHEL and
# openSUSE (whose library packages are named differently). AutoReqProv is off so the result does
# not depend on the build host's rpm setup (the runner is Ubuntu): the workflow lists the
# libraries the programs link against (objdump NEEDED) plus the ones winit and wgpu dlopen.

%global debug_package %{nil}
%global __os_install_post %{nil}
%global _build_id_links none
# xz: every rpm in use reads it (zstd needs rpm 4.14 or newer).
%global _binary_payload w9.xzdio

Name:           codeshellmanager
Version:        %{csm_version}
Release:        1
Summary:        Terminal session manager for Claude Code and other coding CLIs
License:        MIT
URL:            https://github.com/umage-ai/CodeShellManager
Packager:       umage.ai <hello@umage.ai>
Vendor:         umage.ai
AutoReqProv:    no
Requires:       %{csm_requires}
# Vulkan is wgpu's first choice (it falls back to EGL); git for the git features.
Recommends:     libvulkan.so.1()(64bit)
Recommends:     git

%description
CodeShellManager runs and organises many terminal sessions (Claude Code, Codex,
Gemini CLI, plain shells) in one window, with status, search and an MCP bridge
(the csm command) for agents.

%prep

%build

%install
cp -a %{csm_root}/. %{buildroot}/

%files
%license /usr/share/licenses/codeshellmanager/LICENSE
/usr/lib/codeshellmanager
/usr/bin/codeshell
/usr/bin/csm
/usr/share/applications/ai.umage.CodeShellManager.desktop
/usr/share/metainfo/ai.umage.CodeShellManager.metainfo.xml
/usr/share/icons/hicolor/*/apps/ai.umage.CodeShellManager.*
