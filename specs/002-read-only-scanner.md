# 002: Read-only scanner
Status: approved

## Goal
`dupfinder scan <folder>...` finds Identical and Same audio MP3s, prints the groups with reasons,
and remembers results so that a second scan is fast. It never changes a scanned file.

## In scope / Out of scope
- In: `crates/core` (scan, match, group, database), `crates/audio` (audio hash), `crates/cli`.
- Out: fingerprints, choosing which file to keep, any cleanup, desktop app.

## Design
- **Finding files:** recursive, `.mp3` in any letter case. Links and junctions are not followed.
  Overlapping folders are scanned once. Online-only cloud files (such as OneDrive) are skipped
  and reported, because reading them would trigger a download.
- **Hashes:** each file is opened read-only and gets two `blake3` hashes: the whole file, and its
  MP3 frames without tags or the Xing/Info/VBRI header frame. Frames come from `symphonia`,
  without decoding. A file with no valid frames gets no audio hash.
- **Matching:** files are grouped by equal hash, so pairs are never compared one by one. A group
  holds all files with the same audio. Each match stores its level and reason.
- **Hard links:** two names for one physical file are shown as such, not as duplicates, because
  removing one frees no space.
- **Problems:** empty, unreadable, invalid or changed-while-reading files are listed with a reason
  and are never matched. The scan continues.
- **Database:** SQLite, storing path, size, modified time, both hashes, groups and problems.
  Unchanged size and modified time means the stored hashes are reused. Paths are stored losslessly,
  even when they are not valid Unicode. It has a schema version.
- **Progress and cancel:** the core reports progress through a callback and checks a cancel flag.
  After a cancel, finished hashes are kept but no groups are reported.
- `xtask` becomes a library plus a binary, so the core tests can generate the test set.

## Acceptance criteria
- [ ] On the test set, every Identical and Same audio pair of valid `.mp3` files is found at the
      right level, and no other pair is reported at either level.
- [ ] Contents, modified times and the list of files are the same before and after a scan.
- [ ] Bad files never stop a scan. Empty and random files are reported as problems.
- [ ] A second scan of an unchanged folder reads no file contents. A changed file is hashed again.
- [ ] Paths over 260 characters, non-ASCII names and names that are not valid Unicode work.
- [ ] Overlapping folders and hard links create no false duplicates.
- [ ] Cancelling stops the scan, and the next scan reuses the finished hashes.
- [ ] All checks in CLAUDE.md pass.

## Tasks
- [ ] `crates/audio`: audio hash, with tests
- [ ] `crates/core`: file discovery and problem reporting
- [ ] Database and hash reuse
- [ ] Parallel scan with progress and cancel
- [ ] Matching and grouping
- [ ] `crates/cli`: `scan` with text and `--json` output
- [ ] Tests for the acceptance criteria

## Open questions
1. Where does the database go? Default: `%LOCALAPPDATA%\dupfinder\library.db`, or
   `~/.local/share/dupfinder/` on Linux. `--db` overrides it.
2. Add `ctrlc`, a small crate that lets Ctrl+C cancel cleanly? Default: yes, CLI only.
3. Check only files named `.mp3`? Default: yes. MP3s with another extension are not found.
4. Trust size and modified time for reuse? A few tag editors preserve both. Default: yes, with
   `--rehash` to ignore stored hashes. Cleanup will recheck contents anyway (safety rule 5).
