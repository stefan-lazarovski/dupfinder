//! Runs a scan: find files, hash and fingerprint new and changed ones, then group them.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Seek};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::UNIX_EPOCH;

use dupfinder_audio::{AudioError, audio_hash, fingerprint};
use rayon::ThreadPool;
use rayon::prelude::*;

use crate::database::{Entry, Fingerprint, Stamp};
use crate::discover::discover;
use crate::group::{self, AudioSet, Group, Hash, HashedFile, PhysicalFile, SoundMatch};
use crate::matching::{Match, find_matches};
use crate::{Database, Error, Problem, ProblemKind, clues};

/// More readers than this slow hard disks down without helping SSDs much.
const MAX_THREADS: usize = 8;
/// Results are saved in batches, so an interrupted scan loses little work.
const BATCH: usize = 100;

pub struct Options {
    pub folders: Vec<PathBuf>,
    /// Read every file again instead of trusting its size and modified time.
    pub rehash: bool,
    /// Skip fingerprints, and with them Likely and Possible matches.
    pub fast: bool,
}

#[derive(Clone, Copy, Debug)]
pub enum Progress {
    Finding { files: usize },
    Hashing { done: usize, total: usize },
    Fingerprinting { done: usize, total: usize },
    Comparing { done: usize, total: usize },
}

#[derive(Debug)]
pub struct Report {
    /// The scanned folders, without any that lie inside another one.
    pub folders: Vec<PathBuf>,
    /// MP3 files found, without the ones that are only online.
    pub files: usize,
    /// How many of them were read. The rest had stored hashes.
    pub files_read: usize,
    /// How many songs were decoded. The rest had stored fingerprints.
    pub songs_decoded: usize,
    pub groups: Vec<Group>,
    /// Pairs that may be versions of the same song.
    pub possible: Vec<SoundMatch>,
    /// Files with several names (hard links) and no duplicate.
    pub hard_links: Vec<PhysicalFile>,
    pub problems: Vec<Problem>,
}

#[derive(Debug)]
pub enum Outcome {
    Completed(Report),
    /// Hashes and fingerprints finished so far are kept for the next scan.
    Cancelled,
}

struct Scan<'a> {
    pool: ThreadPool,
    cancel: &'a AtomicBool,
    progress: &'a (dyn Fn(Progress) + Sync),
}

/// Scans the folders without changing anything in them.
pub fn scan(
    database: &mut Database,
    options: &Options,
    cancel: &AtomicBool,
    progress: &(dyn Fn(Progress) + Sync),
) -> Result<Outcome, Error> {
    let threads = std::thread::available_parallelism().map_or(4, usize::from);
    let scan = Scan {
        pool: rayon::ThreadPoolBuilder::new()
            .num_threads(threads.min(MAX_THREADS))
            .build()
            .map_err(Error::Threads)?,
        cancel,
        progress,
    };
    let found = discover(&options.folders, cancel, progress)?;
    let mut problems = found.problems;
    let (entries, files_read) =
        scan.hash_files(database, &found.files, options.rehash, &mut problems)?;

    let hashed = entries.iter().filter_map(|(path, entry)| {
        let audio_hash = *entry.audio.as_ref().ok()?;
        Some(HashedFile {
            path: path.clone(),
            size: entry.stamp.size,
            file_hash: entry.file_hash,
            audio_hash,
        })
    });
    let sets = group::audio_sets(hashed.collect(), &mut problems);
    let mut songs_decoded = 0;
    let mut clues = vec![BTreeSet::new(); sets.len()];
    let mut matches = Vec::new();
    if !options.fast {
        let songs = scan.fingerprint_songs(database, &sets, &entries, &mut problems)?;
        songs_decoded = songs.decoded;
        matches = scan.compare_songs(&sets, &songs.fingerprints);
        clues = version_clues(&sets, &songs.titles);
    }
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::Cancelled);
    }

    let grouped = group::group(sets, &clues, &matches);
    problems.sort_by(|a, b| (a.kind, &a.path).cmp(&(b.kind, &b.path)));
    let report = Report {
        folders: found.roots,
        files: found.files.len(),
        files_read,
        songs_decoded,
        groups: grouped.groups,
        possible: grouped.possible,
        hard_links: grouped.hard_links,
        problems,
    };
    database.save_report(&report)?;
    Ok(Outcome::Completed(report))
}

/// What the fingerprinting stage finds out about one audio set.
#[derive(Default)]
struct SongResult {
    titles: Vec<(PathBuf, String)>,
    fingerprint: Option<(Hash, Fingerprint)>,
    problems: Vec<Problem>,
}

