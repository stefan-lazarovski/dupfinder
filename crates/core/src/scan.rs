//! Runs a scan: find files, hash new and changed ones, then group them.

use std::fs::{self, File, Metadata};
use std::io::{self, Read, Seek};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::UNIX_EPOCH;

use dupfinder_audio::{AudioError, audio_hash};
use rayon::prelude::*;

use crate::database::{Entry, Stamp};
use crate::discover::discover;
use crate::group::{self, Group, HashedFile, PhysicalFile};
use crate::{Database, Error, Problem, ProblemKind};

/// More readers than this slow hard disks down without helping SSDs much.
const MAX_THREADS: usize = 8;
/// Hashes are saved in batches, so an interrupted scan loses little work.
const BATCH: usize = 100;

pub struct Options {
    pub folders: Vec<PathBuf>,
    /// Read every file again instead of trusting its size and modified time.
    pub rehash: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum Progress {
    Finding { files: usize },
    Hashing { done: usize, total: usize },
}

#[derive(Debug)]
pub struct Report {
    /// MP3 files found, without the ones that are only online.
    pub files: usize,
    /// How many of them were read. The rest had stored hashes.
    pub files_read: usize,
    pub groups: Vec<Group>,
    /// Files with several names (hard links) and no real duplicate.
    pub hard_links: Vec<PhysicalFile>,
    pub problems: Vec<Problem>,
}

#[derive(Debug)]
pub enum Outcome {
    Completed(Report),
    /// Hashes finished so far are kept for the next scan.
    Cancelled,
}

struct Checked {
    path: PathBuf,
    entry: Entry,
    is_new: bool,
}

/// Scans the folders without changing anything in them.
pub fn scan(
    database: &mut Database,
    options: &Options,
    cancel: &AtomicBool,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<Outcome, Error> {
    let found = discover(&options.folders, cancel, progress)?;
    let mut problems = found.problems;
    let known = database.entries()?;
    let threads = std::thread::available_parallelism().map_or(4, usize::from);
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads.min(MAX_THREADS))
        .build()
        .map_err(Error::Threads)?;

    let mut files_read = 0;
    let total = found.files.len();
    let done = AtomicUsize::new(0);
    // Set if the database fails, so the workers do not carry on for nothing.
    let stop = AtomicBool::new(false);
    let (sender, receiver) = mpsc::channel();

    let check_all = || {
        found
            .files
            .par_iter()
            .for_each_with(sender, |sender, path| {
                if cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
                    return;
                }
                let stored = known.get(path).filter(|_| !options.rehash);
                // Sending only fails after a database error, which is reported below.
                let _ = sender.send(check(path, stored));
                let done = done.fetch_add(1, Ordering::Relaxed) + 1;
                progress(Progress::Hashing { done, total });
            });
    };
    let receive_all = || -> Result<Vec<HashedFile>, Error> {
        let mut hashed = Vec::new();
        let mut unsaved = Vec::new();
        for result in receiver {
            match result {
                Ok(checked) => {
                    if checked.is_new {
                        unsaved.push((checked.path.clone(), checked.entry.clone()));
                    }
                    if unsaved.len() >= BATCH {
                        database.save_entries(&unsaved)?;
                        unsaved.clear();
                    }
                    files_read += usize::from(checked.is_new);
                    match checked.entry.audio {
                        Ok(audio_hash) => hashed.push(HashedFile {
                            path: checked.path,
                            size: checked.entry.stamp.size,
                            file_hash: checked.entry.file_hash,
                            audio_hash,
                        }),
                        Err(reason) => {
                            let kind = ProblemKind::Invalid;
                            problems.push(Problem::new(checked.path, kind, reason));
                        }
                    }
                }
                Err(problem) => problems.push(problem),
            }
        }
        database.save_entries(&unsaved)?;
        Ok(hashed)
    };

    let hashed = std::thread::scope(|scope| {
        scope.spawn(|| pool.install(check_all));
        let hashed = receive_all();
        stop.store(true, Ordering::Relaxed);
        hashed
    })?;
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::Cancelled);
    }

    let grouped = group::group(hashed);
    problems.extend(grouped.problems);
    problems.sort_by(|a, b| (a.kind, &a.path).cmp(&(b.kind, &b.path)));
    let report = Report {
        files: total,
        files_read,
        groups: grouped.groups,
        hard_links: grouped.hard_links,
        problems,
    };
    database.save_report(&report)?;
    Ok(Outcome::Completed(report))
}

/// Gets a file's hashes, reading it only if needed.
fn check(path: &Path, stored: Option<&Entry>) -> Result<Checked, Problem> {
    let unreadable = |e: io::Error| Problem::new(path, ProblemKind::Unreadable, e);
    let checked = |entry, is_new| Checked {
        path: path.to_owned(),
        entry,
        is_new,
    };
    let before = stamp(&fs::metadata(path).map_err(unreadable)?).map_err(unreadable)?;
    if before.size == 0 {
        return Err(Problem::new(path, ProblemKind::Empty, "the file is empty"));
    }
    if let Some(entry) = stored.filter(|entry| entry.stamp == before) {
        return Ok(checked(entry.clone(), false));
    }

    let mut file = File::open(path).map_err(unreadable)?;
    let file_hash = hash_contents(&mut file).map_err(unreadable)?;
    // A decoder bug triggered by one odd file must not end the scan.
    let audio = match catch_unwind(AssertUnwindSafe(|| audio_hash(&file))) {
        Ok(Ok(hash)) => Ok(hash),
        Ok(Err(AudioError::Io(e))) => return Err(unreadable(e)),
        Ok(Err(e @ AudioError::Invalid(_))) => Err(e.to_string()),
        Err(_) => Err("the MP3 reader failed on this file".to_owned()),
    };
    let after = file
        .metadata()
        .and_then(|m| stamp(&m))
        .map_err(unreadable)?;
    if after != before {
        let detail = "the file changed while it was being read";
        return Err(Problem::new(path, ProblemKind::Changed, detail));
    }
    let entry = Entry {
        stamp: before,
        file_hash,
        audio,
    };
    Ok(checked(entry, true))
}

fn stamp(metadata: &Metadata) -> io::Result<Stamp> {
    let modified = metadata.modified()?;
    // Dates before 1970 are odd but harmless.
    let nanos = match modified.duration_since(UNIX_EPOCH) {
        Ok(after) => after.as_nanos() as i64,
        Err(before) => -(before.duration().as_nanos() as i64),
    };
    Ok(Stamp {
        size: metadata.len(),
        modified_ns: nanos,
    })
}

fn hash_contents(file: &mut File) -> io::Result<group::Hash> {
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0; 256 * 1024];
    file.rewind()?;
    loop {
        match file.read(&mut buffer)? {
            0 => return Ok(hasher.finalize().into()),
            read => hasher.update(&buffer[..read]),
        };
    }
}
