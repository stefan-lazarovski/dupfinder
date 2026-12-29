//! Moves duplicates to quarantine and back. This is the only module that moves or deletes files.
//!
//! Every change follows the same steps: write to the undo log what is about to happen, do it,
//! then log that it is done. After a crash, `recover` compares the log with the disk.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use dupfinder_platform::{
    file_id, is_online_only, link_count, move_new, open_for_move, open_locked,
};
use rayon::prelude::*;

use crate::database::{GroupedFile, LoggedMove, MoveState};
use crate::discover::QUARANTINE;
use crate::group::Hash;
use crate::recommend::{self, Details};
use crate::scan::{hash_contents, stamp};
use crate::{Database, Error, Kind, Level, display_path};

const NOT_EMPTY: &str = "it is no longer empty, so scan again first";
const HARD_LINKED: &str = "it has several names (hard links), so moving one frees no space";

/// A file to move, and the copy that makes it unnecessary.
#[derive(Clone, Debug)]
pub struct PlannedMove {
    pub path: PathBuf,
    pub keep: PathBuf,
    /// How the two files match.
    pub level: Level,
    /// Why the other file is kept.
    pub reason: &'static str,
    pub size: u64,
    file_hash: Hash,
    keep_hash: Hash,
}

/// Something that was not done, and why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub path: PathBuf,
    pub reason: String,
}

impl Skipped {
    fn new(path: &Path, reason: impl ToString) -> Self {
        Self {
            path: path.to_owned(),
            reason: reason.to_string(),
        }
    }
}

