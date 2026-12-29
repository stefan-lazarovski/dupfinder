# 014: Remove broken music files
Status: done

## Goal
Offer music files that hold no sound for quarantine, after a second, stricter check.
First stop calling working songs broken: the last scan of the real collection reports 840 songs
as "too short or silent". In all 834 that still exist, the MP3 header says "0 frames". The 24 that
were looked into hold minutes of music. The decoder trusts the 0 and drops everything.

## In scope / Out of scope
- In: that decoder mistake; MP2 sound in `.mp3` files; removing music files without sound or with
  only part of a song; window and command line.
- Out: repairing files; WMA, Opus and copy-protected files (they cannot be checked, so they are
  never offered); damaged FLAC, M4A, OGG and WAV files; unreadable, changed or online-only files;
  finding damage in songs that scan without a problem; pictures.

## Design
- **Decoder.** A frame count of 0 in the Xing/Info header counts as unknown. Audio hashes stay the
  same. Stored "cannot be decoded" results are tried again once, all good ones are kept.
- **Second check.** `audio::remains` searches every byte of the file, also inside tags, for runs
  of MP3/MP2 frames and for the start of any other known music format. It answers *nothing*,
  *part of a song* (with seconds) or *unsure*. The shortest run that counts comes from the test set.
- **What is offered.** *Nothing*: ticked. *Part of a song*: shown as "only 25 seconds of music
  left", not ticked. *Unsure*: never offered. Empty files join the same list, ticked.
- **Moving.** Extends the plan for empty files. Protected folders and hard links are left alone.
  Just before the move the contents must equal those of the scan, and the second check runs again.
- **Deleting for good.** No copy is kept, so the undo log stores why the file was moved (new
  column, database version 8). Deleting needs unchanged contents, and for *nothing* and empty
  files the check must still agree. The rule for duplicates does not change.
- **Window.** Tick boxes in Problems and one button "Move N broken files to quarantine…".
  Quarantine shows "No sound in it" or "Only part of a song".
- **Command line.** `clean --broken [--apply]` takes empty files and files with *nothing*.
  `--empty` stays as it is.

## Acceptance criteria
1. A song with a "0 frames" header, stereo or mono, is fingerprinted and matched like any other.
2. A database with the old wrong results corrects itself in the next scan.
3. A web page, text, random bytes, only zeros and a tag without sound are *nothing*.
4. No playable file of the test set is ever *nothing*, also not with junk in front or a wrong tag size.
5. A file that changed after the scan, is protected or is *unsure* is never moved.
6. Files with part of a song are only moved if the user ticks them.
7. Restore brings files back unchanged. Deleting refuses a file that changed in quarantine.
8. A crash during the move is settled at the next start. The tests for duplicates pass unchanged.
9. In the real window, with generated files: tick, move, restore, move, delete.

## Tasks
- [x] Decoder: header with 0 frames, MP2, retry of stored failures; tests
- [x] Test set: broken files and "0 frames" songs; `remains` with its threshold
- [x] Database version 8; plan, recheck, move and deletion rule; tests
- [x] Command line, usage text and README
- [x] Window: tick boxes, button, confirmation, quarantine text
- [x] Run the checks, also the long matching tests; try the real window; build the installer

## Open questions
1. Files with only part of a song: offer them, but not ticked? Default: yes.
2. Turn on MP2 in the decoder library we already use? Default: yes, 6 songs need it.
