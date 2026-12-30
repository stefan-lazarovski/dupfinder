# 016: Keep both
Status: done

## Goal
Let the user mark a Possible pair as checked, "I want both". It leaves the list and stays away
after later scans, so a long list can be worked through bit by bit.

## In scope / Out of scope
- In: "Keep both" for Possible pairs, music and pictures; a list of the marked pairs, where each
  can be brought back; the command line leaves marked pairs out.
- Out: changing how matches are found; Likely, Same audio and Identical groups; marking many pairs
  at once; marking from the command line.

## Design
- **What is remembered.** The two audio (or picture) hashes, not the paths. So the decision
  survives renaming, moving and new tags, and also covers exact copies. If the music itself
  changes, the pair shows up again.
- **Database version 9.** A new table `kept_pairs` with the two hashes, smaller one first. Nothing
  else changes. The hashes come from the stored entries of the last scan. Nothing is stored if a
  file has no entry or changed since; the user is told to scan again.
- **Only Possible is hidden.** If the same two files are ever a stronger match, they show there.
- **No partner for cleanup.** A marked pair no longer justifies moving one of its files. Other
  matches of these files stay as they are.
- **Ticks.** "Keep both" unticks both files, so nothing hidden gets moved. Exception: a file that
  is suggested because an exact copy of it stays keeps its tick.
- **Window.** The button is in the title row of each Possible pair. The list keeps its scroll
  position, so the next pair moves up. A filter "Kept both" with a count shows the marked pairs of
  this scan, with Play, Show in folder and "Compare again", but no tick boxes. "All" leaves
  marked pairs out.
- **Command line.** `scan` leaves marked pairs out and says how many there were.

## Acceptance criteria
1. "Keep both" removes the pair from the list, and it is still gone after a new scan and a restart.
2. It is also still gone after renaming, moving or retagging a file. It returns if the music changes.
3. "Compare again" puts the pair back in Possible, also after a new scan.
4. With pairs A-B and B-C, marking A-B leaves B-C in the list and usable.
5. A file whose only match is a marked pair cannot be moved, neither from an open window nor with
   `clean --remove`. No tick stays on a hidden pair, except the one described above.
6. No user file is changed by marking or bringing back.
7. A version 8 database is upgraded and keeps its quarantine list, hashes and folders.
8. In the real window, with generated songs: mark, scan again, bring back, tick and move.

## Tasks
- [x] Database: version 9, store, remove and read marked pairs, upgrade test
- [x] Core: separate marked pairs from Possible, leave them out of cleanup, tests for 1-6
- [x] Command line output and README text
- [x] Desktop: commands and rows for marked pairs, session test
- [x] Window: "Keep both", ticks, "Kept both" filter, "Compare again"
- [x] Run the checks, try the real window, build the installer

## Open questions
1. Ask for confirmation on "Keep both"? Default: no. It changes no files and can be taken back.
