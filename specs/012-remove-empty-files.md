# 012: Remove empty files
Status: done

## Goal
Clean up the files that a scan lists under Problems as "the file is empty", with the same
safety as duplicates: quarantine first, restore possible, deleting is a separate step.

## In scope / Out of scope
- In: empty (0 bytes) music and picture files found by the last scan; window and command line.
- Out: all other problems (damaged, unreadable, changed, online-only files), which are still
  never moved; other file types; empty folders.

## Design
- **Its own plan.** `cleanup::plan_empty` takes the files the last scan stored as `Empty`.
  They never mix with ticked duplicates. `apply` moves them through the existing undo log.
- **Checks.** Files in protected folders and files with several names (hard links) are left alone.
  Just before the move, each file is opened again and must still be a normal file of 0 bytes.
- **No kept copy.** An empty file has no copy that stays, so `LoggedMove.kept` becomes optional.
  It is stored as an empty path, so the database version stays 6. An older app version refuses
  to delete such a file, which is safe.
- **Deleting for good.** Without a kept copy, a file may only be deleted from quarantine if it
  still has 0 bytes. The rule for duplicates does not change.
- **Window.** Problems gets a button "Move 88 empty files to quarantine…" with a confirmation.
  Moved files leave the list. Quarantine shows "Empty file" instead of "Kept: …".
- **Command line.** `dupfinder clean --empty` shows the files, adding `--apply` moves them.
  It cannot be combined with `--remove`.

## Acceptance criteria
1. Only files that are still empty are moved. A file that got content after the scan stays.
2. Files in protected folders and files with other problems are never moved.
3. Restore puts empty files back in their old place.
4. "Delete all" removes them from quarantine, but not one that got content there.
5. A crash during the move is settled at the next start.
6. The normal cleanup of duplicates never includes empty files, and its tests pass unchanged
   apart from the type of `kept`.
7. In the real window, with generated files: move, see the list shrink, restore, move, delete.

## Tasks
- [x] Database: read the empty files of the last scan; optional `kept`
- [x] Cleanup: `plan_empty`, recheck, deletion rule
- [x] Tests for criteria 1-6
- [x] Command line: `clean --empty`, usage text and README
- [x] Window: button, confirmation, list and quarantine text
- [x] Run the checks, try the real window, build the installer

## Open questions
1. Quarantine first, or delete at once? Default: quarantine first, as safety rule 3 requires.
2. All empty files with one button, or a tick box for each? Default: one button for all.
