//! Groups files by equal hashes, so files are never compared one by one.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::path::PathBuf;

use dupfinder_platform::file_id;

use crate::{Problem, ProblemKind};

pub type Hash = [u8; 32];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Identical,
    SameAudio,
}

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Identical => "identical",
            Self::SameAudio => "same_audio",
        }
    }

    pub fn reason(self) -> &'static str {
        match self {
            Self::Identical => "the files have the same contents",
            Self::SameAudio => "the MP3 audio data is the same, only tags or headers differ",
        }
    }
}

/// A file on disk. It can have more than one name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PhysicalFile {
    pub path: PathBuf,
    /// Hard links: other names for the same file. Removing one frees no space.
    pub other_names: Vec<PathBuf>,
    pub size: u64,
}

/// Files with the same contents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdenticalSet {
    pub file_hash: Hash,
    pub files: Vec<PhysicalFile>,
}

/// Files with the same audio. Files in the same set are Identical, others are Same audio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub audio_hash: Hash,
    pub sets: Vec<IdenticalSet>,
}

impl Group {
    /// The weakest match in the group.
    pub fn level(&self) -> Level {
        if self.sets.len() == 1 {
            Level::Identical
        } else {
            Level::SameAudio
        }
    }
}

pub struct HashedFile {
    pub path: PathBuf,
    pub size: u64,
    pub file_hash: Hash,
    pub audio_hash: Hash,
}

#[derive(Default)]
pub struct Grouped {
    pub groups: Vec<Group>,
    /// Files with several names and no real duplicate.
    pub hard_links: Vec<PhysicalFile>,
    pub problems: Vec<Problem>,
}

pub fn group(files: Vec<HashedFile>) -> Grouped {
    let mut by_audio: HashMap<Hash, BTreeMap<Hash, Vec<HashedFile>>> = HashMap::new();
    for file in files {
        let sets = by_audio.entry(file.audio_hash).or_default();
        sets.entry(file.file_hash).or_default().push(file);
    }

    let mut result = Grouped::default();
    for (audio_hash, sets) in by_audio {
        if sets.values().map(Vec::len).sum::<usize>() < 2 {
            continue;
        }
        let mut sets: Vec<IdenticalSet> = sets
            .into_iter()
            .map(|(file_hash, files)| IdenticalSet {
                file_hash,
                files: merge_hard_links(files, &mut result.problems),
            })
            .filter(|set| !set.files.is_empty())
            .collect();
        sets.sort_by(|a, b| a.files[0].path.cmp(&b.files[0].path));
        if sets.iter().map(|set| set.files.len()).sum::<usize>() >= 2 {
            result.groups.push(Group { audio_hash, sets });
        } else {
            let files = sets.into_iter().flat_map(|set| set.files);
            let linked = files.filter(|file| !file.other_names.is_empty());
            result.hard_links.extend(linked);
        }
    }
    let first_path = |group: &Group| group.sets[0].files[0].path.clone();
    result.groups.sort_by_cached_key(first_path);
    result.hard_links.sort_by(|a, b| a.path.cmp(&b.path));
    result
}

/// Merges names of the same physical file. These always have the same contents.
fn merge_hard_links(mut files: Vec<HashedFile>, problems: &mut Vec<Problem>) -> Vec<PhysicalFile> {
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let single = files.len() == 1;
    let mut seen = HashMap::new();
    let mut merged: Vec<PhysicalFile> = Vec::new();
    for file in files {
        if !single {
            // Without its identity, a link could pass for a duplicate. So leave it out.
            let id = match File::open(&file.path).and_then(|open| file_id(&open)) {
                Ok(id) => id,
                Err(e) => {
                    problems.push(Problem::new(file.path, ProblemKind::Unreadable, e));
                    continue;
                }
            };
            if let Some(&index) = seen.get(&id) {
                let original: &mut PhysicalFile = &mut merged[index];
                original.other_names.push(file.path);
                continue;
            }
            seen.insert(id, merged.len());
        }
        merged.push(PhysicalFile {
            path: file.path,
            other_names: Vec::new(),
            size: file.size,
        });
    }
    merged
}