/// A Likely match. The user decides which file to remove, if any.
#[derive(Clone, Debug)]
pub struct Suggestion {
    pub keep: PathBuf,
    /// The other files, and why `keep` seems the better one.
    pub others: Vec<(PathBuf, &'static str)>,
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    /// What the last scan looked for.
    pub kind: Kind,
    pub moves: Vec<PlannedMove>,
    /// Empty files to move. Only `plan_empty` fills this.
    pub empty: Vec<PathBuf>,
    pub skipped: Vec<Skipped>,
    pub suggestions: Vec<Suggestion>,
    /// All files of the last scan's groups and Possible matches that are still there and
    /// unchanged.
    pub details: Vec<Details>,
}

/// The result of moving, restoring or deleting files.
#[derive(Clone, Debug, Default)]
pub struct Changes {
    pub done: Vec<PathBuf>,
    pub skipped: Vec<Skipped>,
}

/// A file of the last scan that is still there and unchanged.
struct Candidate {
    file: GroupedFile,
    details: Details,
    size: u64,
}

/// Plans a cleanup from the last scan, without changing anything.
///
/// `None` selects the extra Identical and Same audio files, without pictures that another file
/// belongs to. Otherwise this selects just the files
/// in `remove`, which can also be Likely or Possible matches.
pub fn plan(database: &Database, remove: Option<&[PathBuf]>) -> Result<Plan, Error> {
    let kind = database.last_kind()?;
    let mut plan = Plan {
        kind,
        ..Plan::default()
    };
    let pairs = database.possible_pairs()?;
    let candidates = candidates(database, kind, &pairs, &mut plan.skipped)?;
    let mut groups: BTreeMap<i64, Vec<&Candidate>> = BTreeMap::new();
    for candidate in &candidates {
        plan.details.push(candidate.details.clone());
        if let Some(group) = candidate.file.group {
            groups.entry(group).or_default().push(candidate);
        }
    }

    let Some(remove) = remove else {
        for group in groups.values() {
            select_extras(group, &mut plan);
        }
        return Ok(plan);
    };

    let remove: HashSet<PathBuf> = remove.iter().map(|path| resolve(path)).collect();
    // Files left out earlier only matter here if the user asked for them.
    plan.skipped
        .retain(|skipped| remove.contains(&skipped.path));
    let mut unknown = remove.clone();
    unknown.retain(|path| plan.skipped.iter().all(|skipped| skipped.path != *path));
    let by_path: HashMap<&Path, &Candidate> = candidates
        .iter()
        .map(|candidate| (candidate.file.path.as_path(), candidate))
        .collect();
    // Only direct partners: if A resembles B and B resembles C, A and C can be different songs.
    let mut partners: HashMap<&Path, Vec<&Candidate>> = HashMap::new();
    for (a, b) in &pairs {
        for (path, other) in [(a, b), (b, a)] {
            if let Some(other) = by_path.get(other.as_path()) {
                partners.entry(path).or_default().push(other);
            }
        }
    }
    let is_chosen = |candidate: &Candidate| remove.contains(&candidate.file.path);
    for candidate in candidates.iter().filter(|candidate| is_chosen(candidate)) {
        unknown.remove(&candidate.file.path);
        let group = candidate.file.group.and_then(|group| groups.get(&group));
        let rest = staying(group, is_chosen);
        if rest.is_empty() && group.is_some_and(|group| group.len() > 1) {
            // A Possible match elsewhere does not stand in for a whole group.
            add_move(candidate, &[], Level::Likely, &mut plan);
            continue;
        }
        // Prefer the strongest evidence: the same file, then the same audio.
        let level = |other: &&Candidate| level(&candidate.file, &other.file);
        match rest.iter().map(level).min() {
            Some(closest) => {
                let nearest = rest.iter().copied();
                let nearest: Vec<_> = nearest.filter(|other| level(other) == closest).collect();
                add_move(candidate, &nearest, closest, &mut plan);
            }
            None => {
                let rest = staying(partners.get(candidate.file.path.as_path()), is_chosen);
                add_move(candidate, &rest, Level::Possible, &mut plan);
            }
        }
    }
    for path in unknown {
        let reason = "the last scan did not find a duplicate of it";
        plan.skipped.push(Skipped::new(&path, reason));
    }
    plan.moves.sort_by(|a, b| a.path.cmp(&b.path));
    plan.skipped.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(plan)
}

/// Plans to move the files that were empty in the last scan, without changing anything.
pub fn plan_empty(database: &Database) -> Result<Plan, Error> {
    let protected = database.protected_folders()?;
    let mut plan = Plan {
        kind: database.last_kind()?,
        ..Plan::default()
    };
    for path in database.empty_files()? {
        let reason = match fs::metadata(&path) {
            // Usually moved by an earlier cleanup.
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => e.to_string(),
            Ok(_) if is_protected(&path, &protected) => "it is in a protected folder".to_owned(),
            Ok(metadata) if metadata.len() > 0 => NOT_EMPTY.to_owned(),
            Ok(_) => {
                plan.empty.push(path);
                continue;
            }
        };
        plan.skipped.push(Skipped::new(&path, reason));
    }
    Ok(plan)
}

/// The files that the user did not choose to remove.
fn staying<'a>(
    files: Option<&Vec<&'a Candidate>>,
    is_chosen: impl Fn(&Candidate) -> bool,
) -> Vec<&'a Candidate> {
    let files = files.into_iter().flatten().copied();
    files.filter(|file| !is_chosen(file)).collect()
}

