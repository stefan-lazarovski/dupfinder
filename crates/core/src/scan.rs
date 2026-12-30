//! Runs a scan: find files, hash and fingerprint new and changed ones, then group them.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Seek};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::UNIX_EPOCH;

use dupfinder_audio::{
    AudioError, ITEM_SECS, NoteComparison, audio_hash, compare_notes, fingerprint,
    fingerprint_and_notes, notes,
};
use dupfinder_image::LookError;
use rayon::ThreadPool;
use rayon::prelude::*;

use crate::database::{Entry, Fingerprint, Stamp, StoredLook, StoredNotes};
use crate::discover::discover;
use crate::group::{self, AudioSet, Group, Hash, HashedFile, Link, PhysicalFile, SoundMatch};
use crate::looks::{self, Shown, find_similar};
use crate::matching::{MIN_SECS, Match, find_matches, notes_match};
use crate::names::{self, Names};
use crate::{Database, Error, Kind, Level, Problem, ProblemKind, clues};

/// More readers than this slow hard disks down without helping SSDs much.
const MAX_THREADS: usize = 8;
/// Results are saved in batches, so an interrupted scan loses little work.
const BATCH: usize = 100;

pub struct Options {
    pub kind: Kind,
    pub folders: Vec<PathBuf>,
    /// Read every file again instead of trusting its size and modified time.
    pub rehash: bool,
    /// Skip decoding, and with it Likely and Possible matches.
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
    pub kind: Kind,
    /// The scanned folders, without any that lie inside another one.
    pub folders: Vec<PathBuf>,
    /// Music files or pictures found, without the ones that are only online.
    pub files: usize,
    /// How many of them were read. The rest had stored hashes.
    pub files_read: usize,
    /// How many times a song was decoded. The rest had stored fingerprints and notes.
    /// How many songs or pictures were decoded.
    pub songs_decoded: usize,
    pub groups: Vec<Group>,
    /// Pairs that may be versions of the same song.
    pub possible: Vec<SoundMatch>,
    /// Such pairs of which the user wants to keep both. See `Database::keep_both`.
    pub kept: Vec<SoundMatch>,
    /// Files with several names (hard links) and no duplicate.
    pub hard_links: Vec<PhysicalFile>,
    pub problems: Vec<Problem>,
}

impl Report {
    /// Divides the pairs into `possible` and `kept` again, after the user decided on some. Both
    /// start with the pairs that are most alike.
    /// Only for the report of the last scan.
    pub fn update_kept(&mut self, database: &Database) -> Result<(), Error> {
        let open: HashSet<(PathBuf, PathBuf)> = database.possible_pairs()?.into_iter().collect();
        let mut pairs = std::mem::take(&mut self.possible);
        pairs.append(&mut self.kept);
        // Songs with only the same melody come after recordings that match at least half.
        let alike = |found: &SoundMatch| match (self.kind, found.error) {
            (Kind::Music, None) => found.coverage / 2.0,
            _ => found.coverage,
        };
        pairs.sort_by(|x, y| {
            let order = alike(y).total_cmp(&alike(x));
            order.then_with(|| (&x.a, &x.b).cmp(&(&y.a, &y.b)))
        });
        (self.possible, self.kept) = pairs
            .into_iter()
            .partition(|found| open.contains(&(found.a.clone(), found.b.clone())));
        Ok(())
    }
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
    let found = discover(&options.folders, options.kind, cancel, progress)?;
    let mut problems = found.problems;
    let (entries, files_read) = scan.hash_files(database, &found.files, options, &mut problems)?;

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
    let mut links = Vec::new();
    let mut by_melody = Vec::new();
    if !options.fast && options.kind == Kind::Music {
        let songs = scan.fingerprint_songs(database, &sets, &entries, &mut problems)?;
        songs_decoded = songs.decoded;
        let matches = scan.compare_songs(&sets, &songs.fingerprints);
        let clues = version_clues(&sets, &songs.titles);
        let pairs = similar_names(&sets, &songs, &matches);
        let (found, decoded) =
            scan.compare_melodies(database, &sets, &entries, pairs, &mut problems)?;
        songs_decoded += decoded;
        by_melody = found;
        links = group::song_links(&clues, &matches);
    }
    if !options.fast && options.kind == Kind::Pictures {
        let (found, decoded) = scan.compare_pictures(database, &sets, &entries, &mut problems)?;
        songs_decoded = decoded;
        links = found;
    }
    if cancel.load(Ordering::Relaxed) {
        return Ok(Outcome::Cancelled);
    }

