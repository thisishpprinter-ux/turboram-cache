# Testing TurboRAM Cache v0.7.1 (simple steps)

Do these clicks. Check the result each time.
These tests run on your Windows PC. The maker cannot run Windows,
so your test is the real test.

## Basic
1. Install the `.msi` file. Open the app.
   Home shows Smart | Manual at the top and a round RAM meter.
2. Click "Add drive". Pick your HDD, for example H:.
   A card appears with "Drive · HDD", free space, and 0% in RAM.
3. Click "Turn ON". The status line says it is indexing
   (counting file names and sizes only), then loading.
   The round meter fills. A "Ready" notification appears.
4. Open Monitor. "Most used" lists files with the reason
   ("Why is this in RAM?"). Graphs move. Disk active % shows
   a number, or "Not available" if Windows refused the counter.
5. Click "Pause" on Home. In RAM goes to 0 at once.
   Click "Resume". Files load again.
6. Turn the drive card Off while loading. Its RAM is freed at once.
   Turn it On again. It loads again.
7. Click "Release all". Pinned size goes to 0.
   Now you can update apps whose files were in RAM.
8. Switch Smart to Manual and back. The whole Home view must change:
   Smart shows learning chips and Smart insights; Manual shows a RAM
   slider and Start/Stop buttons. The switch thumb slides and changes
   colour (green = Smart, amber = Manual).
8b. Open Monitor. CPU %, RAM %, disk read, disk write and disk
   active % must all show real numbers (no "NaN"), and all five
   graphs must move. Move the Liquid glass slider in Settings to
   0 and to 100 — panels go flat, then frosted and shiny.
8c. In Settings, read About & Help. Click Website and GitHub —
   both must open in your browser.
9. In Settings, move the RAM slider. The suggested value is shown.
   Add `.mkv` to "Never cache" and a folder to "Always keep".
   Turn cache OFF and ON. Never-cache files must not be in RAM.
10. Click "Speed test" in Monitor. You see measured disk MB/s
    (unbuffered read) and RAM MB/s for the same file.
11. Click "RAM Boost". You see available RAM before and after.
    Your open apps and their child processes are not trimmed.
12. Click the tray icon (near the clock). The panel shows RAM,
    pinned size, Turn ON/OFF, Pause, RAM Boost, Open app.
    Click somewhere else. The panel hides.
13. In Settings, click "Copy report". Paste into Notepad.
    Your Windows user name must NOT appear in paths.

## Learning test (needs administrator)
1. In Settings, read the Learning line.
   Without admin it says "Learning off (needs admin)".
2. Click "Restart as administrator". Accept the Windows prompt.
   The line now says "Learning on (administrator, ETW)".
3. Open some files on your HDD. Wait a minute.
   Turn cache OFF and ON. In Monitor, those files should show
   "Opened N time(s)" as the reason.
4. Note: after a Windows restart, learning needs admin again
   unless you restart as administrator. The app never does this
   silently.

## Large HDD test (200-400 GB drive)
1. Add the big HDD drive. Click "Turn ON" in Smart mode.
2. Indexing counts names and sizes only; it must NOT read the
   whole drive. Watch Monitor: disk read should stay low during
   indexing, then rise during loading of chosen files only.
3. The app must stay responsive and must not exceed your RAM
   slider value. Windows must keep free RAM.
4. First open of a file that is not in RAM is still HDD speed.
   That is expected and honest.

## Restart benchmark (does it help after reboot?)
1. Pick one big file or app on the HDD. Time how long it takes
   to open after a fresh Windows restart, before TurboRAM loads.
   Write the seconds down. This is the HDD time.
2. Let TurboRAM Cache load (Smart waits until the PC is idle),
   wait for the "Ready" notification, close the file/app,
   and open it again. Time it. This is the RAM time.
3. Compare. RAM time should be clearly smaller.
   Also run "Speed test" in Monitor for MB/s numbers.

## Advanced (needs time)
- RAMMap (File Summary): selected files should be resident in RAM.
- Resource Monitor: reopen cached files; disk read should be small.
- Unplug a USB drive while cached: its RAM must be released and
  the Activity log must say so. Plug it back and turn ON again.
- Change a cached file: it is unpinned and reloaded after it
  stops changing.
- Leave it running 2 hours: memory must not keep growing,
  idle CPU must stay low.
- Display scaling 150%: Home, Monitor, Settings and the tray
  panel must stay readable with nothing cut off.
