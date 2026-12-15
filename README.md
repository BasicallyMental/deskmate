# Deskmate

One Windows tray app that replaces three things:

| Module | Replaces | What it adds |
|---|---|---|
| **Clipboard** | Win+V | History that survives reboots, search, OCR on images, pinned snippets, plain-text paste, paste queue |
| **Layouts** | Dragging windows by hand | Save and restore named window layouts; restore automatically when monitors are plugged back in |
| **Startup & Background** | Task Manager's Startup tab | Every startup source in one place, plain-English descriptions, impact and usage, disable or delay items |

Everything stays on your PC: no account, no cloud, no telemetry.

**Status:** early development. Clipboard history (M1), window layouts (M2), the Startup manager (M3) and the "smart" additions (M4: text in pictures, the paste queue, which startup apps you use and what they cost, and a monitor map in the layout editor) are built and waiting for testing on real Windows; there's no release to install yet.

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
on two monitors, Win+V takeover, the Windows 10 VM) are described in [docs/testing.md](docs/testing.md).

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

## License

[MIT](LICENSE). The interface uses Slint under its
[Royalty-free licence](https://github.com/slint-ui/slint/blob/master/LICENSES/LicenseRef-Slint-Royalty-free-2.0.md),
which is why the About page shows Slint's attribution.