struct Songs {
    fingerprints: HashMap<Hash, Fingerprint>,
    titles: HashMap<PathBuf, String>,
    decoded: usize,
}

impl Scan<'_> {
    /// Works on all items in parallel, and handles the results on this thread, one by one.
    /// Stops early when cancelled or when handling fails.
    fn run<T: Sync, R: Send>(
        &self,
        items: &[T],
        step: fn(usize, usize) -> Progress,
        work: impl Fn(&T) -> R + Sync,
        mut handle: impl FnMut(R) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let done = AtomicUsize::new(0);
        let stop = AtomicBool::new(false);
        let (sender, receiver) = mpsc::channel();
        let work_all = || {
            items.par_iter().for_each_with(sender, |sender, item| {
                if self.cancel.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) {
                    return;
                }
                // Sending only fails after an error in `handle`, which is returned below.
                let _ = sender.send(work(item));
                let done = done.fetch_add(1, Ordering::Relaxed) + 1;
                (self.progress)(step(done, items.len()));
            });
        };
        std::thread::scope(|scope| {
            scope.spawn(|| self.pool.install(work_all));
            let result = receiver.into_iter().try_for_each(&mut handle);
            stop.store(true, Ordering::Relaxed);
            result
        })
    }

    /// Returns the hashes of all readable files, and how many files had to be read.
    fn hash_files(
        &self,
        database: &mut Database,
        files: &[PathBuf],
        rehash: bool,
        problems: &mut Vec<Problem>,
    ) -> Result<(HashMap<PathBuf, Entry>, usize), Error> {
        let known = database.entries()?;
        let mut entries = HashMap::new();
        let mut unsaved = Vec::new();
        let mut files_read = 0;
        self.run(
            files,
            |done, total| Progress::Hashing { done, total },
            |path| check(path, known.get(path).filter(|_| !rehash)),
            |result| {
                let checked = match result {
                    Ok(checked) => checked,
                    Err(problem) => {
                        problems.push(problem);
                        return Ok(());
                    }
                };
                if checked.is_new {
                    files_read += 1;
                    unsaved.push((checked.path.clone(), checked.entry.clone()));
                    if unsaved.len() >= BATCH {
                        database.save_entries(&unsaved)?;
                        unsaved.clear();
                    }
                }
                if let Err(reason) = &checked.entry.audio {
                    problems.push(Problem::new(&checked.path, ProblemKind::Invalid, reason));
                }
                entries.insert(checked.path, checked.entry);
                Ok(())
            },
        )?;
        database.save_entries(&unsaved)?;
        Ok((entries, files_read))
    }

    /// Gets a fingerprint for every set, and a title for every file.
    fn fingerprint_songs(
        &self,
        database: &mut Database,
        sets: &[AudioSet],
        entries: &HashMap<PathBuf, Entry>,
        problems: &mut Vec<Problem>,
    ) -> Result<Songs, Error> {
        let wanted: HashSet<Hash> = sets.iter().map(|set| set.audio_hash).collect();
        let stored = database.fingerprints(&wanted)?;
        let known_title = |file: &PhysicalFile| entries.get(&file.path)?.title.clone();
        let mut songs = Songs {
            titles: sets
                .iter()
                .flat_map(AudioSet::files)
                .filter_map(|file| Some((file.path.clone(), known_title(file)?)))
                .collect(),
            fingerprints: HashMap::new(),
            decoded: 0,
        };
        let missing: Vec<&AudioSet> = sets
            .iter()
            .filter(|set| {
                !stored.contains_key(&set.audio_hash)
                    || set.files().any(|file| known_title(file).is_none())
            })
            .collect();

        let (mut unsaved_titles, mut unsaved_prints) = (Vec::new(), Vec::new());
        self.run(
            &missing,
            |done, total| Progress::Fingerprinting { done, total },
            |set| listen(set, entries, !stored.contains_key(&set.audio_hash)),
            |result| {
                problems.extend(result.problems);
                songs.titles.extend(result.titles.iter().cloned());
                unsaved_titles.extend(result.titles);
                if let Some((hash, fingerprint)) = result.fingerprint {
                    songs.decoded += 1;
                    unsaved_prints.push((hash, fingerprint.clone()));
                    songs.fingerprints.insert(hash, fingerprint);
                }
                if unsaved_titles.len() + unsaved_prints.len() >= BATCH {
                    database.save_titles(&unsaved_titles)?;
                    database.save_fingerprints(&unsaved_prints)?;
                    unsaved_titles.clear();
                    unsaved_prints.clear();
                }
                Ok(())
            },
        )?;
        database.save_titles(&unsaved_titles)?;
        database.save_fingerprints(&unsaved_prints)?;
        songs.fingerprints.extend(stored);

        for set in sets {
            if let Some(Err(reason)) = songs.fingerprints.get(&set.audio_hash) {
                let detail = format!("{reason}, so only exact copies were searched");
                let path = &set.first().path;
                problems.push(Problem::new(path, ProblemKind::Undecodable, detail));
            }
        }
        Ok(songs)
    }

    /// Returns matches between positions in `sets`.
    fn compare_songs(
        &self,
        sets: &[AudioSet],
        fingerprints: &HashMap<Hash, Fingerprint>,
    ) -> Vec<Match> {
        let mut positions = Vec::new();
        let mut items: Vec<&[u32]> = Vec::new();
        for (position, set) in sets.iter().enumerate() {
            if let Some(Ok(fingerprint)) = fingerprints.get(&set.audio_hash) {
                positions.push(position);
                items.push(fingerprint);
            }
        }
        let done = AtomicUsize::new(0);
        let total = items.len();
        let song_done = || {
            let done = done.fetch_add(1, Ordering::Relaxed) + 1;
            (self.progress)(Progress::Comparing { done, total });
        };
        let mut matches = self
            .pool
            .install(|| find_matches(&items, self.cancel, &song_done));
        for found in &mut matches {
            found.a = positions[found.a];
            found.b = positions[found.b];
        }
        matches
    }
}

