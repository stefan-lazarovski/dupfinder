# 013: Remove Possible matches
Status: done

## Goal
Let the user tick files in Possible matches and move them to quarantine, instead of having to
remove them in Explorer. The user decides on each one; Dupfinder never ticks them itself.

## In scope / Out of scope
- In: tick boxes and "Keep only this" for Possible pairs, music and pictures; window and
  command line (`clean --remove FILE`).
- Out: changing how matches are found; ticking Possible files automatically; ticking many at once.

## Design
- **A direct partner must stay.** Possible matches do not carry over: if A resembles B and B
  resembles C, A and C can be different songs. So a file only moves if a file it was directly
  matched with is unchanged, stays, and is not ticked itself. That one is logged as the kept copy.
- **Strongest evidence first.** If a file is also in an Identical, Same audio or Likely group and a
  copy there stays, that match counts, as now.
- **Same path as other files.** Protected folders, hard links, the recheck before the move and the
  undo log work as they do now.
- **Deleting for good.** The undo log gets a `level` column (database version 7, older entries stay
  valid). A file removed as Possible is only deleted while the exact file it was matched with is
  still there. A later replacement of that file does not count, for the reason above.
- **Window.** Possible rows get the same tick box and "Keep only this". In a pair, one file always
  stays. A tick shows in every pair that contains the file. The confirmation says how many files
  are only Possible matches, and to listen (or look) first. The hint about Explorer goes away.

## Acceptance criteria
1. After a scan no Possible file is ticked, and `clean` without `--remove` never moves one.
2. A ticked Possible file moves to quarantine, can be restored, and its pair leaves the list.
3. Ticking both files of a pair moves neither. With A–B and B–C, ticking A and B moves only B.
4. Protected, changed and hard-linked files are not moved.
5. "Delete all" leaves a Possible file alone if the file it was matched with is gone, also if
   that one was replaced by another copy.
6. A version 6 database is upgraded, and its quarantined files can still be restored and deleted.
7. In the real window, with generated songs: tick, "Keep only this", confirm, move, restore.

## Tasks
- [x] Database: version 7 with `level`, read the Possible pairs of the last scan
- [x] Cleanup: plan Possible files, deletion rule
- [x] Tests for criteria 1-6 (one existing test expects Possible files to be refused; it changes)
- [x] Command line and README text
- [x] Window: tick boxes, "Keep only this", confirmation, hint
- [x] Run the checks, try the real window, build the installer

## Open questions
1. A button that ticks one file in every Possible pair at once? Default: no. These are often
   remixes or live versions, so each pair needs a listen.
