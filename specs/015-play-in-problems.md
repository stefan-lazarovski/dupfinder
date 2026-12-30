# 015: Play files from Problems
Status: done

## Goal
Let the user listen to a file in Problems, or find it in Explorer, before deciding about it.

## In scope / Out of scope
- In: buttons "Play" and "Show in folder" in both lists of Problems, for music; "Show in folder"
  also for pictures.
- Out: playing WMA inside the window (the window cannot, and we have no decoder); starting other
  programs; previews of broken pictures; any change to what is offered or ticked, to the cleanup
  or to the database.

## Design
- **Ids.** Every problem file that still exists gets an `id` for the window. A new field
  `removable` says whether it has a tick box, so an id alone no longer means "can be moved".
  `check_broken` still decides by itself what may be moved.
- **Play only where it makes sense.** No Play button for empty files, files without sound, WMA,
  and online-only files, because playing those would download them.
- **Partial songs.** Junk before the music can keep the player from starting (one real file begins
  with 3 MB of zeros). For these files the window gets only the music that the check of spec 014
  found, put together in memory. The file itself is only read.
- **Player.** The same player bar as for duplicates. If the length is unknown, it uses the length
  that the player reports. A file that cannot be played shows the existing message.
- **MP2.** The window cannot play it, so it gets a converted copy in memory, also under Duplicates.
- **Show in folder.** The existing command, which uses the one Explorer window.
- **List.** The second list shows at most 200 files now. It shows all of them, like the first.

## Acceptance criteria
1. A partial song with junk in front, behind or in between plays, from its first second of music.
2. The position bar shows the length of the music that is left, and can be moved.
3. Empty files, files without sound, WMA and online-only files have no Play button.
4. Every problem file that still exists has "Show in folder"; a missing one gives a clear message.
5. Files that are not removable have no tick box, and sending their id to `check_broken` moves nothing.
6. Playing and showing change no file, and a file can be moved while it is in the player.
7. In the real window, with generated files: play, seek, pause, show in folder, move.

## Tasks
- [x] Audio: return the music found in a broken file; tests
- [x] Desktop backend: ids, `removable`, `playable`, serving partial songs; tests
- [x] Window: buttons in both lists, player without a known length
- [x] Run the checks, try the real window, build the installer

## Open questions
1. WMA: only "Show in folder", then double-click it there to play it? Default: yes.
