//! Turns the last scan and the suggested cleanup into rows for the window.

use std::collections::{BTreeSet, HashMap};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use dupfinder_core::cleanup::{BrokenFile, Damage, Plan};
use dupfinder_core::{Details, Kind, Level, ProblemKind, Report, display_path};
use rayon::prelude::*;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Results {
    pub groups: Vec<GroupRow>,
    pub problems: Vec<ProblemRow>,
    pub files: usize,
}

#[derive(Debug, Serialize)]
pub struct GroupRow {
    pub level: &'static str,
    pub reason: String,
    pub files: Vec<FileRow>,
}

#[derive(Debug, Serialize)]
pub struct FileRow {
    pub id: usize,
    pub name: String,
    pub folder: String,
    pub size: u64,
    /// Such as "FLAC". `None` for pictures.
    pub format: Option<&'static str>,
    pub bitrate: u32,
    pub seconds: u32,
    pub title: Option<String>,
    pub artist: Option<String>,
    /// For pictures. 0 if unknown.
    pub width: u32,
    pub height: u32,
    pub taken: Option<String>,
    pub protected: bool,
    /// Whether the file is still what the scan saw, so that it counts as a copy that is kept.
    pub available: bool,
    pub removable: bool,
    /// Whether the suggested cleanup removes it.
    pub suggested: bool,
    /// Why it cannot be removed.
    pub note: Option<String>,
    /// How it matches the copy suggested to keep. `None` for that copy itself.
    pub better: Option<Better>,
}

#[derive(Debug, Serialize)]
pub struct Better {
    pub id: usize,
    pub name: String,
    pub level: &'static str,
    pub reason: &'static str,
}

#[derive(Debug, Serialize)]
pub struct ProblemRow {
    /// Only broken files that can be moved to quarantine have one.
    pub id: Option<usize>,
    pub path: String,
    pub detail: String,
    /// Ticked at first. Files with part of a song are not.
    pub suggested: bool,
}

/// Gives each file an id. Ids are never used again for another file, so an outdated window
/// cannot name the wrong file.
#[derive(Default)]
pub struct Ids {
    first: usize,
    paths: Vec<PathBuf>,
    ids: HashMap<PathBuf, usize>,
}

impl Ids {
    pub fn for_report(&mut self, report: &Report) {
        self.first += self.paths.len();
        self.paths.clear();
        self.ids.clear();
        let grouped = report.groups.iter().flat_map(|group| group.files());
        let grouped = grouped.map(|file| &file.path);
        let possible = report
            .possible
            .iter()
            .flat_map(|found| [&found.a, &found.b]);
        let problems = report.problems.iter().map(|problem| &problem.path);
        for path in grouped.chain(possible).chain(problems) {
            if !self.ids.contains_key(path) {
                self.ids.insert(path.clone(), self.first + self.paths.len());
                self.paths.push(path.clone());
            }
        }
    }

    pub fn path(&self, id: usize) -> Option<&PathBuf> {
        self.paths.get(id.checked_sub(self.first)?)
    }

    fn id(&self, path: &Path) -> Option<usize> {
        self.ids.get(path).copied()
    }
}

/// `broken` is the plan for all broken files.
pub fn build(report: &Report, plan: &Plan, broken: &Plan, ids: &Ids) -> Results {
    let mut builder = Builder {
        kind: report.kind,
        ids,
        details: plan.details.iter().map(|d| (d.path.as_path(), d)).collect(),
        notes: HashMap::new(),
        better: HashMap::new(),
        suggested: BTreeSet::new(),
    };
    for skipped in &plan.skipped {
        builder.notes.insert(&skipped.path, &skipped.reason);
    }
    for planned in &plan.moves {
        builder.suggested.insert(&planned.path);
        let better = (planned.keep.as_path(), planned.level, planned.reason);
        builder.better.insert(&planned.path, better);
    }
    for suggestion in &plan.suggestions {
        for (path, reason) in &suggestion.others {
            let better = (suggestion.keep.as_path(), Level::Likely, *reason);
            builder.better.insert(path, better);
        }
    }

    let mut groups: Vec<GroupRow> = report
        .groups
        .iter()
        .filter_map(|group| builder.group(group))
        .collect();
    let possible: Vec<GroupRow> = report
        .possible
        .par_iter()
        .filter_map(|found| {
            let files = [&found.a, &found.b].map(|path| builder.possible_file(path));
            let [Some(a), Some(b)] = files else {
                return None;
            };
            Some(GroupRow {
                level: Level::Possible.as_str(),
                reason: found.reason.clone(),
                files: vec![a, b],
            })
        })
        .collect();
    groups.extend(possible);
    let removable: HashMap<&PathBuf, &BrokenFile> = broken
        .broken
        .iter()
        .map(|file| (&file.path, file))
        .collect();
    let left_alone: HashMap<&PathBuf, &str> = broken
        .skipped
        .iter()
        .map(|skipped| (&skipped.path, skipped.reason.as_str()))
        .collect();
    let problems = report.problems.iter().filter_map(|problem| {
        let path = &problem.path;
        let mut row = ProblemRow {
            id: None,
            path: display_path(path),
            detail: problem.detail.clone(),
            suggested: false,
        };
        if let Some(file) = removable.get(path) {
            row.id = ids.id(path);
            row.detail = file.describe();
            row.suggested = file.damage != Damage::PartOfSong;
        } else if let Some(reason) = left_alone.get(path) {
            row.detail += &format!(" ({reason})");
        } else if matches!(problem.kind, ProblemKind::Empty | ProblemKind::Invalid)
            && path
                .metadata()
                .is_err_and(|e| e.kind() == ErrorKind::NotFound)
        {
            return None; // Gone, for example after a cleanup.
        }
        Some(row)
    });
    Results {
        groups,
        problems: problems.collect(),
        files: report.files,
    }
}

