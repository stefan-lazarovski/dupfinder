//! Lists the music files or pictures below the chosen folders.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use dupfinder_platform::is_online_only;

use crate::{Error, Kind, Problem, ProblemKind, Progress};

/// Quarantined files are kept in a folder with this name, inside the scanned folder.
pub const QUARANTINE: &str = ".dupfinder-quarantine";

#[derive(Default)]
pub struct Found {
    /// The scanned folders, without any that lie inside another one.
    pub roots: Vec<PathBuf>,
    pub files: Vec<PathBuf>,
    pub problems: Vec<Problem>,
}

/// Resolves the folders and drops any that lie inside another one.
fn resolve_roots(roots: &[PathBuf]) -> Result<Vec<PathBuf>, Error> {
    let mut resolved = Vec::new();
    for root in roots {
        let failed = |e| Error::Folder(root.clone(), e);
        // Also gives one spelling per folder, and lifts the 260-character limit on Windows.
        let path = fs::canonicalize(root).map_err(failed)?;
        fs::read_dir(&path).map_err(failed)?;
        if path.components().any(|part| part.as_os_str() == QUARANTINE) {
            return Err(failed(std::io::Error::other(
                "this is the quarantine folder",
            )));
        }
        resolved.push(path);
    }
    // Parents sort before their children.
    resolved.sort();
    let mut kept: Vec<PathBuf> = Vec::new();
    for path in resolved {
        if !kept.iter().any(|parent| path.starts_with(parent)) {
            kept.push(path);
        }
    }
    Ok(kept)
}

/// Returns early, with a partial list, when cancelled.
pub fn discover(
    roots: &[PathBuf],
    wanted: Kind,
    cancel: &AtomicBool,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<Found, Error> {
    let mut folders = resolve_roots(roots)?;
    let mut found = Found {
        roots: folders.clone(),
        ..Found::default()
    };
    while let Some(folder) = folders.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if let Err(e) = read_folder(&folder, wanted, &mut folders, &mut found) {
            let problem = Problem::new(folder, ProblemKind::Unreadable, e);
            found.problems.push(problem);
        }
        progress(Progress::Finding {
            files: found.files.len(),
        });
    }
    found.files.sort();
    Ok(found)
}

fn read_folder(
    folder: &Path,
    wanted: Kind,
    folders: &mut Vec<PathBuf>,
    found: &mut Found,
) -> std::io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            // Deleted and quarantined files are not part of the collection.
            let name = entry.file_name();
            if !name.eq_ignore_ascii_case("$RECYCLE.BIN") && name != QUARANTINE {
                folders.push(path);
            }
        } else if kind.is_file() && has_kind(&path, wanted) {
            match entry.metadata() {
                Ok(metadata) if is_online_only(&metadata) => found.problems.push(Problem::new(
                    path,
                    ProblemKind::OnlineOnly,
                    "only stored online, so it was not read",
                )),
                Ok(_) => found.files.push(path),
                Err(e) => {
                    let problem = Problem::new(path, ProblemKind::Unreadable, e);
                    found.problems.push(problem);
                }
            }
        }
        // Links and junctions are neither, so they are not followed.
    }
    Ok(())
}

fn has_kind(path: &Path, kind: Kind) -> bool {
    let extensions: &[&str] = match kind {
        Kind::Music => &[
            "mp3", "flac", "m4a", "m4p", "ogg", "oga", "wav", "opus", "wma",
        ],
        Kind::Pictures => &[
            "jpg", "jpeg", "jpe", "jfif", "png", "gif", "webp", "bmp", "tif", "tiff", "heic",
            "heif",
        ],
    };
    path.extension()
        .is_some_and(|extension| extensions.iter().any(|e| extension.eq_ignore_ascii_case(e)))
}
