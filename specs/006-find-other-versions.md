# 006: Find live versions, remixes and speed changes
Status: done

## Goal
Find the versions of a song that are missed today, as Possible matches, without adding
wrong matches. Check the provisional thresholds against more real music.

Today, on unseen seeds 8 and 9: extended 24 of 24, live 7 of 24, remix 0 of 24. Copies
that play slightly faster or slower are not in the test set, so nobody knows.

## In scope
- **Speed changes:** copies up to 3% faster or slower, such as radio or vinyl rips.
- **Live versions and remixes:** when names or tags suggest the same song *and* the
  melody and chords agree.
- **Real music:** a report with the matches and near misses, for the user to judge.

## Out of scope
Versions with nothing in common in name or tags, "nightcore" and other large speed or
pitch changes, online lookup, machine learning models, and any change to Identical,
Same audio or what is ticked for removal.

## Design
- Everything found by the new methods is **Possible at most**, so it is never ticked
  and cannot be removed in the app. Likely keeps its current rules.
- **Speed changes** use the stored fingerprints: the alignment may drift steadily along
  the song, where it is now fixed. The reason names the speed difference.
- **Live and remix** need a second, coarser fingerprint: the strength of the 12 notes
  over time. It survives other instruments, tempo and key. It is weaker evidence, because
  different songs can share chords.
- So names only *choose the candidates*: pairs with a similar title once version words,
  track numbers and copy marks are removed. The audio then decides. Names alone never
  make a match, as CLAUDE.md requires. This also avoids comparing every pair.
- The new fingerprint comes from the same decoding pass and is stored in the database
  (version 4). The first scan after the update decodes every song once more.
- If a method cannot reach its criterion without wrong matches, it is left out and
  reported, not loosened.

## Change after measuring (approved)
Measured on seeds 1-3 and 97 real songs before building:
- Stored fingerprints cannot find speed changes. The pitch shifts too, so almost no values
  stay equal (median 2% at 1% speed difference, near 0 at 3%). Extra fingerprints for four
  speeds would find them, but take four times the storage and too much scan time.
- The note fingerprint finds them once each song's tuning is measured. So **speed changes use
  the note fingerprint too, and also need a similar name or title.** Task 2 is dropped.
- Songs with the same chords, key and tempo also align. A second check compares only the
  melody range along the aligned part. It is strict, so some real remixes are missed.
- Only songs with a similar name to another, not yet matched song get a note fingerprint.
  So there is no need to decode everything again after the update.

## Acceptance criteria
On unseen seeds, with thresholds chosen on other seeds:
- [x] Copies 1-3% faster or slower: at least 90% found.
- [x] Live versions: at least 80% found. Remixes: at least 60%.
- [x] No unrelated or look-alike song is matched, also when it has the same title.
- [x] Results for all existing variants are no worse, and no level becomes stronger.
- [x] A first scan takes at most 25% longer. 20,000 songs still compare in under a minute.
- [x] An existing database is upgraded and keeps its hashes and undo log.
- [x] The report on real music is shown to the user, and thresholds are marked as
      confirmed or still provisional.
- [x] All CLAUDE.md checks pass.

## Tasks
- [x] 1. Test set: speed changes, and different songs with the same title
- [x] 2. Dropped: speed-tolerant alignment of stored fingerprints
- [x] 3. Note fingerprint and database version 4
- [x] 4. Candidates by name, comparison, and reasons
- [x] 5. Choose thresholds, then check on unseen seeds
- [x] 6. Report on real music; the user judges it
- [x] 7. Full checks, and a new installer

## Open questions
1. May I read `H:\mp3\pump_up` again for the report? **Default: yes, as before: only
   reading it to make a temporary copy, which is deleted afterwards.**
2. The generated remixes are simple, so real ones may be found less often. Is that
   acceptable? **Default: yes, wrong matches are worse than missed ones.**
3. Is one slower scan after the update acceptable? **Default: yes.**
4. New dependencies? **Default: none.**