    let mut grouped = group::group(sets, links);
    grouped.possible.extend(by_melody);
    problems.sort_by(|a, b| (a.kind, &a.path).cmp(&(b.kind, &b.path)));
    let mut report = Report {
        kind: options.kind,
        folders: found.roots,
        files: found.files.len(),
        files_read,
        songs_decoded,
        groups: grouped.groups,
        possible: grouped.possible,
        kept: Vec::new(),
        hard_links: grouped.hard_links,
        problems,
    };
    database.save_report(&report)?;
    report.update_kept(database)?;
    Ok(Outcome::Completed(report))
}

/// What the fingerprinting stage finds out about one audio set.
#[derive(Default)]
struct SongResult {
    titles: Vec<(PathBuf, String)>,
    fingerprint: Option<(Hash, Fingerprint)>,
    notes: Option<StoredNotes>,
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
        options: &Options,
        problems: &mut Vec<Problem>,
    ) -> Result<(HashMap<PathBuf, Entry>, usize), Error> {
        let known = database.entries()?;
        let mut entries = HashMap::new();
        let mut unsaved = Vec::new();
        let mut files_read = 0;
        self.run(
            files,
            |done, total| Progress::Hashing { done, total },
            |path| {
                let stored = known.get(path).filter(|_| !options.rehash);
                check(path, options.kind, stored)
            },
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

        // Songs that share a file name probably need their notes later. Taking them now saves
        // decoding those songs twice.
        let file_names: Vec<Names> = sets.iter().map(|set| names_of(set, None)).collect();
        let sharing: HashSet<Hash> = names::similar(&file_names)
            .into_keys()
            .flat_map(|(a, b)| [sets[a].audio_hash, sets[b].audio_hash])
            .collect();

        let (mut unsaved_titles, mut unsaved_prints) = (Vec::new(), Vec::new());
        let mut unsaved_notes = Vec::new();
        self.run(
            &missing,
            |done, total| Progress::Fingerprinting { done, total },
            |set| {
                let decode = !stored.contains_key(&set.audio_hash);
                listen(set, entries, decode, sharing.contains(&set.audio_hash))
            },
            |result| {
                problems.extend(result.problems);
                songs.titles.extend(result.titles.iter().cloned());
                unsaved_titles.extend(result.titles);
                if let Some((hash, fingerprint)) = result.fingerprint {
                    songs.decoded += 1;
                    unsaved_prints.push((hash, fingerprint.clone()));
                    songs.fingerprints.insert(hash, fingerprint);
                    unsaved_notes.extend(result.notes.map(|notes| (hash, notes)));
                }
                if unsaved_titles.len() + unsaved_prints.len() >= BATCH {
                    database.save_titles(&unsaved_titles)?;
                    database.save_fingerprints(&unsaved_prints)?;
                    database.save_notes(&unsaved_notes)?;
                    unsaved_notes.clear();
                    unsaved_titles.clear();
                    unsaved_prints.clear();
                }
                Ok(())
            },
        )?;
        database.save_titles(&unsaved_titles)?;
        database.save_fingerprints(&unsaved_prints)?;
        database.save_notes(&unsaved_notes)?;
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

    /// Finds pictures that look alike. Also returns how many had to be decoded.
    fn compare_pictures(
        &self,
        database: &mut Database,
        sets: &[AudioSet],
        entries: &HashMap<PathBuf, Entry>,
        problems: &mut Vec<Problem>,
    ) -> Result<(Vec<Link>, usize), Error> {
        let wanted: HashSet<Hash> = sets.iter().map(|set| set.audio_hash).collect();
        let mut looks = database.looks(&wanted)?;
        // For pictures, the title of an entry is the time when it was taken.
        let mut taken: HashMap<PathBuf, String> = entries
            .iter()
            .filter_map(|(path, entry)| Some((path.clone(), entry.title.clone()?)))
            .collect();
        let missing: Vec<&AudioSet> = sets
            .iter()
            .filter(|set| {
                !looks.contains_key(&set.audio_hash)
                    || set.files().any(|file| !taken.contains_key(&file.path))
            })
            .collect();
        let known: HashSet<Hash> = looks.keys().copied().collect();
        let mut decoded = 0;
        let (mut unsaved_looks, mut unsaved_times) = (Vec::new(), Vec::new());
        self.run(
            &missing,
            |done, total| Progress::Fingerprinting { done, total },
            |set| look_at(set, entries, !known.contains(&set.audio_hash)),
            |result| {
                problems.extend(result.problems);
                taken.extend(result.taken.iter().cloned());
                unsaved_times.extend(result.taken);
                if let Some((hash, look)) = result.look {
                    decoded += 1;
                    unsaved_looks.push((hash, look.clone()));
                    looks.insert(hash, look);
                }
                if unsaved_looks.len() + unsaved_times.len() >= BATCH {
                    database.save_looks(&unsaved_looks)?;
                    database.save_titles(&unsaved_times)?;
                    unsaved_looks.clear();
                    unsaved_times.clear();
                }
                Ok(())
            },
        )?;
        database.save_looks(&unsaved_looks)?;
        database.save_titles(&unsaved_times)?;

        let mut pictures = Vec::new();
        for (position, set) in sets.iter().enumerate() {
            match looks.get(&set.audio_hash) {
                Some(Ok(Some(look))) => {
                    let times = set.files().filter_map(|file| taken.get(&file.path));
                    let times = times.map(String::as_str).filter(|time| !time.is_empty());
                    let names = set
                        .files()
                        .flat_map(|file| std::iter::once(&file.path).chain(&file.other_names));
                    pictures.push(Shown {
                        set: position,
                        look,
                        taken: times.collect(),
                        names: names.map(|path| looks::name_of(path)).collect(),
                    });
                }
                Some(Err(reason)) => {
                    let detail = format!("{reason}, so only exact copies were searched");
                    let path = &set.first().path;
                    problems.push(Problem::new(path, ProblemKind::Undecodable, detail));
                }
                _ => {}
            }
        }
        let done = AtomicUsize::new(0);
        let total = pictures.len();
        let picture_done = || {
            let done = done.fetch_add(1, Ordering::Relaxed) + 1;
            (self.progress)(Progress::Comparing { done, total });
        };
        let find = || find_similar(&pictures, self.cancel, &picture_done);
        Ok((self.pool.install(find), decoded))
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

    /// Compares the notes of songs with similar names. Returns Possible matches, and how many
    /// songs had to be decoded.
    fn compare_melodies(
        &self,
        database: &mut Database,
        sets: &[AudioSet],
        entries: &HashMap<PathBuf, Entry>,
        pairs: Vec<SimilarNames>,
        problems: &mut Vec<Problem>,
    ) -> Result<(Vec<SoundMatch>, usize), Error> {
        let wanted: BTreeSet<usize> = pairs.iter().flat_map(|pair| [pair.a, pair.b]).collect();
        let hashes = wanted.iter().map(|&set| sets[set].audio_hash).collect();
        let mut stored = database.notes(&hashes)?;
        let missing: Vec<&AudioSet> = wanted
            .iter()
            .map(|&set| &sets[set])
            .filter(|set| !stored.contains_key(&set.audio_hash))
            .collect();
        let mut decoded = 0;
        let mut unsaved = Vec::new();
        self.run(
            &missing,
            |done, total| Progress::Fingerprinting { done, total },
            |set| (set.audio_hash, read_notes(set, entries)),
            |(hash, result)| {
                match result {
                    Ok(notes) => {
                        decoded += 1;
                        stored.insert(hash, notes.clone());
                        unsaved.push((hash, notes));
                    }
                    Err(problem) => problems.push(problem),
                }
                if unsaved.len() >= BATCH {
                    database.save_notes(&unsaved)?;
                    unsaved.clear();
                }
                Ok(())
            },
        )?;
        database.save_notes(&unsaved)?;

        let mut found = Vec::new();
        self.run(
            &pairs,
            |done, total| Progress::Comparing { done, total },
            |pair| {
                let notes = |set: usize| stored.get(&sets[set].audio_hash)?.as_ref().ok();
                let comparison = compare_notes(notes(pair.a)?, notes(pair.b)?);
                notes_match(&comparison).then(|| melody_match(sets, pair, &comparison))
            },
            |result| {
                found.extend(result);
                Ok(())
            },
        )?;
        Ok((found, decoded))
    }
}

/// What opening the pictures of one set finds out.
#[derive(Default)]
struct PictureResult {
    taken: Vec<(PathBuf, String)>,
    look: Option<(Hash, StoredLook)>,
    problems: Vec<Problem>,
}

/// Reads when each file in a set was taken, and what the picture looks like if needed.
fn look_at(set: &AudioSet, entries: &HashMap<PathBuf, Entry>, decode: bool) -> PictureResult {
    let mut result = PictureResult::default();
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
            let details = dupfinder_image::read_details(&mut io::BufReader::new(&open));
            let taken = details.unwrap_or_default().taken.unwrap_or_default();
            // A decoder bug triggered by one odd file must not end the scan.
            let look =
                decode.then(|| catch_unwind(AssertUnwindSafe(|| dupfinder_image::look(&open))));
            let look = match look {
                None => None,
                Some(Ok(Ok(look))) => Some(Ok(look)),
                Some(Ok(Err(LookError::Invalid(reason)))) => Some(Err(reason)),
                Some(Ok(Err(LookError::Io(e)))) => return Err(e),
                Some(Err(_)) => Some(Err("cannot be opened".to_owned())),
            };
            // The results must belong to the file that was hashed.
            Ok((taken, look, stamp(&open.metadata()?)? == entry.stamp))
        };
        match read() {
            Ok((taken, look, true)) => {
                result.taken.push((path.clone(), taken));
                result.look = result.look.or(look.map(|look| (set.audio_hash, look)));
            }
            Ok((_, _, false)) => {
                let detail = "the file changed during the scan";
                let problem = Problem::new(path, ProblemKind::Changed, detail);
                result.problems.push(problem);
            }
            Err(e) => {
                let problem = Problem::new(path, ProblemKind::Unreadable, e);
                result.problems.push(problem);
            }
        }
    }
    result
}

