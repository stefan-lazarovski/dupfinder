# 010: Resized and re-saved pictures (Likely and Possible)
Status: done

## Goal
Find copies of a picture that were made smaller, saved again at another quality, or saved in
another format, such as photos sent through a chat app. The user decides; nothing is preselected.

## In scope / Out of scope
- In: JPEG, PNG, WebP, GIF (first frame), BMP and TIFF, also across formats.
- Out: cropped pictures, collages, HEIC and RAW (stay as they are), and finding the same person or
  place.

## Design
- The scan decodes each picture once, turns it upright and shrinks it. The database (version 6)
  stores a short perceptual hash and a tiny colour version. Later scans reuse both.
- **Candidates** are pictures with nearly equal hashes, found through an index, so not every pair
  is compared. Each pair is then checked with the tiny colour versions, piece by piece, so that a
  small local change counts.
- **Likely:** the same shape and nearly the same colours everywhere.
- **Possible:** close, but with a clue against it: a local change (text, a filter, a retouch),
  black and white against colour, or a different time taken. Photos taken in a burst look almost
  the same, so different times never give Likely.
- Pictures with little to compare (plain colours, blank scans, tiny icons) get no such match.
- Limits come from a generated test set. Tuning and checking use different seeds, as for music.
- Suggested to keep: the most pixels, then the larger file, then the rules that exist now.
- Very large pictures (over 200 million pixels) and damaged ones are reported, never fatal. Memory
  use is limited, also with many pictures at once.
- New dependencies, both offline: `image_hasher` (planned in CLAUDE.md) and `image` (decoding,
  which it builds on), with only the formats above.

## Acceptance criteria
- [x] Generated test set, unseen seeds: at least 95% of resized (down to a quarter of the width),
      re-saved and converted copies are Likely. Approved change: GIF copies of photos
      may be Possible, because 256 colours can change parts of a picture.
- [x] No Likely match between different pictures, burst photos or locally changed pictures.
- [x] Likely is never preselected and Possible cannot be ticked, as for music.
- [x] Identical and Same picture results, and all music results, are unchanged.
- [x] Comparing 50,000 pictures (simulated hashes) takes under a minute.
- [x] The time for a first scan of large photos is measured and reported. It can be cancelled.
- [x] All CLAUDE.md checks pass, and there is a new installer.

## Tasks
- [x] 1. Test set: detailed pictures with resized, re-saved, converted and look-alike versions
- [x] 2. Decoding, perceptual hash and tiny colour version in `crates/image`
- [x] 3. Database version 6, and progress and cancellation for this step
- [x] 4. Candidates, comparison, and limits from the test set
- [x] 5. Keep rules, command line and app wording
- [x] 6. Full checks, trial on a copy of real pictures if the user names a folder, installer

## Open questions
1. May I add the `image` library to open pictures? Default: yes.
2. Show burst photos as Possible, or leave them out? Default: show them as Possible.
3. Is there a folder of real photos to test a temporary copy of? Default: generated ones only.
