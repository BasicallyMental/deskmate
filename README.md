# Deskmate

One Windows tray app that replaces three things:

| Module | Replaces | What it adds |
|---|---|---|
| **Clipboard** | Win+V | History that survives reboots, search, OCR on images, pinned snippets, plain-text paste, paste queue |
| **Layouts** | Dragging windows by hand | Save and restore named window layouts; restore automatically when monitors are plugged back in |
| **Startup & Background** | Task Manager's Startup tab | Every startup source in one place, plain-English descriptions, impact and usage, disable or delay items |

Everything stays on your PC: no account, no cloud, no telemetry.
Website and user guide: <https://basicallymental.github.io/deskmate/>.

**Status:** early development. Clipboard history (M1), window layouts (M2), the Startup manager (M3), the "smart" additions (M4: text in pictures, the paste queue, which startup apps you use and what they cost, and a monitor map in the layout editor) and the release machinery (M5: installer, auto-update, welcome guide, local crash reports) are built and waiting for testing on real Windows; there's no release to install yet.

- Written in Rust, with [Slint](https://slint.dev) for the interface
- Supports Windows 11 and Windows 10 22H2

## Building

Deskmate is a Cargo workspace. You need the Rust toolchain pinned in
`rust-toolchain.toml` (rustup installs it automatically).

**On Windows** (MSVC, as used for releases):

```powershell
cargo run -p deskmate-app            # debug build, with a console for logs
cargo build --release -p deskmate-app
cargo test --workspace
```

Building the bundled OpenSSL (used by SQLCipher) needs Perl. Git for Windows'
Perl is missing modules OpenSSL needs, so install Strawberry Perl and point to it:
`$env:OPENSSL_SRC_PERL = "C:\Strawberry\perl\bin\perl.exe"`.

**On Linux**, for development without a Windows machine:

```sh
cargo test --workspace                                  # platform-independent tests
sudo apt install gcc-mingw-w64-x86-64 wine xvfb         # once
cargo build --target x86_64-pc-windows-gnu -p deskmate-app
xvfb-run -a cargo test --workspace --target x86_64-pc-windows-gnu   # runs Windows tests under Wine
```

The MinGW build produces a real `Deskmate.exe` you can copy to a Windows PC to
try. Official builds come from CI (MSVC, x64 and ARM64).

Logs are in `%LOCALAPPDATA%\Deskmate\logs`.

`Deskmate.exe --restore-startup` switches every startup item Deskmate is
delaying back on in Windows and exits (the uninstaller runs this). Set `DESKMATE_LOG=debug` for more detail.

Manual checks on real Windows (measurements, the clipboard app matrix, layouts
on two monitors, Win+V takeover, the installer, the Windows 10 VM) are described in [docs/testing.md](docs/testing.md).

Want to help? See [CONTRIBUTING.md](CONTRIBUTING.md).

## Installing

Once releases exist: download `BasicallyMental.Deskmate-win-Setup.exe` (or
`-win-arm64-Setup.exe` for ARM PCs) from
[Releases](https://github.com/BasicallyMental/deskmate/releases/latest), or
`winget install BasicallyMental.Deskmate`. It installs per user (no admin
rights), keeps itself up to date (switchable on the About page), and needs
Windows 10 22H2 or later. The installer is made with
[Velopack](https://velopack.io); see `.github/workflows/release.yml`.

Uninstalling first undoes Deskmate's changes to Windows: delayed startup items
are switched back on, Win+V goes back to Windows, and the sign-in entry is
removed. The data folder is kept.

## Privacy

Deskmate doesn't send anything anywhere unless you ask it to. The one automatic
connection is the daily update check against GitHub releases, which can be
switched off (in the welcome guide or on the About page). Crash reports are
written to `%LOCALAPPDATA%\Deskmate\crashes` and never sent by Deskmate:
after a crash it offers to open a pre-filled GitHub issue that you read and
submit yourself. Full statement: [privacy](https://basicallymental.github.io/deskmate/privacy.html).

## Code signing policy

Release builds are meant to be signed through the
[SignPath Foundation](https://signpath.org) programme for open-source
projects. **Until the project is accepted, releases are unsigned** and Windows
SmartScreen will warn about them.

Once accepted:

- Free code signing provided by [SignPath.io](https://about.signpath.io),
  certificate by [SignPath Foundation](https://signpath.org).
- Only binaries built by this repository's GitHub Actions Release workflow,
  from a tagged commit, are signed. Nothing built on a personal machine is.
- Each signing request is approved by hand by the maintainer.
- Team roles: committer, reviewer and approver:
  [@BasicallyMental](https://github.com/BasicallyMental).
- The privacy statement above applies to all signed programs.

## Layout

| Crate | What it does |
|---|---|
| `deskmate-app` | The tray icon, the window (`ui/*.slint`), and wiring modules together |
| `deskmate-core` | Settings, encrypted storage (SQLCipher), hotkeys, logging, the `Module` trait. Platform-independent |
| `deskmate-platform` | Safe wrappers over Windows APIs. The only crate with `unsafe` code |
| `deskmate-clipboard` | Clipboard history: deciding what to keep, the secret rule, the encrypted history, retention, reading text in pictures |
| `deskmate-layouts` | Window layouts: matching windows, placing them on the monitors connected now, saved layouts, restoring when monitors change, the editor's monitor map |
| `deskmate-startup` | Startup & Background: turning scans into plain-English items, the catalogue of common apps (`data/catalog.json`), on/off/delay, undo, starting delayed items after sign-in, which apps you use, what each costs at sign-in, and suggestions |
| `deskmate-elevated` | Small helper run through UAC for the few changes that need admin rights (all-users startup entries, scheduled tasks). Accepts only a fixed, validated set of changes |

Outside the crates: `site/` is the website (published to GitHub Pages by
`.github/workflows/pages.yml`), `packaging/` holds the release notes template
and the winget manifest, and `docs/` the manual testing guide.

## License

[MIT](LICENSE). The interface uses Slint under its
[Royalty-free licence](https://github.com/slint-ui/slint/blob/master/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md),
which is why the About page shows Slint's attribution.
