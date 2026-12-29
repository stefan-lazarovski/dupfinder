# Duplicate Finder (working title)

Desktop app that finds duplicate files by content. MP3 first, images later.
Windows is the primary platform; Linux comes later, so keep the core portable.

Main use case: a large, messy MP3 collection where the same song exists under
different filenames, tags and bitrates.

## Workflow: plan → approve → execute

1. **Plan.** Write `specs/NNN-short-name.md` from the template below. One page at most.
   Read only the code you need. Put open questions in the spec, each with a default.
2. **Approve.** Stop and wait. Write no code until the user approves in chat.
   Then set `Status: approved`. Unanswered questions take their default.
3. **Execute.** Work through the tasks in order and tick them off. Run the checks.
   Show the result against each acceptance criterion, then set `Status: done`.

Rules:
- One active spec at a time. Do not start the next one unasked.
- If the spec turns out wrong or needs more scope, stop, propose the change, wait.
- No spec needed for typos, small bug fixes or changes under about 30 lines that
  don't touch matching, cleanup or the database schema.
- Save tokens: don't reread `done` specs, don't restate the spec in chat, and don't
  create extra planning documents.

### Spec template

```markdown
# NNN: Title
Status: draft | approved | done
## Goal              (1-3 sentences)
## In scope / Out of scope
## Design            (only decisions that matter)
## Acceptance criteria   (each one checkable)
## Tasks             (checkboxes, 3-8)
## Open questions    (each with a default)
```

## Safety rules (never break these)

1. Scanning never changes user files.
2. Only the `cleanup` module may move or modify user files.
3. Files go to quarantine first. Emptying quarantine is a separate user action.
4. Every group keeps at least one file. Protected folders are never touched.
5. Recheck each file just before moving it. If it changed since the scan, skip it.
6. Write the undo log entry before the move, so a crash can be recovered.
7. When unsure, report a weaker match. Missing a duplicate beats losing a unique song.
8. Everything works offline. No accounts, no telemetry.
9. Tests use generated files or temp copies, never the user's real collection.

## Match levels

| Level | Evidence | Preselect for removal |
|---|---|---|
| Identical | Same file hash | Yes |
| Same audio | Same MP3 audio data, tags ignored | Yes |
| Likely | Strong fingerprint match across the full song | No |
| Possible | Partial match, or a remix/live/edit clue | Never |

Tags, filename and duration are supporting evidence only. Every match stores its reason.
Matching thresholds come from the test set, not guesses.

## Stack

Rust, Tauri 2 + Svelte + TypeScript, SQLite (`rusqlite`), `symphonia` (decoding),
`rusty-chromaprint` (fingerprints), `lofty` (tags), `blake3` (hashes), `rayon` (parallelism).
Later: `image_hasher`. Ask before adding any other significant dependency.

## Layout

Create folders when a spec needs them, not before.

```
crates/core/       scan, match, group, recommend, cleanup, database
crates/audio/      MP3 features, comparison, quality
crates/platform/   Windows/Linux differences
crates/cli/        command-line app
apps/desktop/      Tauri app; displays results, holds no matching logic
xtask/             developer tasks, such as generating the test set
specs/             one file per piece of work
```

## Code guidelines

- No `unwrap()` or `expect()` outside tests. One bad file is reported, never fatal.
- Use `Path`/`PathBuf` for paths. Never assume UTF-8 or a 260-character limit.
- Never compare every pair of files. Narrow to candidates first.
- Long operations support progress and cancellation.
- New matching or cleanup behaviour needs a test.

## Checks (must pass before a spec is done)

```
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
npm run check --prefix apps/desktop
```

## Milestones

- [x] 1. Test set
- [x] 2. Read-only scanner: Identical and Same audio
- [x] 3. Fingerprint matching: Likely and Possible
- [x] 4. Cleanup: quarantine, restore, undo log
- [x] 5. Desktop app and Windows installer (completes the MVP)

Not in the MVP: images, other audio formats, tag editing, online lookup, automatic cleanup.