/// Two songs, as positions in the list of audio sets, and the title they share.
struct SimilarNames {
    a: usize,
    b: usize,
    title: String,
}

fn names_of(set: &AudioSet, titles: Option<&HashMap<PathBuf, String>>) -> Names {
    let mut names = Names::default();
    for file in set.files() {
        for path in std::iter::once(&file.path).chain(&file.other_names) {
            let name = path.file_stem().unwrap_or_default().to_string_lossy();
            names.files.push(name.into_owned());
        }
        if let Some(title) = titles.and_then(|titles| titles.get(&file.path)) {
            names.titles.extend(title.lines().map(str::to_owned));
        }
    }
    names
}

/// Finds songs with similar names that do not match yet.
fn similar_names(sets: &[AudioSet], songs: &Songs, matches: &[Match]) -> Vec<SimilarNames> {
    let names: Vec<Names> = sets
        .iter()
        .map(|set| names_of(set, Some(&songs.titles)))
        .collect();
    let known: HashSet<(usize, usize)> = matches
        .iter()
        .filter(|found| found.level().is_some())
        .map(|found| (found.a.min(found.b), found.a.max(found.b)))
        .collect();
    let long_enough = |set: usize| {
        let print = songs.fingerprints.get(&sets[set].audio_hash);
        matches!(print, Some(Ok(items)) if items.len() as f32 * ITEM_SECS >= MIN_SECS)
    };
    names::similar(&names)
        .into_iter()
        .filter(|(pair, _)| !known.contains(pair))
        .filter(|((a, b), _)| long_enough(*a) && long_enough(*b))
        .map(|((a, b), title)| SimilarNames { a, b, title })
        .collect()
}

