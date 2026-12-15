# Testing Deskmate on Windows

Automated tests run in CI. This page covers the checks a person has to do on
real Windows: measuring a build, trying clipboard history in common apps,
layouts on two monitors, the Win+V takeover, and setting up a Windows 10
virtual machine.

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

1. With Deskmate running, press **Ctrl+Shift+V** in another app. Do this five
   times, pressing Esc each time to close the history.
2. Each press logs `clipboard popup latency shown_ms=… painted_ms=…`.
   `painted_ms` is the number that counts. The first press is usually the
   slowest.

### 10,000-item list (target: under 50 ms per keystroke)

```powershell
cargo run --release -p deskmate-app --example list_spike -- --auto
```

This prints one line per query and then the worst time and memory use. Run it
without `--auto` to type into the search box yourself and scroll the list.

## Clipboard history (M1)

Copy a few things first: some text, some formatted text from Word or a web
page, a screenshot (Win+Shift+S) and a file in File Explorer.

### In each app

Try each row below. In every app: click into a text box, press
**Ctrl+Shift+V**, check the history opens next to the text cursor, pick an
item with the arrow keys and press **Enter**. It should paste into that app.
Then repeat with **Shift+Enter**, which pastes without formatting.

| App | What to check |
|---|---|
| Notepad | Text pastes. A formatted item pastes as plain text |
| Word | Formatted items keep their formatting; Shift+Enter drops it. Pictures paste |
| Chrome or Edge | Pastes into the address bar and into a page's text box |
| VS Code | Pastes into the editor and the command palette |
| Windows Terminal | Pastes at the prompt (Terminal may ask before a multi-line paste) |
| PowerShell **as administrator** | Deskmate can't type into apps running as administrator, so it copies the item and shows "Copied. Press Ctrl+V to paste." Ctrl+V then pastes it |
| A Store app (Sticky Notes, or Calculator for numbers) | Paste works; the history shows the app's name for items copied from it |
| Remote Desktop window | Paste into the remote session works when the session has clipboard sharing on |
| File Explorer | A copied file shows as a file item. Enter on it pastes the file into a folder |

### Privacy

1. **Password managers.** Copy a password from Bitwarden, KeePass or another
   app in **Apps to ignore**. It must not appear in the history.
2. **Passwords in a browser.** In Chrome or Edge, copy something that looks
   like a password, such as `k8#Vq2!mZt`. It shows in the history with a lock
   and disappears after 30 seconds. Choosing **Keep** on it saves it. After a
   restart, only kept items remain.
3. **Clearing.** Copy a password in a browser, then clear the clipboard (some
   sites and password managers do this). The item leaves the history.
4. **Windows' own history.** With the Win+V takeover on, items Deskmate
   pastes aren't added to Windows' clipboard history or cloud clipboard.
   Passwords from step 2 are never added, whether the takeover is on or off.
5. **Pause.** Tray menu → **Pause clipboard for 10 minutes**. Copies made
   while paused aren't recorded, and the history shows that it's paused.

### History

1. Copy the same text twice: it appears once, at the top.
2. Pin an item (Ctrl+P) and check it stays in the **Pinned** tab after
   **Clear history**, unless you choose to clear pinned items too.
3. Restart the PC and check the history is still there.
4. Copy a screenshot bigger than **Largest picture to keep**: it isn't
   recorded.

The history file is `%LOCALAPPDATA%\Deskmate\deskmate.db`. It's encrypted, so
opening it in a SQLite tool should fail.

## Layouts (M2)

Layouts needs two physical monitors: virtual machines can't unplug a screen.
For the log lines below, start Deskmate with `DESKMATE_LOG=debug`.

### Saving and restoring

Open this test set: Chrome, VS Code, File Explorer, Teams, Spotify and the
Settings app. Spread them over both monitors, with one window maximised and
one minimised.

1. **Layouts → Save the current layout**, name it `Test`. The layout should
   list every window, with the right monitor and size.
2. Give it a shortcut (click **Off**, press e.g. Ctrl+Alt+1).
3. Move everything around: different monitor, different size, maximise the
   minimised one, minimise the maximised one.
