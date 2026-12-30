# Dupfinder

Finds duplicate songs, even with other names, tags, formats or bitrates, and duplicate
pictures. Runs on Windows, without an account, and works offline.

Music can be MP3, FLAC, M4A, OGG or WAV. For Opus and WMA files, only exact copies are found.

| Match | Meaning | Ticked for removal |
|---|---|---|
| Identical | Same file contents | Yes |
| Same audio | Same sound data, other tags | Yes |
| Likely | The whole song sounds the same | No |
| Possible | Partly the same, or a remix, live version or edit | Never |

You can tick Likely and Possible matches yourself. Listen first: a Possible match can be a
different version that you want to keep.

"Keep both" takes a Possible pair off the list, also in later scans. It is listed under
"Kept both", where "Compare again" brings it back. This never changes the files.

Scanning never changes your files. Cleaning up moves files to a folder called
`.dupfinder-quarantine`, inside the folder you scanned. You can restore them until you
delete them, and at least one copy of each song always stays.

Problems lists files that are no usable songs. Empty files and files without any sound can be
moved to quarantine from there. If part of a song is left, the file is not ticked, so listen
first. Files that cannot be judged, such as WMA, are never offered.

Scan results and the undo log are in `%LOCALAPPDATA%\dupfinder-data`. Uninstalling
keeps them, so files in quarantine can still be restored.

## Build

Needs Rust, Node.js and the Visual Studio C++ build tools. In `apps/desktop`:

```
npm install
npm run tauri dev       # run the app
npm run tauri build     # make the installer, in target/release/bundle/nsis
```

`cargo run -p dupfinder-cli` shows the command-line version, which uses the same data.
How the project is developed is described in [CLAUDE.md](CLAUDE.md).
