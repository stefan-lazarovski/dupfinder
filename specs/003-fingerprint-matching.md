# 003: Fingerprint matching
Status: done

## Goal
`dupfinder scan` also finds the same recording at another bitrate or volume (Likely), and
partial or uncertain matches (Possible), without ever calling two different songs Likely.

## In scope / Out of scope
- In: fingerprints, candidate search, comparison, version clues, a tuning report, database update.
- Out: choosing which file to keep, cleanup, tempo- or pitch-shifted matching, online lookup.

## Design
- **Fingerprint:** decode with `symphonia`, then `rusty-chromaprint` over the full song. One per
  audio hash, so tag-only copies are decoded once. Stored in the database with an algorithm
  version. The upgrade keeps existing hashes.
- **Candidates:** an index from fingerprint values to songs. Pairs that share enough values at one
  time offset are compared. Very common values, such as silence, are ignored.
- **Comparison:** gives coverage (matched share of the longer song, ignoring silence at the ends)
  and bit error. Likely needs high coverage and low error. A shorter solid match is Possible.
- **Version clues:** words such as remix, live, edit, extended, acoustic, instrumental or karaoke
  in only one file's name or title tag (`lofty`) lower Likely to Possible. Clues never raise a level.
- **Groups:** a file joins a Likely group only if it is Likely with every member, so weak links
  cannot chain different songs together. Possible matches are listed as pairs beside the groups.
- **Thresholds:** `cargo xtask tune` prints score ranges per case and the misses. Tune on seeds 1-5
  and check on unseen seeds 6-7. Chosen values and their margins are recorded in the code.
- **Real songs:** `cargo xtask tune --real DIR` reads a folder with one subfolder per song, holding
  its versions. It only reads them. Nothing from it is committed.

## Acceptance criteria
- [x] On unseen seeds, no pair is reported stronger than its label, and no look-alike song is Likely.
- [x] On unseen seeds, at least 98% of required Likely pairs are Likely, and at least 90% of radio
      edit and extended pairs (against studio versions) are Possible.
- [x] Identical and Same audio results are unchanged.
- [x] Every match stores its level, coverage, error and a readable reason.
- [x] A repeat scan decodes nothing. A version 1 database upgrades without losing hashes.
- [x] Cancelling works during fingerprinting and comparison. Undecodable files are reported.
- [x] With 20,000 simulated fingerprints, candidate search and comparison take under 60 s.
- [x] All checks in CLAUDE.md pass.

## Tasks
- [x] `crates/audio`: decoding, fingerprint and comparison
- [x] Database version 2 with fingerprints and match details
- [x] Candidate index
- [x] `cargo xtask tune`, then choose the thresholds
- [x] Version clues and grouping
- [x] Scan, progress and command-line output
- [x] Tests for the acceptance criteria

## Open questions
1. Live versions differ in tempo, which these fingerprints handle badly. Default: report how many
   are found, but a missed live version is not a failure. Its test set label becomes optional.
2. Can you provide real songs for `--real`? 5-10 songs with 2 or more versions each would do.
   Default: finish without them and keep the thresholds marked provisional.
3. Fingerprinting decodes every song, so the first scan is much slower. Default: always on, with
   `--fast` to find only Identical and Same audio.