4. Press the shortcut. Every window goes back, in the right state, on the
   right monitor. A notification says how many were moved, and the log has
   `layout restored layout=Test moved=… in_place=… ms=…`.
5. Do the same from the tray: **Restore layout → Test**.
6. Close Spotify, turn on **Open apps that aren't running** for `Test` (under
   Edit), and restore. Spotify starts and its window goes into place.
7. **Two windows of one app.** Open two VS Code windows on different
   projects, save a layout, then swap their positions. Restore: they may
   swap back wrongly if the titles changed a lot. Under Edit, type part of
   each project's name in **Title contains** and restore again: each goes to
   its own place.
8. **Administrator windows.** Open Task Manager (it runs as administrator),
   save, move it, restore. It isn't moved, and the result says "Running as
   administrator, not moved: Task Manager".
9. **Mixed scaling.** If the monitors use different scaling (e.g. 100% and
   150%), check that windows moved between them keep the right size.

### When monitors change (acceptance test)

Do this twice: once with Windows' **Settings → System → Display → Multiple
displays → Remember window locations based on monitor connection** on, and
once with it off. The Layouts page says whether Windows' setting is on.

1. With both monitors connected, arrange some windows on both and wait 20
   seconds (Deskmate records positions every 15 seconds).
2. Unplug the second monitor. Windows moves its windows to the first one.
3. Plug it back in. Within 2 seconds of the screen coming back, the windows
   should be back where they were. The log has `monitors changed` and
   `windows put back after monitor change moved=… ms=…`.
4. Also try turning the second monitor off and on at its power button, and
   letting both sleep and wake.

Positions are kept in `%LOCALAPPDATA%\Deskmate\layouts\monitor-sets.json`
and saved layouts in `layouts.json` there (readable JSON, fine to back up).

## Startup & Background (M3)

Run this on the Windows 11 PC, then the Windows 10 VM. Have Task Manager's
**Startup apps** tab and, if you like, Sysinternals Autoruns open to compare.

### The list

1. Open **Startup & Background**. After a few seconds the Apps tab lists
   the same apps as Task Manager, with the same On/Off states. Note anything
   missing or extra.
2. Check that known apps have a plain-English description under **More**
   (from the catalogue), a publisher and a signature line.
3. **Tasks** lists scheduled tasks that run at sign-in or boot (Windows' own
   `\Microsoft` tasks are left out). **Services** lists automatic services;
   switch on **Windows' own items** to see Microsoft's too. **Other** shows
   Winlogon values that differ from Windows' defaults and Active Setup
   entries. Compare with Autoruns' Logon, Scheduled Tasks and Services tabs.
4. Search for part of a name, a publisher and a folder path.

### Changes and undo

1. Switch a current-user app **Off**. Task Manager shows it Disabled after a
   refresh. Switch it back **On** in Task Manager, then press **Refresh** in
   Deskmate: it shows On.
2. Switch an all-users app (shield icon) **Off**. One UAC prompt appears;
   approve it. Try again and cancel the prompt: the item stays as it was and
   the page says the prompt was cancelled.
3. Switch a Store app (e.g. Spotify, Teams) **Off** and **On**. Task Manager
   agrees. Then turn one off in Task Manager and check what Deskmate shows.
   *Open question:* which `State` value Task Manager writes for "disabled"
   (Deskmate writes 1, "disabled by user"). Please note the value from
   `HKCU\Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData\<package family>\<task id>`.
4. Switch a third-party scheduled task off and on (some need the UAC prompt).
5. **Recent changes** lists each change; **Undo** puts the item back.

### Delay (acceptance test)

1. Delay three apps: one by 30 s, one by 1 min, one by 2 min. Task Manager
   now shows them Disabled (Deskmate starts them instead). Check that
   **Start Deskmate when I sign in** is on under General; if it isn't, the
   Startup page shows a warning.
2. Sign out and back in. Each app starts after its delay, in order. The log
   has `started delayed item item=… delay=…`, and an app that was already
   running is skipped (`delayed item already running`).
