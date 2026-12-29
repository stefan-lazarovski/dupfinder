# 004: Cleanup
Status: done

## Goal
Move unwanted duplicates to a quarantine folder, with a clear suggestion of what to keep, and
bring them back at any time. Nothing is deleted until the user empties the quarantine.

## In scope / Out of scope
- In: `recommend` and `cleanup` modules in `crates/core`, protected folders, undo log, commands.
- Out: desktop app, merging tags, Possible matches, scheduled or automatic cleanup.

## Design
- **What to keep:** the first rule that decides wins: protected folder; more complete tags (title,
  artist, album, cover); no copy marks in the name ("Copy of", "- Copy", "(1)"); oldest; shortest
  path. For Likely groups a higher bitrate comes before tags. The reason is shown.
- **What is selected:** Identical and Same audio extras. A Likely file is only moved if the user
  names it. Possible matches are never moved.
- **Commands:** `clean` shows the plan and changes nothing; `clean --apply` carries it out;
  `clean --remove FILE` picks a file; `protect FOLDER`; `quarantine list|restore|empty`.
- **Quarantine:** `.dupfinder-quarantine` inside the scanned folder, so a move is a rename on the
  same drive. It keeps the original folder structure, and scans skip it. If the file is on another
  drive, it is skipped and reported.
- **Just before each move:** hash the file and the file being kept again. Skip the move if either
  is missing or changed, or if they turn out to be one physical file. Files with several hard
  links are skipped, because moving one name frees no space.
- **Moves never overwrite:** Rust's normal rename replaces an existing file on Windows, so
  `crates/platform` gets a move that fails instead. This applies to restoring too.
- **Undo log:** in the database, flushed to disk before each move: batch, both paths, hash, state.
  Every start checks unfinished entries against the disk and settles them.
- **Emptying:** deletes for good, only files in the log whose hash still matches, and only after
  the user types a confirmation.

## Acceptance criteria
- [x] `clean` without `--apply` changes nothing.
- [x] After cleaning the test set, every group still has a file, no look-alike or Possible file
      moved, and restoring brings back every path, content and modified time.
- [x] A file or kept file that changed or vanished after the scan causes a skip with a reason.
- [x] Stopping at every step of a move, tested by simulated crashes, loses no file and is settled
      on the next start.
- [x] Protected folders are never touched, even with `--remove`.
- [x] Neither moving nor restoring ever overwrites a file.
- [x] Emptying deletes only quarantined files, and asks first.
- [x] All checks in CLAUDE.md pass.

## Tasks
- [x] Platform: move without overwriting
- [x] Recommendation rules, with the tag and bitrate details they need
- [x] Database version 3: undo log, protected folders, scanned folders
- [x] Cleanup: plan, recheck, move, recover
- [x] Restore and empty
- [x] Commands and scan exclusion
- [x] Tests for the acceptance criteria

## Open questions
1. Is a quarantine folder inside each scanned folder fine? Default: yes. One central folder would
   mean copying between drives, which is slower and easier to interrupt.
2. Should the best-tagged copy win over the best file name? Default: yes.
3. Should emptying use the Recycle Bin instead? Default: no, it deletes for good. The quarantine
   already is the safety net.
