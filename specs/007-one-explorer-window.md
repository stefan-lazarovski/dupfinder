# 007: One Explorer window for "Show in folder"
Status: done

## Goal
"Show in folder" reuses one Explorer window and selects the last clicked song in it, instead of
opening a new window on every click.

## In scope / Out of scope
- In: Windows, `crates/platform` and its call in the desktop app.
- Out: Linux (still opens the folder), and closing windows that are already open.

## Design
- The first click opens a window as now. The app remembers that window. Later clicks change its
  folder if needed, select only the clicked song, scroll to it and bring the window to the front.
- If that window was closed, or its tab is not the visible one, a new window opens and is
  remembered instead.
- If anything fails or takes longer than 3 seconds, it falls back to today's behaviour.
- Uses Windows' own interface to Explorer (`ShellWindows`), on one background thread, so the app
  never freezes. Quick clicks: only the last one counts.
- Tried on this computer: changing folder and selecting took 0.2-0.5 s, also with `#`, `%`, `,`
  and `[` in names.
- Read-only: it only shows files (safety rule 1).

## Acceptance criteria
- [x] Clicks on songs in the same and in different folders use one window, and only the last
      clicked song is selected.
- [x] A minimised or covered window comes to the front.
- [x] After closing the window, the next click opens a new one, which is then reused.
- [x] Windows the user opened are not changed.
- [x] Works with special characters, Unicode and network-style paths; a missing file or folder
      gives no crash or freeze.
- [x] All CLAUDE.md checks pass, and there is a new installer.

## Tasks
- [x] 1. Reuse the window in `crates/platform`, with the fallback
- [x] 2. Use it in the desktop app
- [x] 3. Test with real Explorer windows on temporary folders (slow test, run by hand)
- [x] 4. Full checks and a new installer

## Open questions
1. May `crates/platform` use Microsoft's `windows` library? Default: yes. Tauri already brings
   version 0.62 into the app, so nothing new is downloaded.
2. Reuse only the window the app opened, or also one the user opened? Default: only the app's
   own, so a folder the user is working in never changes.
