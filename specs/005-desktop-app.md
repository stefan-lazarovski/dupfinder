# 005: Desktop app and Windows installer
Status: done

## Goal
A Windows app to scan folders, review duplicates, listen to them, and clean up with
undo. It installs from one setup file and completes the MVP.

## In scope
- **Scan:** choose folders, progress, cancel. Folders are remembered.
- **Review:** groups with level, reason, bitrate, length, size and path. Identical and
  Same audio are ticked for removal, Likely is not. Filter by level, search by name.
- **Listen:** play any file. Switching within a group keeps the position.
- **Clean up:** confirm with file count and size, move, then show what was skipped and why.
- **Quarantine:** list, restore some or all, empty after a typed confirmation.
- **Protected folders:** add and remove.
- **Installer:** Windows x64, for the current user, no administrator rights.

## Out of scope
Everything CLAUDE.md lists as not in the MVP, plus Linux packages, code signing,
automatic updates, translations, and removing Possible matches (they can be played and
shown in Explorer).

## Design
- Tauri 2 (version 3 is still alpha), Svelte and TypeScript in `apps/desktop`, using npm.
  Rust commands only call `core`; the interface holds no matching or cleanup rules.
- **Core change, exact selection:** `clean` can only add files to the automatic choice.
  The app must also leave ticked files alone, so `cleanup` gets a plan for exactly the
  chosen files. It goes through the same checks: one copy stays, protected folders,
  recheck before moving.
- **Core change, one program at a time:** crash recovery runs at every start. If the
  command line started while the app was moving files, it could settle a move that is
  still under way. A lock file next to the database prevents this; the second program
  says that dupfinder is already running.
- Files are identified by an id from the scan, not by path text, so names that are not
  valid Unicode work. The interface can only play or move files from the current results.
- Playback stops before cleanup, because an open file cannot be moved.
- Only visible rows are drawn, so large results stay quick.
- No network access: strict content policy, everything bundled. Same database as the
  command line. After a restart, results come from a new scan, which reuses stored hashes.

## Acceptance criteria
- [x] On a generated set, the app shows the same groups and levels as `scan --json`.
- [x] Scan, untick a file, clean, restore: the unticked file never moves, and afterwards
      every path, content and modified time is as before.
- [x] The interface cannot remove every copy, a protected file or a Possible match; tests
      call the commands directly to prove it.
- [x] A second program using the same database is refused while the first one runs.
- [x] Scanning can be cancelled, and the window stays responsive.
- [x] 5,000 groups scroll and filter without visible delay.
- [x] The app makes no network requests.
- [x] The setup file installs, starts and uninstalls without administrator rights.
      Uninstalling leaves music, quarantine and database alone.
- [x] All CLAUDE.md checks pass, plus `npm run check` for the interface.

## Tasks
- [x] 1. Core: exact selection and program lock, with tests
- [x] 2. App skeleton and commands, with tests
- [x] 3. Scan and review screens
- [x] 4. Listening
- [x] 5. Cleanup, quarantine and protected folders
- [x] 6. Installer, icon and a short README
- [x] 7. Full run in the real app; add the interface check to CLAUDE.md

## Open questions
1. New dependencies: `tauri`, `tauri-plugin-dialog` (folder picker), and for building
   only `@tauri-apps/cli`, `vite`, `svelte-check`. **Default: yes.** Building downloads
   packages and the installer tool; the finished app stays offline.
2. App name? **Default: "Dupfinder", with a simple generated icon.**
3. The app needs Microsoft WebView2, which Windows 11 includes. If it is missing, should
   setup download it, or carry it along (over 100 MB more)? **Default: download it.**
4. The setup file is unsigned, so Windows may warn about an unknown publisher. A
   certificate costs money. **Default: leave it unsigned for now.**
