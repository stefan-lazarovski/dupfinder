# 018: Best pairs first
Status: done

## Goal
Show the Possible pairs that sound (or look) most alike first, so real duplicates come early and
songs inside long mixes come last.

## In scope / Out of scope
- In: the order of Possible pairs in the window, `scan` text and JSON; music and pictures; the same
  order under "Kept both".
- Out: which pairs are found, their level, ticks, or hiding any pair; the order of other levels; a
  menu to choose the order.

## What the user's last scan shows (read only)
616 pairs are open, 63 marked as "Keep both", and 15 with a file that was removed. Sorted as below,
the last quarter holds 34 of the 63 kept pairs and no removed one. The first quarters hold removed
and kept pairs in similar numbers, so the order mainly pushes the doubtful pairs down.

## Design
- **Same recording:** sorted by how much of the longer song matches. This number is already stored.
  A song inside an hour-long mix matches only a few percent, so it ends up last.
- **Same melody only** (remixes, live versions): the same number, but counted half. A perfect
  melody match so comes after recordings that match at least half, and before the short parts.
- **Pictures:** sorted by how well the pattern matches, not halved.
- Equal pairs are sorted by path, so the order is the same after every scan.
- The order is made in `core`, in the step that also separates the kept pairs. It is only for
  display: nothing is stored, and the database does not change.
- The hint above the list says that the most similar pairs come first.

## Acceptance criteria
1. For generated songs: a full match with a version name comes before a radio edit, that before a
   remix with the same melody, and that before a song inside a long mix.
2. Scanning twice gives the same order. "Keep both" and "Compare again" do not disturb it.
3. The set of pairs, their levels and the ticks are the same as before.
4. Pictures with the closest pattern come first.
5. In the real window: the order is right in Possible, All, and with a search.

## Tasks
- [x] Core: the order, with tests
- [x] Window: hint text; check that the list keeps the order
- [x] Run the checks, try the real window, build the installer

## Open questions
1. A menu to go back to sorting by folder? Default: no. The search field already finds a folder.
