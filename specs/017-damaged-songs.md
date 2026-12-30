# 017: Find damaged songs
Status: draft (postponed on 2026-12-30: only 13 songs were affected, so the user handles them by hand)

## Goal
Find MP3 songs that scan fine but are cut off or have broken spots, and let the user listen at
that spot and move the file to quarantine.

## In scope / Out of scope
- In: MP3; the Problems list; `clean --broken` listing; preferring undamaged copies.
- Out: repairing files; other formats; noise or skips that were already in the recording, which
  leave no trace in the file.

## What a read-only check of the user's 4,258 MP3 files showed
5 are cut off, and 9 have breaks in the data or parts that cannot be decoded. One of those 9 still
matches its encoder's checksum, so it is fine. The check found every 4 KB hole made in copies of 28
songs, but only part of the single-bit errors. It took about 4 minutes for all files.

## Design
- **Cut off.** The header promises at least 1 second more music than the file holds. Headers
  without a length say nothing, so such a file is not reported.
- **Broken spots.** Data between two music frames that is no music, or frames that cannot be
  decoded after the start. Spots close together count as one. Junk after the end is ignored.
- **Not a sign on its own.** A wrong LAME checksum: 125 files have only that, and volume tools
  change it too. A right checksum clears the broken spots.
- **Stored** by file hash in a new table (database version 10), so each file is checked once. New
  songs are checked while they are decoded for matching anyway. `--fast` skips it.
- **Problems list.** These songs keep taking part in matching. They are listed with, for example,
  "cut off: 0:23 of 4:05 left" or "2 broken spots: 1:12, 3:40". Never ticked by Dupfinder.
  Play starts 3 seconds before the first broken spot, or before the end of a cut-off song.
- **Moving.** As with partial songs: only when ticked, rechecked just before the move, logged
  first. The undo log stores the new kind of damage. Deleting stays a separate step.
- **Suggestions.** In a Likely group, an undamaged copy is suggested before a damaged one. Ticks
  for Identical and Same audio do not change.

## Acceptance criteria
1. Generated songs with a hole, junk in the middle, missing data or a cut end are reported, with
   the right time within 1 second.
2. No undamaged song of the test set is reported, including ones with tags, covers and junk at the end.
3. None is ticked after a scan. Moving, restoring and deleting work, changed files are skipped.
4. A Likely group with a damaged and an undamaged copy suggests keeping the undamaged one.
5. A second scan checks nothing again. A version 9 database is upgraded and keeps its data.
6. On the user's collection, the list matches the check above, and no file is changed.
7. In the real window: play at the spot, tick, move, restore.

## Tasks
- [ ] Audio: find cut-off ends and broken spots, with tests
- [ ] Database version 10, check during the scan with progress and cancel
- [ ] Cleanup and suggestions, with tests
- [ ] Command line and README text
- [ ] Window: rows, playing at the spot, confirmation text
- [ ] Run the checks, compare with the user's collection (reading only), build the installer

## Open questions
1. Also list songs with a single tiny break, under 0.1 seconds? Default: yes, the user decides.
