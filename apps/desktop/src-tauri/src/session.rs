//! The state behind the window.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};
use std::time::{Duration, Instant};

use dupfinder_core::cleanup::{self, Changes, Damage, Plan, Skipped};
use dupfinder_core::{
    Database, Kind, Level, Options, Outcome, Progress, Report, display_path, scan,
};
use serde::Serialize;

use crate::results::{self, Ids, Results};

/// Errors are messages for the user.
type Result<T> = std::result::Result<T, String>;

const OUTDATED: &str = "These results are out of date. Please scan again.";

const PROGRESS_INTERVAL: Duration = Duration::from_millis(100);

pub struct Session {
    path: PathBuf,
    /// Locked for as long as an operation runs, so there is only one at a time.
    database: Mutex<Option<Database>>,
    current: Mutex<Current>,
    cancel: AtomicBool,
}

/// Only locked for a moment.
#[derive(Default)]
struct Current {
    kind: Kind,
    /// The chosen folders for each kind.
    folders: HashMap<Kind, Vec<PathBuf>>,
    ids: Ids,
    report: Option<Report>,
    /// Broken files, of which only the music is played.
    parts: HashSet<PathBuf>,
    /// The cleanup the user was asked to confirm.
    plan: Option<Plan>,
}

#[derive(Debug, Serialize)]
pub struct Start {
    pub kind: &'static str,
    pub folders: Vec<String>,
    pub protected: Vec<String>,
    pub quarantined: usize,
    /// Interrupted moves that cannot be settled yet.
    pub warnings: Vec<SkippedRow>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProgressText {
    pub text: String,
    /// `total` is 0 while it is not known.
    pub done: usize,
    pub total: usize,
}

#[derive(Debug, Serialize)]
pub struct SkippedRow {
    pub path: String,
    pub reason: String,
}

#[derive(Debug, Serialize)]
pub struct Checked {
    pub files: usize,
    pub likely: usize,
    pub possible: usize,
    /// Broken files with part of a song.
    pub parts: usize,
    pub bytes: u64,
    pub skipped: Vec<SkippedRow>,
}

#[derive(Debug, Serialize)]
pub struct Done {
    pub files: usize,
    pub skipped: Vec<SkippedRow>,
    pub cancelled: bool,
}

#[derive(Debug, Serialize)]
pub struct QuarantineRow {
    pub id: i64,
    pub path: String,
    /// `None` for a broken file.
    pub kept: Option<String>,
    /// What is wrong with a broken file.
    pub damage: Option<&'static str>,
    pub size: u64,
}

impl Current {
    fn folders(&mut self) -> &mut Vec<PathBuf> {
        self.folders.entry(self.kind).or_default()
    }

    fn folder_rows(&mut self) -> Vec<String> {
        let folders = self.folders().iter();
        folders.map(|path| display_path(path)).collect()
    }
}

fn message(error: impl ToString) -> String {
    error.to_string()
}

fn skipped_rows<'a>(skipped: impl IntoIterator<Item = &'a Skipped>) -> Vec<SkippedRow> {
    let rows = skipped.into_iter().map(|skipped| SkippedRow {
        path: display_path(&skipped.path),
        reason: skipped.reason.clone(),
    });
    rows.collect()
}