3. **Crash recovery:** sign out and in, then end Deskmate in Task Manager
   before the 2 min item starts. Start Deskmate from the Start menu: the
   remaining item starts at its time, and the earlier ones aren't started
   twice.
4. **Safety:** with items delayed,
   - switch **Startup & Background** off under General: every delayed item
     is switched back on in Windows (Task Manager shows Enabled);
   - delay them again and switch **Start Deskmate when I sign in** off: the
     same happens;
   - delay them again, quit Deskmate and run `Deskmate.exe --restore-startup`
     from a terminal: the same happens, and it prints how many it restored;
   - **Restore all delayed items** at the bottom of the page does the same.

Deskmate's delay list is `%LOCALAPPDATA%\Deskmate\startup\delayed-startup.json`
and the undo history and categories are in `startup.json` there.

## Smart features (M4)

### Text in pictures

1. Copy a screenshot with text in it (Win+Shift+S, or Print Screen) and a
   photo of a page. Within a few seconds the popup shows each as
   "Image W × H · *the first words*".
2. Search the popup for a word that's only in a picture: the picture is
   found.
3. Select the picture and press **Shift+Enter** in Notepad: its text is
   pasted. Plain **Enter** still pastes the picture (try Paint or Word).
4. Under Clipboard, switch **Find text in pictures** off: new pictures are
   no longer read. Switch it back on: pictures copied meanwhile are read.
5. If nothing is ever read, the log says `text in pictures won't be read: …`
   (Windows has no OCR language for your display language; Settings › Time
   & language › Language can add one).

### Paste queue

1. Open the history, pick three items with **Ctrl+Space** (or Ctrl+click).
   Each shows its number; the hint at the bottom changes.
2. Press **Enter** in Notepad: the first is pasted, and a note says to press
   **Ctrl+Alt+Shift+V** for the next. Press it twice: the second and third
   are pasted in order. The tray tooltip shows "2 of 3 pasted" in between.
