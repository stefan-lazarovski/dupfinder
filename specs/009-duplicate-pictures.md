# 009: Duplicate pictures (Identical and Same picture)
Status: done

## Goal
Find exact duplicates of pictures, and copies where only details such as the caption or date were
changed. Reuses the scan, the groups, the cleanup and the app that exist for music.

## In scope / Out of scope
- In: JPEG and PNG for both levels. GIF, WebP, BMP, TIFF and HEIC for Identical only.
- Out: resized, recompressed or edited copies (a later spec, with `image_hasher` and a test set),
  RAW files, videos, and editing details.

## Design
- The user picks Music or Pictures before a scan. Each scan covers one kind, so groups never mix.
- **Same picture:** a hash of the compressed picture data, without decoding. Ignored are only the
  camera details, captions, comments and small previews. Everything that changes how the picture
  looks stays in the hash: rotation, colour profile, transparency, and data after the end of the
  picture (phones store short videos and HDR data there).
- Unknown parts of a file count as part of the picture. When unsure, there is no match (rule 7).
- Preselection as for music: Identical and Same picture, always keeping one file. Among Same
  picture, the copy with the most camera details is kept, so the date taken is not lost.
- Files that belong to a picture (`.xmp`, `.aae`, or a video with the same name) are never moved.
  A picture that has one is not preselected.
- Database version 5 stores the kind and the picture hash. Music hashes and the undo log are kept.
- The app shows small previews side by side instead of the player.
- No new dependency: the app's web view draws the previews. HEIC shows an icon if it cannot.

## Acceptance criteria
- [x] Generated pictures: every exact copy is Identical, every copy with other details is Same
      picture.
- [x] Never matched: other rotation, colour profile, or attached data, and any two different
      pictures.
- [x] Broken, empty and wrongly named files are reported and stop nothing.
- [x] Scanning changes no file. Cleanup, restore and protected folders work for pictures.
- [x] Music results, stored hashes and the undo log are unchanged after the upgrade.
- [x] 10,000 pictures (generated) are scanned again without changes in under 10 seconds.
- [x] All CLAUDE.md checks pass, and there is a new installer.

## Tasks
- [x] 1. Generated test pictures with labels
- [x] 2. `crates/image`: the picture hash for JPEG and PNG
- [x] 3. Kind of scan and database version 5
- [x] 4. Recommendation rules and files that belong to a picture
- [x] 5. Command line and app: choice of kind, previews, wording
- [x] 6. Full checks, trial on a copy of real pictures if the user names a folder, installer

## Open questions
1. Start with exact copies only, and add resized or recompressed ones next? Default: yes.
2. One choice (Music or Pictures) per scan, or both together? Default: one per scan.
3. Is there a folder of real pictures to test a temporary copy of? Default: generated ones only.