fn candidates(
    database: &Database,
    kind: Kind,
    pairs: &[(PathBuf, PathBuf)],
    skipped: &mut Vec<Skipped>,
) -> Result<Vec<Candidate>, Error> {
    let protected = database.protected_folders()?;
    let entries = database.entries()?;
    let mut files = database.grouped_files()?;
    let mut known: HashSet<PathBuf> = files.iter().map(|file| file.path.clone()).collect();
    for path in pairs.iter().flat_map(|(a, b)| [a, b]) {
        let Some(entry) = entries.get(path) else {
            continue;
        };
        if let Ok(audio_hash) = entry.audio
            && known.insert(path.clone())
        {
            files.push(GroupedFile {
                path: path.clone(),
                group: None,
                audio_hash,
                file_hash: entry.file_hash,
                linked: false,
            });
        }
    }
    let checked: Vec<Result<Candidate, Option<Skipped>>> = files
        .into_par_iter()
        .map(|mut file| {
            let metadata = match fs::metadata(&file.path) {
                Ok(metadata) => metadata,
                // Usually moved by an earlier cleanup.
                Err(e) if e.kind() == ErrorKind::NotFound => return Err(None),
                Err(e) => return Err(Some(Skipped::new(&file.path, e))),
            };
            let known = entries.get(&file.path).map(|entry| entry.stamp);
            match stamp(&metadata) {
                Ok(now) if known == Some(now) => {
                    if file.group.is_none() {
                        // The scan only stores the other names of files in groups.
                        let links = File::open(&file.path).and_then(|open| link_count(&open));
                        file.linked = links.is_ok_and(|links| links > 1);
                    }
                    let protected = is_protected(&file.path, &protected);
                    let mut details = Details::read(&file.path, kind, protected, now.modified_ns);
                    details.linked = file.linked;
                    Ok(Candidate {
                        details,
                        size: now.size,
                        file,
                    })
                }
                Ok(_) => {
                    let reason = "it changed after the last scan, so scan again first";
                    Err(Some(Skipped::new(&file.path, reason)))
                }
                Err(e) => Err(Some(Skipped::new(&file.path, e))),
            }
        })
        .collect();
    let mut candidates = Vec::new();
    for result in checked {
        match result {
            Ok(candidate) => candidates.push(candidate),
            Err(reason) => skipped.extend(reason),
        }
    }
    Ok(candidates)
}

fn level(a: &GroupedFile, b: &GroupedFile) -> Level {
    if a.file_hash == b.file_hash {
        Level::Identical
    } else if a.audio_hash == b.audio_hash {
        Level::SameAudio
    } else {
        Level::Likely
    }
}

fn best<'a>(files: &[&'a Candidate], same_audio: bool) -> Option<&'a Candidate> {
    let details: Vec<&Details> = files.iter().map(|file| &file.details).collect();
    let best = recommend::best(&details, same_audio)?;
    files
        .iter()
        .copied()
        .find(|file| file.file.path == best.path)
}

/// Selects all but one file of each audio. Different audio in one group is only a suggestion.
fn select_extras(group: &[&Candidate], plan: &mut Plan) {
    let mut by_audio: BTreeMap<Hash, Vec<&Candidate>> = BTreeMap::new();
    for candidate in group {
        let same = by_audio.entry(candidate.file.audio_hash).or_default();
        same.push(candidate);
    }
    let mut kept = Vec::new();
    for files in by_audio.values() {
        let Some(keep) = best(files, true) else {
            continue;
        };
        kept.push(keep);
        for file in files {
            if file.file.path == keep.file.path {
                continue;
            }
            if file.details.companion && !file.details.protected {
                // Moving only one of them would tear them apart.
                let reason = "another file belongs to it (a video or edits), so decide yourself";
                plan.skipped.push(Skipped::new(&file.file.path, reason));
                continue;
            }
            add_move(file, &[keep], level(&file.file, &keep.file), plan);
        }
    }
    if let (Some(keep), true) = (best(&kept, false), kept.len() > 1) {
        let others = kept
            .iter()
            .filter(|other| other.file.path != keep.file.path)
            .map(|other| {
                let reason = recommend::reason(&keep.details, &other.details, false);
                (other.file.path.clone(), reason)
            })
            .collect();
        plan.suggestions.push(Suggestion {
            keep: keep.file.path.clone(),
            others,
        });
    }
}

/// Plans to move `file`, keeping the best of `others`, which all match it at this level.
fn add_move(file: &Candidate, others: &[&Candidate], level: Level, plan: &mut Plan) {
    let path = &file.file.path;
    let mut skip = |reason: &str| plan.skipped.push(Skipped::new(path, reason));
    if file.details.protected {
        return skip("it is in a protected folder");
    }
    if file.file.linked {
        return skip(HARD_LINKED);
    }
    let same_audio = level <= Level::SameAudio;
    let Some(keep) = best(others, same_audio) else {
        return skip("no other copy would be left");
    };
    plan.moves.push(PlannedMove {
        path: path.clone(),
        keep: keep.file.path.clone(),
        level,
        reason: recommend::reason(&keep.details, &file.details, same_audio),
        size: file.size,
        file_hash: file.file.file_hash,
        keep_hash: keep.file.file_hash,
    });
}

