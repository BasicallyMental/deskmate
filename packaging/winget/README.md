# winget manifest

These files are the template for Deskmate's entry in
[microsoft/winget-pkgs](https://github.com/microsoft/winget-pkgs), as
`manifests/b/BasicallyMental/Deskmate/<version>/`.

## First submission (by hand, once)

1. Publish a release with the Release workflow (push a `v*` tag).
2. Install `wingetcreate` (`winget install wingetcreate`), then let it fill in
   the URLs and SHA-256 hashes from the release:

   ```powershell
   wingetcreate update BasicallyMental.Deskmate --version 0.1.0 `
     --urls https://github.com/BasicallyMental/deskmate/releases/download/v0.1.0/BasicallyMental.Deskmate-win-Setup.exe `
            https://github.com/BasicallyMental/deskmate/releases/download/v0.1.0/BasicallyMental.Deskmate-win-arm64-Setup.exe
   ```

   For the very first version there is nothing to update yet: copy these three
   files into a folder, set the version, URLs and hashes
   (`Get-FileHash <file>`), check them with `winget validate <folder>`, try
   `winget install --manifest <folder>` in the Windows 10 VM, and submit with
   `wingetcreate submit <folder>`.
3. A Microsoft reviewer checks the pull request. Unsigned installers are
   accepted, but SmartScreen warnings can slow the review down.

## Later versions (automatic)

Once the package exists, the Release workflow's `winget` job opens the pull
request for each new version. It needs:

- a fork of `microsoft/winget-pkgs` under the account that owns the token;
- the repository secret `WINGET_TOKEN`: a classic personal access token with
  the `public_repo` scope;
- the repository variable `WINGET_ENABLED` set to `true`.

## Notes

- `MinimumOSVersion` 10.0.19045 is Windows 10 22H2. (Velopack's Setup only
  checks for Windows 10, so Deskmate itself refuses to run on older builds.)
- The installer is per user (`Scope: user`) and needs no administrator rights.
- `ProductCode` matches the uninstall entry Velopack writes, so
  `winget upgrade` and `winget uninstall` find the installed copy.