3. Start another queue and cancel it from the tray menu (**Cancel paste
   queue**) or the popup's notice. Ctrl+Alt+Shift+V then does nothing in
   Deskmate (it's only claimed while a queue runs).
4. Try a queue into Word, a browser text box and an elevated PowerShell
   (the last shows "Copied. Press Ctrl+V…").
5. Under Clipboard, change the **Paste next** shortcut and run a queue with
   the new one.

### Usage, sign-in cost and suggestions

1. With Deskmate starting at sign-in, sign out and in. A minute after
   sign-in the log has `measured sign-in cost programs=…`. On the Startup
   page, **More** on an app shows **At sign-in** ("High impact: 2.5 s CPU,
   40 MB disk (one sign-in)") and the subtitle shows its impact. Compare
   the High/Medium/Low with Task Manager's **Startup impact** column; note
   any big differences.
2. **Running** lists the startup apps running now, with memory and CPU.
   Background apps (OneDrive, a VPN, a password manager, audio or mouse
   software) are labelled and never get a suggestion.
3. **Last used** under **More** fills in as you use apps. Lock the PC for a
   while: that time isn't counted.
4. Suggestions start after a week of noticing. To check them sooner, close
   Deskmate, subtract 1728000 (20 days in seconds) from the `since` number in
   `%LOCALAPPDATA%\Deskmate\startup\usage.json`, start Deskmate and open
   **Running**: apps in the App category you haven't used, that take 50 MB or more (or cost Medium or
   more at sign-in), get "… Stop it starting with Windows?" with **Switch
   off** and **Not this one**. *Acceptance:* OneDrive, a VPN, a password
   manager and audio/peripheral helpers are never suggested.
5. Switch **Notice which apps I use** off: `usage.json` is deleted.

### Layout map

1. On Layouts, **Edit** a layout saved with windows on both monitors. A map
   shows the two monitors as arranged in Windows, with each window's outline
   numbered like the list below it. Maximised windows fill their monitor;
   minimised ones aren't drawn.

## Shipping (M5)

### Welcome guide

1. Quit Deskmate, then in `%LOCALAPPDATA%\Deskmate\settings.json` set
   `"onboarded": false` (or start from an empty data folder).
2. Start Deskmate. The welcome guide opens instead of the main window.
3. Switch one feature off on the first step, go through all three steps, press
   **Done**. The main window opens; the switched-off feature is off on the
   General page; the About page shows the update and crash-report choices you
   made.
4. Open it again from About → **Welcome guide**, press Esc: it closes without
   changing anything you didn't touch.
5. Check both light and dark mode, and at 150% scaling: no text cut off.

### Crash reports

1. Start `Deskmate.exe --test-crash`. Five seconds later it crashes on
   purpose. `%LOCALAPPDATA%\Deskmate\crashes` now holds one `crash-….txt`.
   Open it: version, Windows version, the message, a list of
   `Deskmate.exe+0x…` lines, and nothing personal.
2. Start Deskmate normally. "Deskmate closed unexpectedly" appears.
   - **View report** opens it in Notepad.
   - **Report on GitHub…** opens a new-issue page in the browser with the
     title and body filled in, and your user folder shown as
     `%USERPROFILE%`. Don't submit it (close the tab).
3. Start Deskmate again: no dialog (the report is marked `.seen`).
4. Crash again, tick **Don't ask again**, Close. Crash once more and restart:
   no dialog, and About → "Offer to report crashes" is off.
5. Release builds only (MSVC, from the Release workflow): download the
   `-symbols.zip` from the release and check that an offset resolves, e.g.
   in a Developer PowerShell
   `llvm-symbolizer --obj=Deskmate.exe --relative-address 0x1234` with the
   PDB beside it.

### Installer, updates, uninstall (needs a release)

Use the Windows 10 VM for the first pass, so your own PC stays clean.

1. Download `BasicallyMental.Deskmate-win-Setup.exe` from the release. Note
   its size (target: under 15 MB). Run it: no admin prompt; Deskmate starts and
   shows the welcome guide; Start menu has "Deskmate".
2. Settings → Apps shows Deskmate. `%LOCALAPPDATA%\BasicallyMental.Deskmate`
   holds the program; `%LOCALAPPDATA%\Deskmate` the data.
3. **Too-old Windows:** on a Windows 10 build older than 22H2 (19045), Setup
   installs (Velopack's Setup only checks for Windows 10), but Deskmate shows
   "Deskmate needs Windows 10 version 22H2 or Windows 11" and exits. winget
   refuses to install it at all. (Needs a 21H2 VM, if you have one.)
4. **Update:** with a newer release published, About → **Check now**. It
   downloads, the tray menu gets "Restart to update to …", and About shows
   "… is ready". Choose **Restart now**: Deskmate restarts as the new
   version (About shows it) with settings and history intact. Also check the
   other path: quit and start Deskmate; the update installs on that start.
5. Switch "Check for updates automatically" off, restart, wait three minutes:
   the log has no `update check` lines.
6. **Uninstall:** first delay a startup item, turn on "Replace Windows
   clipboard", and leave "Start at sign-in" on. Then uninstall from Settings →
   Apps. Afterwards:
   - the delayed item is On again in Task Manager's Startup tab (an item for
     all users asks for admin once);
   - Win+V opens Windows' clipboard again (Explorer restarts during
     uninstall);
   - Task Manager no longer lists Deskmate at startup;
   - `%LOCALAPPDATA%\Deskmate` still exists (history is kept).
   The log there ends with `uninstall hook finished`.
7. **winget** (once the package is accepted): `winget install
   BasicallyMental.Deskmate`, `winget upgrade`, `winget uninstall
   BasicallyMental.Deskmate` behave like the steps above.

### Website

After merging to `main`, check <https://basicallymental.github.io/deskmate/>
in light and dark mode and on a phone, and that the privacy link in the
welcome guide and on the About page opens the privacy page.

## Win+V takeover

This changes a Windows setting and restarts Explorer, so close any File
Explorer windows first.

1. Open Deskmate → **Clipboard** → turn on **Replace Windows clipboard
   (Win+V)** → **Restart Explorer**.
2. The taskbar disappears for a few seconds and comes back.
3. Press **Win+V**. Deskmate's clipboard history should open, and Windows' own
   clipboard panel should not appear.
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
