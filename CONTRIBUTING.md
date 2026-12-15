# Contributing to Deskmate

Thanks for helping! Deskmate is a small Windows tray app written in Rust. Bug
reports, testing on unusual setups, startup-catalogue entries and code are all
welcome.

## Ways to help without writing code

- **Report bugs** with the bug form on the
  [Issues](https://github.com/BasicallyMental/deskmate/issues/new/choose) page.
  The About page's **Logs** button opens the log folder; the last few lines
  around the problem help a lot. Logs never contain what you copied, but do
  read them before posting.
- **Crash reports:** after a crash Deskmate offers to open a pre-filled issue.
  Please add what you were doing.
- **Test on your setup.** [docs/testing.md](docs/testing.md) lists the checks
  that need real hardware: two or more monitors, mixed scaling, docking,
  Windows 10, ARM64 PCs.
- **Describe startup items.** `crates/deskmate-startup/data/catalog.json` holds
  the plain-English descriptions shown on the Startup page. Add an entry for an
  app you know (the file's `about` field explains the format), and run
  `cargo test -p deskmate-startup` to check it parses.

## Building

See the [README](README.md#building). In short: install Rust with rustup (the
toolchain is pinned in `rust-toolchain.toml`), then on Windows:

```powershell
$env:OPENSSL_SRC_PERL = "C:\Strawberry\perl\bin\perl.exe"   # Strawberry Perl, for SQLCipher's OpenSSL
$env:AWS_LC_SYS_PREBUILT_NASM = "1"                          # or install NASM
cargo run -p deskmate-app
```

You can also develop on Linux: platform-independent crates test natively, and
the Windows parts build with MinGW and run under Wine (README has the commands).

## How the code is organised

| Crate | Rules |
|---|---|
| `deskmate-core`, `deskmate-clipboard`, `deskmate-layouts`, `deskmate-startup` | Platform-independent and `#![forbid(unsafe_code)]`. The logic lives here, tested against fakes (`FakeSystem`, a fake desktop, …) so tests run anywhere |
| `deskmate-platform` | The **only** crate with `unsafe`. Every `unsafe` block has a `// SAFETY:` comment saying why it's sound (`clippy::undocumented_unsafe_blocks` is denied). Exposes safe functions only |
| `deskmate-app` | UI (`ui/*.slint`) and wiring. No `unsafe` in hand-written code; Windows calls go through `deskmate-platform` |
| `deskmate-elevated` | The admin helper. It accepts only a fixed, validated set of changes; keep it that way |

Other things to keep in mind:

- **Privacy is a feature.** Don't log clipboard contents, window titles or
  anything typed. Don't add network access: the update check is the only
  connection, and it's switchable. See the
  [privacy statement](https://basicallymental.github.io/deskmate/privacy.html).
- **Idle cost matters.** Deskmate should use close to no CPU and under 30 MB
  of memory while idle. No polling loops; react to events.
- **Undo what you change.** Anything Deskmate changes in Windows must be
  reversible, and undone on uninstall (`src/install.rs`) if it would otherwise
  outlive Deskmate.
- **Plain English** in the UI: say what happens, not how it's implemented.
  "Delay by 1 min", not "Defer HKCU Run entry".

## Before opening a pull request

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo deny check          # if you added or updated a dependency
```

CI runs the same on Windows (x64 build and tests, ARM64 build). Please:

- keep pull requests focused, with a description of what changed and how you
  tested it (and on which Windows version);
- add tests for logic in the platform-independent crates;
- for UI changes, include a screenshot in light and dark mode;
- for changes that need checking on real Windows, add a step to
  `docs/testing.md`.

New dependencies need a licence that `deny.toml` allows (permissive only, since
Deskmate is MIT) and a reason: binary size and idle memory are part of the
design.

## Releases (maintainer)

1. Bump `version` in the workspace `Cargo.toml`, run `cargo build` to update
   `Cargo.lock`, and commit.
2. Tag and push: `git tag v0.2.0 && git push origin v0.2.0`.
3. The Release workflow builds x64 and ARM64, signs them (once SignPath is set
   up), packages them with Velopack (with delta updates from the previous
   release), publishes the GitHub release with the debug symbols, and opens
   the winget update (once enabled). Versions below 1.0 are published as
   pre-releases.
4. Check the release notes on GitHub and edit them if needed.

## Licence

By contributing you agree that your contribution is licensed under the
[MIT licence](LICENSE).