/// Moves the planned files to quarantine, after checking each of them again.
pub fn apply(
    database: &mut Database,
    plan: &Plan,
    cancel: &AtomicBool,
    progress: &dyn Fn(usize, usize),
) -> Result<Changes, Error> {
    let protected = database.protected_folders()?;
    let folders = database.scanned_folders(plan.kind)?;
    let batch = database.next_batch()?;
    let mut changes = Changes::default();
    let leaving: HashSet<&PathBuf> = plan.moves.iter().map(|planned| &planned.path).collect();
    let total = plan.moves.len() + plan.empty.len();
    for (done, planned) in plan.moves.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        progress(done, total);
        let result = if is_protected(&planned.path, &protected) {
            Err("it is in a protected folder".to_owned())
        } else if leaving.contains(&planned.keep) {
            Err("the copy to keep is about to be moved too".to_owned())
        } else {
            quarantine_copy(database, planned, &folders, batch)?
        };
        match result {
            Ok(()) => changes.done.push(planned.path.clone()),
            Err(reason) => changes.skipped.push(Skipped::new(&planned.path, reason)),
        }
    }
    for (done, path) in plan.empty.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        progress(plan.moves.len() + done, total);
        let result = if is_protected(path, &protected) {
            Err("it is in a protected folder".to_owned())
        } else {
            quarantine_empty(database, path, &folders, batch)?
        };
        match result {
            Ok(()) => changes.done.push(path.clone()),
            Err(reason) => changes.skipped.push(Skipped::new(path, reason)),
        }
    }
    Ok(changes)
}

/// The outer error stops the cleanup. The inner one only skips this file.
type Attempt = Result<Result<(), String>, Error>;

fn quarantine_copy(
    database: &mut Database,
    planned: &PlannedMove,
    folders: &[PathBuf],
    batch: i64,
) -> Attempt {
    // Both files stay open until the move is done. On Windows this keeps other programs from
    // changing them after they were checked.
    let open_files = match recheck(planned) {
        Ok(files) => files,
        Err(reason) => return Ok(Err(reason)),
    };
    let entry = LoggedMove {
        id: 0,
        batch,
        original: planned.path.clone(),
        quarantined: PathBuf::new(),
        kept: Some(planned.keep.clone()),
        level: Some(planned.level),
        size: planned.size,
        file_hash: planned.file_hash,
        state: MoveState::Quarantining,
    };
    let result = quarantine(database, entry, folders);
    drop(open_files);
    result
}

fn quarantine_empty(
    database: &mut Database,
    path: &Path,
    folders: &[PathBuf],
    batch: i64,
) -> Attempt {
    // Stays open until the move is done, so that nothing can be written to it on Windows.
    let open_file = match recheck_empty(path) {
        Ok(file) => file,
        Err(reason) => return Ok(Err(reason)),
    };
    let entry = LoggedMove {
        id: 0,
        batch,
        original: path.to_owned(),
        quarantined: PathBuf::new(),
        kept: None,
        level: None,
        size: 0,
        file_hash: blake3::hash(&[]).into(),
        state: MoveState::Quarantining,
    };
    let result = quarantine(database, entry, folders);
    drop(open_file);
    result
}

/// Moves a checked file to its place in quarantine, which this adds to the entry.
fn quarantine(database: &mut Database, mut entry: LoggedMove, folders: &[PathBuf]) -> Attempt {
    let target = folders.iter().find_map(|folder| {
        let inside = entry.original.strip_prefix(folder).ok()?;
        let quarantine = folder.join(QUARANTINE);
        Some((
            quarantine.join(entry.batch.to_string()).join(inside),
            quarantine,
        ))
    });
    let Some((target, quarantine)) = target else {
        return Ok(Err("it is outside the scanned folders".to_owned()));
    };
    if let Err(e) = prepare_target(&target, &quarantine) {
        return Ok(Err(format!("the quarantine folder cannot be used: {e}")));
    }
    entry.quarantined = target;
    entry.id = database.log_move(&entry)?;
    checkpoint("logged");
    let result = change(
        database,
        &entry,
        MoveState::Quarantined,
        MoveState::InPlace,
        || move_new(&entry.original, &entry.quarantined),
    )?;
    if result.is_err() {
        remove_empty_folders(&entry.quarantined);
    }
    Ok(result)
}