struct Builder<'a> {
    kind: Kind,
    ids: &'a Ids,
    details: HashMap<&'a Path, &'a Details>,
    notes: HashMap<&'a Path, &'a str>,
    better: HashMap<&'a Path, (&'a Path, Level, &'static str)>,
    suggested: BTreeSet<&'a Path>,
}

impl Builder<'_> {
    /// `None` if there is nothing left to compare, for example after a cleanup.
    fn group(&self, group: &dupfinder_core::Group) -> Option<GroupRow> {
        let mut files = Vec::new();
        let mut audio_left = BTreeSet::new();
        let mut contents_left = BTreeSet::new();
        for audio in &group.audio {
            for set in &audio.sets {
                for file in &set.files {
                    let details = self.details.get(file.path.as_path()).copied();
                    let note = self.notes.get(file.path.as_path());
                    if details.is_none() && note.is_none() {
                        continue; // Gone.
                    }
                    let mut row = self.row(&file.path, file.size, details)?;
                    row.note = note.map(ToString::to_string);
                    row.removable =
                        details.is_some_and(|d| !d.protected) && file.other_names.is_empty();
                    files.push(row);
                    audio_left.insert(audio.audio_hash);
                    contents_left.insert(set.file_hash);
                }
            }
        }
        if files.len() < 2 {
            return None;
        }
        let level = match (audio_left.len(), contents_left.len()) {
            (1, 1) => Level::Identical,
            (1, _) => Level::SameAudio,
            _ => Level::Likely,
        };
        // First the copy to keep, then the ones to remove, then the ones to decide on.
        files.sort_by_key(|file| (file.better.is_some(), !file.suggested));
        Some(GroupRow {
            level: level.as_str(),
            reason: level.reason(self.kind).to_owned(),
            files,
        })
    }

    fn possible_file(&self, path: &Path) -> Option<FileRow> {
        let size = std::fs::metadata(path).ok().filter(|m| m.is_file())?.len();
        let known = self.details.get(path).copied();
        let details = known.cloned();
        let details = details.unwrap_or_else(|| Details::of_file(path, self.kind));
        let mut row = self.row(path, size, Some(&details))?;
        row.available = known.is_some();
        row.removable = known.is_some_and(|d| !d.protected && !d.linked);
        row.note = self.notes.get(path).map(ToString::to_string);
        if details.linked {
            row.note = Some("it has several names (hard links)".to_owned());
        }
        // A file that is ticked because of a stronger match says so here too.
        if !row.suggested {
            row.better = None;
        }
        row.suggested = false;
        Some(row)
    }

    fn row(&self, path: &Path, size: u64, details: Option<&Details>) -> Option<FileRow> {
        let better = self.better.get(path).and_then(|(keep, level, reason)| {
            Some(Better {
                id: self.ids.id(keep)?,
                name: name(keep),
                level: level.as_str(),
                reason,
            })
        });
        Some(FileRow {
            id: self.ids.id(path)?,
            name: name(path),
            folder: path.parent().map(display_path).unwrap_or_default(),
            size,
            format: details.and_then(|d| d.format).map(|format| format.name()),
            bitrate: details.map_or(0, |d| d.bitrate),
            seconds: details.map_or(0, |d| d.seconds),
            title: details.and_then(|d| d.title.clone()),
            artist: details.and_then(|d| d.artist.clone()),
            width: details.map_or(0, |d| d.width),
            height: details.map_or(0, |d| d.height),
            taken: details.and_then(|d| d.taken.as_ref()).map(|taken| {
                // Without the parts of a second.
                taken.split('.').next().unwrap_or(taken).to_owned()
            }),
            protected: details.is_some_and(|d| d.protected),
            available: details.is_some(),
            removable: false,
            suggested: self.suggested.contains(path),
            note: None,
            better,
        })
    }
}

fn name(path: &Path) -> String {
    let name = path.file_name().unwrap_or(path.as_os_str());
    name.to_string_lossy().into_owned()
}