/// Collects the version clues in all names and titles of each set.
fn version_clues(
    sets: &[AudioSet],
    titles: &HashMap<PathBuf, String>,
) -> Vec<BTreeSet<&'static str>> {
    let clues_of = |set: &AudioSet| {
        let mut found = BTreeSet::new();
        for file in set.files() {
            for path in std::iter::once(&file.path).chain(&file.other_names) {
                let name = path.file_stem().unwrap_or_default().to_string_lossy();
                found.extend(clues::find(&name));
            }
            if let Some(title) = titles.get(&file.path) {
                found.extend(clues::find(title));
            }
        }
        found
    };
    sets.iter().map(clues_of).collect()
}

/// Reads the missing titles in a set, and calculates its fingerprint if needed.
fn listen(set: &AudioSet, entries: &HashMap<PathBuf, Entry>, decode: bool) -> SongResult {
    let mut result = SongResult::default();
    let first = &set.first().path;
    for file in set.files() {
        let path = &file.path;
        let Some(entry) = entries.get(path) else {
            continue;
        };
        let decode = decode && path == first;
        if entry.title.is_some() && !decode {
            continue;
        }
        let read = || -> io::Result<_> {
            let open = File::open(path)?;
            let title = clues::read_title(&open);
            let print = decode.then(|| catch_unwind(AssertUnwindSafe(|| fingerprint(&open))));
            // The results must belong to the file that was hashed.
            Ok((title, print, stamp(&open.metadata()?)? == entry.stamp))
        };
        let (title, print) = match read() {
            Ok((title, print, true)) => (title, print),
            Ok((_, _, false)) => {
                let detail = "the file changed during the scan";
                let problem = Problem::new(path, ProblemKind::Changed, detail);
                result.problems.push(problem);
                continue;
            }
            Err(e) => {
                let problem = Problem::new(path, ProblemKind::Unreadable, e);
                result.problems.push(problem);
                continue;
            }
        };
        result.titles.push((path.clone(), title));
        let fingerprint = match print {
            None => continue,
            Some(Ok(Ok(items))) => Ok(items),
            Some(Ok(Err(AudioError::Io(e)))) => {
                let problem = Problem::new(path, ProblemKind::Unreadable, e);
                result.problems.push(problem);
                continue;
            }
            Some(Ok(Err(e @ AudioError::Invalid(_)))) => Err(e.to_string()),
            Some(Err(_)) => Err("the MP3 decoder failed on this file".to_owned()),
        };
        result.fingerprint = Some((set.audio_hash, fingerprint));
    }
    result
}

struct Checked {
    path: PathBuf,
    entry: Entry,
    is_new: bool,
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

    let file = File::open(path).map_err(unreadable)?;
    let file_hash = hash_contents(&file).map_err(unreadable)?;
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
        title: None,
    };
    Ok(checked(entry, true))
}

pub(crate) fn stamp(metadata: &Metadata) -> io::Result<Stamp> {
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

pub(crate) fn hash_contents(mut file: &File) -> io::Result<group::Hash> {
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
