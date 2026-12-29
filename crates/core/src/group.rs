//! Turns equal hashes and fingerprint matches into groups.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::path::PathBuf;

use dupfinder_audio::ITEM_SECS;
use dupfinder_platform::file_id;

use crate::matching::Match;
use crate::{Kind, Problem, ProblemKind, clues};

pub type Hash = [u8; 32];

/// Ordered from strongest to weakest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Identical,
    /// For pictures: the same picture, only its details differ.
    SameAudio,
    Likely,
    Possible,
}

impl Level {
    const ALL: [Self; 4] = [
        Self::Identical,
        Self::SameAudio,
        Self::Likely,
        Self::Possible,
    ];

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|level| level.as_str() == name)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Identical => "identical",
            Self::SameAudio => "same_audio",
            Self::Likely => "likely",
            Self::Possible => "possible",
        }
    }

    /// The name to show to the user.
    pub fn name(self, kind: Kind) -> &'static str {
        match (self, kind) {
            (Self::Identical, _) => "Identical",
            (Self::SameAudio, Kind::Music) => "Same audio",
            (Self::SameAudio, Kind::Pictures) => "Same picture",
            (Self::Likely, _) => "Likely",
            (Self::Possible, _) => "Possible",
        }
    }

    pub fn reason(self, kind: Kind) -> &'static str {
        match self {
            Self::SameAudio if kind == Kind::Pictures => {
                "the picture is the same, only its camera details or captions differ"
            }
            Self::Identical => "the files have the same contents",
            Self::SameAudio => {
                "the sound data is the same, only tags, headers or a lossless format differ"
            }
            Self::Likely if kind == Kind::Pictures => {
                "the pictures look the same, but their data differs"
            }
            Self::Possible if kind == Kind::Pictures => "the pictures look similar",
            Self::Likely => "the whole songs sound the same",
            Self::Possible => "parts of the songs sound the same",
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

/// Files with the same audio, or the same picture. Files in the same set are Identical, others
/// are Same audio.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AudioSet {
    /// For pictures, the hash of the picture without its details.
    pub audio_hash: Hash,
    pub sets: Vec<IdenticalSet>,
}

impl AudioSet {
    pub fn files(&self) -> impl Iterator<Item = &PhysicalFile> {
        self.sets.iter().flat_map(|set| &set.files)
    }

    /// Never empty, so there is always a first file.
    pub(crate) fn first(&self) -> &PhysicalFile {
        &self.sets[0].files[0]
    }
}

/// A match between two songs, or two pictures, that do not have the same data.
#[derive(Clone, Debug, PartialEq)]
pub struct SoundMatch {
    /// The first file of each audio set stands for the others.
    pub a: PathBuf,
    pub b: PathBuf,
    pub level: Level,
    /// Share of the longer song that matches at one alignment, from 0 to 1. For a match by
    /// melody, the share of the shorter song. For pictures, how closely light and dark agree.
    pub coverage: f32,
    /// Average number of differing fingerprint bits, out of 32. `None` for a match by
    /// melody, and for pictures.
    pub error: Option<f32>,
    pub reason: String,
}

/// Duplicates of one song. Every audio set is a Likely match with every other one.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub audio: Vec<AudioSet>,
    /// How the audio sets match each other.
    pub matches: Vec<SoundMatch>,
}

impl Group {
    /// The weakest match in the group.
    pub fn level(&self) -> Level {
        match self.audio.as_slice() {
            [only] if only.sets.len() == 1 => Level::Identical,
            [_] => Level::SameAudio,
            _ => Level::Likely,
        }
    }

    pub fn files(&self) -> impl Iterator<Item = &PhysicalFile> {
        self.audio.iter().flat_map(AudioSet::files)
    }
}

pub struct HashedFile {
    pub path: PathBuf,
    pub size: u64,
    pub file_hash: Hash,
    pub audio_hash: Hash,
}