/// Does one logged change, then logs whether it worked.
fn change(
    database: &mut Database,
    entry: &LoggedMove,
    done: MoveState,
    failed: MoveState,
    action: impl FnOnce() -> io::Result<()>,
) -> Attempt {
    let result = action();
    checkpoint("changed");
    database.set_move_state(entry.id, if result.is_ok() { done } else { failed })?;
    Ok(result.map_err(|e| match e.kind() {
        ErrorKind::CrossesDevices => "the quarantine is on another drive".to_owned(),
        ErrorKind::AlreadyExists => "there already is a file in that place".to_owned(),
        _ => e.to_string(),
    }))
}

/// Makes sure that both files are still what the scan saw. Returns them opened.
fn recheck(planned: &PlannedMove) -> Result<(File, File), String> {
    let changed = "changed after the last scan, so scan again first";
    let keep = open_locked(&planned.keep)
        .map_err(|e| format!("the copy to keep cannot be opened: {e}"))?;
    let file = open_for_move(&planned.path).map_err(|e| e.to_string())?;
    let read = |file: &File| -> io::Result<Option<Hash>> {
        let metadata = file.metadata()?;
        let readable = metadata.is_file() && !is_online_only(&metadata);
        readable.then(|| hash_contents(file)).transpose()
    };
    if read(&keep).map_err(|e| e.to_string())? != Some(planned.keep_hash) {
        return Err(format!("the copy to keep {changed}"));
    }
    if read(&file).map_err(|e| e.to_string())? != Some(planned.file_hash) {
        return Err(format!("it {changed}"));
    }
    let links = link_count(&file).map_err(|e| e.to_string())?;
    let ids = [&file, &keep].map(|open| file_id(open).map_err(|e| e.to_string()));
    let [id, keep_id] = ids;
    if links > 1 || id? == keep_id? {
        return Err(HARD_LINKED.to_owned());
    }
    Ok((file, keep))
}

/// Makes sure that the file is still empty. Returns it opened.
fn recheck_empty(path: &Path) -> Result<File, String> {
    let file = open_for_move(path).map_err(|e| e.to_string())?;
    let metadata = file.metadata().map_err(|e| e.to_string())?;
    if !metadata.is_file() || is_online_only(&metadata) || metadata.len() > 0 {
        return Err(NOT_EMPTY.to_owned());
    }
    if link_count(&file).map_err(|e| e.to_string())? > 1 {
        return Err(HARD_LINKED.to_owned());
    }
    Ok(file)
}

fn prepare_target(target: &Path, quarantine: &Path) -> io::Result<()> {
    // A link could lead anywhere, even into a protected folder.
    if fs::symlink_metadata(quarantine).is_ok_and(|metadata| !metadata.is_dir()) {
        return Err(io::Error::other("it is a link or a file"));
    }
    match target.parent() {
        Some(parent) => fs::create_dir_all(parent),
        None => Ok(()),
    }
}

/// Files that are in quarantine now, oldest first.
pub fn quarantined(database: &Database) -> Result<Vec<LoggedMove>, Error> {
    database.moves(&[MoveState::Quarantined])
}

