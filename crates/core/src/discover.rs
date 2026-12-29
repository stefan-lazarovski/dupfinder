//! Lists the MP3 files below the chosen folders.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use dupfinder_platform::is_online_only;

use crate::{Error, Problem, ProblemKind, Progress};

#[derive(Default)]
pub struct Found {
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
    cancel: &AtomicBool,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<Found, Error> {
    let mut found = Found::default();
    let mut folders = resolve_roots(roots)?;
    while let Some(folder) = folders.pop() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if let Err(e) = read_folder(&folder, &mut folders, &mut found) {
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
    folders: &mut Vec<PathBuf>,
    found: &mut Found,
) -> std::io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let path = entry.path();
        let kind = entry.file_type()?;
        if kind.is_dir() {
            // Deleted files are not part of anyone's collection.
            if !entry.file_name().eq_ignore_ascii_case("$RECYCLE.BIN") {
                folders.push(path);
            }
        } else if kind.is_file() && is_mp3(&path) {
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

fn is_mp3(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("mp3"))
}
