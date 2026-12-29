# 001: Test set
Status: done

## Goal
One command generates a labelled MP3 collection covering every match level, plus cases that
must not match. Milestones 2 and 3 are tested against it, and thresholds are tuned on it.

## In scope / Out of scope
- In: Cargo workspace, `xtask`, song synthesis, MP3 encoding, tagging, manifest, tests.
- Out: scanning, matching, fingerprints, database, any real music.

## Design
- `cargo xtask testset [--out DIR] [--seed N]`. Default output is `target/testset/`.
  It refuses a non-empty folder unless that folder holds a manifest from an earlier run.
- Songs are synthesised from a seed: chords, melody, bass and drums, 60-90 s each, 12 base songs.
  Different seeds give different songs, so thresholds can be checked on songs not used for tuning.
- MP3s are encoded in-process with LAME. ffmpeg is not needed.
- `manifest.json` lists each file (path, song, variant) and each labelled pair (expected level,
  reason). Files from different songs are `none` unless a pair says otherwise.

| Expected | Cases |
|---|---|
| Identical | Byte copy under another name and folder |
| Same audio | Tags changed, removed or added (ID3v1, ID3v2, APE), large cover art |
| Likely | Other bitrates (320/192/128/64, VBR), 48 kHz, mono, volume change, short added silence, re-encode of an MP3 |
| Possible | Radio edit, extended intro, live-like (noise, reverb, slight tempo change), remix (same melody, new drums and tempo) |
| None | Different songs with the same tags and duration; same chords with another melody; same drums only |
| Bad files | Empty, truncated, random bytes named `.mp3`, wrong extension, damaged frame |

- Some paths use non-ASCII names, and some exceed 260 characters.
- Limit: synthetic songs are simpler than real music. Thresholds tuned here are provisional until
  checked on real recordings in milestone 3.

## Acceptance criteria
- [x] The command creates the set and manifest on Windows with no external programs installed.
- [x] The same seed gives byte-identical files on the same machine; another seed gives different songs.
- [x] Every table row has at least one file or pair, and every manifest path exists.
- [x] Tests confirm that Identical pairs share a file hash, and Same audio pairs have equal MP3
      audio data but different file hashes.
- [x] All files outside "Bad files" decode fully with `symphonia`.
- [x] A non-empty folder without a manifest is refused and left unchanged.
- [x] All checks in CLAUDE.md pass.

## Tasks
- [x] Workspace, `xtask` crate, `cargo xtask` alias, `.gitignore`
- [x] Seeded song synthesis and audio variants
- [x] MP3 encoding
- [x] Tag variants, bad files, unusual paths
- [x] Manifest and safe output folder handling
- [x] Tests for the acceptance criteria

## Open questions
1. Add `mp3lame-encoder` (bundles LAME, LGPL, needs a C compiler to build)? It would be used
   only by `xtask`, never shipped in the app. Default: yes.
2. Add `serde` and `serde_json` for the manifest? Default: yes.
3. Run `git init` in the project? It is not a repository yet. Default: yes, with no commits
   until you ask.
4. Should a remix be Possible or None? Default: Possible is the highest allowed level, and
   missing it is not a failure.