/// Moves files back to where they were. `None` restores everything. Files can be named by their
/// old or their current path.
pub fn restore(
    database: &mut Database,
    paths: Option<&[PathBuf]>,
    cancel: &AtomicBool,
) -> Result<Changes, Error> {
    let mut wanted: Option<HashSet<PathBuf>> =
        paths.map(|paths| paths.iter().map(|path| resolve(path)).collect());
    let mut changes = Changes::default();
    // Newest first: if a path was quarantined twice, the latest file gets it back.
    for entry in quarantined(database)?.iter().rev() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if let Some(wanted) = &mut wanted
            && !wanted.remove(&entry.original)
            && !wanted.remove(&entry.quarantined)
        {
            continue;
        }
        database.set_move_state(entry.id, MoveState::Restoring)?;
        checkpoint("logged");
        let move_back = || {
            if let Some(parent) = entry.original.parent() {
                fs::create_dir_all(parent)?;
            }
            move_new(&entry.quarantined, &entry.original)
        };
        let (done, failed) = (MoveState::InPlace, MoveState::Quarantined);
        match change(database, entry, done, failed, move_back)? {
            Ok(()) => {
                remove_empty_folders(&entry.quarantined);
                changes.done.push(entry.original.clone());
            }
            Err(reason) => changes.skipped.push(Skipped::new(&entry.original, reason)),
        }
    }
    for path in wanted.into_iter().flatten() {
        let reason = "it is not in quarantine";
        changes.skipped.push(Skipped::new(&path, reason));
    }
    Ok(changes)
}

/// Deletes the given quarantined files for good. Ask the user first.
pub fn delete(
    database: &mut Database,
    entries: &[LoggedMove],
    cancel: &AtomicBool,
) -> Result<Changes, Error> {
    let mut kept_by: HashMap<PathBuf, PathBuf> = HashMap::new();
    for entry in database.moves(&[MoveState::Quarantined, MoveState::Deleted])? {
        if entry.level == Some(Level::Possible) {
            // The other file can be a different song, so it does not stand in for this one.
            kept_by.remove(&entry.original);
        } else if let Some(kept) = entry.kept {
            kept_by.insert(entry.original, kept);
        }
    }
    // The database decides what may be deleted, not the caller.
    let current: HashSet<i64> = quarantined(database)?
        .iter()
        .map(|entry| entry.id)
        .collect();
    let mut changes = Changes::default();
    for entry in entries.iter().filter(|entry| current.contains(&entry.id)) {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        if let Err(reason) = check_deletion(entry, &kept_by) {
            changes.skipped.push(Skipped::new(&entry.original, reason));
            continue;
        }
        database.set_move_state(entry.id, MoveState::Deleting)?;
        checkpoint("logged");
        let remove = || fs::remove_file(&entry.quarantined);
        let (done, failed) = (MoveState::Deleted, MoveState::Quarantined);
        match change(database, entry, done, failed, remove)? {
            Ok(()) => {
                remove_empty_folders(&entry.quarantined);
                changes.done.push(entry.original.clone());
            }
            Err(reason) => changes.skipped.push(Skipped::new(&entry.original, reason)),
        }
    }
    Ok(changes)
}

fn check_deletion(entry: &LoggedMove, kept_by: &HashMap<PathBuf, PathBuf>) -> Result<(), String> {
    if quarantine_folder(&entry.quarantined).is_none() {
        return Err("it is not in a quarantine folder".to_owned());
    }
    if let Some(first) = &entry.kept {
        // The kept copy may have been replaced by a better one in a later cleanup.
        let mut kept = first;
        let mut seen = HashSet::new();
        while !kept.is_file() {
            match kept_by.get(kept) {
                // A copy of the kept file need not resemble a file that was only Possible.
                Some(next) if entry.level != Some(Level::Possible) && seen.insert(kept) => {
                    kept = next;
                }
                _ => {
                    let path = display_path(first);
                    return Err(format!("this may be the last copy, because {path} is gone"));
                }
            }
        }
    } else if entry.size > 0 {
        return Err("this may be the last copy".to_owned());
    }
    let link = fs::symlink_metadata(&entry.quarantined).map_err(|e| e.to_string())?;
    if !link.is_file() {
        return Err("it is not a normal file".to_owned());
    }
    let hash = File::open(&entry.quarantined).and_then(|file| hash_contents(&file));
    if hash.map_err(|e| e.to_string())? != entry.file_hash {
        return Err("it changed while it was in quarantine".to_owned());
    }
    Ok(())
}