/// Sorts files into sets by equal hashes. Most sets hold a single file.
pub fn audio_sets(files: Vec<HashedFile>, problems: &mut Vec<Problem>) -> Vec<AudioSet> {
    let mut by_audio: HashMap<Hash, BTreeMap<Hash, Vec<HashedFile>>> = HashMap::new();
    for file in files {
        let sets = by_audio.entry(file.audio_hash).or_default();
        sets.entry(file.file_hash).or_default().push(file);
    }
    let mut result = Vec::new();
    for (audio_hash, sets) in by_audio {
        let mut sets: Vec<IdenticalSet> = sets
            .into_iter()
            .map(|(file_hash, files)| IdenticalSet {
                file_hash,
                files: merge_hard_links(files, problems),
            })
            .filter(|set| !set.files.is_empty())
            .collect();
        if !sets.is_empty() {
            sets.sort_by(|a, b| a.files[0].path.cmp(&b.files[0].path));
            result.push(AudioSet { audio_hash, sets });
        }
    }
    result.sort_by(|a, b| a.first().path.cmp(&b.first().path));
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

#[derive(Default)]
pub struct Grouped {
    pub groups: Vec<Group>,
    /// Pairs that may be versions of the same song.
    pub possible: Vec<SoundMatch>,
    /// Files with several names and no duplicate.
    pub hard_links: Vec<PhysicalFile>,
}

/// A match between two sets, named by their positions.
#[derive(Clone, Debug)]
pub struct Link {
    pub a: usize,
    pub b: usize,
    /// Likely or Possible.
    pub level: Level,
    /// The best matches, with the smallest difference, are grouped first.
    pub difference: f32,
    pub coverage: f32,
    pub error: Option<f32>,
    pub reason: String,
}

/// Turns matches between songs into links. `clues` holds the version clues of each set.
pub fn song_links(clues: &[BTreeSet<&'static str>], matches: &[Match]) -> Vec<Link> {
    let link = |found: &Match| {
        let differing = clues::differing(&clues[found.a], &clues[found.b]);
        let (level, note) = match found.level()? {
            Level::Likely if !differing.is_empty() => {
                let words = differing.join(", ");
                (
                    Level::Possible,
                    format!(", but only one is called: {words}"),
                )
            }
            level => (level, String::new()),
        };
        Some(Link {
            a: found.a,
            b: found.b,
            level,
            difference: found.comparison.error,
            coverage: found.comparison.coverage,
            error: Some(found.comparison.error),
            reason: describe(found) + &note,
        })
    };
    matches.iter().filter_map(link).collect()
}

/// Builds the groups. The links refer to positions in `sets`.
pub fn group(sets: Vec<AudioSet>, links: Vec<Link>) -> Grouped {
    let (mut likely, mut possible): (Vec<Link>, Vec<Link>) = links
        .into_iter()
        .partition(|link| link.level == Level::Likely);

    let groups = join(sets.len(), &mut likely);
    let mut grouped = Grouped::default();
    let mut in_group = vec![Vec::new(); sets.len()];
    for mut found in likely {
        if groups[found.a] == groups[found.b] {
            in_group[groups[found.a]].push(sound_match(&sets, found));
        } else {
            found.level = Level::Possible;
            found.reason += ", but the files that match one do not all match the other";
            possible.push(found);
        }
    }
    for found in possible {
        grouped.possible.push(sound_match(&sets, found));
    }
    grouped
        .possible
        .sort_by(|x, y| (&x.a, &x.b).cmp(&(&y.a, &y.b)));

    let mut members: BTreeMap<usize, Vec<AudioSet>> = BTreeMap::new();
    for (set, &group) in sets.into_iter().zip(&groups) {
        members.entry(group).or_default().push(set);
    }
    for (id, audio) in members {
        let group = Group {
            audio,
            matches: std::mem::take(&mut in_group[id]),
        };
        if group.files().nth(1).is_some() {
            grouped.groups.push(group);
        } else {
            let linked = group.files().filter(|file| !file.other_names.is_empty());
            grouped.hard_links.extend(linked.cloned());
        }
    }
    grouped
}

/// Returns a group number for each set. Two groups are only joined if every set in one is a
/// Likely match with every set in the other, so a chain of matches cannot link different songs.
fn join(count: usize, likely: &mut [Link]) -> Vec<usize> {
    likely.sort_by(|x, y| {
        let errors = x.difference.total_cmp(&y.difference);
        errors.then((x.a, x.b).cmp(&(y.a, y.b)))
    });
    let pairs: HashSet<(usize, usize)> = likely.iter().map(|m| (m.a, m.b)).collect();
    let mut group: Vec<usize> = (0..count).collect();
    let mut members: Vec<Vec<usize>> = (0..count).map(|i| vec![i]).collect();
    for found in likely.iter() {
        let (keep, merge) = (
            group[found.a].min(group[found.b]),
            group[found.a].max(group[found.b]),
        );
        let all_match = members[keep].iter().all(|&x| {
            let matches = |&y: &usize| pairs.contains(&(x.min(y), x.max(y)));
            members[merge].iter().all(matches)
        });
        if keep != merge && all_match {
            let moved = std::mem::take(&mut members[merge]);
            for &member in &moved {
                group[member] = keep;
            }
            members[keep].extend(moved);
        }
    }
    group
}

fn sound_match(sets: &[AudioSet], link: Link) -> SoundMatch {
    SoundMatch {
        a: sets[link.a].first().path.clone(),
        b: sets[link.b].first().path.clone(),
        level: link.level,
        coverage: link.coverage,
        error: link.error,
        reason: link.reason,
    }
}

fn describe(found: &Match) -> String {
    let comparison = &found.comparison;
    // Rounded down, so 100% really is everything.
    let percent = |share: f32| (share * 100.0).floor();
    if found.level() == Some(Level::Likely) {
        let share = percent(comparison.coverage);
        format!("{share}% of the longer song sounds the same")
    } else {
        let seconds = comparison.matched_items as f32 * ITEM_SECS;
        let share = percent(comparison.shorter_share);
        format!("{seconds:.0} seconds sound the same, {share}% of the shorter song")
    }
}

#[cfg(test)]
mod tests {
    use dupfinder_audio::Comparison;

    use super::*;

    fn likely(a: usize, b: usize, error: f32) -> Match {
        let comparison = Comparison {
            coverage: 1.0,
            error,
            matched_items: 1000,
            shorter_share: 1.0,
        };
        Match { a, b, comparison }
    }

    fn sets(count: u8) -> Vec<AudioSet> {
        let files = (0..count).map(|i| HashedFile {
            path: format!("{i}.mp3").into(),
            size: 1,
            file_hash: [i; 32],
            audio_hash: [i; 32],
        });
        audio_sets(files.collect(), &mut Vec::new())
    }

    fn sizes(grouped: &Grouped) -> Vec<usize> {
        grouped.groups.iter().map(|g| g.audio.len()).collect()
    }

    #[test]
    fn a_chain_does_not_make_one_group() {
        // 0-1 and 1-2 match, 0-2 does not. The better match wins.
        let clues = vec![BTreeSet::new(); 3];
        let grouped = group(
            sets(3),
            song_links(&clues, &[likely(0, 1, 2.0), likely(1, 2, 1.0)]),
        );
        assert_eq!(sizes(&grouped), [2]);
        assert_eq!(grouped.groups[0].matches[0].a, PathBuf::from("1.mp3"));
        assert_eq!(grouped.possible.len(), 1);
        assert_eq!(grouped.possible[0].level, Level::Possible);
    }

    #[test]
    fn full_matches_make_one_group() {
        let clues = vec![BTreeSet::new(); 4];
        let mut matches = Vec::new();
        for a in 0..4 {
            matches.extend((a + 1..4).map(|b| likely(a, b, 0.5)));
        }
        let grouped = group(sets(4), song_links(&clues, &matches));
        assert_eq!(sizes(&grouped), [4]);
        assert_eq!(grouped.groups[0].matches.len(), 6);
        assert!(grouped.possible.is_empty());
    }

    #[test]
    fn a_clue_on_one_side_lowers_the_level() {
        let remix = BTreeSet::from(["remix"]);
        let plain = BTreeSet::new();
        let matches = [likely(0, 1, 0.1)];
        let grouped = group(sets(2), song_links(&[remix.clone(), plain], &matches));
        assert!(grouped.groups.is_empty());
        assert!(
            grouped.possible[0]
                .reason
                .ends_with("only one is called: remix")
        );
        let grouped = group(sets(2), song_links(&[remix.clone(), remix], &matches));
        assert_eq!(sizes(&grouped), [2]);
    }
}
