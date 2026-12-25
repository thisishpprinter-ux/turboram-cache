# Testing TurboRAM Cache (simple steps)

Do these clicks. Check the result each time.

## Basic
1. Open the app. Dashboard shows "Status: Stopped".
2. Go to Folders. Click "Add folder". Pick a game or software folder.
   The folder appears in the table.
3. Go to Dashboard. Click "Start cache".
   Status changes to Loading, then Running. "In RAM" grows.
4. While it is running, add another folder in Folders.
   It starts loading at once. You do not need to restart.
5. Click "Stop". "In RAM" goes to 0 at once.
6. Click "Start cache" again quickly. Loading starts at once.
7. In Folders, switch a folder Off. Its RAM is freed at once.
   Switch it On again. It loads again.
8. Click "Release all". Pinned size goes to 0.
   Now you can update the game or app.
9. Click "Speed test". You see disk MB/s and RAM MB/s.
10. Click "RAM Boost". A warning appears. Click OK.
    You see available RAM before and after.
11. Watch the live graphs on Dashboard for 10 seconds.
    CPU, RAM, disk read and disk write move. Disk active % says
    "Not available". That is honest, not a bug.
12. In Settings, move the Glass effect slider to 0, then to 100.
    Hover a button. The shine is gone at 0 and strong at 100.
13. In Settings, click "Copy report". Paste into Notepad.
    Your Windows user name must NOT appear in folder paths.
14. In Folders, click "Choose .exe" for a folder and pick the app.
    Close the app and open it again. The folder loads into RAM.
    Close the app. After about 60 seconds the folder is released.
15. Click the tray icon (bottom right, near the clock) with the
    left mouse button. A small panel opens with RAM, pinned size,
    Start/Stop, RAM Boost and Open app.
16. Close the main window. The app stays in the tray.
    Open it again from the tray panel or right-click menu.

## Advanced (needs a Windows PC and time)
- RAMMap (File Summary): selected files should be resident in RAM.
- Resource Monitor: reopen cached files; disk read should be small.
- Stress: 10,000 small files; files bigger than the budget; low RAM;
  100 quick Start/Stop clicks; add/remove/update files while loading.
- Run 2 hours: memory and handles should not keep growing.
  After Release all, pinned memory returns to zero.
  Idle CPU should stay under 1%.
- Update or delete a cached file: write down what works and what fails.
  Known limit: some updaters cannot replace a pinned file.
  Press Release all first.

## Benchmark (honest method)
Use tools/benchmark.bat. Turn off "Cache on launch".
Restart the PC, run it without cache. Restart, start the cache,
wait for Ready, run it again. Do this 3 times each and compare
the middle result. You can also time a real app launch with a
stopwatch, the same restart way. The built-in speed test alone
is not proof.
