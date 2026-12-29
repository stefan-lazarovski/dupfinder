# 011: More music formats
Status: done

## Goal
Find duplicates among FLAC, M4A, OGG and WAV files too, and across formats, such as a FLAC and an
MP3 of the same song.

## In scope / Out of scope
- In: FLAC, M4A (AAC and Apple Lossless), OGG Vorbis and WAV at every match level.
- In, exact copies only: Opus and WMA, because the decoding library cannot open them.
- Out: copy-protected files, video files, converting files, and editing tags.

## Design
- All formats belong to the Music scan and are compared with each other. Fingerprints, melodies,
  names and groups work on decoded sound, so they stay as they are.
- **Same audio, formats that lose sound (M4A with AAC, OGG):** a hash of the compressed sound
  without the tags, as for MP3. It only matches within one format.
- **Same audio, formats that keep everything (FLAC, WAV, Apple Lossless):** a hash of the exact
  decoded sound, with its sample rate, channels and depth. So a WAV and the FLAC made from it are
  Same audio. A damaged or cut off file gets no such hash.
- An MP3 and a FLAC of the same song are never more than Likely, so nothing is preselected.
- Suggested to keep: the format that keeps everything, then the higher bitrate. Between MP3, AAC
  and OGG, bitrates are not fully comparable, so the reason only says "higher bitrate" within one
  format. Among Same audio, the file with better tags is kept, then the smaller one.
- An MP3 turned into a FLAC sounds no better. This cannot be detected here, so the app shows the
  format of every file and leaves the choice to the user.
- MP3 hashes, fingerprints and the undo log are kept. The database only changes if needed.
- Dependencies: more features of `symphonia` (the decoder in use), nothing new in the app. Only for
  tests: `flacenc` and `vorbis_rs`. M4A test files come from the encoder built into Windows.

## Acceptance criteria
- [x] Generated songs, unseen seeds: at least 98% of copies in another format are Likely, and
      copies with other tags in the same format are Same audio.
- [x] A WAV and its FLAC are Same audio. One changed sample, or other depth or rate, is not.
- [x] No pair is stronger than its label. All MP3 results stay as they were.
- [x] Damaged, protected and wrongly named files are reported and stop nothing.
- [x] Scanning changes no file. Cleanup, restore and playing work for each format.
- [x] After the update, unchanged MP3 files are not read again.
- [x] All CLAUDE.md checks pass, and there is a new installer.

## Tasks
- [x] 1. Test set: the generated songs also as FLAC, WAV, OGG and M4A, with labels
- [x] 2. Reading and hashing each format in `crates/audio`
- [x] 3. Fingerprints and melodies from every format, limits checked on the test set
- [x] 4. Scan, problems, and keep rules by format
- [x] 5. Command line and app: format shown, player, wording
- [x] 6. Full checks, trial on a copy of real music if the user names a folder, installer

## Open questions
1. Preselect the extra copy when a WAV and a FLAC hold exactly the same sound? Default: yes.
2. May I add the two encoders, used only for tests? Default: yes.
3. Is there a folder with FLAC, M4A or OGG files to test a copy of? Default: generated songs only.