/// Settles changes that were interrupted. Call this once after opening the database.
/// Returns the files whose state cannot be known now, for example because a drive is missing.
pub fn recover(database: &mut Database) -> Result<Vec<Skipped>, Error> {
    let unfinished = [
        MoveState::Quarantining,
        MoveState::Restoring,
        MoveState::Deleting,
    ];
    let mut unknown = Vec::new();
    for entry in database.moves(&unfinished)? {
        let exists = |path: &Path| match fs::symlink_metadata(path) {
            Ok(_) => Some(true),
            Err(e) if e.kind() == ErrorKind::NotFound => Some(false),
            Err(_) => None,
        };
        let drive_found = quarantine_folder(&entry.quarantined)
            .and_then(Path::parent)
            .is_some_and(Path::is_dir);
        let state = match (exists(&entry.original), exists(&entry.quarantined)) {
            (Some(true), Some(true)) if same_file(&entry) => {
                // Only outside Windows: the file got its new name, but still has the old one.
                match fs::remove_file(&entry.quarantined) {
                    Ok(()) => Some(MoveState::InPlace),
                    Err(_) => None,
                }
            }
            (_, Some(true)) => Some(MoveState::Quarantined),
            (Some(true), Some(false)) if entry.state != MoveState::Deleting => {
                Some(MoveState::InPlace)
            }
            (_, Some(false)) if entry.state == MoveState::Deleting && drive_found => {
                Some(MoveState::Deleted)
            }
            _ => None,
        };
        match state {
            Some(state) => {
                database.set_move_state(entry.id, state)?;
                if state != MoveState::Quarantined {
                    remove_empty_folders(&entry.quarantined);
                }
            }
            None => {
                let place = display_path(&entry.quarantined);
                let reason = format!("a move was interrupted and it cannot be found, nor {place}");
                unknown.push(Skipped::new(&entry.original, reason));
            }
        }
    }
    Ok(unknown)
}

fn same_file(entry: &LoggedMove) -> bool {
    let id = |path: &Path| File::open(path).and_then(|file| file_id(&file)).ok();
    let ids = (id(&entry.original), id(&entry.quarantined));
    matches!(ids, (Some(a), Some(b)) if a == b)
}

/// The quarantine folder that a path lies in.
fn quarantine_folder(path: &Path) -> Option<&Path> {
    path.ancestors()
        .skip(1)
        .find(|folder| folder.file_name().is_some_and(|name| name == QUARANTINE))
}

/// Removes folders left empty in quarantine, and the quarantine itself if nothing is left.
fn remove_empty_folders(file: &Path) {
    let Some(quarantine) = quarantine_folder(file) else {
        return;
    };
    for folder in file.ancestors().skip(1) {
        // This fails if the folder is not empty, which ends the loop.
        if fs::remove_dir(folder).is_err() || folder == quarantine {
            break;
        }
    }
}

fn is_protected(path: &Path, protected: &[PathBuf]) -> bool {
    // Ignoring case can only protect too much, never too little.
    let lower = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
    let lower_path = lower(path);
    protected
        .iter()
        .any(|folder| path.starts_with(folder) || lower_path.starts_with(lower(folder)))
}

/// The full path as a scan stores it, even if the file itself no longer exists.
pub(crate) fn resolve(path: &Path) -> PathBuf {
    let Ok(absolute) = std::path::absolute(path) else {
        return path.to_owned();
    };
    for folder in absolute.ancestors() {
        if let Ok(found) = fs::canonicalize(folder) {
            let rest = absolute.strip_prefix(folder).unwrap_or(Path::new(""));
            let names = rest
                .components()
                .filter(|c| matches!(c, Component::Normal(_)));
            return names.fold(found, |path, name| path.join(name));
        }
    }
    absolute
}

#[cfg(not(test))]
fn checkpoint(_step: &str) {}

#[cfg(test)]
use tests::checkpoint;

#[cfg(test)]
mod tests;