impl Session {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            database: Mutex::default(),
            current: Mutex::default(),
            cancel: AtomicBool::new(false),
        }
    }

    fn current(&self) -> MutexGuard<'_, Current> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs one operation on the database.
    fn run<T>(&self, action: impl FnOnce(&mut Database) -> Result<T>) -> Result<T> {
        let mut database = match self.database.try_lock() {
            Ok(database) => database,
            Err(TryLockError::WouldBlock) => return Err("Please wait until this is done.".into()),
            Err(TryLockError::Poisoned(_)) => {
                return Err("Something went wrong. Please restart Dupfinder.".into());
            }
        };
        self.cancel.store(false, Ordering::Relaxed);
        action(database.as_mut().ok_or("The database is not open.")?)
    }

    /// Opens the database and settles interrupted moves. Can be tried again if it fails.
    pub fn start(&self) -> Result<Start> {
        {
            let mut database = self.database.lock().map_err(message)?;
            if database.is_none() {
                *database = Some(Database::open(&self.path).map_err(message)?);
            }
        }
        self.run(|database| {
            let warnings = cleanup::recover(database).map_err(message)?;
            let mut current = self.current();
            if current.folders.is_empty() {
                current.kind = database.last_kind().map_err(message)?;
                for kind in [Kind::Music, Kind::Pictures] {
                    let folders = database.scanned_folders(kind).map_err(message)?;
                    current.folders.insert(kind, folders);
                }
            }
            Ok(Start {
                kind: current.kind.as_str(),
                folders: current.folder_rows(),
                protected: protected(database)?,
                quarantined: cleanup::quarantined(database).map_err(message)?.len(),
                warnings: skipped_rows(&warnings),
            })
        })
    }

    /// Stops the operation that is running, after the file it is working on.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Chooses what to look for, and returns the folders for it. The results are gone then.
    pub fn set_kind(&self, name: &str) -> Result<Vec<String>> {
        let kind = Kind::from_name(name).ok_or("This kind of file is not supported.")?;
        self.run(|_| {
            let mut current = self.current();
            if current.kind != kind {
                current.kind = kind;
                current.report = None;
                current.plan = None;
            }
            Ok(current.folder_rows())
        })
    }

    pub fn add_folders(&self, folders: Vec<PathBuf>) -> Vec<String> {
        let mut current = self.current();
        for folder in folders {
            // The full path, as a scan stores it.
            let folder = std::fs::canonicalize(&folder).unwrap_or(folder);
            if !current.folders().contains(&folder) {
                current.folders().push(folder);
            }
        }
        current.folder_rows()
    }

    pub fn remove_folder(&self, index: usize) -> Vec<String> {
        let mut current = self.current();
        if index < current.folders().len() {
            current.folders().remove(index);
        }
        current.folder_rows()
    }

    /// Returns `None` if it was cancelled. The previous results stay valid then.
    pub fn scan(&self, progress: &(dyn Fn(ProgressText) + Sync)) -> Result<Option<Results>> {
        self.run(|database| {
            let mut current = self.current();
            let options = Options {
                kind: current.kind,
                folders: current.folders().clone(),
                rehash: false,
                fast: false,
            };
            drop(current);
            if options.folders.is_empty() {
                return Err("Add a folder first.".into());
            }
            let throttle = Throttle::new(progress);
            let show = |step: Progress| throttle.show(|| progress_text(options.kind, step));
            match scan(database, &options, &self.cancel, &show).map_err(message)? {
                Outcome::Cancelled => Ok(None),
                Outcome::Completed(report) => {
                    let mut current = self.current();
                    current.ids.for_report(&report);
                    current.report = Some(report);
                    current.plan = None;
                    drop(current);
                    progress(ProgressText {
                        text: "Preparing the results".into(),
                        done: 0,
                        total: 0,
                    });
                    self.build(database)
                }
            }
        })
    }

    /// The results of the last scan in this window, without files that are gone by now.
    pub fn results(&self) -> Result<Option<Results>> {
        self.run(|database| self.build(database))
    }

    fn build(&self, database: &Database) -> Result<Option<Results>> {
        let plan = cleanup::plan(database, None).map_err(message)?;
        let broken = cleanup::plan_broken(database, None).map_err(message)?;
        let mut current = self.current();
        let parts = broken
            .broken
            .iter()
            .filter(|file| file.damage == Damage::PartOfSong);
        current.parts = parts.map(|file| file.path.clone()).collect();
        let report = current.report.as_ref();
        Ok(report.map(|report| results::build(report, &plan, &broken, &current.ids)))
    }

    /// A file of the current results.
    pub fn file(&self, id: usize) -> Option<PathBuf> {
        self.current().ids.path(id).cloned()
    }

    /// Whether the last results call this a broken file with some music left.
    pub fn has_part_of_song(&self, path: &Path) -> bool {
        self.current().parts.contains(path)
    }

    /// Takes a Possible match off the list, because the user wants both files.
    /// Does not build new results, which could take a while and is not needed.
    pub fn keep_both(&self, a: usize, b: usize) -> Result<()> {
        self.decide(a, b, |database, a, b| {
            if database.keep_both(a, b).map_err(message)? {
                return Ok(());
            }
            Err("A file is gone or changed after the last scan, so scan again first.".into())
        })
    }

    /// Takes `keep_both` back.
    pub fn compare_again(&self, a: usize, b: usize) -> Result<()> {
        self.decide(a, b, |database, a, b| {
            database.compare_again(a, b).map_err(message)
        })
    }

    fn decide(
        &self,
        a: usize,
        b: usize,
        action: impl FnOnce(&mut Database, &Path, &Path) -> Result<()>,
    ) -> Result<()> {
        self.run(|database| {
            // This also forgets a cleanup that was planned with the old matches.
            let paths = self.chosen(&[a, b])?;
            let mut current = self.current();
            let report = current.report.as_mut().ok_or(OUTDATED)?;
            let mut pairs = report.possible.iter().chain(&report.kept);
            let pair = pairs.find(|found| {
                [&found.a, &found.b] == [&paths[0], &paths[1]]
                    || [&found.a, &found.b] == [&paths[1], &paths[0]]
            });
            if pair.is_none() {
                return Err("These two files are not a Possible match.".into());
            }
            action(database, &paths[0], &paths[1])?;
            report.update_kept(database).map_err(message)
        })
    }

    /// Checks which of the chosen files can be moved. `clean` then moves exactly those.
    pub fn check(&self, ids: &[usize]) -> Result<Checked> {
        self.run(|database| {
            let paths = self.chosen(ids)?;
            let plan = cleanup::plan(database, Some(&paths)).map_err(message)?;
            Ok(self.confirm(plan))
        })
    }

    /// The same for broken files, which are not duplicates.
    pub fn check_broken(&self, ids: &[usize]) -> Result<Checked> {
        self.run(|database| {
            let paths = self.chosen(ids)?;
            let plan = cleanup::plan_broken(database, Some(&paths)).map_err(message)?;
            Ok(self.confirm(plan))
        })
    }

    /// Forgets the previous choice, and returns the files of the new one.
    fn chosen(&self, ids: &[usize]) -> Result<Vec<PathBuf>> {
        let mut current = self.current();
        current.plan = None;
        let paths: Option<Vec<PathBuf>> = ids
            .iter()
            .map(|&id| current.ids.path(id).cloned())
            .collect();
        paths
            .filter(|_| current.report.is_some())
            .ok_or_else(|| OUTDATED.into())
    }

    /// Remembers the plan until the user confirms it.
    fn confirm(&self, plan: Plan) -> Checked {
        let at = |level| {
            plan.moves
                .iter()
                .filter(|planned| planned.level == level)
                .count()
        };
        let sizes = plan.moves.iter().map(|planned| planned.size);
        let checked = Checked {
            files: plan.moves.len() + plan.broken.len(),
            likely: at(Level::Likely),
            possible: at(Level::Possible),
            parts: plan
                .broken
                .iter()
                .filter(|file| file.damage == Damage::PartOfSong)
                .count(),
            bytes: sizes.chain(plan.broken.iter().map(|file| file.size)).sum(),
            skipped: skipped_rows(&plan.skipped),
        };
        self.current().plan = Some(plan);
        checked
    }

    /// Moves the files of the last `check` or `check_broken` to quarantine.
    pub fn clean(&self, progress: &(dyn Fn(ProgressText) + Sync)) -> Result<Done> {
        self.run(|database| {
            let plan = self.current().plan.take();
            let plan = plan.ok_or("Choose the files to move first.")?;
            let throttle = Throttle::new(progress);
            let show = |done, total| {
                throttle.show(|| ProgressText {
                    text: format!("Moved {done} of {total} files"),
                    done,
                    total,
                });
            };
            let changes = cleanup::apply(database, &plan, &self.cancel, &show).map_err(message)?;
            let mut done = self.done(&changes);
            done.skipped.extend(skipped_rows(&plan.skipped));
            Ok(done)
        })
    }

    fn done(&self, changes: &Changes) -> Done {
        Done {
            files: changes.done.len(),
            skipped: skipped_rows(&changes.skipped),
            cancelled: self.cancel.load(Ordering::Relaxed),
        }
    }

    pub fn quarantine(&self) -> Result<Vec<QuarantineRow>> {
        self.run(|database| {
            let entries = cleanup::quarantined(database).map_err(message)?;
            let rows = entries.iter().map(|entry| QuarantineRow {
                id: entry.id,
                path: display_path(&entry.original),
                kept: entry.kept.as_deref().map(display_path),
                damage: entry.damage.map(Damage::as_str),
                size: entry.size,
            });
            Ok(rows.collect())
        })
    }

    pub fn restore(&self, ids: &[i64]) -> Result<Done> {
        let ids: HashSet<i64> = ids.iter().copied().collect();
        self.run(|database| {
            let mut entries = cleanup::quarantined(database).map_err(message)?;
            entries.retain(|entry| ids.contains(&entry.id));
            // Unlike the old path, the path in quarantine names just one file.
            let paths: Vec<PathBuf> = entries.into_iter().map(|e| e.quarantined).collect();
            let changes =
                cleanup::restore(database, Some(&paths), &self.cancel).map_err(message)?;
            Ok(self.done(&changes))
        })
    }

    /// Deletes files from quarantine for good. The user must have typed "delete".
    pub fn delete(&self, ids: &[i64], typed: &str) -> Result<Done> {
        if typed.trim() != "delete" {
            return Err("Nothing was deleted.".into());
        }
        let ids: HashSet<i64> = ids.iter().copied().collect();
        self.run(|database| {
            let mut entries = cleanup::quarantined(database).map_err(message)?;
            entries.retain(|entry| ids.contains(&entry.id));
            let changes = cleanup::delete(database, &entries, &self.cancel).map_err(message)?;
            Ok(self.done(&changes))
        })
    }

    pub fn protect(&self, folders: &[PathBuf]) -> Result<Vec<String>> {
        self.run(|database| {
            for folder in folders {
                database.protect(folder).map_err(message)?;
            }
            protected(database)
        })
    }

    pub fn unprotect(&self, index: usize) -> Result<Vec<String>> {
        self.run(|database| {
            let folders = database.protected_folders().map_err(message)?;
            if let Some(folder) = folders.get(index) {
                database.unprotect(folder).map_err(message)?;
            }
            protected(database)
        })
    }
}

