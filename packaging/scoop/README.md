# Scoop manifest

`codeshellmanager.json` is the manifest for the Scoop bucket `umage-ai/scoop-bucket` (create it
from [ScoopInstaller/BucketTemplate](https://github.com/ScoopInstaller/BucketTemplate); put the
manifest in its `bucket/` folder). Users then run:

```powershell
scoop bucket add umage-ai https://github.com/umage-ai/scoop-bucket
scoop install umage-ai/codeshellmanager
```

It installs the portable zip from the GitHub release (`CodeShellManager-<version>-win-x64.zip`),
puts `csm` and `codeshell` on PATH as shims, and adds a Start-menu shortcut under Scoop Apps. It
does not add the Explorer right-click entry, the sign-in entry or the toast identity that the MSI
sets up; winget and Chocolatey install the MSI.

**The `hash` in this copy is a placeholder.** It is filled in the bucket, not here:

- once, after 2.0.0 is released: in the bucket, run
  `.\bin\checkver.ps1 -App codeshellmanager -Update` (it downloads the zip and writes the version
  and the SHA-256), then commit;
- after that, the bucket's Excavator workflow (part of the template, every few hours) does the
  same for each new final release: `checkver` reads the latest GitHub release, `autoupdate` builds
  the URL and hashes the download.

`checkver` follows GitHub's "latest" release, which is a final release only. Until 2.0.0 is out,
"latest" is the 0.x WPF app, whose zip has a different name: do not set the bucket up before then.
