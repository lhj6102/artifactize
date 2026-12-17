# Release channels

The Linux tests and builds still gate the GitHub release. Other platforms and
channels are independent, best-effort jobs. Archives and non-Store installers contain both
`artifactize` and `artifactize-tools`; the Store MSIX contains only `artifactize`,
with tools exposed through `artifactize tools`. The desktop app ships beside those
commands, because it shows Runs that the `artifactize` command starts, so every
install of the app carries that command too:
in the full Windows zip and the MSIX (its own Start entry beside the CLI's),
and as one universal macOS dmg for both Mac CPUs and the Linux AppImage and deb
(`desktop-<target>` artifacts). The release also attaches the dmg as `Artifactize.dmg`
and the deb as `Artifactize-amd64.deb`, the stable names the landing page's download
buttons and the README link to through `releases/latest/download`.
The other channels carry the app too: the Homebrew cask `artifactize` installs
`Artifactize.app` from the dmg and links its bundled commands onto Homebrew's PATH (the CLI-only formula must be uninstalled first), `install.ps1` adds an Artifactize Start
menu shortcut, and `install.sh` installs `Artifactize.app` into `~/Applications` on
macOS or unpacks the AppImage on glibc x86_64 Linux with an `artifactize-desktop`
launcher and a menu entry. Missing channel credentials produce an
explicit skip message; they never fail a release. Every expected skip also emits an
Actions warning annotation and a job-summary line, so a green skipped job cannot
be mistaken for a publication. Successful publications write their outcome to the
summary too (Store submission ID, or Homebrew formula and cask). These scripts never sign or
submit a Windows zip.

The standalone skill and plugin use the Linux and macOS command tarballs and a second
Windows archive, `artifactize-runtime-v<version>-x86_64-pc-windows-msvc.zip`. All three
contain just `artifactize` and `artifactize-tools` plus the license and README, with a
separate `.sha256` file. Both Windows zips and both checksums travel in the same
`binaries-x86_64-pc-windows-msvc` artifact and are attached together. The full
`artifactize-v<version>-x86_64-pc-windows-msvc.zip` still feeds `install.ps1` and the MSIX.

The Microsoft Store listing is published and is the Windows install; a stable
release submits an update when the Store policy and credentials below allow it. `winget install 9PB6W4LL165D --source msstore`
installs the same Store app. Artifactize is not submitted to the community winget
repository (microsoft/winget-pkgs).

## Policy and credentials

Create these secrets in **lhj6102/artifactize → Settings → Environments → release
→ Environment secrets** (repository Actions secrets also work). Do not put their
values in scripts, command history or issue comments.

| Channel | Policy | Secrets |
| --- | --- | --- |
| Homebrew | Stable only; a normal tap formula tracks stable, not prereleases | `HOMEBREW_TAP_TOKEN` |
| Microsoft Store | Stable only; any pending submission is left untouched and logged/skipped | `STORE_TENANT_ID`, `STORE_CLIENT_ID`, `STORE_CLIENT_SECRET` |
| macOS desktop signing | Every build, `release/*` and rehearsal builds included; without them the app is signed ad hoc, which macOS opens only with quarantine removed (as the smoke checks install it) | `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD`, `APPLE_SIGNING_IDENTITY`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID` |

Homebrew deliberately does not promote prereleases into the ordinary formula.
Prereleases still carry the unsigned MSIX/Store upload for
manual rehearsal. Neither metadata generation nor installation smoke tests use
channel credentials.

The macOS signing secrets must be repository Actions secrets: `release/*` and rehearsal
builds read them too, not only the release environment. They are Tauri's
[macOS signing](https://v2.tauri.app/distribute/sign/macos/) variables: the base64
Developer ID Application certificate (.p12) and its password, the identity name, and
an Apple ID with an app-specific password and team ID for notarization.

### Homebrew first setup

1. Owner creates **lhj6102/homebrew-tap**, initializes its default branch (e.g.
   with a README), and allows direct formula commits by the release identity.
2. At GitHub **Settings → Developer settings → Personal access tokens →
   Fine-grained tokens**, create a token restricted to that repository, with
   **Contents: Read and write**. Save it as `HOMEBREW_TAP_TOKEN` above.
3. The next stable release commits `Formula/artifactize.rb` and
   `Casks/artifactize.rb`. Install the CLI using `brew install lhj6102/tap/artifactize`
   and the desktop app with the CLI using `brew install --cask lhj6102/tap/artifactize`.

The generator computes hashes from the two actual macOS release archives and the dmg, not
from checksums supplied by an external endpoint:

```sh
python3 -I .github/scripts/channels.py generate homebrew \
  --version 1.2.3 --dist dist --output formula
python3 -I .github/scripts/channels.py generate cask \
  --version 1.2.3 --dist dist --output cask
```

### Microsoft Store first submission

Product: **Artifactize**, Store ID **9PB6W4LL165D**.

- MSIX Name: `lhj6102.Artifactize`
- Publisher: `CN=F922229C-8605-4186-87BA-B5FF18595D66`
- PublisherDisplayName: `lhj6102`
- Package family: `lhj6102.Artifactize_ayfzfzbsv48sg`
- Min OS: Windows 10 1903 (18362); architecture x64
- Version: `major.minor.patch.0` (Store revision must be zero; components ≤65535)

On a Windows SDK host, reproduce the unsigned release upload with:

```powershell
.github/scripts/build-msix.ps1 -Version 1.2.3 -Dist dist -Output channel-dist/store
```

Every Windows build retains the unsigned `.msix`, `.msixupload` and checksums in
Actions artifact **channels-windows**. The release attaches
the same files. Do not upload the throwaway CI-signed package; it is test-only.

1. In **Partner Center → Apps and games → Artifactize**, complete the first
   submission manually: listing, screenshots, age ratings, pricing/availability,
   and packages. Upload the release `.msixupload`. Explain the restricted
   `runFullTrust` capability only: Artifactize is a desktop CLI that reads the
   user's selected projects and launches their configured evaluation/tool commands
   with the user's rights. It does not request `unvirtualizedResources`; new AppData
   state uses Windows' default package-private virtualization and is removed on uninstall.
   First submission must be published before automation can clone it.
2. In **Partner Center → Account settings → Tenants**, associate a Microsoft
   Entra tenant. In **Account settings → User management**, add an Entra
   application with the **Manager** role (an app registered in **Entra admin
   center → App registrations** can be linked here).
3. Obtain its tenant ID, application/client ID, and a client secret/key from the
   linked application settings (or **Entra → App registrations → Certificates
   & secrets**). Save them as `STORE_TENANT_ID`, `STORE_CLIENT_ID`, and
   `STORE_CLIENT_SECRET` respectively. Rotate the secret before expiration.
   `STORE_SELLER_ID` is **not required**: the documented MSIX submission API
   selects the account from the linked Entra app and the fixed Store product ID.
4. Later stable releases call Microsoft's official submission API, clone the
   published listing/ratings/pricing, mark old packages for deletion, upload the
   new package, then commit. Certification is asynchronous. Any pending
   submission (including certification, drafts or failures) is skipped without
   deleting it. Finish/delete a blocked draft manually before the next release.
   If a channel was skipped, use the retained release upload for manual submission;
   a subsequent stable release also retries by creating its own new submission.

No Store credentials or Partner Center changes are needed for build/test.
The package uses Microsoft's default file-system and registry virtualization. It
has no virtualization-disable properties, no Flexible Virtualization exclusions and
no `unvirtualizedResources` capability; `runFullTrust` remains. Windows 10 1903
support is unchanged. New AppData state is package-private, not shared Runs,
authentication or cache with zip/Cargo installs, and Windows removes that
private state on uninstall. This is not a sandbox: on supported Windows versions,
Microsoft documents that reads can fall back to existing unvirtualized AppData files
and writes to those existing files can affect the real files. Explicit state outside
AppData and user project/exported files are not removed with the package.
The MSIX has two visible Applications: the desktop app (`ArtifactizeDesktop`,
listed as Artifactize) and the CLI facade (`Artifactize`, listed as Artifactize CLI)
with one console execution alias (`artifactize.exe`); tools run as
`artifactize tools <subcommand>`. The desktop app shows the Runs that
`artifactize.exe` starts. Neither is headless or has `AppListEntry="none"`, so no
HeadlessAppBypass waiver is needed. MakeAppx accepts only one appExecutionAlias extension per
Application; the standalone tools executable remains in all non-Store channels.
Launching Artifactize from Start or Explorer with no arguments shows the normal
help, a terminal hint and waits for Enter only when stdin/stdout are consoles and
this process is the console's only attached process. Terminal launches, arguments
and redirection never add a pause.
The package logos are the transparent PNGs in `assets/brand/msix/`, which
`assets/brand/build-icons.py` derives from the brand icon in the scale and target sizes of
Microsoft's [icon construction guide](https://learn.microsoft.com/en-us/windows/apps/design/iconography/app-icon-construction),
with the `altform-unplated` and `altform-lightunplated` forms so the taskbar and Start draw
no plate behind the app icon. `build-msix.ps1` copies them into `Assets` and indexes them
with the SDK's `makepri.exe` into one `resources.pri`, which maps the manifest's base names
(`Assets\Square44x44Logo.png` and so on) to those files. A Store listing without its own
logo images shows these package logos.

Microsoft references used for the package and API:

- [Flexible virtualization](https://learn.microsoft.com/en-us/windows/msix/desktop/flexible-virtualization)
- [AppExecutionAlias console subsystem](https://learn.microsoft.com/en-us/uwp/schemas/appxpackage/uapmanifestschema/element-uap5-appexecutionalias)
- [Submission API prerequisites/authentication](https://learn.microsoft.com/en-us/windows/uwp/monetize/create-and-manage-submissions-using-windows-store-services)
- [App submissions and package fields](https://learn.microsoft.com/en-us/windows/uwp/monetize/manage-app-submissions)
- [Official Python submission example](https://learn.microsoft.com/en-us/windows/uwp/monetize/python-code-examples-for-the-windows-store-submission-api)

## Packaging seams

`binaries.yml` runs on `release/*` pushes and pull requests, manual rehearsals, and tag
releases (via `release.yml`). Every one of those runs the install and smoke steps below on the
packages it built and uploads a package only once its smoke passed, so what a release
attaches was installed and run as released (release verification belongs to CI and Binaries,
not a duplicate tag-time test job). `release.yml`'s first job also refuses a tag whose commit
has no successful Binaries run from a `release/*` push, before anything is built or
published. The macOS desktop bundle is attached only when it also opened on an Intel Mac in
the release, and Homebrew is updated only when every macOS package it names was attached. On every run, its Linux policy job
runs `python3 -I .github/scripts/test-channels.py`: generated metadata, prerelease
skips, missing credentials, simulated certification/drafts, and the Store
clone/update/upload/commit sequence are checked without network submission.

The two informational macOS builds install from the built native archive through a
local tap, run `brew test`, and execute both commands. The universal desktop job
builds both commands for both CPUs, bundles the app on Apple Silicon, and after the dmg
smoke installs the app with `install.sh` and with a local-tap cask (`brew style`, then
`brew install --cask`, quarantined only when the app is notarized; both commands must then
run from Homebrew's PATH) and opens each installed copy; an Intel runner then opens the
same dmg. The Linux desktop job installs with `install.sh` from its AppImage
and opens the app through the installed launcher. The informational Windows
build verifies and extracts the command-only zip, runs both commands and `doctor`,
installs the full zip with `install.ps1` and opens the app
from its Start shortcut, then runs the MSIX seam.

The MSIX seam takes the retained `.msix` (packed with SDK schema validation), checks that
the retained `.msixupload` carries exactly that package, signs a *copy* with a throwaway
certificate, installs via `Add-AppxPackage`, invokes the WindowsApps `artifactize` execution
alias and its tools facade, then runs a local
Runtime-only verification that creates a unique new AppData file in a child PowerShell
process (no provider calls). The unpackaged shell checks that the SQLite state database
is package-private and that real `%LOCALAPPDATA%\artifactize` was not created. Logs
record the actual database path, runner OS and whether the child's new AppData file
was redirected. Last, it starts the desktop app from its Start entry and waits for its
window. This checks a fresh runner, not migration from existing unpackaged state. The test removes its package, certificate and probe files.

[Windows rehearsal 39138230810](https://github.com/lhj6102/artifactize/actions/runs/39138230810)
passed on Windows Server build 26100 (`windows-2025-vs2026`). Both `state.sqlite` and
`review-store.sqlite` landed under
`%LOCALAPPDATA%\Packages\lhj6102.Artifactize_ayfzfzbsv48sg\LocalCache\Local\artifactize`,
and real `%LOCALAPPDATA%\artifactize` was absent. The Runtime PowerShell child's new
AppData file was **not redirected**: it landed in real `%LOCALAPPDATA%`, not beneath
the package. Do not extend this one runner/command observation to all child programs
or supported Windows versions; command-created files outside the private view can
remain after uninstall.

Windows/macOS remain non-gating before v1, so inspect individual step outcomes, not
just the overall workflow conclusion.