fn melody_match(sets: &[AudioSet], pair: &SimilarNames, found: &NoteComparison) -> SoundMatch {
    let share = (found.aligned * 100.0).floor();
    let mut reason = format!(
        "the melody is the same in {share}% of the shorter song, and both names contain \"{}\"",
        pair.title
    );
    if let Some(speed) = found.speed {
        let percent = speed.abs() * 100.0;
        let direction = if speed > 0.0 { "faster" } else { "slower" };
        reason += &format!(", but the first plays {percent:.1}% {direction}");
    }
    SoundMatch {
        a: sets[pair.a].first().path.clone(),
        b: sets[pair.b].first().path.clone(),
        level: Level::Possible,
        coverage: found.aligned,
        error: None,
        reason,
    }
}

/// Decodes the first file of a set again, to get its notes.
fn read_notes(set: &AudioSet, entries: &HashMap<PathBuf, Entry>) -> Result<StoredNotes, Problem> {
    let path = &set.first().path;
    let unreadable = |e: io::Error| Problem::new(path, ProblemKind::Unreadable, e);
    let file = File::open(path).map_err(unreadable)?;
    let result = catch_unwind(AssertUnwindSafe(|| notes(&file)));
    let now = file.metadata().and_then(|metadata| stamp(&metadata));
    // The notes must belong to the file that was hashed.
    if entries.get(path).map(|entry| entry.stamp) != Some(now.map_err(unreadable)?) {
        let detail = "the file changed during the scan";
        return Err(Problem::new(path, ProblemKind::Changed, detail));
    }
    match result {
        Ok(Ok(notes)) => Ok(Ok(notes)),
        Ok(Err(AudioError::Io(e))) => Err(unreadable(e)),
        Ok(Err(e @ AudioError::Invalid(_))) => Ok(Err(e.to_string())),
        Err(_) => Ok(Err("the decoder failed on this file".to_owned())),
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
/// With `with_notes`, it also gets the notes while it decodes.
fn listen(
    set: &AudioSet,
    entries: &HashMap<PathBuf, Entry>,
    decode: bool,
    with_notes: bool,
) -> SongResult {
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
            let decode_song = || {
                if with_notes {
                    let (items, notes) = fingerprint_and_notes(&open)?;
                    Ok((items, Some(notes)))
                } else {
                    Ok((fingerprint(&open)?, None))
                }
            };
            let print = decode.then(|| catch_unwind(AssertUnwindSafe(decode_song)));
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
            Some(Ok(Ok((items, notes)))) => {
                result.notes = notes.map(|notes| notes.map_err(|e| e.to_string()));
                Ok(items)
            }
            Some(Ok(Err(AudioError::Io(e)))) => {
                let problem = Problem::new(path, ProblemKind::Unreadable, e);
                result.problems.push(problem);
                continue;
            }
            Some(Ok(Err(e @ AudioError::Invalid(_)))) => Err(e.to_string()),
            Some(Err(_)) => Err("the decoder failed on this file".to_owned()),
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

/// The decoder gave up on this file, so nothing is known about it.
pub(crate) const CRASHED: &str = "this file cannot be read";

/// Gets a file's hashes, reading it only if needed.
fn check(path: &Path, kind: Kind, stored: Option<&Entry>) -> Result<Checked, Problem> {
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
    let read = catch_unwind(AssertUnwindSafe(|| match kind {
        Kind::Music => match audio_hash(&file) {
            Ok(hash) => Ok(Ok(hash)),
            Err(AudioError::Io(e)) => Err(e),
            Err(e @ AudioError::Invalid(_)) => Ok(Err(e.to_string())),
        },
        Kind::Pictures => picture_hash(&file, file_hash),
    }));
    let audio = match read {
        Ok(result) => result.map_err(unreadable)?,
        Err(_) => Err(CRASHED.to_owned()),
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

/// Larger pictures are only compared as whole files, because they are read into memory.
const MAX_PICTURE: u64 = 500_000_000;

/// The inner error is the reason why the file is not usable.
fn picture_hash(mut file: &File, file_hash: Hash) -> io::Result<Result<Hash, String>> {
    let size = file.metadata()?.len();
    if size > MAX_PICTURE {
        return Ok(Ok(file_hash));
    }
    let mut bytes = Vec::with_capacity(size as usize);
    file.rewind()?;
    file.take(MAX_PICTURE).read_to_end(&mut bytes)?;
    Ok(match dupfinder_image::read(&bytes) {
        Ok(picture) => Ok(picture.hash.unwrap_or(file_hash)),
        Err(reason) => Err(reason.to_owned()),
    })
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
