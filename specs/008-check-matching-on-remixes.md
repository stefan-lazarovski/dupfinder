# 008: Check matching on a real remix collection
Status: done

## Goal
Measure how well Likely and Possible work on `F:\mp3\mamli_remixes`, and adjust the provisional
limits only where the results support it.

## In scope / Out of scope
- In: its 447 MP3s (about 359 usable; 88 `_pn.mp3` files take almost no space and look broken),
  the limits in `matching.rs`, and the name rules in `names.rs`.
- Out: the FLAC files, new matching methods, any change to the user's files, and preselection.

## Design
- Copy the MP3s (4.7 GB) to a temporary folder on C: (14 GB free), and delete the copy at the end.
- Measure with today's limits first. No limit was chosen on these songs, so this is a fair test.
- Compare all pairs by fingerprint and notes, not only pairs with similar names. That shows wrong
  matches that the name check hides, and versions it misses.
- Expected versions are listed from file names and tags before looking at any score.
- The user listens only to pairs that decide something: new matches, and near misses.
- Many club remixes keep only a voice or a few seconds of the original. These may stay missed.
- A limit changes only if the unrelated pairs here, the look-alikes in the generated sets and the
  earlier results stay right. Generated seeds 6-9 are used only for the final check.

## Change after measuring (approved)
- The user chose the looser melody limits: aligned 0.60 to 0.54, melody 0.73 to 0.50.
- No limit separates real remixes from a generated song with the same title, chords and tempo as
  another. In the tests, that one kind of look-alike may now be Possible, but never more. All
  other look-alikes must still be kept apart.

## Results
- Remix folder: 11 of 55 expected pairs before, 14 after. No different songs matched, in 64,261
  pairs. All matches are Possible. 19 of the missed pairs share almost no melody.
- First folder (99 files): the same 14 groups, and one more remix. Nothing wrong.
- Confirmed: `POSSIBLE_ERROR`, `POSSIBLE_SHARE` and `MIN_SECS` gave no wrong match here.
- Changed: `NOTES_ALIGNED` and `NOTES_MELODY`. Few pairs of different songs with similar names
  were available, so they stay provisional.
- Still provisional: `LIKELY_ERROR` and `LIKELY_COVERAGE`. This folder had no Likely matches.

## Acceptance criteria
- [x] A report shows matches, missed versions and wrong matches, before and after any change.
- [x] No two different songs are matched as Likely. Any wrong Possible match is explained.
- [x] Broken files are reported as problems and stop nothing.
- [x] Each limit is marked confirmed, changed or still provisional, with the evidence.
- [x] All existing tests pass, slow ones too. Each changed rule has a test with generated files.
- [x] The user's files are unchanged (names, sizes and dates compared), and the copy is deleted.

## Tasks
- [x] 1. List the expected versions, then copy the files
- [x] 2. Measure with today's limits
- [x] 3. The user judges the unclear pairs
- [x] 4. Adjust limits and name rules if supported, with tests
- [x] 5. Final report, full checks, and a new installer if anything changed

## Open questions
1. May I read `F:\mp3\mamli_remixes` to make the temporary copy? Default: yes.
2. What matters more for Possible: finding more remixes, or no wrong matches? Default: no wrong
   matches, as now.
3. Should different remixes of one song be shown as Possible? Default: yes, if the melody matches.