fn protected(database: &Database) -> Result<Vec<String>> {
    let folders = database.protected_folders().map_err(message)?;
    Ok(folders.iter().map(|path| display_path(path)).collect())
}

fn progress_text(kind: Kind, progress: Progress) -> ProgressText {
    let (looked, what) = match kind {
        Kind::Music => ("Listened to", "songs"),
        Kind::Pictures => ("Looked at", "pictures"),
    };
    let (text, done, total) = match progress {
        Progress::Finding { files } => (format!("Found {files} files"), 0, 0),
        Progress::Hashing { done, total } => {
            (format!("Checked {done} of {total} files"), done, total)
        }
        Progress::Fingerprinting { done, total } => {
            (format!("{looked} {done} of {total} {what}"), done, total)
        }
        Progress::Comparing { done, total } => {
            (format!("Compared {done} of {total} {what}"), done, total)
        }
    };
    ProgressText { text, done, total }
}

/// Passes on a few updates per second, not one per file.
struct Throttle<'a> {
    send: &'a (dyn Fn(ProgressText) + Sync),
    last: Mutex<Instant>,
}

impl<'a> Throttle<'a> {
    fn new(send: &'a (dyn Fn(ProgressText) + Sync)) -> Self {
        Self {
            send,
            last: Mutex::new(Instant::now()),
        }
    }

    fn show(&self, text: impl FnOnce() -> ProgressText) {
        // If it is locked, another thread is already sending.
        if let Ok(mut last) = self.last.try_lock()
            && last.elapsed() > PROGRESS_INTERVAL
        {
            *last = Instant::now();
            (self.send)(text());
        }
    }
}
