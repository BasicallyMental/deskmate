# Testing Deskmate on Windows

Automated tests run in CI. This page covers the checks a person has to do on
real Windows: measuring a build, trying the Win+V takeover, and setting up a
Windows 10 virtual machine.

## Get a build

Either build it yourself (see the README) or download the `deskmate-x64`
artifact from the latest CI run on the Actions tab. The zip holds
`Deskmate.exe` and `deskmate-elevated.exe`. Builds aren't signed yet, so
SmartScreen will warn: choose **More info → Run anyway**.

Deskmate keeps everything in `%LOCALAPPDATA%\Deskmate`. Logs are in the
`logs` folder there, one file per day. To start again from nothing, quit
Deskmate from the tray and delete the folder.

For more detail in the log, start it from a terminal with
`$env:DESKMATE_LOG = "debug"; .\Deskmate.exe` (PowerShell).

## Measurements (M0)

Run each check with the release build. Copy the matching log lines into the
issue or PR you're reporting on.

### Idle memory (target: under 30 MB)

1. Start `Deskmate.exe` and close the settings window (it stays in the tray).
2. Wait a minute. The log has a line like
   `memory after startup private_mb=… working_set_mb=…`, written 15 seconds
   after start.
3. Also note **Memory** for Deskmate in Task Manager's Details tab after a few
   minutes of idling. That column is the private working set.

### Hotkey to window (target: under 100 ms)

1. With Deskmate running and its window closed, press **Ctrl+Shift+V** in
   another app. Do this five times, closing the window each time.
2. Each press logs `clipboard hotkey latency shown_ms=… painted_ms=…`.
   `painted_ms` is the number that counts. The first press creates the window,
   so expect it to be the slowest.

### 10,000-item list (target: under 50 ms per keystroke)

```powershell
cargo run --release -p deskmate-app --example list_spike -- --auto
```

This prints one line per query and then the worst time and memory use. Run it
without `--auto` to type into the search box yourself and scroll the list.

### Win+V takeover

This changes a Windows setting and restarts Explorer, so close any File
Explorer windows first.

1. Open Deskmate → **Clipboard** → turn on **Replace Windows clipboard
   (Win+V)** → **Restart Explorer**.
2. The taskbar disappears for a few seconds and comes back.
3. Press **Win+V**. Deskmate should open (on the Clipboard page, until the
   popup arrives in M1), and Windows' own clipboard panel should not appear.
4. The log has `Win+V takeover result registered=… explorer_restarted=…`.
5. Turn the switch off again → **Restart Explorer**. Win+V should open
   Windows' clipboard panel again.

If anything goes wrong, Windows keeps the setting in
`HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced`, value
`DisabledHotkeys`. Deskmate only adds or removes the letter `V`. Deleting the
value and signing out puts Windows back as it was.

## Windows 10 virtual machine (Hyper-V)

Windows 10 22H2 is still a supported target. It's tested in a Hyper-V VM on a
Windows 11 Pro PC. One VM is enough for smoke tests; multi-monitor layouts are
tested on real hardware.

### One-time setup

1. **Turn on Hyper-V.** In an administrator PowerShell, run
   `Enable-WindowsOptionalFeature -Online -FeatureName Microsoft-Hyper-V -All`,
   then restart. You can also use **Turn Windows features on or off →
   Hyper-V**. Virtualisation must be enabled in the BIOS/UEFI; Task Manager's
   Performance → CPU page shows "Virtualization: Enabled".
2. **Get the ISO.** On Microsoft's "Download Windows 10" page, use the Media
   Creation Tool and choose **Create installation media → ISO file**, 64-bit,
   your language.
3. **Create the VM.** In Hyper-V Manager, choose **New → Virtual Machine**:
   - Name: `Win10-Deskmate`
   - Generation 2
   - 4096 MB startup memory, with Dynamic Memory on
   - Network: **Default Switch**
   - New virtual disk: 64 GB
   - Install from the ISO
4. **Before the first start,** open the VM's **Settings**:
   - Security: Secure Boot is on, with the template **Microsoft Windows**.
   - Processor: 2 or more virtual processors.
5. **Install Windows 10.** Start the VM and press a key when it says "Press any
   key to boot from CD". When asked for a product key, choose **I don't have a
   product key** and pick Windows 10 Pro. An unactivated copy is fine for
   testing; it only limits personalisation settings. Create a local account:
   disconnect the VM's network during setup if Windows insists on a Microsoft
   account.
6. **Finish setup.** Run Windows Update until it has nothing left to install.
   Then check that **Settings → System → About** says version **22H2**.
7. **Take a checkpoint** called `clean`. Each test run starts from this
   checkpoint, so leftovers from older builds never mix in.

### Each test pass

1. Apply the `clean` checkpoint and start the VM.
2. Connect with an **Enhanced Session**. Its Local Resources settings can share
   a host drive. Use that, or just copy and paste the files into the VM.
3. Copy in the CI artifact and run the same checks as above. The Win+V
   takeover is the most important one on Windows 10: Explorer handles
   `DisabledHotkeys` the same way there, but it needs confirming.
4. Note the Windows build (`winver`) next to your results.
