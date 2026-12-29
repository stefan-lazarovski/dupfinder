# Dupfinder

Finds duplicate MP3 files, even with other names, tags or bitrates. Runs on Windows,
without an account, and works offline.

| Match | Meaning | Ticked for removal |
|---|---|---|
| Identical | Same file contents | Yes |
| Same audio | Same MP3 audio, other tags | Yes |
| Likely | The whole song sounds the same | No |
| Possible | Partly the same, or a remix, live version or edit | Never |

Scanning never changes your files. Cleaning up moves files to a folder called
`.dupfinder-quarantine`, inside the folder you scanned. You can restore them until you
delete them, and at least one copy of each song always stays.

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
